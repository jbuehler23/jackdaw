//! Gather the libraries an SDK build reported into the SDK's flat
//! `deps` and `host deps` directories.
//!
//! Cargo builds each unit into a directory of its own, so the files an
//! extension compile needs on one `-L dependency=` search path are spread
//! across the build. Staging links each reported file into one directory
//! and removes what the latest build no longer reports, so the directory
//! always describes exactly one build.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::plan::PlanError;

/// The files one staged directory holds, by file name.
#[derive(Default)]
pub(crate) struct StagedFiles {
    files: BTreeMap<OsString, PathBuf>,
}

impl StagedFiles {
    /// Add a file the build reported, with the Windows import library
    /// cargo writes beside a DLL. Two different files with one name
    /// cannot share a flat directory, so that is an error.
    pub(crate) fn add(&mut self, path: &Path) -> Result<(), PlanError> {
        self.insert(path)?;
        let Some(name) = path.file_name() else {
            return Ok(());
        };
        if name
            .to_string_lossy()
            .ends_with(std::env::consts::DLL_SUFFIX)
        {
            let mut import_lib = name.to_os_string();
            import_lib.push(".lib");
            let sibling = path.with_file_name(import_lib);
            if sibling.is_file() {
                self.insert(&sibling)?;
            }
        }
        Ok(())
    }

    fn insert(&mut self, path: &Path) -> Result<(), PlanError> {
        let Some(name) = path.file_name() else {
            return Err(PlanError::Sdk(format!(
                "the SDK build reported {} with no file name",
                path.display()
            )));
        };
        match self.files.get(name) {
            Some(existing) if existing != path => Err(PlanError::Sdk(format!(
                "the SDK build produced two libraries named {}: {} and {}",
                name.to_string_lossy(),
                existing.display(),
                path.display()
            ))),
            _ => {
                self.files.insert(name.to_os_string(), path.to_path_buf());
                Ok(())
            }
        }
    }

    /// Make `dir` hold exactly these files. A file already staged from
    /// the same build output is left alone; a changed one is replaced; a
    /// file no longer reported is removed.
    pub(crate) fn sync_into(&self, dir: &Path) -> Result<(), PlanError> {
        std::fs::create_dir_all(dir)?;
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_type()?.is_file() && !self.files.contains_key(&entry.file_name()) {
                std::fs::remove_file(entry.path())?;
            }
        }
        for (name, source) in &self.files {
            stage_file(source, &dir.join(name))?;
        }
        Ok(())
    }
}

/// Hard link `source` to `dest`, or copy it with its modification time
/// where linking is not possible. Skipped when `dest` already matches
/// `source` in size and modification time.
fn stage_file(source: &Path, dest: &Path) -> Result<(), PlanError> {
    let source_meta = std::fs::metadata(source).map_err(|error| {
        PlanError::Sdk(format!(
            "the SDK build reported {}, which cannot be read: {error}",
            source.display()
        ))
    })?;
    if let Ok(dest_meta) = std::fs::metadata(dest) {
        let unchanged = dest_meta.len() == source_meta.len()
            && dest_meta.modified().ok() == source_meta.modified().ok();
        if unchanged {
            return Ok(());
        }
        std::fs::remove_file(dest)?;
    }
    if std::fs::hard_link(source, dest).is_ok() {
        return Ok(());
    }
    std::fs::copy(source, dest)?;
    let modified = source_meta.modified()?;
    std::fs::File::options()
        .write(true)
        .open(dest)?
        .set_modified(modified)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, contents: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    #[test]
    fn libraries_from_separate_unit_directories_land_in_one_directory() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("build/glam/aaa/out/libglam-aaa.rlib");
        let second = root.path().join("build/glam/bbb/out/libglam-bbb.rlib");
        write(&first, b"glam 0.33");
        write(&second, b"glam 0.34");
        let mut files = StagedFiles::default();
        files.add(&first).unwrap();
        files.add(&second).unwrap();

        let staged = root.path().join("sdk-deps");
        files.sync_into(&staged).unwrap();

        assert_eq!(
            std::fs::read(staged.join("libglam-aaa.rlib")).unwrap(),
            b"glam 0.33"
        );
        assert_eq!(
            std::fs::read(staged.join("libglam-bbb.rlib")).unwrap(),
            b"glam 0.34"
        );
    }

    #[test]
    fn a_library_the_latest_build_no_longer_reports_is_removed() {
        let root = tempfile::tempdir().unwrap();
        let kept = root.path().join("out/libkept-1.rlib");
        let dropped = root.path().join("out/libdropped-1.rlib");
        write(&kept, b"kept");
        write(&dropped, b"dropped");
        let staged = root.path().join("sdk-deps");

        let mut before = StagedFiles::default();
        before.add(&kept).unwrap();
        before.add(&dropped).unwrap();
        before.sync_into(&staged).unwrap();
        assert!(staged.join("libdropped-1.rlib").is_file());

        let mut after = StagedFiles::default();
        after.add(&kept).unwrap();
        after.sync_into(&staged).unwrap();
        assert!(staged.join("libkept-1.rlib").is_file());
        assert!(!staged.join("libdropped-1.rlib").exists());
    }

    #[test]
    fn a_rebuilt_library_replaces_its_staged_copy() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("out/libbevy_dylib.so");
        write(&source, b"first build");
        let staged = root.path().join("sdk-deps");
        let mut files = StagedFiles::default();
        files.add(&source).unwrap();
        files.sync_into(&staged).unwrap();

        // A rebuild writes a new file in place of the old one.
        std::fs::remove_file(&source).unwrap();
        write(&source, b"second build, larger");
        files.sync_into(&staged).unwrap();

        assert_eq!(
            std::fs::read(staged.join("libbevy_dylib.so")).unwrap(),
            b"second build, larger"
        );
    }

    #[test]
    fn two_libraries_with_one_name_are_refused() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("a/libsame.rlib");
        let second = root.path().join("b/libsame.rlib");
        write(&first, b"a");
        write(&second, b"b");
        let mut files = StagedFiles::default();
        files.add(&first).unwrap();
        files.add(&first).unwrap();
        assert!(files.add(&second).is_err());
    }

    #[test]
    fn a_dlls_import_library_travels_with_it() {
        let root = tempfile::tempdir().unwrap();
        let dll = root.path().join(format!(
            "out/{}bevy_dylib{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ));
        let mut import_lib = dll.clone().into_os_string();
        import_lib.push(".lib");
        let import_lib = PathBuf::from(import_lib);
        write(&dll, b"dll");
        write(&import_lib, b"import");
        let mut files = StagedFiles::default();
        files.add(&dll).unwrap();

        let staged = root.path().join("sdk-deps");
        files.sync_into(&staged).unwrap();
        assert!(staged.join(import_lib.file_name().unwrap()).is_file());
    }

    #[test]
    fn a_missing_reported_file_is_an_error() {
        let root = tempfile::tempdir().unwrap();
        let mut files = StagedFiles::default();
        files.add(&root.path().join("out/libgone-1.rlib")).unwrap();
        assert!(files.sync_into(&root.path().join("sdk-deps")).is_err());
    }
}

//! Integration coverage for the dynamic-extension load path: builds
//! `tests/fixtures/test_fixture_extension` as a cdylib and drives
//! `jackdaw_loader::load_from_path` against it.
//!
//! These cover the loader's job (dlopen, ctor lookup, catalog registration,
//! handle retention, error paths), not invoking operators from the loaded
//! extension: without the `dylib` feature and the `jackdaw_sdk` proxy dylib,
//! host and cdylib get separate static copies of bevy, so `TypeId` and
//! `ComponentId` do not unify across the boundary.

use crate::util;

use std::{
    mem::ManuallyDrop,
    path::{Path, PathBuf},
};

use bevy::prelude::*;
use jackdaw_api_internal::lifecycle::ExtensionCatalog;
use jackdaw_loader::{LoadError, LoadedDylibs, load_from_path};

/// Resolve the path to the fixture cdylib cargo produced. The fixture is a
/// dev-dependency of the root crate, so cargo builds its cdylib in the same
/// build directory as this test binary; the newest copy there is this
/// session's. An archived run has no build directory, so the directories on
/// the dynamic library search path, where `cargo xtask archive` gathers the
/// cdylib, come after it.
fn fixture_path() -> PathBuf {
    let filename = format!(
        "{}test_fixture_extension{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX,
    );
    let mut candidates = built_fixtures(&filename);
    if let Some(search_path) = std::env::var_os(dynamic_library_path_var()) {
        candidates.extend(std::env::split_paths(&search_path).map(|dir| dir.join(&filename)));
    }
    for candidate in &candidates {
        if candidate.is_file() {
            return candidate.clone();
        }
    }
    panic!(
        "fixture artifact missing. Checked: {}. If running a trimmed test \
         harness, `cargo build -p test_fixture_extension --lib` first.",
        candidates
            .iter()
            .map(|c| c.display().to_string())
            .collect::<Vec<_>>()
            .join(", "),
    );
}

/// The fixture's copies in the cargo build directory holding this test
/// binary, newest first. The binary sits in `build/<package>/<hash>/out/`
/// and each build of the fixture in `build/test_fixture_extension/<hash>/out/`.
fn built_fixtures(filename: &str) -> Vec<PathBuf> {
    let Some(build_dir) = std::env::current_exe().ok().and_then(|exe| {
        exe.ancestors()
            .find(|dir| dir.file_name().is_some_and(|name| name == "build"))
            .map(Path::to_path_buf)
    }) else {
        return Vec::new();
    };
    let Ok(units) = std::fs::read_dir(build_dir.join("test_fixture_extension")) else {
        return Vec::new();
    };
    let mut built: Vec<(std::time::SystemTime, PathBuf)> = units
        .flatten()
        .map(|unit| unit.path().join("out").join(filename))
        .filter_map(|path| {
            let modified = std::fs::metadata(&path).ok()?.modified().ok()?;
            Some((modified, path))
        })
        .collect();
    built.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    built.into_iter().map(|(_, path)| path).collect()
}

/// The environment variable holding the dynamic library search path.
fn dynamic_library_path_var() -> &'static str {
    if cfg!(windows) {
        "PATH"
    } else if cfg!(target_os = "macos") {
        "DYLD_FALLBACK_LIBRARY_PATH"
    } else {
        "LD_LIBRARY_PATH"
    }
}

/// Headless `App` with an empty `DylibLoaderPlugin` wired in so
/// `LoadedDylibs` exists but no on-disk directory is scanned.
/// Tests drive loading explicitly via `load_from_path`.
fn headless_app_with_empty_dylib_loader() -> LeakyApp {
    let app = util::headless_app();
    LeakyApp(ManuallyDrop::new(app))
}

/// Skip the `App`'s destructor. Dropping an `App` holding a cdylib-loaded
/// extension runs `LoadedDylibs`' `dlclose` at an indeterminate moment relative
/// to the `Extension` entity whose vtable lives inside that library, and if the
/// library unloads first the drop glue segfaults.
#[derive(Deref, DerefMut)]
struct LeakyApp(ManuallyDrop<App>);

impl Drop for LeakyApp {
    fn drop(&mut self) {
        // intentionally don't call `std::mem::drop(self.0)`!
    }
}

#[test]
fn load_from_path_registers_extension() {
    let path = fixture_path();
    let mut app = headless_app_with_empty_dylib_loader();
    app.finish();
    app.update();

    assert_eq!(app.world().resource::<LoadedDylibs>().len(), 0);

    let id = load_from_path(app.world_mut(), &path).expect("load should succeed");
    assert_eq!(id, "test_fixture");

    let catalog = app.world().resource::<ExtensionCatalog>();
    assert!(
        catalog.contains("test_fixture"),
        "fixture extension missing from catalog after load"
    );
    assert_eq!(app.world().resource::<LoadedDylibs>().len(), 1);
}

#[test]
fn repeat_load_is_idempotent() {
    let path = fixture_path();
    let mut app = headless_app_with_empty_dylib_loader();
    app.finish();
    app.update();

    load_from_path(app.world_mut(), &path).expect("first load should succeed");
    load_from_path(app.world_mut(), &path).expect("second load should succeed");

    // Catalog entry is a singleton per name. The loader checks
    // `contains()` on the second call and skips re-registration
    // rather than failing.
    let catalog = app.world().resource::<ExtensionCatalog>();
    let count = catalog.iter().filter(|n| *n == "test_fixture").count();
    assert_eq!(count, 1, "catalog should hold exactly one entry");

    // Both library handles are retained so any live function
    // pointers from either copy stay callable.
    assert_eq!(app.world().resource::<LoadedDylibs>().len(), 2);
}

#[test]
fn missing_file_is_libloading_error() {
    // `load_from_path` early-returns before touching `LoadedDylibs`
    // for dlopen failures, so the base `headless_app()` (no
    // DylibLoaderPlugin) is enough here. No dylib was loaded; the
    // App can drop normally.
    let mut app = util::headless_app();
    let err = load_from_path(
        app.world_mut(),
        &PathBuf::from("/nonexistent/definitely-not-a-real.so"),
    )
    .expect_err("loading a nonexistent path should fail");
    assert!(
        matches!(err, LoadError::Libloading(_)),
        "expected LoadError::Libloading, got {err:?}"
    );
}

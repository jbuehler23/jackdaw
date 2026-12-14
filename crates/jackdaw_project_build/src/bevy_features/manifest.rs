//! Reading and writing the `bevy` entry of a game's Cargo.toml with the rest
//! of the file kept as it was.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item, TableLike, Value};

use super::BevyFeatures;

/// Why a project's Bevy features could not be read or written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BevyFeaturesError {
    Io(String),
    Parse(String),
    /// The manifest declares no `bevy` dependency.
    NoBevy(PathBuf),
    /// The manifest declares Bevy in a way this cannot change safely.
    Unsupported(String),
    /// A manifest changed on disk after it was read.
    Changed(PathBuf),
    /// Features the project's Bevy does not have.
    Unknown(Vec<String>),
    /// `cargo metadata` could not say what the project's Bevy offers.
    Metadata(String),
}

impl std::fmt::Display for BevyFeaturesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(detail) | Self::Metadata(detail) => write!(f, "{detail}"),
            Self::Parse(detail) => write!(f, "could not parse Cargo.toml: {detail}"),
            Self::NoBevy(path) => write!(f, "{} has no bevy dependency", path.display()),
            Self::Unsupported(detail) => {
                write!(
                    f,
                    "{detail}; change the Bevy features in Cargo.toml by hand"
                )
            }
            Self::Changed(path) => write!(
                f,
                "{} changed on disk since it was read; open Bevy Features again",
                path.display()
            ),
            Self::Unknown(names) => {
                write!(f, "the project's Bevy has no feature {}", names.join(", "))
            }
        }
    }
}

impl std::error::Error for BevyFeaturesError {}

/// The Cargo.toml of the game package in the project at `root`. Asks cargo,
/// offline, only when the root manifest is a workspace without a package.
pub fn game_manifest(root: &Path) -> Result<PathBuf, BevyFeaturesError> {
    let manifest = root.join("Cargo.toml");
    let doc = parse(&read_text(&manifest)?)?;
    if doc.get("package").is_some() {
        return Ok(manifest);
    }
    let output = jackdaw_env::user_toolchain_command("cargo")
        .current_dir(root)
        .args([
            "metadata",
            "--no-deps",
            "--offline",
            "--format-version",
            "1",
        ])
        .output()
        .map_err(|error| BevyFeaturesError::Io(format!("could not run cargo: {error}")))?;
    if !output.status.success() {
        return Err(BevyFeaturesError::Metadata(super::first_error_line(
            &output.stderr,
        )));
    }
    let meta = crate::cargo_meta::CargoMeta::parse(&String::from_utf8_lossy(&output.stdout))
        .map_err(|error| BevyFeaturesError::Metadata(error.to_string()))?;
    let preferred = crate::project_manifest::ProjectManifest::read(root).package;
    meta.resolve_package(preferred.as_deref())
        .map(|package| package.dir.join("Cargo.toml"))
        .map_err(|error| BevyFeaturesError::Io(error.to_string()))
}

/// A game's Cargo.toml as read, with the workspace manifest a `bevy` taken
/// from `[workspace.dependencies]` lives in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BevyManifest {
    path: PathBuf,
    text: String,
    /// The `[dependencies]` key Bevy is declared under.
    key: String,
    inherited: Option<Inherited>,
    notes: Vec<String>,
}

/// Where an inherited `bevy` is declared.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Inherited {
    /// In the game's own manifest, which is also the workspace root.
    Here,
    /// In another manifest, read as `text`.
    At { path: PathBuf, text: String },
}

impl BevyManifest {
    /// Read the game manifest of the project at `root`.
    pub fn for_project(root: &Path) -> Result<Self, BevyFeaturesError> {
        Self::load(&game_manifest(root)?)
    }

    /// Read the package manifest at `path`.
    pub fn load(path: &Path) -> Result<Self, BevyFeaturesError> {
        let text = read_text(path)?;
        let doc = parse(&text)?;
        if let Some(cfg) = target_declaring_bevy(&doc) {
            return Err(BevyFeaturesError::Unsupported(format!(
                "bevy is declared under [target.{cfg}.dependencies]"
            )));
        }
        let mut workspace: Option<(Inherited, DocumentMut)> = None;
        let needs_workspace = ["dependencies", "dev-dependencies", "build-dependencies"]
            .into_iter()
            .filter_map(|table| doc.get(table).and_then(Item::as_table_like))
            .any(|deps| deps.iter().any(|(_, item)| inherits(item)));
        if needs_workspace {
            workspace = workspace_document(path, &doc).ok();
        }
        let workspace_doc = workspace.as_ref().map(|(_, doc)| doc);
        let keys = bevy_keys(&doc, "dependencies", workspace_doc);
        let key = match keys.as_slice() {
            [] => return Err(BevyFeaturesError::NoBevy(path.to_path_buf())),
            [key] => key.clone(),
            _ => {
                return Err(BevyFeaturesError::Unsupported(format!(
                    "bevy is declared more than once, as {}",
                    keys.join(" and ")
                )));
            }
        };
        let notes = ["dev-dependencies", "build-dependencies"]
            .into_iter()
            .filter(|table| !bevy_keys(&doc, table, workspace_doc).is_empty())
            .map(|table| format!("bevy in [{table}] is left as it is."))
            .collect();
        let inherited = if inherits(&doc["dependencies"][key.as_str()]) {
            let Some((inherited, workspace_doc)) = workspace else {
                return Err(BevyFeaturesError::Unsupported(
                    "bevy is taken from a workspace whose Cargo.toml was not found".to_string(),
                ));
            };
            workspace_entry(&workspace_doc, &key)?;
            Some(inherited)
        } else {
            None
        };
        let manifest = Self {
            path: path.to_path_buf(),
            text,
            key,
            inherited,
            notes,
        };
        manifest.features()?;
        Ok(manifest)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What the manifest leaves alone, one line each.
    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    /// The manifests read, with their contents, to tell whether they changed.
    pub fn contents(&self) -> String {
        match &self.inherited {
            Some(Inherited::At { text, .. }) => format!("{}\n{text}", self.text),
            _ => self.text.clone(),
        }
    }

    /// The Bevy features the manifest asks for.
    pub fn features(&self) -> Result<BevyFeatures, BevyFeaturesError> {
        let doc = parse(&self.text)?;
        let entry = &doc["dependencies"][self.key.as_str()];
        let Some(inherited) = &self.inherited else {
            return entry_features(entry);
        };
        let member = member_features(entry)?;
        let workspace = match inherited {
            Inherited::Here => doc.clone(),
            Inherited::At { text, .. } => parse(text)?,
        };
        let mut features = entry_features(workspace_entry(&workspace, &self.key)?)?;
        features.features.extend(member);
        Ok(features)
    }

    /// Make the manifest ask for `wanted`. Refused when a file changed since
    /// it was read; every file is prepared before any is written, and each is
    /// replaced whole.
    pub fn write(&self, wanted: &BevyFeatures) -> Result<(), BevyFeaturesError> {
        if read_text(&self.path)? != self.text {
            return Err(BevyFeaturesError::Changed(self.path.clone()));
        }
        if let Some(Inherited::At { path, text }) = &self.inherited
            && read_text(path)? != *text
        {
            return Err(BevyFeaturesError::Changed(path.clone()));
        }
        refuse_link(&self.path)?;
        if let Some(Inherited::At { path, .. }) = &self.inherited {
            refuse_link(path)?;
        }
        let mut doc = parse(&self.text)?;
        let key = self.key.as_str();
        let Some(inherited) = &self.inherited else {
            set_entry(&mut doc["dependencies"][key], wanted)?;
            return replace(&self.path, &self.text, &doc.to_string());
        };
        let member = member_features(&doc["dependencies"][key])?;
        let mut workspace = match inherited {
            Inherited::Here => doc.clone(),
            Inherited::At { text, .. } => parse(text)?,
        };
        let shared_now = entry_features(workspace_entry(&workspace, key)?)?.features;
        let kept: BTreeSet<String> = member.intersection(&wanted.features).cloned().collect();
        let shared = BevyFeatures {
            default_features: wanted.default_features,
            features: wanted
                .features
                .iter()
                .filter(|name| shared_now.contains(*name) || !member.contains(*name))
                .cloned()
                .collect(),
        };
        if let Some(entry) = doc["dependencies"][key].as_table_like_mut() {
            set_features(entry, &kept);
        }
        match inherited {
            Inherited::Here => {
                set_entry(workspace_entry_mut(&mut doc, key)?, &shared)?;
                replace(&self.path, &self.text, &doc.to_string())
            }
            Inherited::At { path, text } => {
                set_entry(workspace_entry_mut(&mut workspace, key)?, &shared)?;
                let workspace_change = stage(path, text, &workspace.to_string())?;
                let member_change = match stage(&self.path, &self.text, &doc.to_string()) {
                    Ok(change) => change,
                    Err(error) => {
                        discard(workspace_change);
                        return Err(error);
                    }
                };
                if let Err(error) = commit(workspace_change) {
                    discard(member_change);
                    return Err(error);
                }
                if let Err(error) = commit(member_change) {
                    let restored = replace(path, "", text).is_ok();
                    let detail = if restored {
                        format!("{error}; {} was put back as it was", path.display())
                    } else {
                        format!("{error}; {} could not be put back", path.display())
                    };
                    return Err(BevyFeaturesError::Io(detail));
                }
                Ok(())
            }
        }
    }
}

/// `text`, a package manifest that declares Bevy itself, asking for `wanted`.
pub fn set_in_text(text: &str, wanted: &BevyFeatures) -> Result<String, BevyFeaturesError> {
    let mut doc = parse(text)?;
    let keys = bevy_keys(&doc, "dependencies", None);
    let [key] = keys.as_slice() else {
        return Err(BevyFeaturesError::Unsupported(
            "the manifest does not declare bevy once".to_string(),
        ));
    };
    if inherits(&doc["dependencies"][key.as_str()]) {
        return Err(BevyFeaturesError::Unsupported(
            "bevy is taken from a workspace".to_string(),
        ));
    }
    set_entry(&mut doc["dependencies"][key.as_str()], wanted)?;
    Ok(doc.to_string())
}

/// The Bevy features the game in the project at `root` asks for.
pub fn read_project(root: &Path) -> Result<BevyFeatures, BevyFeaturesError> {
    BevyManifest::for_project(root)?.features()
}

/// The Bevy features the package manifest at `path` asks for.
pub fn read_manifest(path: &Path) -> Result<BevyFeatures, BevyFeaturesError> {
    BevyManifest::load(path)?.features()
}

/// Make the package manifest at `path` ask for `wanted`.
pub fn write_manifest(path: &Path, wanted: &BevyFeatures) -> Result<(), BevyFeaturesError> {
    BevyManifest::load(path)?.write(wanted)
}

fn read_text(path: &Path) -> Result<String, BevyFeaturesError> {
    std::fs::read_to_string(path)
        .map_err(|error| BevyFeaturesError::Io(format!("{}: {error}", path.display())))
}

fn parse(text: &str) -> Result<DocumentMut, BevyFeaturesError> {
    text.parse::<DocumentMut>()
        .map_err(|error| BevyFeaturesError::Parse(error.to_string()))
}

fn refuse_link(path: &Path) -> Result<(), BevyFeaturesError> {
    let is_link = std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink());
    if is_link {
        return Err(BevyFeaturesError::Unsupported(format!(
            "{} is a symbolic link",
            path.display()
        )));
    }
    Ok(())
}

/// A file written beside `path`, waiting to replace it.
struct Staged {
    path: PathBuf,
    temporary: PathBuf,
}

/// Write `after` beside `path` with `path`'s permissions, unless it is
/// `before` already.
fn stage(path: &Path, before: &str, after: &str) -> Result<Option<Staged>, BevyFeaturesError> {
    if after == before {
        return Ok(None);
    }
    let io = |error: std::io::Error| BevyFeaturesError::Io(format!("{}: {error}", path.display()));
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temporary = path.with_file_name(format!(".{name}.jackdaw-write"));
    let written = std::fs::write(&temporary, after).and_then(|()| {
        let permissions = std::fs::metadata(path)?.permissions();
        std::fs::set_permissions(&temporary, permissions)
    });
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(io(error));
    }
    Ok(Some(Staged {
        path: path.to_path_buf(),
        temporary,
    }))
}

fn commit(staged: Option<Staged>) -> Result<(), BevyFeaturesError> {
    let Some(staged) = staged else {
        return Ok(());
    };
    if let Err(error) = std::fs::rename(&staged.temporary, &staged.path) {
        let _ = std::fs::remove_file(&staged.temporary);
        return Err(BevyFeaturesError::Io(format!(
            "{}: {error}",
            staged.path.display()
        )));
    }
    Ok(())
}

fn discard(staged: Option<Staged>) {
    if let Some(staged) = staged {
        let _ = std::fs::remove_file(&staged.temporary);
    }
}

/// Replace the file at `path` with `after` through a file beside it, so a
/// reader never sees half of it.
fn replace(path: &Path, before: &str, after: &str) -> Result<(), BevyFeaturesError> {
    commit(stage(path, before, after)?)
}

/// Whether the dependency `key` with entry `item` is Bevy itself.
fn names_bevy(key: &str, item: &Item) -> bool {
    let package = item
        .as_table_like()
        .and_then(|table| table.get("package"))
        .and_then(Item::as_str);
    match package {
        Some(package) => package == "bevy",
        None => key == "bevy",
    }
}

fn target_declaring_bevy(doc: &DocumentMut) -> Option<String> {
    let targets = doc.get("target").and_then(Item::as_table_like)?;
    targets.iter().find_map(|(cfg, target)| {
        target
            .get("dependencies")
            .and_then(Item::as_table_like)
            .is_some_and(|deps| deps.iter().any(|(key, item)| names_bevy(key, item)))
            .then(|| cfg.to_string())
    })
}

/// The keys of `table` that name Bevy, directly or through the workspace
/// entry they inherit.
fn bevy_keys(doc: &DocumentMut, table: &str, workspace: Option<&DocumentMut>) -> Vec<String> {
    let Some(deps) = doc.get(table).and_then(Item::as_table_like) else {
        return Vec::new();
    };
    deps.iter()
        .filter(|(key, item)| {
            if inherits(item) {
                workspace
                    .and_then(|workspace| workspace_entry(workspace, key).ok())
                    .is_some_and(|entry| names_bevy(key, entry))
            } else {
                names_bevy(key, item)
            }
        })
        .map(|(key, _)| key.to_string())
        .collect()
}

fn inherits(entry: &Item) -> bool {
    entry
        .as_table_like()
        .and_then(|table| table.get("workspace"))
        .and_then(Item::as_bool)
        .unwrap_or(false)
}

fn default_key(table: &dyn TableLike) -> Option<&'static str> {
    ["default-features", "default_features"]
        .into_iter()
        .find(|key| table.contains_key(key))
}

fn features_of(table: &dyn TableLike) -> Result<BTreeSet<String>, BevyFeaturesError> {
    let Some(item) = table.get("features") else {
        return Ok(BTreeSet::new());
    };
    let array = item.as_array().ok_or_else(|| {
        BevyFeaturesError::Unsupported("bevy's `features` is not a list".to_string())
    })?;
    array
        .iter()
        .map(|value| {
            value.as_str().map(str::to_string).ok_or_else(|| {
                BevyFeaturesError::Unsupported("bevy's `features` holds a non-string".to_string())
            })
        })
        .collect()
}

/// The features a member that inherits Bevy adds to the workspace's.
fn member_features(entry: &Item) -> Result<BTreeSet<String>, BevyFeaturesError> {
    let table = entry
        .as_table_like()
        .ok_or_else(|| BevyFeaturesError::Unsupported("bevy's entry is not a table".to_string()))?;
    if default_key(table).is_some() {
        return Err(BevyFeaturesError::Unsupported(
            "a member that takes bevy from the workspace sets `default-features` itself"
                .to_string(),
        ));
    }
    features_of(table)
}

fn entry_features(entry: &Item) -> Result<BevyFeatures, BevyFeaturesError> {
    if entry.as_str().is_some() {
        return Ok(BevyFeatures::default());
    }
    let table = entry.as_table_like().ok_or_else(|| {
        BevyFeaturesError::Unsupported("bevy's entry is neither a version nor a table".to_string())
    })?;
    let default_features = match default_key(table) {
        Some(key) => table.get(key).and_then(Item::as_bool).ok_or_else(|| {
            BevyFeaturesError::Unsupported(format!("bevy's `{key}` is not true or false"))
        })?,
        None => true,
    };
    Ok(BevyFeatures {
        default_features,
        features: features_of(table)?,
    })
}

/// The workspace manifest a member inherits from: the one `package.workspace`
/// names, or the nearest one above it, which may be its own.
fn workspace_document(
    manifest: &Path,
    doc: &DocumentMut,
) -> Result<(Inherited, DocumentMut), BevyFeaturesError> {
    if doc.get("workspace").is_some() {
        return Ok((Inherited::Here, doc.clone()));
    }
    let dir = manifest.parent().unwrap_or(Path::new("."));
    let candidates: Vec<PathBuf> = match doc
        .get("package")
        .and_then(|package| package.get("workspace"))
        .and_then(Item::as_str)
    {
        Some(named) => vec![dir.join(named).join("Cargo.toml")],
        None => dir
            .ancestors()
            .skip(1)
            .map(|ancestor| ancestor.join("Cargo.toml"))
            .filter(|path| path.is_file())
            .collect(),
    };
    for path in candidates {
        let text = read_text(&path)?;
        let workspace = parse(&text)?;
        if workspace.get("workspace").is_some() {
            return Ok((Inherited::At { path, text }, workspace));
        }
    }
    Err(BevyFeaturesError::Unsupported(
        "bevy is taken from a workspace whose Cargo.toml was not found".to_string(),
    ))
}

fn missing_workspace_entry(key: &str) -> BevyFeaturesError {
    BevyFeaturesError::Unsupported(format!(
        "the workspace has no `{key}` in [workspace.dependencies]"
    ))
}

fn workspace_entry<'a>(doc: &'a DocumentMut, key: &str) -> Result<&'a Item, BevyFeaturesError> {
    doc.get("workspace")
        .and_then(|workspace| workspace.get("dependencies"))
        .and_then(|deps| deps.get(key))
        .ok_or_else(|| missing_workspace_entry(key))
}

fn workspace_entry_mut<'a>(
    doc: &'a mut DocumentMut,
    key: &str,
) -> Result<&'a mut Item, BevyFeaturesError> {
    doc.get_mut("workspace")
        .and_then(|workspace| workspace.get_mut("dependencies"))
        .and_then(|deps| deps.get_mut(key))
        .ok_or_else(|| missing_workspace_entry(key))
}

/// Make the dependency `entry` ask for `wanted`.
fn set_entry(entry: &mut Item, wanted: &BevyFeatures) -> Result<(), BevyFeaturesError> {
    entry_features(entry)?;
    if let Some(version) = entry.as_str() {
        if wanted.default_features && wanted.features.is_empty() {
            return Ok(());
        }
        let mut table = toml_edit::InlineTable::new();
        table.insert("version", Value::from(version));
        let mut value = Value::from(table);
        if let Some(old) = entry.as_value() {
            *value.decor_mut() = old.decor().clone();
        }
        *entry = Item::Value(value);
    }
    let closing = entry.as_inline_table_mut().and_then(take_closing_space);
    let table = entry.as_table_like_mut().ok_or_else(|| {
        BevyFeaturesError::Unsupported("bevy's entry is neither a version nor a table".to_string())
    })?;
    match (wanted.default_features, default_key(table)) {
        (true, Some(key)) if table.get(key).and_then(Item::as_bool) == Some(true) => {}
        (true, Some(key)) => {
            table.remove(key);
        }
        (false, Some(key)) if table.get(key).and_then(Item::as_bool) == Some(false) => {}
        (false, Some(key)) => {
            table.insert(key, toml_edit::value(false));
        }
        (false, None) => {
            table.insert("default-features", toml_edit::value(false));
        }
        (true, None) => {}
    }
    set_features(table, &wanted.features);
    if let (Some(closing), Some(inline)) = (closing, entry.as_inline_table_mut())
        && let Some((_, last)) = inline.iter_mut().last()
    {
        last.decor_mut().set_suffix(closing);
    }
    Ok(())
}

/// Take the space before an inline table's closing brace, which belongs to
/// its last value, so keys added after that value do not sit behind it.
fn take_closing_space(table: &mut toml_edit::InlineTable) -> Option<String> {
    let (_, last) = table.iter_mut().last()?;
    let suffix = last
        .decor()
        .suffix()
        .and_then(|raw| raw.as_str())
        .map(str::to_string)?;
    last.decor_mut().set_suffix("");
    Some(suffix)
}

/// Make `table`'s `features` list hold `features`: entries that stay keep
/// their place and formatting, new ones go at the end on a line of their
/// own when the list has one entry per line.
fn set_features(table: &mut dyn TableLike, features: &BTreeSet<String>) {
    if features.is_empty() {
        table.remove("features");
        return;
    }
    let Some(array) = table.get_mut("features").and_then(Item::as_array_mut) else {
        let array: toml_edit::Array = features.iter().map(String::as_str).collect();
        table.insert("features", toml_edit::value(array));
        return;
    };
    array.retain(|value| value.as_str().is_some_and(|name| features.contains(name)));
    let present: BTreeSet<String> = array
        .iter()
        .filter_map(|value| value.as_str().map(str::to_string))
        .collect();
    let prefix = array.iter().last().map(|value| {
        let prefix = value
            .decor()
            .prefix()
            .and_then(|raw| raw.as_str())
            .unwrap_or_default();
        match prefix.rfind('\n') {
            Some(line) => prefix[line..].to_string(),
            None => " ".to_string(),
        }
    });
    for name in features.difference(&present) {
        let mut value = Value::from(name.as_str());
        if let Some(prefix) = &prefix {
            value.decor_mut().set_prefix(prefix.as_str());
        }
        array.push_formatted(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(cargo: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), cargo).unwrap();
        dir
    }

    fn manifest(dir: &tempfile::TempDir) -> PathBuf {
        dir.path().join("Cargo.toml")
    }

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(ToString::to_string).collect()
    }

    fn only(names: &[&str]) -> BevyFeatures {
        BevyFeatures {
            default_features: false,
            features: set(names),
        }
    }

    const PACKAGE: &str = "[package]\nname = \"game\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n";

    #[test]
    fn a_version_string_asks_for_bevys_defaults() {
        let dir = project(&format!("{PACKAGE}[dependencies]\nbevy = \"0.20\"\n"));
        assert_eq!(
            read_manifest(&manifest(&dir)).unwrap(),
            BevyFeatures::default()
        );
    }

    #[test]
    fn a_version_string_becomes_a_table_only_when_something_changes() {
        let text = format!("{PACKAGE}[dependencies]\nbevy = \"0.20\" # pinned\n");
        let dir = project(&text);
        write_manifest(&manifest(&dir), &BevyFeatures::default()).unwrap();
        assert_eq!(std::fs::read_to_string(manifest(&dir)).unwrap(), text);

        write_manifest(&manifest(&dir), &only(&["2d"])).unwrap();
        let written = std::fs::read_to_string(manifest(&dir)).unwrap();
        assert!(
            written.contains(
                "bevy = { version = \"0.20\", default-features = false, features = [\"2d\"] } # pinned"
            ),
            "{written}"
        );
        assert_eq!(read_manifest(&manifest(&dir)).unwrap(), only(&["2d"]));
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "no file is left beside the manifest"
        );
    }

    #[test]
    fn default_features_off_reads_and_turns_back_on() {
        let dir = project(&format!(
            "{PACKAGE}[dependencies]\nbevy = {{ git = \"https://github.com/bevyengine/bevy\", default-features = false, features = [\"2d\", \"ui\"] }}\n"
        ));
        assert_eq!(read_manifest(&manifest(&dir)).unwrap(), only(&["2d", "ui"]));

        let defaults = BevyFeatures {
            default_features: true,
            features: set(&["file_watcher"]),
        };
        write_manifest(&manifest(&dir), &defaults).unwrap();
        let written = std::fs::read_to_string(manifest(&dir)).unwrap();
        assert!(
            written.contains(
                "bevy = { git = \"https://github.com/bevyengine/bevy\", features = [\"file_watcher\"] }"
            ),
            "{written}"
        );
    }

    #[test]
    fn a_dependency_table_keeps_its_comments_and_layout() {
        let text = format!(
            "{PACKAGE}# the engine\n[dependencies.bevy]\nversion = \"0.20\" # minor\nfeatures = [\n    \"2d\", # sprites\n    \"ui\",\n]\n\n[dependencies.serde]\nversion = \"1\"\n"
        );
        let dir = project(&text);
        write_manifest(
            &manifest(&dir),
            &BevyFeatures {
                default_features: true,
                features: set(&["2d", "ui", "file_watcher"]),
            },
        )
        .unwrap();
        let written = std::fs::read_to_string(manifest(&dir)).unwrap();
        assert_eq!(
            written,
            format!(
                "{PACKAGE}# the engine\n[dependencies.bevy]\nversion = \"0.20\" # minor\nfeatures = [\n    \"2d\", # sprites\n    \"ui\",\n    \"file_watcher\",\n]\n\n[dependencies.serde]\nversion = \"1\"\n"
            )
        );
    }

    #[test]
    fn a_workspace_dependency_is_changed_in_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"game\"]\n\n[workspace.dependencies]\nbevy = { version = \"0.20\", features = [\"file_watcher\"] }\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("game")).unwrap();
        let member = dir.path().join("game/Cargo.toml");
        std::fs::write(
            &member,
            format!("{PACKAGE}[dependencies]\nbevy = {{ workspace = true, features = [\"dynamic_linking\"] }}\n"),
        )
        .unwrap();
        assert_eq!(
            read_manifest(&member).unwrap(),
            BevyFeatures {
                default_features: true,
                features: set(&["file_watcher", "dynamic_linking"]),
            }
        );

        write_manifest(&member, &only(&["2d", "dynamic_linking"])).unwrap();
        let workspace = std::fs::read_to_string(dir.path().join("Cargo.toml")).unwrap();
        assert!(
            workspace.contains(
                "bevy = { version = \"0.20\", features = [\"2d\"], default-features = false }"
            ),
            "{workspace}"
        );
        let written = std::fs::read_to_string(&member).unwrap();
        assert!(
            written.contains("bevy = { workspace = true, features = [\"dynamic_linking\"] }"),
            "{written}"
        );
        assert_eq!(
            read_manifest(&member).unwrap(),
            only(&["2d", "dynamic_linking"])
        );
    }

    #[test]
    fn a_renamed_workspace_bevy_is_found_and_changed_under_its_key() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"game\"]\n\n[workspace.dependencies]\nengine = { package = \"bevy\", version = \"0.20\" }\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("game")).unwrap();
        let member = dir.path().join("game/Cargo.toml");
        std::fs::write(
            &member,
            format!("{PACKAGE}[dependencies]\nengine = {{ workspace = true }}\n"),
        )
        .unwrap();
        write_manifest(&member, &only(&["2d"])).unwrap();
        assert_eq!(read_manifest(&member).unwrap(), only(&["2d"]));
    }

    #[test]
    fn a_manifest_changed_since_it_was_read_is_not_written() {
        let dir = project(&format!("{PACKAGE}[dependencies]\nbevy = \"0.20\"\n"));
        let read = BevyManifest::load(&manifest(&dir)).unwrap();
        let edited = format!("{PACKAGE}[dependencies]\nbevy = \"0.20\"\nserde = \"1\"\n");
        std::fs::write(manifest(&dir), &edited).unwrap();
        assert_eq!(
            read.write(&only(&["2d"])),
            Err(BevyFeaturesError::Changed(manifest(&dir)))
        );
        assert_eq!(std::fs::read_to_string(manifest(&dir)).unwrap(), edited);
    }

    #[test]
    fn bevy_declared_for_a_target_is_reported_and_left_alone() {
        let text = format!(
            "{PACKAGE}[dependencies]\nbevy = \"0.20\"\n\n[target.'cfg(unix)'.dependencies]\nbevy = {{ version = \"0.20\", features = [\"wayland\"] }}\n"
        );
        let dir = project(&text);
        assert!(matches!(
            read_manifest(&manifest(&dir)),
            Err(BevyFeaturesError::Unsupported(_))
        ));
        assert!(matches!(
            write_manifest(&manifest(&dir), &only(&["2d"])),
            Err(BevyFeaturesError::Unsupported(_))
        ));
        assert_eq!(std::fs::read_to_string(manifest(&dir)).unwrap(), text);
    }

    #[test]
    fn bevy_in_dev_or_build_dependencies_is_noted_and_left_alone() {
        let text = format!(
            "{PACKAGE}[dependencies]\nbevy = \"0.20\"\n\n[dev-dependencies]\nbevy = {{ version = \"0.20\", features = [\"file_watcher\"] }}\n"
        );
        let dir = project(&text);
        let read = BevyManifest::load(&manifest(&dir)).unwrap();
        assert_eq!(
            read.notes(),
            ["bevy in [dev-dependencies] is left as it is."]
        );
        read.write(&only(&["2d"])).unwrap();
        let written = std::fs::read_to_string(manifest(&dir)).unwrap();
        assert!(
            written.ends_with(
                "[dev-dependencies]\nbevy = { version = \"0.20\", features = [\"file_watcher\"] }\n"
            ),
            "{written}"
        );
    }

    #[test]
    fn features_given_as_anything_but_a_list_are_reported_and_left_alone() {
        let text = format!(
            "{PACKAGE}[dependencies]\nbevy = {{ version = \"0.20\", features = \"2d\" }}\n"
        );
        let dir = project(&text);
        let error = write_manifest(&manifest(&dir), &only(&["2d"])).unwrap_err();
        assert!(matches!(error, BevyFeaturesError::Unsupported(_)));
        assert!(error.to_string().contains("by hand"), "{error}");
        assert_eq!(std::fs::read_to_string(manifest(&dir)).unwrap(), text);
    }

    #[test]
    fn a_manifest_without_bevy_says_so() {
        let dir = project(&format!("{PACKAGE}[dependencies]\nserde = \"1\"\n"));
        assert!(matches!(
            read_manifest(&manifest(&dir)),
            Err(BevyFeaturesError::NoBevy(_))
        ));
    }

    #[test]
    fn a_renamed_bevy_is_found_by_its_package() {
        let dir = project(&format!(
            "{PACKAGE}[dependencies]\nengine = {{ package = \"bevy\", version = \"0.20\", default-features = false }}\n"
        ));
        assert_eq!(read_manifest(&manifest(&dir)).unwrap(), only(&[]));
    }

    #[test]
    fn text_is_changed_in_memory_for_a_manifest_not_yet_on_disk() {
        let text = format!(
            "{PACKAGE}[dependencies]\nbevy = {{ git = \"https://github.com/bevyengine/bevy\", branch = \"main\" }}\n"
        );
        let changed = set_in_text(&text, &only(&["3d"])).unwrap();
        assert!(
            changed.contains("branch = \"main\", default-features = false, features = [\"3d\"] }"),
            "{changed}"
        );
    }

    #[test]
    fn saving_unchanged_features_keeps_an_explicit_default_features_true() {
        let text = format!(
            "{PACKAGE}[dependencies]\nbevy = {{ version = \"0.20\", default-features = true, features = [\"file_watcher\"] }}\n"
        );
        let dir = project(&text);
        let read = BevyManifest::load(&manifest(&dir)).unwrap();
        read.write(&read.features().unwrap()).unwrap();
        assert_eq!(std::fs::read_to_string(manifest(&dir)).unwrap(), text);
    }

    #[test]
    fn saving_unchanged_features_keeps_one_listed_by_both_member_and_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = "[workspace]\nmembers = [\"game\"]\n\n[workspace.dependencies]\nbevy = { version = \"0.20\", features = [\"2d\", \"dynamic_linking\"] }\n";
        std::fs::write(dir.path().join("Cargo.toml"), workspace).unwrap();
        std::fs::create_dir_all(dir.path().join("game")).unwrap();
        let member_path = dir.path().join("game/Cargo.toml");
        let member = format!(
            "{PACKAGE}[dependencies]\nbevy = {{ workspace = true, features = [\"dynamic_linking\"] }}\n"
        );
        std::fs::write(&member_path, &member).unwrap();

        let read = BevyManifest::load(&member_path).unwrap();
        read.write(&read.features().unwrap()).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("Cargo.toml")).unwrap(),
            workspace
        );
        assert_eq!(std::fs::read_to_string(&member_path).unwrap(), member);
    }

    #[cfg(unix)]
    #[test]
    fn a_manifest_that_is_a_symbolic_link_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("real.toml");
        let text = format!("{PACKAGE}[dependencies]\nbevy = \"0.20\"\n");
        std::fs::write(&target, &text).unwrap();
        std::os::unix::fs::symlink(&target, manifest_in(dir.path())).unwrap();
        let error = write_manifest(&manifest_in(dir.path()), &only(&["2d"])).unwrap_err();
        assert!(error.to_string().contains("symbolic link"), "{error}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), text);
        assert!(
            std::fs::symlink_metadata(manifest_in(dir.path()))
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_written_manifest_keeps_its_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = project(&format!("{PACKAGE}[dependencies]\nbevy = \"0.20\"\n"));
        std::fs::set_permissions(manifest(&dir), std::fs::Permissions::from_mode(0o640)).unwrap();
        write_manifest(&manifest(&dir), &only(&["2d"])).unwrap();
        let mode = std::fs::metadata(manifest(&dir))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o640);
    }

    fn manifest_in(dir: &Path) -> PathBuf {
        dir.join("Cargo.toml")
    }
}

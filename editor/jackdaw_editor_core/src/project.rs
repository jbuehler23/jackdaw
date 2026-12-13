use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use bevy::prelude::*;
use jackdaw_env::paths::{last_new_project_location_path, recent_file_path};
use jackdaw_project_build::project_manifest::{DEFAULT_ASSETS_DIR, ProjectManifest};
use path_slash::PathExt as _;
use serde::{Deserialize, Serialize};

/// Resource holding the active project root directory and its config.
#[derive(Resource)]
pub struct ProjectRoot {
    pub root: PathBuf,
    pub config: ProjectConfig,
}

/// The open project's asset folder, mirrored out of [`ProjectRoot`] so
/// the plain path helpers -- called from observers, asset loaders and scene
/// readers that hold no `World` -- need not go to disk for it.
static OPEN_PROJECT_ASSETS: std::sync::RwLock<Option<PathBuf>> = std::sync::RwLock::new(None);

/// The open project's assets directory, or `None` when no project is
/// open or its asset folder does not exist.
pub fn open_project_assets_dir() -> Option<PathBuf> {
    OPEN_PROJECT_ASSETS.read().ok()?.clone()
}

/// Point the mirror at `dir`, or clear it. Only `mirror_open_project` should
/// call this; it is public for tests.
pub fn set_open_project_assets_dir(dir: Option<PathBuf>) {
    if let Ok(mut slot) = OPEN_PROJECT_ASSETS.write() {
        *slot = dir;
    }
}

/// Keep [`open_project_assets_dir`] in step with the resource.
pub(crate) fn mirror_open_project(
    project: Option<Res<ProjectRoot>>,
    mut mirrored: Local<Option<PathBuf>>,
) {
    let current = project
        .map(|project| project.assets_dir())
        .filter(|assets| assets.is_dir());
    if *mirrored == current {
        return;
    }
    set_open_project_assets_dir(current.clone());
    *mirrored = current;
}

/// The asset folder of the project at `root`: `assets_dir` from its
/// `jackdaw.toml`, or `assets`.
pub fn project_assets_dir(root: &Path) -> PathBuf {
    root.join(configured_assets_dir(root))
}

fn configured_assets_dir(root: &Path) -> PathBuf {
    ProjectManifest::read(root).assets_dir().to_path_buf()
}

/// Native editor project configuration persisted to `.jackdaw/project.json`.
/// Carries the same fields the legacy JSN project config held, without the
/// vestigial format-header wrapper.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct ProjectConfig {
    /// Human-readable project name.
    pub name: String,
    /// Optional description.
    #[serde(default)]
    pub description: String,
    /// Default scene to open, relative to the project root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_scene: Option<String>,
    /// Persisted editor layout state. Opaque here; consumers parse it as
    /// the `jackdaw_panels` workspace state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<serde_json::Value>,
    /// Scene paths (relative to the project root) open in the tab strip when
    /// the project was last closed. Restored in order on the next launch.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub last_open_tabs: Vec<String>,
    /// Index into `last_open_tabs` of the tab that was active. Clamped on load.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub last_active_tab: usize,
    /// The folder each native dialog purpose was last used in, keyed by
    /// purpose, so a dialog reopens where the user left it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dialog_directories: BTreeMap<String, PathBuf>,
    /// The asset folder relative to the project root, read from
    /// `jackdaw.toml` when the project opens rather than stored here.
    #[serde(skip)]
    pub assets_dir: Option<PathBuf>,
    /// Fields this editor does not read, such as layout backups, written
    /// back as they were read.
    #[serde(flatten)]
    pub other: serde_json::Map<String, serde_json::Value>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// The field the first layout that could not be read is kept in.
pub const LAYOUT_BACKUP: &str = "layout_backup";

/// The most layout backups kept: [`LAYOUT_BACKUP`], then numbered ones from
/// `layout_backup_2`.
pub const LAYOUT_BACKUPS: usize = 5;

impl ProjectConfig {
    /// Keep `layout` among the layout backups and return the field it is in.
    /// A layout already kept stays where it is. [`LAYOUT_BACKUP`] is never
    /// replaced. When every numbered backup is taken, the oldest goes, the
    /// others move down a number, and `layout` takes the last.
    pub fn back_up_layout(&mut self, layout: serde_json::Value) -> String {
        let fields: Vec<String> = std::iter::once(LAYOUT_BACKUP.to_string())
            .chain((2..=LAYOUT_BACKUPS).map(|number| format!("{LAYOUT_BACKUP}_{number}")))
            .collect();
        if let Some(kept) = fields
            .iter()
            .find(|field| self.other.get(*field) == Some(&layout))
        {
            return kept.clone();
        }
        if let Some(free) = fields.iter().find(|field| !self.other.contains_key(*field)) {
            self.other.insert(free.clone(), layout);
            return free.clone();
        }
        for pair in fields[1..].windows(2) {
            if let Some(newer) = self.other.remove(&pair[1]) {
                self.other.insert(pair[0].clone(), newer);
            }
        }
        let last = fields[fields.len() - 1].clone();
        self.other.insert(last.clone(), layout);
        last
    }
}

/// Legacy on-disk shape: `.jackdaw/project.json` and `project.jsn` files
/// written before the native config, which wrapped the fields as
/// `{"jsn":{..},"project":{..}}`.
#[derive(Deserialize)]
struct LegacyNestedProject {
    project: ProjectConfig,
}

/// Parse a project config from either the new flat shape or the legacy
/// nested `{"jsn":..,"project":..}` wrapper. Flat is tried first; the nested
/// form has no top-level `name`, so it only reaches the compat fallback.
fn parse_project_config(data: &str) -> Option<ProjectConfig> {
    if let Ok(config) = serde_json::from_str::<ProjectConfig>(data) {
        return Some(config);
    }
    serde_json::from_str::<LegacyNestedProject>(data)
        .ok()
        .map(|nested| nested.project)
}

impl ProjectRoot {
    pub fn new(root: impl Into<PathBuf>, mut config: ProjectConfig) -> Self {
        let root = root.into();
        config.assets_dir = Some(configured_assets_dir(&root));
        Self {
            root: dunce::simplified(&root).to_path_buf(),
            config,
        }
    }

    /// The `.jackdaw/` directory: gitignored, regenerated build artifacts
    /// (schema, plan, shim, target) plus local editor state
    /// (`project.json`), caches (`registry.json`) and `play/`, the sidecars a
    /// running game reads ahead of a save. Committed project data (the manifest,
    /// scenes, the asset catalog) lives outside it.
    pub fn jackdaw_dir(&self) -> PathBuf {
        self.root.join(".jackdaw")
    }
    /// The project's asset folder, the one the editor's asset server reads.
    pub fn assets_dir(&self) -> PathBuf {
        self.root.join(self.assets_folder())
    }
    /// [`ProjectRoot::assets_dir`] relative to the project root.
    pub fn assets_folder(&self) -> &Path {
        self.config
            .assets_dir
            .as_deref()
            .unwrap_or(Path::new(DEFAULT_ASSETS_DIR))
    }
    pub fn to_relative(&self, path: impl AsRef<Path>) -> PathBuf {
        let path = dunce::simplified(path.as_ref());
        let root = dunce::simplified(&self.root);
        if let Ok(relative) = path.strip_prefix(root) {
            return relative.to_path_buf();
        }
        resolve_existing(path)
            .strip_prefix(resolve_existing(root))
            .map(Path::to_path_buf)
            .unwrap_or_else(|_| path.to_path_buf())
    }

    /// `path` as an asset path under the project's assets folder, in either
    /// spelling of a symlinked root or assets folder. `None` for a path
    /// outside it.
    pub fn to_asset_path(&self, path: impl AsRef<Path>) -> Option<String> {
        let path = self.root.join(path);
        let assets = self.assets_dir();
        let relative = self
            .to_relative(&path)
            .strip_prefix(self.to_relative(&assets))
            .map(Path::to_path_buf)
            .or_else(|_| {
                resolve_existing(&path)
                    .strip_prefix(resolve_existing(&assets))
                    .map(Path::to_path_buf)
            })
            .ok()?;
        (!relative.as_os_str().is_empty()).then(|| relative.to_slash_lossy().into_owned())
    }
}

/// `path` with its deepest existing ancestor canonicalized and the rest
/// appended, so a file that does not exist yet still compares equal to its
/// canonical spelling once it does (a temp dir under `/var` on macOS resolves
/// to `/private/var`).
pub fn resolve_existing(path: &Path) -> PathBuf {
    for ancestor in path.ancestors() {
        if let Ok(canonical) = dunce::canonicalize(ancestor) {
            return match path.strip_prefix(ancestor) {
                Ok(rest) if rest.as_os_str().is_empty() => canonical,
                Ok(rest) => canonical.join(rest),
                Err(_) => path.to_path_buf(),
            };
        }
    }
    path.to_path_buf()
}

/// Resolve `candidate` under `root`, refusing anything that would land outside
/// it. A path the project owns is relative, carries no `..`, and lands under
/// `root` once resolved.
///
/// The file need not exist yet, so the deepest existing path on the way to it
/// is canonicalized -- including the target itself when it exists -- to catch a
/// symlink that would otherwise smuggle the write out.
pub fn path_within(root: &Path, candidate: &Path) -> Result<PathBuf, String> {
    if candidate.is_absolute() {
        return Err(format!(
            "`{}` is absolute; name a path relative to {}",
            candidate.display(),
            root.display()
        ));
    }
    if candidate
        .components()
        .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err(format!(
            "`{}` climbs out of {}",
            candidate.display(),
            root.display()
        ));
    }
    let root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let resolved = root.join(candidate);
    let anchor = resolved
        .ancestors()
        .find(|ancestor| ancestor.exists())
        .unwrap_or(&root);
    let anchor = dunce::canonicalize(anchor).unwrap_or_else(|_| anchor.to_path_buf());
    if !anchor.starts_with(&root) {
        return Err(format!(
            "`{}` resolves outside {}",
            candidate.display(),
            root.display()
        ));
    }
    Ok(resolved)
}

#[derive(Serialize, Deserialize, Default)]
pub struct RecentProjects {
    pub projects: Vec<RecentEntry>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct RecentEntry {
    pub path: PathBuf,
    pub name: String,
    pub last_opened: String,
}

pub fn read_recent_projects() -> RecentProjects {
    let mut projects = read_recent_projects_including_missing();
    projects
        .projects
        .retain(|entry| fs::exists(entry.path.clone()).unwrap_or_default());
    projects
}

/// The recent-project list as written, with projects whose folder is gone,
/// so the launcher can say so and offer to forget them.
pub fn read_recent_projects_including_missing() -> RecentProjects {
    let Some(path) = recent_file_path() else {
        return RecentProjects::default();
    };
    let Ok(data) = std::fs::read_to_string(&path) else {
        return RecentProjects::default();
    };
    serde_json::from_str(&data).unwrap_or_default()
}

pub fn save_recent_projects(projects: &RecentProjects) {
    let Some(path) = recent_file_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(data) = serde_json::to_string_pretty(projects) {
        let _ = std::fs::write(&path, data);
    }
}

/// Remembered parent directory used the last time the user created
/// a project from the launcher. `None` if never set or unreadable.
pub fn read_last_new_project_location() -> Option<PathBuf> {
    let path = last_new_project_location_path()?;
    let data = std::fs::read_to_string(&path).ok()?;
    let trimmed = data.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(PathBuf::from(trimmed))
}

pub fn save_last_new_project_location(location: &Path) {
    let Some(path) = last_new_project_location_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, location.to_string_lossy().as_bytes());
}

pub use jackdaw_env::ENV_OPEN_PROJECT;

/// The project a `jd open` invocation asked this process to open.
pub fn requested_project() -> Option<PathBuf> {
    std::env::var_os(ENV_OPEN_PROJECT)
        .map(PathBuf::from)
        .map(|path| dunce::simplified(&path).to_path_buf())
        .filter(|path| path.is_dir())
}

pub fn read_last_project() -> Option<PathBuf> {
    let recent = read_recent_projects();
    recent
        .projects
        .first()
        .map(|entry| dunce::simplified(entry.path.as_path()).to_path_buf())
}

pub fn save_project_config(root: &Path, config: &ProjectConfig) -> std::io::Result<()> {
    let dir = root.join(".jackdaw");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("project.json");
    let data = serde_json::to_string_pretty(config)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(&path, data)
}

pub fn load_project_config(root: &Path) -> Option<ProjectConfig> {
    // Current location: local editor state under the gitignored `.jackdaw/`.
    let new_path = root.join(".jackdaw").join("project.json");
    if new_path.is_file() {
        return std::fs::read_to_string(&new_path)
            .ok()
            .and_then(|data| parse_project_config(&data));
    }
    // Legacy locations (newest first). Migrate on read so the next save
    // writes to `.jackdaw/project.json` and the old file falls out of use.
    for legacy in [
        root.join(".jsn").join("project.jsn"),
        root.join("project.jsn"),
    ] {
        if legacy.is_file()
            && let Ok(data) = std::fs::read_to_string(&legacy)
            && let Some(config) = parse_project_config(&data)
        {
            warn!(
                "Migrating project config {} -> .jackdaw/project.json",
                legacy.display()
            );
            let _ = save_project_config(root, &config);
            return Some(config);
        }
    }
    None
}

pub fn create_default_project(root: &Path) -> ProjectConfig {
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Untitled Project".to_string());

    let config = ProjectConfig {
        name,
        ..Default::default()
    };

    // Write local editor state under the gitignored `.jackdaw/`.
    let dir = root.join(".jackdaw");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("project.json");
    if let Ok(data) = serde_json::to_string_pretty(&config) {
        let _ = std::fs::write(&path, data);
    }

    config
}

/// Remove a project from the recent projects list.
pub fn remove_recent(path: &Path) {
    let path = dunce::simplified(path);
    let mut recent = read_recent_projects_including_missing();
    recent
        .projects
        .retain(|entry| dunce::simplified(entry.path.as_path()) != path);
    save_recent_projects(&recent);
}

/// Record a project in the recent projects list.
pub fn touch_recent(root: &Path, name: &str) {
    let root = dunce::simplified(root).to_path_buf();
    let mut recent = read_recent_projects_including_missing();

    // Remove existing entry for this path
    recent
        .projects
        .retain(|entry| dunce::simplified(entry.path.as_path()) != root);

    // Insert at the front
    recent.projects.insert(
        0,
        RecentEntry {
            path: root,
            name: name.to_string(),
            last_opened: crate::timestamps::utc_rfc3339_now(),
        },
    );

    // Keep at most 10
    recent.projects.truncate(10);

    save_recent_projects(&recent);
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A project opened through a symlinked folder, the way a macOS temp dir
    /// under `/var` resolves to `/private/var`.
    fn linked_project() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        std::fs::create_dir_all(real.join("assets")).unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let real = dunce::canonicalize(&real).unwrap();
        (tmp, real, link)
    }

    #[test]
    fn a_missing_file_resolves_through_its_existing_folder() {
        let (_tmp, real, link) = linked_project();
        assert_eq!(
            resolve_existing(&link.join("assets/new.bsn")),
            real.join("assets/new.bsn")
        );
        assert_eq!(resolve_existing(&link), real);
    }

    #[test]
    fn a_canonical_path_is_relative_to_a_symlinked_root() {
        let (_tmp, real, link) = linked_project();
        let project = ProjectRoot::new(link.clone(), ProjectConfig::default());
        assert_eq!(
            project.to_relative(real.join("assets/level.bsn")),
            Path::new("assets/level.bsn")
        );
        assert_eq!(
            project.to_relative(link.join("assets/level.bsn")),
            Path::new("assets/level.bsn")
        );
    }

    #[test]
    fn an_asset_path_reads_through_a_symlinked_root() {
        let (_tmp, real, link) = linked_project();
        let project = ProjectRoot::new(link.clone(), ProjectConfig::default());
        for held in [
            real.join("assets/levels/a.bsn"),
            link.join("assets/levels/a.bsn"),
        ] {
            assert_eq!(project.to_asset_path(held).as_deref(), Some("levels/a.bsn"));
        }
        assert_eq!(project.to_asset_path(real.join("other/a.bsn")), None);
        assert_eq!(project.to_asset_path(real.join("assets")), None);
    }

    #[test]
    fn the_asset_folder_follows_the_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        assert_eq!(
            ProjectRoot::new(root, ProjectConfig::default()).assets_dir(),
            root.join("assets")
        );

        std::fs::write(root.join("jackdaw.toml"), "assets_dir = \"content\"\n").unwrap();
        let project = ProjectRoot::new(root, ProjectConfig::default());
        assert_eq!(project.assets_dir(), root.join("content"));
        assert_eq!(project_assets_dir(root), root.join("content"));
    }
}

#[cfg(test)]
mod layout_backup_tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn fields_the_editor_does_not_read_survive_a_load_and_save() {
        let text = r#"{"name":"Demo","layout_backup":{"workspaces":3},"future":[1,2]}"#;
        let config = parse_project_config(text).expect("a readable config");
        assert_eq!(config.other["layout_backup"], json!({ "workspaces": 3 }));
        let written = serde_json::to_value(&config).expect("serializes");
        assert_eq!(written["layout_backup"], json!({ "workspaces": 3 }));
        assert_eq!(written["future"], json!([1, 2]));
        assert_eq!(written["name"], json!("Demo"));
    }

    #[test]
    fn layout_backups_keep_the_first_and_the_latest_numbered_ones() {
        let mut config = ProjectConfig::default();
        assert_eq!(config.back_up_layout(json!(0)), "layout_backup");
        assert_eq!(config.back_up_layout(json!(0)), "layout_backup");
        for number in 1..LAYOUT_BACKUPS {
            let field = config.back_up_layout(json!(number));
            assert_eq!(field, format!("layout_backup_{}", number + 1));
        }
        assert_eq!(config.back_up_layout(json!(99)), "layout_backup_5");
        assert_eq!(config.other["layout_backup"], json!(0));
        assert_eq!(config.other["layout_backup_2"], json!(2));
        assert_eq!(config.other["layout_backup_4"], json!(4));
        assert_eq!(config.other["layout_backup_5"], json!(99));
        assert_eq!(config.other.len(), LAYOUT_BACKUPS);
    }
}

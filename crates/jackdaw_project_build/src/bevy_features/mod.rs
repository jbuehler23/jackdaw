//! The Bevy features a project turns on: what its Cargo.toml asks for, what
//! its Bevy offers, what the rest of its dependency graph turns on anyway, and
//! a short list of groups in plain words.

mod manifest;
mod new_game;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use jackdaw_env::user_toolchain_command;
use serde::Deserialize;

pub use manifest::{
    BevyFeaturesError, BevyManifest, game_manifest, read_manifest, read_project, set_in_text,
    write_manifest,
};

/// Why a feature the dependency graph turns on cannot be turned off.
pub const LOCKED_REASON: &str = "Always on: Jackdaw or another crate the game uses needs it.";

/// Why a feature another enabled feature includes cannot be turned off.
pub const INCLUDED_REASON: &str = "On because another feature that is on includes it.";

/// What changing the features costs, shown beside every list of them.
pub const REBUILD_NOTE: &str =
    "Changing features recompiles part of Bevy, which can take several minutes.";

/// The features that give a game its window, input, threading and state.
/// Bevy only turns them on through its 2D, 3D and UI collections.
const PLATFORM_FEATURES: [&str; 2] = ["default_app", "default_platform"];

/// Without it a 3D camera renders pink.
const TONEMAPPING_LUTS: &str = "tonemapping_luts";

const FLOOR_FEATURES: [&str; 3] = ["default_app", "default_platform", TONEMAPPING_LUTS];

const LISTED_REMOVALS: usize = 4;

/// A row of the short feature list: a plain name for one Bevy feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeatureGroup {
    pub label: &'static str,
    pub detail: &'static str,
    pub feature: &'static str,
}

/// The short list shown before the full one.
pub const GROUPS: [FeatureGroup; 9] = [
    FeatureGroup {
        label: "3D rendering",
        detail: "Meshes, lights, materials and 3D cameras.",
        feature: "3d",
    },
    FeatureGroup {
        label: "2D rendering",
        detail: "Sprites and 2D cameras.",
        feature: "2d",
    },
    FeatureGroup {
        label: "UI",
        detail: "UI nodes, text and widgets.",
        feature: "ui",
    },
    FeatureGroup {
        label: "Audio",
        detail: "Sound playback of Ogg Vorbis files.",
        feature: "audio",
    },
    FeatureGroup {
        label: "All audio formats",
        detail: "MP3, FLAC, WAV and AAC files as well.",
        feature: "audio-all-formats",
    },
    FeatureGroup {
        label: "glTF loading",
        detail: "Load .gltf and .glb models and scenes.",
        feature: "bevy_gltf",
    },
    FeatureGroup {
        label: "Asset hot reload",
        detail: "Reload assets when their files change on disk.",
        feature: "file_watcher",
    },
    FeatureGroup {
        label: "Developer tools",
        detail: "The FPS overlay and other debug views.",
        feature: "bevy_dev_tools",
    },
    FeatureGroup {
        label: "Dynamic linking for faster rebuilds",
        detail: "Links Bevy as a shared library so rebuilds after an edit are quick. Leave it off in builds to ship.",
        feature: "dynamic_linking",
    },
];

/// The groups whose feature the project's Bevy has.
pub fn groups(catalog: &BevyCatalog) -> Vec<FeatureGroup> {
    GROUPS
        .into_iter()
        .filter(|group| catalog.contains(group.feature))
        .collect()
}

/// The plain name of `feature`'s group, when it has one.
pub fn label(feature: &str) -> Option<&'static str> {
    GROUPS
        .iter()
        .find(|group| group.feature == feature)
        .map(|group| group.label)
}

/// What a project's Cargo.toml asks of Bevy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BevyFeatures {
    pub default_features: bool,
    pub features: BTreeSet<String>,
}

impl Default for BevyFeatures {
    fn default() -> Self {
        Self {
            default_features: true,
            features: BTreeSet::new(),
        }
    }
}

/// How one feature shows in a list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeatureState {
    /// On by name. `removes` is what turning it off drops from the build,
    /// `keeps` what is then written by name so the game still works, and
    /// `whole` whether turning it off drops all of it.
    On {
        removes: Vec<String>,
        keeps: Vec<String>,
        whole: bool,
    },
    Off,
    /// Every part of it is turned on by the rest of the dependency graph.
    Locked,
    /// Turned on by the game's own feature `name`, which the dialog leaves
    /// to the game's Cargo.toml. `kept_by` says what else turns it on, which
    /// a build without the game's default features keeps.
    Project {
        name: String,
        kept_by: Option<KeptBy>,
    },
    /// Off by name, with every part of it turned on by another feature.
    Included,
}

/// What else turns on a feature the game's own feature does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptBy {
    /// The features the game's bevy dependency lists.
    BevyDependency,
    /// Crates the game depends on.
    OtherCrates,
}

impl FeatureState {
    pub fn is_on(&self) -> bool {
        !matches!(self, Self::Off)
    }

    /// Whether the user can change it.
    pub fn is_locked(&self) -> bool {
        matches!(self, Self::Locked | Self::Project { .. } | Self::Included)
    }

    /// The line shown under the feature, when it needs one.
    pub fn note(&self) -> Option<String> {
        match self {
            Self::Locked => Some(LOCKED_REASON.to_string()),
            Self::Project { name, kept_by } => Some(match kept_by {
                None => format!(
                    "Turned on by this project's own feature {name}. Not part of a build made \
                     with --no-default-features."
                ),
                Some(KeptBy::BevyDependency) => format!(
                    "Turned on by this project's own feature {name} and by its bevy dependency, \
                     so a build made with --no-default-features keeps it."
                ),
                Some(KeptBy::OtherCrates) => format!(
                    "Turned on by this project's own feature {name} and by crates the game \
                     uses, so a build made with --no-default-features keeps it."
                ),
            }),
            Self::Included => Some(INCLUDED_REASON.to_string()),
            Self::Off => None,
            Self::On {
                removes,
                keeps,
                whole,
            } => {
                let mut note = if removes.is_empty() {
                    "Off changes nothing now: Jackdaw and the other features that are on keep all of it."
                        .to_string()
                } else if *whole {
                    String::new()
                } else {
                    format!(
                        "Off removes: {}. Jackdaw and the other features keep the rest on.",
                        shortened(removes)
                    )
                };
                if keeps
                    .iter()
                    .any(|name| PLATFORM_FEATURES.contains(&name.as_str()))
                {
                    push_sentence(
                        &mut note,
                        "The window, input and threading features stay on.",
                    );
                }
                if keeps.iter().any(|name| name == TONEMAPPING_LUTS) {
                    push_sentence(
                        &mut note,
                        "tonemapping_luts stays on so 3D cameras still render.",
                    );
                }
                (!note.is_empty()).then_some(note)
            }
        }
    }
}

fn push_sentence(text: &mut String, sentence: &str) {
    if !text.is_empty() {
        text.push(' ');
    }
    text.push_str(sentence);
}

/// The first few of `names`, and how many more there are.
fn shortened(names: &[String]) -> String {
    let shown = names[..names.len().min(LISTED_REMOVALS)].join(", ");
    match names.len().checked_sub(LISTED_REMOVALS) {
        Some(more) if more > 0 => format!("{shown} and {more} more"),
        _ => shown,
    }
}

/// `items` joined as "a, b and c".
fn listed(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [only] => only.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

impl BevyFeatures {
    /// The features turned on by name: the listed ones, and Bevy's defaults
    /// while they are on.
    pub fn enabled(&self, catalog: &BevyCatalog) -> BTreeSet<String> {
        let mut enabled = self.features.clone();
        if self.default_features {
            enabled.extend(catalog.defaults());
        }
        enabled
    }

    /// Every feature that ends up on: the ones turned on by name, what they
    /// include, and what the rest of the graph turns on.
    fn built(&self, catalog: &BevyCatalog) -> BTreeSet<String> {
        let mut start = self.enabled(catalog);
        start.extend(catalog.forced.iter().cloned());
        catalog.closure(start)
    }

    /// How `feature` shows for this choice.
    pub fn state(&self, feature: &str, catalog: &BevyCatalog) -> FeatureState {
        if let Some(name) = catalog.by_project.get(feature) {
            let parts = catalog.leaves(feature);
            let kept_by = if parts.is_subset(&catalog.graph_forced) {
                Some(KeptBy::OtherCrates)
            } else {
                let mut start = self.enabled(catalog);
                start.extend(catalog.graph_forced.iter().cloned());
                parts
                    .is_subset(&catalog.closure(start))
                    .then_some(KeptBy::BevyDependency)
            };
            return FeatureState::Project {
                name: name.clone(),
                kept_by,
            };
        }
        let parts = catalog.leaves(feature);
        if parts.is_subset(&catalog.forced) {
            return FeatureState::Locked;
        }
        if !self.enabled(catalog).contains(feature) {
            return if parts.is_subset(&self.built(catalog)) {
                FeatureState::Included
            } else {
                FeatureState::Off
            };
        }
        let next = self.with(feature, false, catalog);
        let after = next.built(catalog);
        let removes: Vec<String> = self
            .built(catalog)
            .difference(&after)
            .filter(|name| catalog.is_leaf(name))
            .cloned()
            .collect();
        let whole = parts.iter().all(|part| removes.contains(part));
        let keeps = next
            .features
            .difference(&self.features)
            .filter(|name| FLOOR_FEATURES.contains(&name.as_str()))
            .cloned()
            .collect();
        FeatureState::On {
            removes,
            keeps,
            whole,
        }
    }

    /// This choice with `feature` turned on or off. A feature the graph
    /// turns on stays on, and turning a collection off keeps the window,
    /// threading and 3D camera features the game had.
    pub fn with(&self, feature: &str, on: bool, catalog: &BevyCatalog) -> Self {
        let mut next = self.clone();
        if on {
            if !next.enabled(catalog).contains(feature) {
                next.features.insert(feature.to_string());
            }
        } else {
            if catalog.by_project.contains_key(feature)
                || catalog.leaves(feature).is_subset(&catalog.forced)
            {
                return next;
            }
            next.features.remove(feature);
            let defaults = catalog.defaults();
            if next.default_features && defaults.contains(feature) {
                next.default_features = false;
                next.features
                    .extend(defaults.into_iter().filter(|name| name != feature));
            }
            if !FLOOR_FEATURES.contains(&feature) {
                next.keep_floor(&self.built(catalog), catalog);
            }
        }
        next.prune_floor(feature, catalog);
        let defaults = catalog.defaults();
        if !next.default_features && !defaults.is_empty() && defaults.is_subset(&next.features) {
            next.default_features = true;
            next.features.retain(|name| !defaults.contains(name));
        }
        next
    }

    /// Name the floor features that were on in `before` and would drop out.
    fn keep_floor(&mut self, before: &BTreeSet<String>, catalog: &BevyCatalog) {
        let after = self.built(catalog);
        let mut keep: Vec<&str> = PLATFORM_FEATURES
            .into_iter()
            .filter(|name| catalog.contains(name))
            .collect();
        if catalog.forced.contains("bevy_pbr") && catalog.contains(TONEMAPPING_LUTS) {
            keep.push(TONEMAPPING_LUTS);
        }
        for name in keep {
            if before.contains(name) && !after.contains(name) {
                self.features.insert(name.to_string());
            }
        }
    }

    /// Drop floor features listed by name that something else turns on,
    /// apart from `chosen`.
    fn prune_floor(&mut self, chosen: &str, catalog: &BevyCatalog) {
        for name in FLOOR_FEATURES {
            if name == chosen || !self.features.contains(name) {
                continue;
            }
            let mut rest = self.clone();
            rest.features.remove(name);
            if rest.built(catalog).contains(name) {
                *self = rest;
            }
        }
    }

    /// One line on what this asks for, in the groups' plain names.
    pub fn describe(&self, catalog: &BevyCatalog) -> String {
        let defaults = catalog.defaults();
        let enabled = self.enabled(catalog);
        let name =
            |feature: &String| label(feature).map_or_else(|| feature.clone(), str::to_string);
        let without: Vec<String> = defaults
            .iter()
            .filter(|feature| !enabled.contains(*feature))
            .map(name)
            .collect();
        let with: Vec<String> = enabled
            .iter()
            .filter(|feature| {
                !defaults.contains(*feature) && !FLOOR_FEATURES.contains(&feature.as_str())
            })
            .map(name)
            .collect();
        let mut line = "Bevy's default features".to_string();
        if !without.is_empty() {
            line.push_str(&format!(" without {}", listed(&without)));
        }
        if !with.is_empty() {
            if !without.is_empty() {
                line.push(',');
            }
            line.push_str(&format!(" with {}", listed(&with)));
        }
        line
    }
}

/// The features a project's Bevy offers, what each turns on, and which ones
/// the rest of the game's dependency graph turns on whatever the game asks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BevyCatalog {
    facade: BTreeMap<String, Vec<String>>,
    internal: BTreeMap<String, Vec<String>>,
    /// Each feature and the features it turns on, through `bevy`'s own table
    /// and through `bevy_internal`'s.
    table: BTreeMap<String, Vec<String>>,
    /// Features that build something themselves, rather than only naming
    /// other features.
    concrete: BTreeSet<String>,
    forced: BTreeSet<String>,
    /// The forced features without those the game's own features add.
    graph_forced: BTreeSet<String>,
    /// Features the game's own enabled features turn on, with the game
    /// feature that does.
    by_project: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<MetadataPackage>,
    #[serde(default)]
    resolve: Option<MetadataResolve>,
}

#[derive(Deserialize)]
struct MetadataPackage {
    id: String,
    name: String,
    #[serde(default)]
    manifest_path: PathBuf,
    #[serde(default)]
    features: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    dependencies: Vec<MetadataDependency>,
}

#[derive(Deserialize)]
struct MetadataDependency {
    name: String,
    #[serde(default)]
    rename: Option<String>,
    #[serde(default)]
    features: Vec<String>,
    #[serde(default = "yes")]
    uses_default_features: bool,
    #[serde(default)]
    optional: bool,
    #[serde(default)]
    kind: Option<String>,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
struct MetadataResolve {
    nodes: Vec<MetadataNode>,
}

#[derive(Deserialize)]
struct MetadataNode {
    id: String,
    #[serde(default)]
    deps: Vec<MetadataEdge>,
    #[serde(default)]
    features: Vec<String>,
}

#[derive(Deserialize)]
struct MetadataEdge {
    pkg: String,
    #[serde(default)]
    dep_kinds: Vec<MetadataEdgeKind>,
}

#[derive(Deserialize)]
struct MetadataEdgeKind {
    #[serde(default)]
    kind: Option<String>,
}

impl MetadataEdge {
    fn is_normal(&self) -> bool {
        self.dep_kinds.is_empty() || self.dep_kinds.iter().any(|kind| kind.kind.is_none())
    }
}

impl MetadataPackage {
    /// The keys this package names Bevy under in its normal dependencies.
    fn bevy_dependencies(&self) -> impl Iterator<Item = &MetadataDependency> {
        self.dependencies
            .iter()
            .filter(|dependency| dependency.name == "bevy" && dependency.kind.is_none())
    }

    fn bevy_keys(&self) -> BTreeSet<&str> {
        self.bevy_dependencies()
            .map(|dependency| dependency.rename.as_deref().unwrap_or("bevy"))
            .collect()
    }

    /// The Bevy features `enabled`, its own enabled features, ask for
    /// through `bevy/x` and `bevy?/x` entries.
    fn bevy_features_from(&self, enabled: &BTreeSet<String>) -> BTreeSet<String> {
        let keys = self.bevy_keys();
        enabled
            .iter()
            .filter_map(|feature| self.features.get(feature))
            .flatten()
            .filter_map(|entry| entry.split_once('/'))
            .filter(|(key, _)| keys.contains(key.trim_end_matches('?')))
            .map(|(_, feature)| feature.to_string())
            .collect()
    }
}

/// A crate a new game depends on, with the features it asks of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DependencyRequest {
    pub name: String,
    pub features: BTreeSet<String>,
    pub default_features: bool,
}

impl BevyCatalog {
    /// A catalog from the feature tables of `bevy` (`facade`) and
    /// `bevy_internal` (`internal`), with `forced` and what it includes turned
    /// on by the graph.
    pub fn new(
        facade: BTreeMap<String, Vec<String>>,
        internal: BTreeMap<String, Vec<String>>,
        forced: impl IntoIterator<Item = String>,
    ) -> Self {
        let concrete = facade
            .iter()
            .filter(|(_, entries)| {
                entries.is_empty() || entries.iter().any(|entry| !is_feature_name(entry))
            })
            .map(|(name, _)| name.clone())
            .collect();
        let table = facade
            .iter()
            .map(|(name, entries)| {
                let mut includes: Vec<String> = entries
                    .iter()
                    .filter(|entry| is_feature_name(entry))
                    .cloned()
                    .collect();
                let reached = own_closure(&internal, internal_entries(entries).collect());
                for (other, other_entries) in &facade {
                    let parts: Vec<String> = internal_entries(other_entries).collect();
                    if other != name
                        && !parts.is_empty()
                        && parts.len() == other_entries.len()
                        && parts.iter().all(|part| reached.contains(part))
                        && !includes.contains(other)
                    {
                        includes.push(other.clone());
                    }
                }
                (name.clone(), includes)
            })
            .collect();
        let mut catalog = Self {
            facade,
            internal,
            table,
            concrete,
            forced: BTreeSet::new(),
            graph_forced: BTreeSet::new(),
            by_project: BTreeMap::new(),
        };
        catalog.forced = catalog.closure(forced.into_iter().collect());
        catalog.graph_forced = catalog.forced.clone();
        catalog
    }

    /// This catalog with `features`, each turned on by the game's own
    /// feature it maps to, counted as built.
    pub fn with_project_features(mut self, features: BTreeMap<String, String>) -> Self {
        let mut start = self.graph_forced.clone();
        start.extend(features.keys().cloned());
        self.forced = self.closure(start);
        self.by_project = features;
        self
    }

    /// What a new game from the editor's templates with `modules` gets, as
    /// the Bevy the editor is built against has it.
    pub fn new_game(modules: &crate::modules::ModuleSet) -> Self {
        new_game::catalog(modules)
    }

    /// The project's Bevy and what every package the game at
    /// `game_manifest` depends on turns on, from `cargo metadata` output.
    pub fn from_metadata(json: &str, game_manifest: &Path) -> Result<Self, BevyFeaturesError> {
        let metadata = parse_metadata(json)?;
        let packages: BTreeMap<&str, &MetadataPackage> = metadata
            .packages
            .iter()
            .map(|package| (package.id.as_str(), package))
            .collect();
        let game = metadata
            .packages
            .iter()
            .find(|package| same_file(&package.manifest_path, game_manifest));
        let nodes: BTreeMap<&str, &MetadataNode> = metadata
            .resolve
            .iter()
            .flat_map(|resolve| &resolve.nodes)
            .map(|node| (node.id.as_str(), node))
            .collect();
        let bevy = game
            .and_then(|game| nodes.get(game.id.as_str()))
            .and_then(|node| {
                node.deps.iter().find(|edge| {
                    packages
                        .get(edge.pkg.as_str())
                        .is_some_and(|p| p.name == "bevy")
                })
            })
            .and_then(|edge| packages.get(edge.pkg.as_str()).copied())
            .or_else(|| {
                metadata
                    .packages
                    .iter()
                    .find(|package| package.name == "bevy")
            })
            .ok_or_else(|| {
                BevyFeaturesError::Metadata("the project's dependencies have no bevy".to_string())
            })?;

        let reachable: Vec<&str> = match game.and_then(|game| nodes.get(game.id.as_str())) {
            Some(start) => {
                let mut seen: BTreeSet<&str> = BTreeSet::new();
                let mut pending = vec![*start];
                while let Some(node) = pending.pop() {
                    for edge in node.deps.iter().filter(|edge| edge.is_normal()) {
                        if seen.insert(edge.pkg.as_str())
                            && let Some(next) = nodes.get(edge.pkg.as_str())
                        {
                            pending.push(next);
                        }
                    }
                }
                seen.into_iter().collect()
            }
            None => nodes
                .keys()
                .copied()
                .filter(|id| game.is_none_or(|game| game.id != *id))
                .collect(),
        };

        let mut by_project = BTreeMap::new();
        if let Some(game) = game
            && let Some(node) = nodes.get(game.id.as_str())
        {
            let keys = game.bevy_keys();
            for feature in &node.features {
                for entry in game.features.get(feature).into_iter().flatten() {
                    if let Some((key, wanted)) = entry.split_once('/')
                        && keys.contains(key.trim_end_matches('?'))
                    {
                        by_project
                            .entry(wanted.to_string())
                            .or_insert_with(|| feature.clone());
                    }
                }
            }
        }

        let mut forced = BTreeSet::new();
        for id in reachable {
            let (Some(package), Some(node)) = (packages.get(id), nodes.get(id)) else {
                continue;
            };
            let uses_bevy = node
                .deps
                .iter()
                .any(|edge| edge.pkg == bevy.id && edge.is_normal());
            if !uses_bevy {
                continue;
            }
            for dependency in package.bevy_dependencies() {
                forced.extend(dependency.features.iter().cloned());
                if dependency.uses_default_features {
                    forced.insert("default".to_string());
                }
            }
            let enabled = node.features.iter().cloned().collect();
            forced.extend(package.bevy_features_from(&enabled));
        }
        Ok(Self::new(
            bevy.features.clone(),
            internal_table(&metadata, bevy),
            forced,
        )
        .with_project_features(by_project))
    }

    /// What a new game that depends on `dependencies`, all packages in the
    /// workspace of `json`, gets from Bevy, read from the crates' own
    /// declarations rather than the workspace's resolved graph.
    pub fn for_dependencies(
        json: &str,
        dependencies: &[DependencyRequest],
    ) -> Result<Self, BevyFeaturesError> {
        let metadata = parse_metadata(json)?;
        let bevy = metadata
            .packages
            .iter()
            .find(|package| package.name == "bevy")
            .ok_or_else(|| BevyFeaturesError::Metadata("the workspace has no bevy".to_string()))?;
        let by_name = |name: &str| {
            metadata
                .packages
                .iter()
                .find(|package| package.name == name)
        };

        let mut requested: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut pending: Vec<(String, BTreeSet<String>)> = dependencies
            .iter()
            .map(|dependency| {
                let mut features = dependency.features.clone();
                if dependency.default_features {
                    features.insert("default".to_string());
                }
                (dependency.name.clone(), features)
            })
            .collect();
        let mut forced = BTreeSet::new();
        while let Some((name, asked)) = pending.pop() {
            let package = by_name(&name).ok_or_else(|| {
                BevyFeaturesError::Metadata(format!("the workspace has no package {name}"))
            })?;
            if requested
                .get(&name)
                .is_some_and(|known| asked.is_subset(known))
            {
                continue;
            }
            let known = requested.entry(name.clone()).or_default();
            known.extend(asked);
            let enabled = own_closure(&package.features, known.clone());

            let mut activated: BTreeSet<&str> = BTreeSet::new();
            let mut wanted: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
            for entry in enabled
                .iter()
                .filter_map(|feature| package.features.get(feature))
                .flatten()
            {
                if let Some(dependency) = entry.strip_prefix("dep:") {
                    activated.insert(dependency);
                } else if let Some((key, feature)) = entry.split_once('/') {
                    let weak = key.ends_with('?');
                    let key = key.trim_end_matches('?');
                    if !weak {
                        activated.insert(key);
                    }
                    wanted.entry(key).or_default().insert(feature.to_string());
                }
            }
            for feature in &enabled {
                if !package.features.contains_key(feature) {
                    activated.insert(feature.as_str());
                }
            }
            for dependency in package.dependencies.iter().filter(|d| d.kind.is_none()) {
                let key = dependency.rename.as_deref().unwrap_or(&dependency.name);
                if dependency.optional && !activated.contains(key) {
                    continue;
                }
                let mut features: BTreeSet<String> = dependency.features.iter().cloned().collect();
                if dependency.uses_default_features {
                    features.insert("default".to_string());
                }
                features.extend(wanted.get(key).into_iter().flatten().cloned());
                if dependency.name == "bevy" {
                    forced.extend(features);
                } else {
                    pending.push((dependency.name.clone(), features));
                }
            }
        }
        Ok(Self::new(
            bevy.features.clone(),
            internal_table(&metadata, bevy),
            forced,
        ))
    }

    pub fn contains(&self, feature: &str) -> bool {
        self.table.contains_key(feature)
    }

    /// Every feature but `default`, by name.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.table
            .keys()
            .map(String::as_str)
            .filter(|name| *name != "default")
    }

    /// The features the rest of the graph turns on, with what they include.
    pub fn forced(&self) -> &BTreeSet<String> {
        &self.forced
    }

    /// The Bevy features the game's own features turn on, each with the
    /// game feature that does.
    pub fn project_features(&self) -> &BTreeMap<String, String> {
        &self.by_project
    }

    /// The feature tables of `bevy` and `bevy_internal` this was made from.
    pub fn tables(
        &self,
    ) -> (
        &BTreeMap<String, Vec<String>>,
        &BTreeMap<String, Vec<String>>,
    ) {
        (&self.facade, &self.internal)
    }

    /// The features `feature` turns on directly.
    pub fn includes(&self, feature: &str) -> &[String] {
        self.table.get(feature).map_or(&[], Vec::as_slice)
    }

    /// `features` this Bevy does not have.
    pub fn unknown<'a>(&self, features: impl IntoIterator<Item = &'a String>) -> Vec<String> {
        features
            .into_iter()
            .filter(|name| !self.contains(name))
            .cloned()
            .collect()
    }

    fn defaults(&self) -> BTreeSet<String> {
        self.includes("default").iter().cloned().collect()
    }

    fn is_leaf(&self, feature: &str) -> bool {
        self.concrete.contains(feature) || !self.facade.contains_key(feature)
    }

    /// The features `feature` turns on that build something themselves.
    fn leaves(&self, feature: &str) -> BTreeSet<String> {
        self.closure(BTreeSet::from([feature.to_string()]))
            .into_iter()
            .filter(|name| self.is_leaf(name))
            .collect()
    }

    /// `start` and every feature they turn on, following Bevy's own features.
    fn closure(&self, start: BTreeSet<String>) -> BTreeSet<String> {
        own_closure(&self.table, start)
    }
}

fn own_closure(table: &BTreeMap<String, Vec<String>>, start: BTreeSet<String>) -> BTreeSet<String> {
    let mut pending: Vec<String> = start.iter().cloned().collect();
    let mut reached = start;
    while let Some(name) = pending.pop() {
        for entry in table.get(&name).into_iter().flatten() {
            if is_feature_name(entry) && reached.insert(entry.clone()) {
                pending.push(entry.clone());
            }
        }
    }
    reached
}

/// The `bevy_internal` features a `bevy` feature table entry list names.
fn internal_entries(entries: &[String]) -> impl Iterator<Item = String> + '_ {
    entries.iter().filter_map(|entry| {
        entry
            .strip_prefix("bevy_internal/")
            .or_else(|| entry.strip_prefix("bevy_internal?/"))
            .map(str::to_string)
    })
}

/// `bevy_internal`'s feature table, from the package `bevy` depends on.
fn internal_table(metadata: &Metadata, bevy: &MetadataPackage) -> BTreeMap<String, Vec<String>> {
    let depended = bevy
        .dependencies
        .iter()
        .any(|dependency| dependency.name == "bevy_internal");
    metadata
        .packages
        .iter()
        .find(|package| depended && package.name == "bevy_internal")
        .map(|package| package.features.clone())
        .unwrap_or_default()
}

/// A feature table entry naming one of the package's own features, not a
/// dependency or a dependency's feature.
fn is_feature_name(entry: &str) -> bool {
    !entry.starts_with("dep:") && !entry.contains('/')
}

fn parse_metadata(json: &str) -> Result<Metadata, BevyFeaturesError> {
    serde_json::from_str(json).map_err(|error| BevyFeaturesError::Metadata(error.to_string()))
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (dunce::canonicalize(a), dunce::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

pub(crate) fn first_error_line(stderr: &[u8]) -> String {
    String::from_utf8_lossy(stderr)
        .lines()
        .find(|line| line.starts_with("error"))
        .unwrap_or("cargo metadata failed")
        .to_string()
}

/// `cargo metadata` for the project at `root` on this machine's platform,
/// offline and leaving the lockfile alone.
fn metadata_json(root: &Path) -> Result<String, BevyFeaturesError> {
    let output = user_toolchain_command("cargo")
        .current_dir(root)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--offline",
            "--filter-platform",
            crate::sdk_paths::host_triple(),
        ])
        .output()
        .map_err(|error| BevyFeaturesError::Metadata(format!("could not run cargo: {error}")))?;
    if !output.status.success() {
        return Err(BevyFeaturesError::Metadata(first_error_line(
            &output.stderr,
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// A project's Bevy entry and what its Bevy offers, read together.
#[derive(Debug)]
pub struct ProjectBevy {
    pub manifest: Result<BevyManifest, BevyFeaturesError>,
    pub catalog: Result<BevyCatalog, BevyFeaturesError>,
}

impl ProjectBevy {
    /// Read the project at `root`, running `cargo metadata` for it.
    pub fn load(root: &Path) -> Self {
        let root_manifest = root.join("Cargo.toml");
        let root_text = match std::fs::read_to_string(&root_manifest) {
            Ok(text) => text,
            Err(error) => {
                let error = BevyFeaturesError::Io(format!("{}: {error}", root_manifest.display()));
                return Self {
                    manifest: Err(error.clone()),
                    catalog: Err(error),
                };
            }
        };
        if !root.ancestors().any(|dir| dir.join("Cargo.lock").is_file()) {
            return Self {
                manifest: BevyManifest::for_project(root),
                catalog: Err(BevyFeaturesError::Metadata(
                    "the project has no Cargo.lock yet; build it once so its Bevy can be read"
                        .to_string(),
                )),
            };
        }
        let json = match metadata_json(root) {
            Ok(json) => json,
            Err(error) => {
                return Self {
                    manifest: BevyManifest::for_project(root),
                    catalog: Err(error),
                };
            }
        };
        let is_package = root_text
            .parse::<toml_edit::DocumentMut>()
            .is_ok_and(|doc| doc.get("package").is_some());
        let game = if is_package {
            Ok(root_manifest)
        } else {
            let preferred = crate::project_manifest::ProjectManifest::read(root).package;
            crate::cargo_meta::CargoMeta::parse(&json)
                .map_err(|error| BevyFeaturesError::Metadata(error.to_string()))
                .and_then(|meta| {
                    meta.resolve_package(preferred.as_deref())
                        .map_err(|error| BevyFeaturesError::Io(error.to_string()))
                })
                .map(|package| package.dir.join("Cargo.toml"))
        };
        match game {
            Ok(game) => Self {
                manifest: BevyManifest::load(&game),
                catalog: BevyCatalog::from_metadata(&json, &game),
            },
            Err(error) => Self {
                manifest: Err(error.clone()),
                catalog: Err(error),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(ToString::to_string).collect()
    }

    fn only(names: &[&str]) -> BevyFeatures {
        BevyFeatures {
            default_features: false,
            features: set(names),
        }
    }

    fn table(entries: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
        entries
            .iter()
            .map(|(name, includes)| {
                (
                    name.to_string(),
                    includes.iter().map(ToString::to_string).collect(),
                )
            })
            .collect()
    }

    /// A small Bevy: three collections over the platform, audio over its
    /// crate and a codec, and a 3D set that needs its tonemapping tables.
    fn small_bevy() -> BTreeMap<String, Vec<String>> {
        table(&[
            ("default", &["2d", "3d", "ui", "audio"]),
            ("2d", &["default_app", "default_platform", "bevy_sprite"]),
            (
                "3d",
                &[
                    "default_app",
                    "default_platform",
                    "bevy_pbr",
                    "tonemapping_luts",
                    "ktx2",
                ],
            ),
            ("ui", &["default_app", "default_platform", "bevy_ui"]),
            ("audio", &["bevy_audio", "vorbis"]),
            ("audio-all-formats", &["bevy_audio", "vorbis", "mp3"]),
            ("default_app", &["bevy_asset", "bevy_state"]),
            ("default_platform", &["bevy_winit", "multi_threaded"]),
            ("bevy_sprite", &[]),
            ("bevy_pbr", &["bevy_internal/bevy_pbr"]),
            ("tonemapping_luts", &[]),
            ("ktx2", &[]),
            ("bevy_ui", &[]),
            ("bevy_audio", &[]),
            ("vorbis", &[]),
            ("mp3", &[]),
            ("bevy_asset", &[]),
            ("bevy_state", &[]),
            ("bevy_winit", &[]),
            ("multi_threaded", &[]),
            ("bevy_gltf", &[]),
            ("file_watcher", &[]),
            ("bevy_light", &["bevy_internal/bevy_light"]),
            ("dynamic_linking", &[]),
        ])
    }

    fn jackdaw_like() -> BevyCatalog {
        BevyCatalog::new(
            small_bevy(),
            BTreeMap::new(),
            [
                "bevy_pbr",
                "bevy_audio",
                "bevy_ui",
                "bevy_gltf",
                "bevy_asset",
            ]
            .map(ToString::to_string),
        )
    }

    #[test]
    fn a_row_the_graph_turns_on_in_full_is_locked() {
        let catalog = jackdaw_like();
        let state = BevyFeatures::default().state("bevy_gltf", &catalog);
        assert_eq!(state, FeatureState::Locked);
        assert_eq!(state.note().as_deref(), Some(LOCKED_REASON));
        assert_eq!(
            BevyFeatures::default().with("bevy_gltf", false, &catalog),
            BevyFeatures::default()
        );
    }

    #[test]
    fn turning_audio_off_says_it_removes_only_the_codec() {
        let catalog = jackdaw_like();
        let state = BevyFeatures::default().state("audio", &catalog);
        assert_eq!(
            state.note().as_deref(),
            Some("Off removes: vorbis. Jackdaw and the other features keep the rest on.")
        );
        assert_eq!(
            BevyFeatures::default().with("audio", false, &catalog),
            only(&["2d", "3d", "ui"])
        );
    }

    #[test]
    fn a_row_nothing_else_turns_on_is_a_plain_toggle() {
        let catalog = jackdaw_like();
        let on = BevyFeatures::default().with("file_watcher", true, &catalog);
        let state = on.state("file_watcher", &catalog);
        assert!(state.is_on() && !state.is_locked());
        assert_eq!(state.note(), None);
    }

    #[test]
    fn a_row_covered_by_another_that_is_on_shows_included() {
        let catalog = BevyCatalog::new(small_bevy(), BTreeMap::new(), Vec::new());
        let choice = BevyFeatures::default()
            .with("audio-all-formats", true, &catalog)
            .with("audio", false, &catalog);
        assert_eq!(choice.state("audio", &catalog), FeatureState::Included);
        assert!(choice.state("audio", &catalog).is_on());
    }

    #[test]
    fn the_window_and_threading_stay_when_2d_3d_and_ui_are_all_off() {
        let catalog = BevyCatalog::new(small_bevy(), BTreeMap::new(), Vec::new());
        let choice = BevyFeatures::default()
            .with("2d", false, &catalog)
            .with("ui", false, &catalog);
        assert!(!choice.features.contains("default_app"));
        let note = choice.state("3d", &catalog).note().unwrap_or_default();
        assert!(note.contains("window, input and threading"), "{note}");

        let choice = choice.with("3d", false, &catalog);
        assert_eq!(choice, only(&["audio", "default_app", "default_platform"]));
        let built = choice.built(&catalog);
        assert!(built.contains("bevy_winit") && built.contains("multi_threaded"));

        let without_platform = choice.with("default_platform", false, &catalog);
        assert_eq!(without_platform, only(&["audio", "default_app"]));
    }

    #[test]
    fn turning_3d_off_keeps_the_tonemapping_tables_while_pbr_is_forced() {
        let catalog = jackdaw_like();
        let choice = BevyFeatures::default().with("3d", false, &catalog);
        assert_eq!(choice, only(&["2d", "ui", "audio", "tonemapping_luts"]));
        let note = BevyFeatures::default()
            .state("3d", &catalog)
            .note()
            .unwrap_or_default();
        assert!(note.starts_with("Off removes: ktx2."), "{note}");
        assert!(note.contains("tonemapping_luts stays on"), "{note}");

        let back = choice.with("3d", true, &catalog);
        assert_eq!(back, BevyFeatures::default());

        let without_pbr = BevyCatalog::new(small_bevy(), BTreeMap::new(), Vec::new());
        assert!(
            !BevyFeatures::default()
                .with("3d", false, &without_pbr)
                .features
                .contains("tonemapping_luts")
        );
    }

    #[test]
    fn a_long_list_of_removals_is_shortened() {
        let state = FeatureState::On {
            removes: set(&["a", "b", "c", "d", "e", "f"]).into_iter().collect(),
            keeps: Vec::new(),
            whole: false,
        };
        assert_eq!(
            state.note().as_deref(),
            Some(
                "Off removes: a, b, c, d and 2 more. Jackdaw and the other features keep the rest on."
            )
        );
    }

    #[test]
    fn the_summary_uses_the_rows_names() {
        let catalog = jackdaw_like();
        assert_eq!(
            BevyFeatures::default().describe(&catalog),
            "Bevy's default features"
        );
        let choice = BevyFeatures::default().with("audio", false, &catalog).with(
            "file_watcher",
            true,
            &catalog,
        );
        assert_eq!(
            choice.describe(&catalog),
            "Bevy's default features without Audio, with Asset hot reload"
        );
    }

    #[test]
    fn names_the_project_bevy_lacks_are_found() {
        let catalog = jackdaw_like();
        assert_eq!(
            catalog.unknown(&set(&["2d", "made_up"])),
            vec!["made_up".to_string()]
        );
    }

    fn package(id: &str, name: &str, manifest: &str, deps: &str, features: &str) -> String {
        format!(
            r#"{{"id":"{id}","name":"{name}","manifest_path":"{manifest}","dependencies":[{deps}],"features":{{{features}}}}}"#
        )
    }

    fn bevy_dep(features: &str, default: bool) -> String {
        format!(
            r#"{{"name":"bevy","features":[{features}],"uses_default_features":{default},"optional":false,"kind":null}}"#
        )
    }

    /// A game on the small Bevy, whose `bevy_internal` turns `bevy_light` on
    /// with `bevy_pbr`, over a runtime with `runtime_features` on. The game's
    /// own feature table is `game_features`, with `game_enabled` on.
    fn fixture_with(runtime_features: &str, game_features: &str, game_enabled: &str) -> String {
        let small = serde_json::to_string(&small_bevy()).unwrap_or_default();
        let bevy = format!(
            r#"{{"id":"bevy","name":"bevy","manifest_path":"/bevy/Cargo.toml","dependencies":[{{"name":"bevy_internal","features":[],"kind":null}}],"features":{small}}}"#
        );
        let internal = r#"{"id":"internal","name":"bevy_internal","manifest_path":"/bevy/internal/Cargo.toml","dependencies":[],"features":{"bevy_pbr":["dep:bevy_pbr","bevy_light"],"bevy_light":["dep:bevy_light"]}}"#;
        let game = package(
            "game",
            "game",
            "/game/Cargo.toml",
            &bevy_dep(r#""3d""#, false),
            game_features,
        );
        let runtime = package(
            "runtime",
            "jackdaw_runtime",
            "/jackdaw/runtime/Cargo.toml",
            &bevy_dep(r#""bevy_asset""#, false),
            r#""pie":["bevy/bevy_audio"],"render":["bevy?/bevy_pbr"]"#,
        );
        let bind = package(
            "bind",
            "jackdaw_bind",
            "/jackdaw/bind/Cargo.toml",
            &bevy_dep(r#""bevy_ui""#, false),
            "",
        );
        let tool = package(
            "tool",
            "tool",
            "/game/tool/Cargo.toml",
            &bevy_dep("", true),
            "",
        );
        let edge = |pkg: &str| format!(r#"{{"pkg":"{pkg}","dep_kinds":[{{"kind":null}}]}}"#);
        let nodes = [
            format!(
                r#"{{"id":"game","deps":[{},{}],"features":[{game_enabled}]}}"#,
                edge("bevy"),
                edge("runtime")
            ),
            format!(
                r#"{{"id":"runtime","deps":[{},{}],"features":[{runtime_features}]}}"#,
                edge("bevy"),
                edge("bind")
            ),
            format!(r#"{{"id":"bind","deps":[{}],"features":[]}}"#, edge("bevy")),
            format!(r#"{{"id":"tool","deps":[{}],"features":[]}}"#, edge("bevy")),
            r#"{"id":"bevy","deps":[],"features":["3d","default"]}"#.to_string(),
        ];
        format!(
            r#"{{"packages":[{bevy},{internal},{game},{runtime},{bind},{tool}],"resolve":{{"nodes":[{}]}}}}"#,
            nodes.join(",")
        )
    }

    fn fixture(runtime_features: &str) -> String {
        fixture_with(runtime_features, "", "")
    }

    #[test]
    fn the_forced_set_comes_from_every_crate_the_game_reaches_but_itself() {
        let catalog = BevyCatalog::from_metadata(
            &fixture(r#""pie","render""#),
            Path::new("/game/Cargo.toml"),
        )
        .unwrap();
        assert_eq!(
            catalog.forced(),
            &set(&[
                "bevy_asset",
                "bevy_audio",
                "bevy_light",
                "bevy_pbr",
                "bevy_ui"
            ])
        );
        assert_eq!(catalog.includes("audio"), ["bevy_audio", "vorbis"]);
    }

    #[test]
    fn a_feature_bevy_internal_turns_on_with_a_forced_one_is_locked() {
        let catalog = BevyCatalog::from_metadata(
            &fixture(r#""pie","render""#),
            Path::new("/game/Cargo.toml"),
        )
        .unwrap();
        assert_eq!(catalog.includes("bevy_pbr"), ["bevy_light"]);
        let choice = BevyFeatures::default();
        assert_eq!(choice.state("bevy_light", &catalog), FeatureState::Locked);
        let note = choice.state("3d", &catalog).note().unwrap_or_default();
        assert!(!note.contains("bevy_light"), "{note}");

        let without_pbr =
            BevyCatalog::from_metadata(&fixture(""), Path::new("/game/Cargo.toml")).unwrap();
        assert_eq!(
            choice.state("bevy_light", &without_pbr),
            FeatureState::Included,
            "only Bevy's default 3D turns it on now"
        );
    }

    #[test]
    fn a_feature_the_game_turns_on_that_something_else_keeps_says_so() {
        let catalog = BevyCatalog::from_metadata(
            &fixture_with(
                "",
                r#""default":["dev"],"dev":["bevy/bevy_ui","bevy/file_watcher"]"#,
                r#""default","dev""#,
            ),
            Path::new("/game/Cargo.toml"),
        )
        .unwrap();
        let forced = BevyFeatures::default().state("bevy_ui", &catalog);
        assert_eq!(
            forced,
            FeatureState::Project {
                name: "dev".to_string(),
                kept_by: Some(KeptBy::OtherCrates),
            }
        );
        assert!(
            forced
                .note()
                .is_some_and(|note| note.contains("by crates the game uses")),
            "{forced:?}"
        );

        let listed = BevyFeatures {
            default_features: false,
            features: ["file_watcher".to_string()].into(),
        };
        let state = listed.state("file_watcher", &catalog);
        assert_eq!(
            state,
            FeatureState::Project {
                name: "dev".to_string(),
                kept_by: Some(KeptBy::BevyDependency),
            }
        );
        assert!(
            state
                .note()
                .is_some_and(|note| note.contains("--no-default-features keeps it")),
            "{state:?}"
        );
        assert_eq!(
            BevyFeatures::default()
                .state("file_watcher", &catalog)
                .note()
                .as_deref(),
            Some(
                "Turned on by this project's own feature dev. Not part of a build made with \
                 --no-default-features."
            )
        );
    }

    #[test]
    fn a_feature_the_game_turns_on_itself_is_shown_on_with_its_name() {
        let catalog = BevyCatalog::from_metadata(
            &fixture_with(
                "",
                r#""default":["dev"],"dev":["bevy/dynamic_linking","bevy/file_watcher"]"#,
                r#""default","dev""#,
            ),
            Path::new("/game/Cargo.toml"),
        )
        .unwrap();
        let choice = BevyFeatures::default();
        let state = choice.state("dynamic_linking", &catalog);
        assert_eq!(
            state,
            FeatureState::Project {
                name: "dev".to_string(),
                kept_by: None,
            }
        );
        assert!(state.is_on() && state.is_locked());
        assert_eq!(
            state.note().as_deref(),
            Some(
                "Turned on by this project's own feature dev. Not part of a build made with \
                 --no-default-features."
            )
        );
        assert_eq!(choice.with("file_watcher", false, &catalog), choice);

        let without = BevyCatalog::from_metadata(
            &fixture_with("", r#""dev":["bevy/dynamic_linking"]"#, ""),
            Path::new("/game/Cargo.toml"),
        )
        .unwrap();
        assert_eq!(choice.state("dynamic_linking", &without), FeatureState::Off);
    }

    #[test]
    fn a_dependency_the_workspace_lacks_is_an_error() {
        let request = DependencyRequest {
            name: "missing".to_string(),
            features: BTreeSet::new(),
            default_features: true,
        };
        assert!(BevyCatalog::for_dependencies(&fixture(""), &[request]).is_err());
    }

    #[test]
    fn a_runtime_without_pie_leaves_audio_free() {
        let catalog =
            BevyCatalog::from_metadata(&fixture(""), Path::new("/game/Cargo.toml")).unwrap();
        assert_eq!(catalog.forced(), &set(&["bevy_asset", "bevy_ui"]));
        assert_eq!(
            BevyFeatures::default().state("audio", &catalog).note(),
            None
        );
    }

    #[test]
    fn a_new_games_dev_feature_turns_on_dynamic_linking_except_on_windows() {
        for os in ["linux", "macos"] {
            assert_eq!(
                new_game::project_features(os).get("dynamic_linking"),
                Some(&"dev".to_string()),
                "{os}"
            );
        }
        assert!(new_game::project_features("windows").is_empty());

        let catalog = BevyCatalog::new_game(&crate::modules::ModuleSet::new());
        let state = BevyFeatures::default().state("dynamic_linking", &catalog);
        if cfg!(windows) {
            assert_eq!(state, FeatureState::Off);
        } else {
            assert_eq!(
                state,
                FeatureState::Project {
                    name: "dev".to_string(),
                    kept_by: None,
                }
            );
        }
    }

    #[test]
    fn the_new_game_snapshot_reaches_only_features_it_lists() {
        let catalog = BevyCatalog::new_game(&crate::modules::ModuleSet::new());
        for group in GROUPS {
            assert!(catalog.contains(group.feature), "{}", group.feature);
        }
        let mut start = catalog.forced().clone();
        start.extend(GROUPS.iter().map(|group| group.feature.to_string()));
        start.extend(FLOOR_FEATURES.iter().map(ToString::to_string));
        start.insert("default".to_string());
        for name in catalog.closure(start) {
            assert!(catalog.contains(&name), "{name} is reached but not listed");
        }
    }
}

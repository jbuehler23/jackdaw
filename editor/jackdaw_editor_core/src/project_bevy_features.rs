//! File > Bevy Features: choose which Bevy features the open project's game
//! asks for. Saving rewrites the game's Cargo.toml; the game picks the change
//! up on its next build, which the dialog offers to start.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use bevy::{
    feathers::{
        controls::{FeathersCheckbox, FeathersDisclosureToggle},
        theme::ThemedText,
    },
    prelude::*,
    tasks::{AsyncComputeTaskPool, Task, futures_lite::future},
    ui::{Checked, InteractionDisabled},
    ui_widgets::ValueChange,
};
use jackdaw_api::prelude::*;
use jackdaw_feathers::dialog::{
    DialogActionEvent, DialogChildrenSlot, DialogChoices, DialogDismissEvent,
    DialogSecondaryActionEvent, EditorDialog, OpenDialogEvent,
};
use jackdaw_feathers::tokens;
use jackdaw_feathers::utils::set_marker_if_alive;
use jackdaw_project_build::bevy_features::{
    self, BevyCatalog, BevyFeatures, BevyFeaturesError, BevyManifest, CachedCatalog, FeatureGroup,
    ProjectBevy,
};

const DIALOG_TITLE: &str = "Bevy Features";

pub struct ProjectBevyFeaturesPlugin;

impl Plugin for ProjectBevyFeaturesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<BevyCatalogCache>()
            .add_systems(
                Update,
                (
                    bind_dialog.run_if(dialog_wanted),
                    finish_reading.run_if(resource_exists::<BevyFeaturesReading>),
                    reopen_after_failed_save.run_if(resource_exists::<BevyFeaturesDialog>),
                ),
            )
            .add_observer(open_dialog)
            .add_observer(save_from_dialog)
            .add_observer(save_and_rebuild_from_dialog)
            .add_observer(close_dialog)
            .add_observer(on_feature_toggled)
            .add_observer(on_all_features_toggled);
    }
}

fn dialog_wanted(
    request: Option<Res<BevyFeaturesRequest>>,
    state: Option<Res<BevyFeaturesDialog>>,
) -> bool {
    request.is_some() || state.is_some()
}

pub(crate) fn add_to_extension(ctx: &mut ExtensionContext) {
    ctx.register_operator::<ProjectBevyFeaturesOp>()
        .register_operator::<ProjectSetBevyFeaturesOp>();
}

/// Show the Bevy Features dialog for the project at `root`.
#[derive(Event)]
pub struct OpenBevyFeaturesEvent {
    pub root: PathBuf,
}

/// The last catalog read, reused while the project's manifests and lockfile
/// stay as they were.
#[derive(Resource, Default)]
pub struct BevyCatalogCache(pub Option<CachedCatalog>);

/// A Bevy Features dialog asked for and not yet up.
#[derive(Resource)]
struct BevyFeaturesRequest {
    root: PathBuf,
}

/// Reading the project's manifest and its Bevy's features.
#[derive(Resource)]
struct BevyFeaturesReading(Task<ProjectBevy>);

/// What the dialog knows of the features the project's Bevy offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CatalogState {
    Reading,
    Ready(BevyCatalog),
    /// Cargo could not say, and why.
    Failed(String),
}

/// The Bevy Features dialog: what the game asks for, the change being made,
/// and what its Bevy offers. Present from the moment the dialog is up.
#[derive(Resource, Clone, Debug)]
pub struct BevyFeaturesDialog {
    pub root: PathBuf,
    /// The dialog entity while it is up.
    pub dialog: Option<Entity>,
    slot: Option<Entity>,
    /// The game's manifest as read, or why it cannot be changed here.
    /// `None` while it is read.
    pub manifest: Option<Result<BevyManifest, String>>,
    /// The features as ticked.
    pub chosen: Option<BevyFeatures>,
    pub catalog: CatalogState,
    /// Why the last save did not happen.
    pub error: Option<String>,
    reopen: bool,
    new_game: BevyCatalog,
}

/// The catalog rows are drawn from: the project's, or a new game's until the
/// project's is known.
fn shown<'a>(catalog: &'a CatalogState, new_game: &'a BevyCatalog) -> &'a BevyCatalog {
    match catalog {
        CatalogState::Ready(catalog) => catalog,
        CatalogState::Reading | CatalogState::Failed(_) => new_game,
    }
}

/// One feature's checkbox in the dialog.
#[derive(Component, Clone, Debug)]
pub struct BevyFeatureToggle {
    pub feature: String,
}

/// The line under a group that says what changing it does.
#[derive(Component)]
struct BevyFeatureNote(String);

/// The disclosure that shows the full feature list.
#[derive(Component)]
pub struct AllBevyFeaturesToggle;

/// The full feature list, hidden until its disclosure opens.
#[derive(Component)]
pub struct AllBevyFeaturesList;

/// Show the open project's Bevy features for changing.
#[operator(
    id = "project.bevy_features",
    label = "Bevy Features...",
    description = "Choose the Bevy features this project's game asks for.",
    allows_undo = false
)]
pub fn project_bevy_features(
    _: In<OperatorParameters>,
    project: Option<Res<crate::project::ProjectRoot>>,
    mut commands: Commands,
) -> OperatorResult {
    let Some(project) = project else {
        return OperatorResult::Cancelled;
    };
    commands.trigger(OpenBevyFeaturesEvent {
        root: project.root.clone(),
    });
    OperatorResult::Finished
}

/// Write the Bevy features the open project's game asks for.
#[operator(
    id = "project.set_bevy_features",
    writes_disk = true,
    label = "Set Bevy Features",
    description = "Set the Bevy features the project's game asks for in its Cargo.toml. The \
                   game uses them from its next build.",
    allows_undo = false,
    params(
        features(
            String,
            doc = "The Bevy features to list, separated by commas. Empty for none."
        ),
        default_features(bool, doc = "Whether Bevy's default features are on. On when absent.")
    )
)]
pub fn project_set_bevy_features(
    params: In<OperatorParameters>,
    project: Option<Res<crate::project::ProjectRoot>>,
    dialog: Option<ResMut<BevyFeaturesDialog>>,
    cache: Res<BevyCatalogCache>,
    mut commands: Commands,
) -> OperatorResult {
    let Some(project) = project else {
        return OperatorResult::Cancelled;
    };
    let Some(listed) = params.as_str("features") else {
        warn!("project.set_bevy_features: name the features, separated by commas");
        return OperatorResult::Cancelled;
    };
    let features = BevyFeatures {
        default_features: params.as_bool("default_features").unwrap_or(true),
        features: listed
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect(),
    };
    let root = &project.root;
    let mut dialog = dialog.filter(|dialog| dialog.root == *root);
    let read = dialog
        .as_ref()
        .and_then(|dialog| dialog.manifest.as_ref())
        .and_then(|manifest| manifest.as_ref().ok())
        .cloned();
    let catalog = cache
        .0
        .as_ref()
        .filter(|cached| cached.is_for(root))
        .map(|cached| &cached.catalog);
    if let Err(error) = write_features(root, &features, catalog, read) {
        let message = format!("Bevy features not changed: {error}");
        if let Some(dialog) = dialog.as_mut() {
            dialog.error = Some(message.clone());
        }
        commands.queue(move |world: &mut World| {
            crate::status_bar::notify_error(world, message);
        });
        return OperatorResult::Cancelled;
    }
    commands.queue(|world: &mut World| {
        crate::status_bar::notify_info(
            world,
            "Bevy features saved to Cargo.toml. Rebuild the project to use them.",
        );
    });
    OperatorResult::Finished
}

/// Write `wanted` into the game of the project at `root`: through `read`,
/// the manifest as the dialog read it, when there is one, so a file changed
/// since is refused. Names `catalog` lacks are refused.
fn write_features(
    root: &Path,
    wanted: &BevyFeatures,
    catalog: Option<&BevyCatalog>,
    read: Option<BevyManifest>,
) -> Result<(), BevyFeaturesError> {
    if let Some(catalog) = catalog {
        let unknown = catalog.unknown(&wanted.features);
        if !unknown.is_empty() {
            return Err(BevyFeaturesError::Unknown(unknown));
        }
    }
    let manifest = match read {
        Some(manifest) => manifest,
        None => BevyManifest::for_project(root)?,
    };
    manifest.write(wanted)
}

fn dialog_event() -> OpenDialogEvent {
    OpenDialogEvent::new(DIALOG_TITLE, "Save")
        .with_secondary_action("Save and Rebuild")
        .with_description(bevy_features::REBUILD_NOTE)
        .with_max_width(px(640))
}

fn open_dialog(
    open: On<OpenBevyFeaturesEvent>,
    state: Option<Res<BevyFeaturesDialog>>,
    dialogs: Query<Entity, With<EditorDialog>>,
    mut commands: Commands,
) {
    if state.is_some_and(|state| {
        state.reopen || state.dialog.is_some_and(|dialog| dialogs.contains(dialog))
    }) {
        return;
    }
    if !dialogs.is_empty() {
        commands.queue(|world: &mut World| {
            crate::status_bar::notify_info(world, "Close the open dialog to change Bevy features.");
        });
        return;
    }
    commands.remove_resource::<BevyFeaturesDialog>();
    commands.remove_resource::<BevyFeaturesReading>();
    commands.insert_resource(BevyFeaturesRequest {
        root: open.root.clone(),
    });
    commands.trigger(dialog_event());
}

/// Tie the state to the Bevy Features dialog once it is up, and start
/// reading the project when it was just asked for.
fn bind_dialog(
    slots: Query<Entity, Added<DialogChildrenSlot>>,
    parents: Query<&ChildOf>,
    dialogs: Query<&DialogChoices, With<EditorDialog>>,
    request: Option<Res<BevyFeaturesRequest>>,
    state: Option<ResMut<BevyFeaturesDialog>>,
    cache: Res<BevyCatalogCache>,
    mut commands: Commands,
) {
    let Some((slot, dialog)) = slots.iter().find_map(|slot| {
        parents
            .iter_ancestors(slot)
            .find(|ancestor| {
                dialogs
                    .get(*ancestor)
                    .is_ok_and(|choices| choices.title.as_deref() == Some(DIALOG_TITLE))
            })
            .map(|dialog| (slot, dialog))
    }) else {
        return;
    };
    if let Some(mut state) = state {
        if state.dialog.is_none() {
            state.dialog = Some(dialog);
            state.slot = Some(slot);
            draw(&mut commands, slot, &state);
        }
        return;
    }
    let Some(request) = request else {
        return;
    };
    let root = request.root.clone();
    commands.remove_resource::<BevyFeaturesRequest>();
    let manifest = BevyManifest::load(&root.join("Cargo.toml")).ok();
    let state = BevyFeaturesDialog {
        root: root.clone(),
        dialog: Some(dialog),
        slot: Some(slot),
        chosen: manifest
            .as_ref()
            .and_then(|manifest| manifest.features().ok()),
        manifest: manifest.map(Ok),
        catalog: CatalogState::Reading,
        error: None,
        reopen: false,
        new_game: BevyCatalog::new_game(),
    };
    draw(&mut commands, slot, &state);
    commands.insert_resource(state);
    let cached = cache.0.clone();
    let task =
        AsyncComputeTaskPool::get().spawn(async move { ProjectBevy::load(&root, cached.as_ref()) });
    commands.insert_resource(BevyFeaturesReading(task));
}

fn finish_reading(
    mut reading: ResMut<BevyFeaturesReading>,
    state: Option<ResMut<BevyFeaturesDialog>>,
    mut cache: ResMut<BevyCatalogCache>,
    mut commands: Commands,
) {
    let Some(loaded) = future::block_on(future::poll_once(&mut reading.0)) else {
        return;
    };
    commands.remove_resource::<BevyFeaturesReading>();
    let Some(mut state) = state else {
        return;
    };
    let ProjectBevy { manifest, catalog } = loaded;
    state.catalog = match catalog {
        Ok(cached) => {
            let catalog = cached.catalog.clone();
            cache.0 = Some(cached);
            CatalogState::Ready(catalog)
        }
        Err(error) => CatalogState::Failed(error.to_string()),
    };
    state.chosen = manifest
        .as_ref()
        .ok()
        .and_then(|manifest| manifest.features().ok());
    state.manifest = Some(manifest.map_err(|error| error.to_string()));
    if let Some(slot) = state.slot
        && state.dialog.is_some()
    {
        draw(&mut commands, slot, &state);
    }
}

/// Put the dialog back up, with its choice and the error, after a save that
/// did not happen.
fn reopen_after_failed_save(
    mut state: ResMut<BevyFeaturesDialog>,
    dialogs: Query<(), With<EditorDialog>>,
    mut commands: Commands,
) {
    if !state.reopen || !dialogs.is_empty() {
        return;
    }
    state.reopen = false;
    commands.trigger(dialog_event());
}

/// Fill the dialog's slot from `state`, replacing what it held.
fn draw(commands: &mut Commands, slot: Entity, state: &BevyFeaturesDialog) {
    commands.entity(slot).despawn_related::<Children>();
    let mut say = |text: String, color: Color| {
        commands.spawn((line(text, color), ChildOf(slot)));
    };
    if let Some(error) = &state.error {
        say(error.clone(), tokens::TEXT_WARNING);
    }
    match &state.catalog {
        CatalogState::Reading => say(
            "Reading the project's Bevy features...".to_string(),
            tokens::TEXT_SECONDARY,
        ),
        CatalogState::Failed(reason) => say(
            format!(
                "The project's Bevy features could not be read: {reason}. The list is a new game's."
            ),
            tokens::TEXT_WARNING,
        ),
        CatalogState::Ready(_) => {}
    }
    if let Some(Err(error)) = &state.manifest {
        say(
            format!("Bevy features cannot be changed here: {error}"),
            tokens::TEXT_WARNING,
        );
        return;
    }
    if let Some(Ok(manifest)) = &state.manifest {
        for note in manifest.notes() {
            say(note.clone(), tokens::TEXT_SECONDARY);
        }
    }
    let Some(chosen) = &state.chosen else {
        return;
    };
    let reading = state.catalog == CatalogState::Reading;
    let catalog = shown(&state.catalog, &state.new_game);
    let groups = commands
        .spawn((
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: px(tokens::SPACING_SM),
                width: percent(100),
                ..Default::default()
            },
            ChildOf(slot),
        ))
        .id();
    for group in bevy_features::groups(catalog) {
        spawn_group_row(commands, groups, group, chosen, catalog, reading);
    }
    if let CatalogState::Ready(catalog) = &state.catalog {
        spawn_all_features(commands, slot, chosen, catalog);
    }
}

fn line(text: impl Into<String>, color: Color) -> impl Bundle {
    (
        Text::new(text),
        TextFont {
            font_size: tokens::TEXT_SIZE_SM,
            ..Default::default()
        },
        TextColor(color),
    )
}

fn feature_checkbox(label: String) -> impl Scene {
    bsn! {
        @FeathersCheckbox {
            @caption: bsn! { Text(label) ThemedText }
        }
    }
}

fn spawn_toggle(
    commands: &mut Commands,
    parent: Entity,
    label: String,
    feature: &str,
    chosen: &BevyFeatures,
    catalog: &BevyCatalog,
    reading: bool,
) {
    let state = chosen.state(feature, catalog);
    let mut checkbox = commands.spawn_scene(feature_checkbox(label));
    checkbox.insert((
        BevyFeatureToggle {
            feature: feature.to_string(),
        },
        ChildOf(parent),
    ));
    if state.is_on() {
        checkbox.insert(Checked);
    }
    if reading || state.is_locked() {
        checkbox.insert(InteractionDisabled);
    }
}

fn spawn_group_row(
    commands: &mut Commands,
    parent: Entity,
    group: FeatureGroup,
    chosen: &BevyFeatures,
    catalog: &BevyCatalog,
    reading: bool,
) {
    let row = commands
        .spawn((
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: px(2.0),
                ..Default::default()
            },
            ChildOf(parent),
        ))
        .id();
    spawn_toggle(
        commands,
        row,
        group.label.to_string(),
        group.feature,
        chosen,
        catalog,
        reading,
    );
    let indent = Node {
        margin: UiRect::left(px(26.0)),
        ..Default::default()
    };
    commands.spawn((
        line(group.detail, tokens::TEXT_SECONDARY),
        indent.clone(),
        ChildOf(row),
    ));
    let note = chosen
        .state(group.feature, catalog)
        .note()
        .unwrap_or_default();
    commands.spawn((
        BevyFeatureNote(group.feature.to_string()),
        Node {
            display: if note.is_empty() {
                Display::None
            } else {
                Display::Flex
            },
            ..indent
        },
        line(note, tokens::TEXT_SECONDARY),
        ChildOf(row),
    ));
}

/// The collapsed section listing every feature the short list leaves out.
fn spawn_all_features(
    commands: &mut Commands,
    parent: Entity,
    chosen: &BevyFeatures,
    catalog: &BevyCatalog,
) {
    let header = commands
        .spawn((
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(8.0),
                margin: UiRect::top(px(tokens::SPACING_SM)),
                ..Default::default()
            },
            ChildOf(parent),
        ))
        .id();
    commands
        .spawn_scene(bsn! { @FeathersDisclosureToggle })
        .insert((AllBevyFeaturesToggle, ChildOf(header)));
    commands.spawn((line("All features", tokens::TEXT_PRIMARY), ChildOf(header)));
    let list = commands
        .spawn((
            AllBevyFeaturesList,
            Node {
                display: Display::None,
                flex_direction: FlexDirection::Column,
                row_gap: px(tokens::SPACING_SM),
                max_height: px(260.0),
                overflow: Overflow::scroll_y(),
                ..Default::default()
            },
            ScrollPosition::default(),
            ChildOf(parent),
        ))
        .id();
    commands.spawn((
        line(
            "A disabled tick is a feature Jackdaw or another crate the game uses turns on, or \
             one another feature that is on includes.",
            tokens::TEXT_SECONDARY,
        ),
        ChildOf(list),
    ));
    let grid = commands
        .spawn((
            Node {
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                row_gap: px(4.0),
                ..Default::default()
            },
            ChildOf(list),
        ))
        .id();
    let grouped: BTreeSet<&str> = bevy_features::GROUPS
        .iter()
        .map(|group| group.feature)
        .collect();
    for name in catalog.names().filter(|name| !grouped.contains(name)) {
        let cell = commands
            .spawn((
                Node {
                    width: percent(50),
                    ..Default::default()
                },
                ChildOf(grid),
            ))
            .id();
        spawn_toggle(
            commands,
            cell,
            name.to_string(),
            name,
            chosen,
            catalog,
            false,
        );
    }
}

/// Apply a checkbox change to the dialog's choice, then show what it turned
/// on or off with it.
fn on_feature_toggled(
    change: On<ValueChange<bool>>,
    toggles: Query<(
        Entity,
        &BevyFeatureToggle,
        Has<Checked>,
        Has<InteractionDisabled>,
    )>,
    mut notes: Query<(&BevyFeatureNote, &mut Text, &mut Node)>,
    state: Option<ResMut<BevyFeaturesDialog>>,
    mut commands: Commands,
) -> Result {
    let Ok((_, toggle, _, _)) = toggles.get(change.source) else {
        return Ok(());
    };
    let Some(mut state) = state else {
        return Ok(());
    };
    let state = &mut *state;
    if state.catalog == CatalogState::Reading {
        return Ok(());
    }
    let Some(chosen) = &state.chosen else {
        return Ok(());
    };
    let catalog = shown(&state.catalog, &state.new_game);
    if chosen.state(&toggle.feature, catalog).is_locked() {
        return Ok(());
    }
    let chosen = chosen.with(&toggle.feature, change.value, catalog);
    for (entity, toggle, checked, disabled) in &toggles {
        let feature = chosen.state(&toggle.feature, catalog);
        if feature.is_on() != checked {
            set_marker_if_alive::<Checked>(&mut commands, entity, feature.is_on());
        }
        if feature.is_locked() != disabled {
            set_marker_if_alive::<InteractionDisabled>(&mut commands, entity, feature.is_locked());
        }
    }
    for (note, mut text, mut node) in &mut notes {
        let line = chosen.state(&note.0, catalog).note().unwrap_or_default();
        let display = if line.is_empty() {
            Display::None
        } else {
            Display::Flex
        };
        if text.0 != line {
            text.0 = line;
        }
        if node.display != display {
            node.display = display;
        }
    }
    state.chosen = Some(chosen);
    Ok(())
}

/// Open or close the full feature list.
fn on_all_features_toggled(
    change: On<ValueChange<bool>>,
    toggles: Query<(), With<AllBevyFeaturesToggle>>,
    mut lists: Query<&mut Node, With<AllBevyFeaturesList>>,
    mut commands: Commands,
) -> Result {
    if !toggles.contains(change.source) {
        return Ok(());
    }
    if change.value {
        commands.entity(change.source).insert(Checked);
    } else {
        commands.entity(change.source).remove::<Checked>();
    }
    let mut list = lists.single_mut()?;
    list.display = if change.value {
        Display::Flex
    } else {
        Display::None
    };
    Ok(())
}

/// Save the dialog's choice through `project.set_bevy_features`, saying
/// whether it was written.
fn save_call(world: &mut World, chosen: &BevyFeatures) -> Result<bool> {
    let listed = chosen
        .features
        .iter()
        .cloned()
        .collect::<Vec<_>>()
        .join(",");
    let result = world
        .operator("project.set_bevy_features")
        .param("features", listed)
        .param("default_features", chosen.default_features)
        .call()?;
    Ok(result == OperatorResult::Finished)
}

fn build_running(world: &World, root: &Path) -> bool {
    world
        .get_non_send::<crate::pie::PieSession>()
        .is_some_and(|session| {
            matches!(
                session.builds.get(root),
                Some(crate::pie::BuildState::Running { .. })
            )
        })
}

/// Save the choice of the dialog `dialog`, which is going down, and rebuild
/// after when `rebuild`. A save that does not happen puts the dialog back.
fn save(
    dialog: Entity,
    state: Option<ResMut<BevyFeaturesDialog>>,
    commands: &mut Commands,
    rebuild: bool,
) {
    let Some(mut state) = state else {
        return;
    };
    if state.dialog != Some(dialog) {
        return;
    }
    state.dialog = None;
    state.slot = None;
    let Some(chosen) = state.chosen.clone() else {
        commands.remove_resource::<BevyFeaturesDialog>();
        commands.remove_resource::<BevyFeaturesReading>();
        return;
    };
    commands.queue(move |world: &mut World| -> Result {
        if !save_call(world, &chosen)? {
            if let Some(mut state) = world.get_resource_mut::<BevyFeaturesDialog>() {
                if state.error.is_none() {
                    state.error = Some("Bevy features were not saved.".to_string());
                }
                state.reopen = true;
            }
            return Ok(());
        }
        let root = world
            .remove_resource::<BevyFeaturesDialog>()
            .map(|state| state.root);
        world.remove_resource::<BevyFeaturesReading>();
        let Some(root) = root.filter(|_| rebuild) else {
            return Ok(());
        };
        if build_running(world, &root) {
            crate::status_bar::notify_info(
                world,
                "Bevy features saved. A build is already running; rebuild once it finishes to use them.",
            );
            return Ok(());
        }
        if world.operator("project.build").call()? != OperatorResult::Finished {
            crate::status_bar::notify_error(world, "Bevy features saved, but the rebuild did not start.");
        }
        Ok(())
    });
}

fn save_from_dialog(
    action: On<DialogActionEvent>,
    state: Option<ResMut<BevyFeaturesDialog>>,
    mut commands: Commands,
) {
    save(action.entity, state, &mut commands, false);
}

fn save_and_rebuild_from_dialog(
    action: On<DialogSecondaryActionEvent>,
    state: Option<ResMut<BevyFeaturesDialog>>,
    mut commands: Commands,
) {
    save(action.entity, state, &mut commands, true);
}

fn close_dialog(
    dismiss: On<DialogDismissEvent>,
    state: Option<Res<BevyFeaturesDialog>>,
    mut commands: Commands,
) {
    if state.is_some_and(|state| state.dialog == Some(dismiss.entity)) {
        commands.remove_resource::<BevyFeaturesDialog>();
        commands.remove_resource::<BevyFeaturesReading>();
    }
}

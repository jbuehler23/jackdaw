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
    DialogActionEvent, DialogButton, DialogChildrenSlot, DialogChoice, DialogChoices,
    DialogDismissEvent, DialogSecondaryActionEvent, EditorDialog, OpenDialogEvent,
};
use jackdaw_feathers::tokens;
use jackdaw_feathers::utils::set_marker_if_alive;
use jackdaw_project_build::bevy_features::{
    self, BevyCatalog, BevyFeatures, BevyFeaturesError, BevyManifest, FeatureGroup, ProjectBevy,
};

const DIALOG_TITLE: &str = "Bevy Features";

const REREAD_NOTE: &str = "Cargo.toml changed on disk, so it was read again with your choice kept. Save again to write it.";

pub struct ProjectBevyFeaturesPlugin;

impl Plugin for ProjectBevyFeaturesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<BevyFeaturesReader>()
            .add_systems(
                Update,
                (
                    bind_dialog.run_if(dialog_wanted),
                    finish_reading.run_if(resource_exists::<BevyFeaturesReading>),
                    reopen_after_failed_save.run_if(resource_exists::<BevyFeaturesDialog>),
                    sync_save_buttons.run_if(resource_exists::<BevyFeaturesDialog>),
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

/// How the dialog reads a project's manifest and its Bevy's features, off
/// the main thread. [`ProjectBevy::load`] unless replaced.
#[derive(Resource, Clone, Copy)]
pub struct BevyFeaturesReader(pub fn(&Path) -> ProjectBevy);

impl Default for BevyFeaturesReader {
    fn default() -> Self {
        Self(ProjectBevy::load)
    }
}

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
    /// Read the project again on reopening, keeping `chosen`.
    reread: bool,
    keep_choice: bool,
}

impl BevyFeaturesDialog {
    /// Why the choice cannot be saved now, if it cannot.
    fn unsaveable(&self) -> Option<String> {
        match &self.catalog {
            CatalogState::Reading => {
                return Some("the project's Bevy features are still being read".to_string());
            }
            CatalogState::Failed(reason) => return Some(reason.clone()),
            CatalogState::Ready(_) => {}
        }
        match &self.manifest {
            Some(Ok(_)) => None,
            Some(Err(error)) => Some(error.clone()),
            None => Some("the project's Cargo.toml is still being read".to_string()),
        }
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
                   game uses them from its next build. While the Bevy Features dialog is open, \
                   names its Bevy lacks are refused.",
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
    let written = match dialog.as_deref() {
        Some(dialog) => write_from_dialog(dialog, &features),
        None => BevyManifest::for_project(root).and_then(|manifest| manifest.write(&features)),
    };
    if let Err(error) = written {
        let message = format!("Bevy features not changed: {error}");
        if let Some(dialog) = dialog.as_mut() {
            dialog.reread = matches!(error, BevyFeaturesError::Changed(_));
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

/// Write `wanted` through the manifest as `dialog` read it, so a file
/// changed since is refused, with names the project's Bevy lacks refused.
fn write_from_dialog(
    dialog: &BevyFeaturesDialog,
    wanted: &BevyFeatures,
) -> Result<(), BevyFeaturesError> {
    if let Some(reason) = dialog.unsaveable() {
        return Err(BevyFeaturesError::Metadata(reason));
    }
    if let CatalogState::Ready(catalog) = &dialog.catalog {
        let unknown = catalog.unknown(&wanted.features);
        if !unknown.is_empty() {
            return Err(BevyFeaturesError::Unknown(unknown));
        }
    }
    match &dialog.manifest {
        Some(Ok(manifest)) => manifest.write(wanted),
        Some(Err(error)) => Err(BevyFeaturesError::Metadata(error.clone())),
        None => Err(BevyFeaturesError::Metadata(
            "the project's Cargo.toml is still being read".to_string(),
        )),
    }
}

fn dialog_event() -> OpenDialogEvent {
    OpenDialogEvent::new(DIALOG_TITLE, "Save")
        .with_secondary_action("Save and Rebuild")
        .with_description(bevy_features::REBUILD_NOTE)
        .with_max_width(px(640))
}

fn start_reading(commands: &mut Commands, reader: BevyFeaturesReader, root: PathBuf) {
    let read = reader.0;
    let task = AsyncComputeTaskPool::get().spawn(async move { read(&root) });
    commands.insert_resource(BevyFeaturesReading(task));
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
    reader: Res<BevyFeaturesReader>,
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
    let state = BevyFeaturesDialog {
        root: root.clone(),
        dialog: Some(dialog),
        slot: Some(slot),
        manifest: None,
        chosen: None,
        catalog: CatalogState::Reading,
        error: None,
        reopen: false,
        reread: false,
        keep_choice: false,
    };
    draw(&mut commands, slot, &state);
    commands.insert_resource(state);
    start_reading(&mut commands, *reader, root);
}

fn finish_reading(
    mut reading: ResMut<BevyFeaturesReading>,
    state: Option<ResMut<BevyFeaturesDialog>>,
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
        Ok(catalog) => CatalogState::Ready(catalog),
        Err(error) => CatalogState::Failed(error.to_string()),
    };
    let read = manifest
        .as_ref()
        .ok()
        .and_then(|manifest| manifest.features().ok());
    if !(state.keep_choice && state.chosen.is_some()) {
        state.chosen = read;
    }
    state.keep_choice = false;
    state.manifest = Some(manifest.map_err(|error| error.to_string()));
    if let Some(slot) = state.slot
        && state.dialog.is_some()
    {
        draw(&mut commands, slot, &state);
    }
}

/// Put the dialog back up, with its choice and the error, after a save that
/// did not happen, reading the project again when its manifest changed. A
/// dialog for a project that is no longer open is dropped.
fn reopen_after_failed_save(
    mut state: ResMut<BevyFeaturesDialog>,
    project: Option<Res<crate::project::ProjectRoot>>,
    dialogs: Query<(), With<EditorDialog>>,
    reader: Res<BevyFeaturesReader>,
    mut commands: Commands,
) {
    if !state.reopen {
        return;
    }
    if project.is_none_or(|project| project.root != state.root) {
        commands.remove_resource::<BevyFeaturesDialog>();
        commands.remove_resource::<BevyFeaturesReading>();
        return;
    }
    if !dialogs.is_empty() {
        return;
    }
    state.reopen = false;
    if state.reread {
        state.reread = false;
        state.keep_choice = true;
        state.manifest = None;
        state.catalog = CatalogState::Reading;
        state.error = Some(REREAD_NOTE.to_string());
        start_reading(&mut commands, *reader, state.root.clone());
    }
    commands.trigger(dialog_event());
}

/// Save and Save and Rebuild are on only while the choice can be written.
fn sync_save_buttons(
    state: Res<BevyFeaturesDialog>,
    buttons: Query<(Entity, &DialogButton, Has<InteractionDisabled>)>,
    parents: Query<&ChildOf>,
    mut commands: Commands,
) {
    let Some(dialog) = state.dialog else {
        return;
    };
    let disabled = state.unsaveable().is_some();
    for (entity, button, is_disabled) in &buttons {
        let saves = matches!(button.0, DialogChoice::Action | DialogChoice::Secondary);
        if saves
            && is_disabled != disabled
            && parents
                .iter_ancestors(entity)
                .any(|ancestor| ancestor == dialog)
        {
            set_marker_if_alive::<InteractionDisabled>(&mut commands, entity, disabled);
        }
    }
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
                "The project's Bevy features could not be read: {reason}. They cannot be changed here until they can."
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
    let CatalogState::Ready(catalog) = &state.catalog else {
        return;
    };
    let Some(chosen) = &state.chosen else {
        return;
    };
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
        spawn_group_row(commands, groups, group, chosen, catalog);
    }
    spawn_all_features(commands, slot, chosen, catalog);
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
    if state.is_locked() {
        checkbox.insert(InteractionDisabled);
    }
}

fn spawn_group_row(
    commands: &mut Commands,
    parent: Entity,
    group: FeatureGroup,
    chosen: &BevyFeatures,
    catalog: &BevyCatalog,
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
        spawn_toggle(commands, cell, name.to_string(), name, chosen, catalog);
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
    let CatalogState::Ready(catalog) = &state.catalog else {
        return Ok(());
    };
    let Some(chosen) = &state.chosen else {
        return Ok(());
    };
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
    let root = state.root.clone();
    commands.queue(move |world: &mut World| -> Result {
        let open = world
            .get_resource::<crate::project::ProjectRoot>()
            .is_some_and(|project| project.root == root);
        if !open {
            world.remove_resource::<BevyFeaturesDialog>();
            world.remove_resource::<BevyFeaturesReading>();
            return Ok(());
        }
        if !save_call(world, &chosen)? {
            if let Some(mut state) = world.get_resource_mut::<BevyFeaturesDialog>() {
                if state.error.is_none() {
                    state.error = Some("Bevy features were not saved.".to_string());
                }
                state.reopen = true;
            }
            return Ok(());
        }
        world.remove_resource::<BevyFeaturesDialog>();
        world.remove_resource::<BevyFeaturesReading>();
        if !rebuild {
            return Ok(());
        }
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

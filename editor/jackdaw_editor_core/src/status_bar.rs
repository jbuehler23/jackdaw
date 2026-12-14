use bevy::prelude::*;
use bevy::time::common_conditions::on_timer;
use jackdaw_feathers::status_bar::{StatusBarCenter, StatusBarLeft, StatusBarRight};

use crate::{
    EditorEntity,
    active_tool::ActiveTool,
    brush::{BrushEditMode, EditMode},
    build_status::{BuildState, BuildStatus},
    draw_brush::DrawBrushState,
    gizmos::{GizmoAxis, GizmoSpace},
    modal_transform::{ModalOp, ModalTransformState},
    numeric_transform::NumericTransformState,
    pie::{PlayPhase, PlayStatus},
    scene_io::SceneFilePath,
};

/// Git branch + short commit hash, read once at startup.
#[derive(Resource, Default)]
pub struct GitInfo {
    pub display: String,
}

/// How long a [`StatusNotice`] stays in front of the user, in seconds.
const NOTICE_SECONDS: f32 = 6.0;

/// A short-lived message about something the editor refused to do, or did only
/// in part. Takes over the status bar's right slot for a few seconds; the log
/// carries the detail.
#[derive(Resource, Default)]
pub struct StatusNotice {
    text: String,
    error: bool,
    remaining: f32,
}

impl StatusNotice {
    fn set(&mut self, text: String, error: bool) {
        self.text = text;
        self.error = error;
        self.remaining = NOTICE_SECONDS;
    }

    /// Whether a notice is currently showing.
    pub fn is_active(&self) -> bool {
        self.remaining > 0.0 && !self.text.is_empty()
    }

    /// What the status bar is currently showing, if anything.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Put a line about something the editor did in front of the user.
    pub fn show(&mut self, text: impl Into<String>) {
        self.set(text.into(), false);
    }
}

/// The long operations the editor is in the middle of, named in the footer for
/// as long as they run.
///
/// A [`StatusNotice`] is a line about something already done and ages out; a
/// phase is what is happening now and stays until whoever began it says it is
/// over. Opening a project runs several at once, so each names itself under a
/// key of its own and the footer shows the one begun most recently, which is
/// what the editor has most recently turned to; when that one ends the footer
/// falls back to whatever is still going. A bake or an export names itself the
/// same way.
#[derive(Resource, Default)]
pub struct EditorPhase {
    running: Vec<(&'static str, String)>,
}

impl EditorPhase {
    /// Name what `owner` is busy with, replacing what it named before.
    pub fn begin(&mut self, owner: &'static str, what: impl Into<String>) {
        let what = what.into();
        match self.running.iter_mut().find(|(key, _)| *key == owner) {
            Some((_, named)) => *named = what,
            None => self.running.push((owner, what)),
        }
    }

    /// Say that what `owner` was doing is over.
    pub fn finish(&mut self, owner: &'static str) {
        self.running.retain(|(key, _)| *key != owner);
    }

    /// What the footer names: the phase begun most recently that is still
    /// running.
    pub fn current(&self) -> Option<&str> {
        self.running.last().map(|(_, named)| named.as_str())
    }

    /// Every phase still running, in the order they began. What the footer has
    /// room for is one of them; this is all of them.
    pub fn running(&self) -> impl Iterator<Item = &str> {
        self.running.iter().map(|(_, named)| named.as_str())
    }
}

/// Name what the editor is busy with, from a path that holds the whole world.
pub fn begin_phase(world: &mut World, owner: &'static str, what: impl Into<String>) {
    if let Some(mut phase) = world.get_resource_mut::<EditorPhase>() {
        phase.begin(owner, what);
    }
}

/// Say that the phase `owner` began is over.
pub fn finish_phase(world: &mut World, owner: &'static str) {
    if let Some(mut phase) = world.get_resource_mut::<EditorPhase>() {
        phase.finish(owner);
    }
}

/// Put a refusal in front of the user: the editor did not do what was asked.
pub fn notify_error(world: &mut World, text: impl Into<String>) {
    notify(world, text.into(), true);
}

/// Put a note about something the editor did in front of the user.
pub fn notify_info(world: &mut World, text: impl Into<String>) {
    notify(world, text.into(), false);
}

/// Put a partial result in front of the user: it did some of what was asked.
pub fn notify_warn(world: &mut World, text: impl Into<String>) {
    notify(world, text.into(), false);
}

fn notify(world: &mut World, text: String, error: bool) {
    // The launcher has no status bar, and tests build worlds without one, so
    // a missing resource is not an error.
    if let Some(mut notice) = world.get_resource_mut::<StatusNotice>() {
        notice.set(text, error);
    }
}

/// Age the current notice out. Real time rather than virtual: a paused or
/// slowed scene must not freeze a message about the editor on screen.
fn tick_status_notice(time: Res<Time<Real>>, mut notice: ResMut<StatusNotice>) {
    if notice.remaining <= 0.0 {
        return;
    }
    notice.remaining = (notice.remaining - time.delta_secs()).max(0.0);
    if notice.remaining == 0.0 {
        notice.text.clear();
    }
}

pub struct StatusBarPlugin;

impl Plugin for StatusBarPlugin {
    fn build(&self, app: &mut App) {
        // Read git info once at startup
        let git_display = read_git_info();
        app.insert_resource(GitInfo {
            display: git_display,
        });
        app.init_resource::<StatusNotice>();
        app.init_resource::<EditorPhase>();
        app.add_systems(
            Update,
            (
                update_status_left,
                hide_idle_readouts_during_play,
                update_status_center,
                update_status_inspected,
                tick_status_notice,
                update_status_right,
                align_status_right,
                update_scene_stats.run_if(on_timer(SCENE_STATS_REFRESH)),
                update_build_bar,
            )
                .chain()
                .run_if(in_state(crate::AppState::Editor)),
        );
        // Click observer on `StatusBarRight` so a Ready / Failed
        // build indicator becomes interactive (Reload / open log).
        // Attached on every entry into the editor; the launcher's
        // status bar is rebuilt across project re-opens, so this
        // catches each fresh entity. The build-progress bar is
        // spawned alongside it, hidden until a build runs.
        app.add_systems(OnEnter(crate::AppState::Editor), spawn_build_bar);
    }
}

fn read_git_info() -> String {
    let branch = jackdaw_env::without_console_window(&mut std::process::Command::new("git"))
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let hash = jackdaw_env::without_console_window(&mut std::process::Command::new("git"))
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if branch.is_empty() {
        String::new()
    } else {
        format!("{branch} ({hash})")
    }
}

fn update_status_left(
    git_info: Res<GitInfo>,
    mut text_query: Query<&mut Text, With<StatusBarLeft>>,
) {
    // Git info is static, only set once
    let Ok(mut text) = text_query.single_mut() else {
        return;
    };
    if text.0.is_empty() && !git_info.display.is_empty() {
        text.0 = git_info.display.clone();
    }
}

fn update_status_center(
    scene_path: Res<SceneFilePath>,
    scenes: Option<Res<crate::scenes::Scenes>>,
    project: Option<Res<crate::project::ProjectRoot>>,
    play: Option<Res<PlayStatus>>,
    mut had_project: Local<bool>,
    mut text_query: Query<&mut Text, With<StatusBarCenter>>,
) {
    let had = std::mem::replace(&mut *had_project, project.is_some());
    let project_changed = project.as_ref().is_some_and(Res::is_changed) || had != project.is_some();
    if !scene_path.is_changed()
        && !scenes.as_ref().is_some_and(Res::is_changed)
        && !project_changed
        && !play.as_ref().is_some_and(Res::is_changed)
    {
        return;
    }
    let Ok(mut text) = text_query.single_mut() else {
        return;
    };

    let version = env!("CARGO_PKG_VERSION");
    let dirty = scenes
        .as_ref()
        .and_then(|scenes| scenes.tabs.get(scenes.active))
        .is_some_and(|tab| tab.dirty);
    let dirty_marker = if dirty { "*" } else { "" };
    let path_str = scene_path
        .path
        .as_deref()
        .map(|p| {
            let assets = project.as_ref().map(|project| project.assets_dir());
            format!(" | {dirty_marker}{}", scene_label(p, assets.as_deref()))
        })
        .unwrap_or_else(|| {
            if dirty {
                " | *Unsaved".to_string()
            } else {
                String::new()
            }
        });

    let lead = play
        .as_deref()
        .and_then(play_line)
        .unwrap_or_else(|| format!("Jackdaw v{version}"));
    text.0 = format!("{lead}{path_str}");
}

/// What the footer leads with while Play is under way, in place of the
/// editor version: the phase, and the run configuration when it has a name.
pub(crate) fn play_line(play: &PlayStatus) -> Option<String> {
    let phase = match play.phase {
        PlayPhase::Stopped => return None,
        PlayPhase::Building => "Building",
        PlayPhase::Playing => "Playing",
        PlayPhase::Paused => "Paused",
    };
    Some(match play.config.as_deref() {
        Some(config) => format!("{phase}: {config}"),
        None => phase.to_string(),
    })
}

/// Hide the footer's idle readouts, the left-hand "Ready" and the remote
/// connection indicator, while Play is under way.
fn hide_idle_readouts_during_play(
    play: Res<PlayStatus>,
    added_left: Query<(), Added<StatusBarLeft>>,
    added_slot: Query<(), Added<crate::remote_mode::ConnectionIndicatorSlot>>,
    mut readouts: Query<
        &mut Visibility,
        Or<(
            With<StatusBarLeft>,
            With<crate::remote_mode::ConnectionIndicatorSlot>,
        )>,
    >,
) {
    if !play.is_changed() && added_left.is_empty() && added_slot.is_empty() {
        return;
    }
    let wanted = if play.phase == PlayPhase::Stopped {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    for mut visibility in &mut readouts {
        if *visibility != wanted {
            *visibility = wanted;
        }
    }
}

/// A scene as the footer names it: under the assets folder when it is there,
/// by its file name when it is not, so the footer stays one line.
fn scene_label(path: &str, assets: Option<&std::path::Path>) -> String {
    let path = std::path::Path::new(path);
    assets
        .and_then(|assets| path.strip_prefix(assets).ok())
        .or_else(|| path.file_name().map(std::path::Path::new))
        .unwrap_or(path)
        .display()
        .to_string()
}

/// Marker on the slot naming what the inspector is showing.
#[derive(Component)]
pub struct StatusBarInspected;

/// Say whether the inspector is on an entity or on a file, and which one, so
/// clicking a file in the Project window and clicking an entity in the
/// outliner are told apart at a glance.
fn update_status_inspected(
    inspectors: Query<&crate::inspector::InspectorTarget, With<crate::inspector::Inspector>>,
    files: Query<&crate::inspector::file_card::SelectedFile>,
    definitions: Query<&crate::definition_assets::DefinitionAssetEdit>,
    names: Query<&Name>,
    mut slots: Query<&mut Text, With<StatusBarInspected>>,
) {
    let Ok(mut text) = slots.single_mut() else {
        return;
    };
    let line = inspectors
        .iter()
        .next()
        .map(|target| target.0)
        .map(|entity| {
            if let Ok(file) = files.get(entity) {
                let name = file
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                return format!("File: {name}");
            }
            if let Ok(definition) = definitions.get(entity) {
                return format!("File: {}", definition.name);
            }
            match names.get(entity) {
                Ok(name) => format!("Entity: {name}"),
                Err(_) => "Entity".to_string(),
            }
        })
        .unwrap_or_default();
    if text.0 != line {
        text.0 = line;
    }
}

/// Marker for the scene stats text in the hierarchy panel footer.
#[derive(Component)]
pub struct SceneStatsText;

/// The slot holding [`StatusBarCenter`], which gives up room before the right
/// side does.
#[derive(Component)]
pub struct StatusBarCenterSlot;

/// The fixed-width clipped box holding [`StatusBarRight`].
#[derive(Component)]
pub struct StatusBarRightBox;

/// Pin the right-hand slot's text to the edge worth keeping: a build line ends
/// in the crate count, so it is pinned right; a notice, a phase or a failed
/// build opens by naming its subject, so it is pinned left and loses its end
/// instead.
fn align_status_right(
    notice: Res<StatusNotice>,
    phase: Res<EditorPhase>,
    progress: Option<Res<crate::progress::EditorProgress>>,
    build_status: Res<BuildStatus>,
    mut boxes: Query<&mut Node, With<StatusBarRightBox>>,
) {
    let busy =
        phase.current().is_some() || progress.is_some_and(|progress| progress.current().is_some());
    let failed = matches!(build_status.state, BuildState::Failed { .. });
    let wanted = if notice.is_active() || busy || failed {
        JustifyContent::FlexStart
    } else {
        JustifyContent::FlexEnd
    };
    for mut node in &mut boxes {
        if node.justify_content != wanted {
            node.justify_content = wanted;
        }
    }
}

fn update_status_right(
    mode: Res<ActiveTool>,
    space: Res<GizmoSpace>,
    modal: Res<ModalTransformState>,
    edit_mode: Res<EditMode>,
    draw_state: Res<DrawBrushState>,
    tool_status: Res<jackdaw_api_internal::tools::ToolStatus>,
    tile_hover: Res<crate::tile_mode::TileHoverReadout>,
    tile_mode: Res<crate::tile_mode::TileEditMode>,
    build_status: Res<BuildStatus>,
    numeric: Res<NumericTransformState>,
    notice: Res<StatusNotice>,
    phase: Res<EditorPhase>,
    progress: Option<Res<crate::progress::EditorProgress>>,
    play: Option<Res<PlayStatus>>,
    mut text_query: Query<(&mut Text, &mut TextColor), With<StatusBarRight>>,
) {
    // A phase says what the editor is doing right now, so it outranks the tool
    // and the build line; a notice is a refusal the user still has to read, so
    // it outranks the phase.
    let current = progress
        .as_ref()
        .and_then(|progress| progress.current())
        .map(crate::progress::TaskProgress::label)
        .or_else(|| phase.current().map(str::to_string));
    if !notice.is_active()
        && let Some(current) = current
        && let Ok((mut text, mut color)) = text_query.single_mut()
    {
        // A phase names a count that ticks down, so this runs every frame of a
        // load; only a line that actually changed is worth relaying out.
        if text.0 != current {
            text.0 = current;
        }
        color.0 = jackdaw_feathers::tokens::TEXT_SECONDARY;
        return;
    }
    if notice.is_active() {
        if let Ok((mut text, mut color)) = text_query.single_mut() {
            text.0 = notice.text.clone();
            color.0 = if notice.error {
                jackdaw_feathers::tokens::TEXT_ERROR
            } else {
                jackdaw_feathers::tokens::TEXT_WARNING
            };
        }
        return;
    }
    // The build-progress states (`Building` / `Ready` / `Failed`)
    // need to re-render every frame because the `progress` Arc is
    // mutated by the cargo reader thread (no `is_changed`
    // observation available on data outside the ECS) and because
    // `Ready` is what the click observer reacts to. The other
    // status sources are change-detected to keep this cheap when
    // no build is active. Builds typically happen pre-editor (the
    // launcher's modal renders them); this footer rendering covers
    // any build that fires while the user is already in the editor
    // (e.g., a future file-watch / user-triggered rebuild).
    let build_active = !matches!(
        build_status.state,
        BuildState::Idle | BuildState::Blocked { .. }
    );
    if !build_active
        && !mode.is_changed()
        && !space.is_changed()
        && !modal.is_changed()
        && !edit_mode.is_changed()
        && !draw_state.is_changed()
        // An expired notice or a finished phase has to be painted over.
        && !notice.is_changed()
        && !phase.is_changed()
        && !numeric.is_changed()
        && !tile_hover.is_changed()
        && !tile_mode.is_changed()
        && !play.as_ref().is_some_and(Res::is_changed)
    {
        return;
    }
    let playing = play
        .as_ref()
        .is_some_and(|play| play.phase != PlayPhase::Stopped);
    let Ok((mut text, mut color)) = text_query.single_mut() else {
        return;
    };

    match &build_status.state {
        BuildState::Building { progress, .. } => {
            let (current, done, waiting) = progress
                .lock()
                .map(|g| {
                    (
                        g.current_crate.clone(),
                        g.artifacts_done,
                        g.waiting_for_build_lock,
                    )
                })
                .unwrap_or((None, 0, false));
            text.0 = crate::build_panel::building_label(current, done, waiting);
            color.0 = jackdaw_feathers::tokens::TEXT_SECONDARY;
            return;
        }
        // The game it built is running; the footer says so in the middle.
        BuildState::Ready { .. } if playing => {
            color.0 = jackdaw_feathers::tokens::TEXT_SECONDARY;
        }
        BuildState::Ready { components, .. } => {
            text.0 = if let Some(outcome) = &build_status.outcome {
                outcome.clone()
            } else if *components == 0 {
                "Project built".to_string()
            } else {
                format!("Project built - {components} components")
            };
            color.0 = jackdaw_feathers::tokens::TEXT_SUCCESS;
            return;
        }
        BuildState::Failed { .. } => {
            text.0 = match &build_status.outcome {
                Some(outcome) => format!("Build failed - {outcome}"),
                None => "Build failed - click for log".to_string(),
            };
            color.0 = jackdaw_feathers::tokens::TEXT_ERROR;
            return;
        }
        // Sticky, so it must not take the footer over permanently: the
        // Build panel auto-focuses with the reason, and the footer goes
        // back to reporting the active tool.
        BuildState::Blocked { .. } | BuildState::Idle => {
            color.0 = jackdaw_feathers::tokens::TEXT_SECONDARY;
            // Fall through to the existing gizmo / edit-mode
            // rendering below.
        }
    }

    // Numeric transform entry takes priority while active: show the tool,
    // the constrained axis, and the number typed so far.
    if let Some(axis) = numeric.axis {
        let tool_str = match *mode {
            ActiveTool::Select => "Select",
            ActiveTool::Translate => "Translate",
            ActiveTool::Rotate => "Rotate",
            ActiveTool::Scale => "Scale",
        };
        let axis_str = match axis {
            GizmoAxis::X => "X",
            GizmoAxis::Y => "Y",
            GizmoAxis::Z => "Z",
            GizmoAxis::Uniform => "",
        };
        text.0 = format!("{tool_str} {axis_str}: {}", numeric.input);
        color.0 = jackdaw_feathers::tokens::TEXT_ACCENT;
        return;
    }

    // Show draw brush mode status
    if draw_state.active.is_some() {
        text.0 = "Draw Brush".to_string();
        return;
    }

    if let Some(status) = &tool_status.0 {
        text.0 = status.clone();
        return;
    }

    if tile_mode.map.is_some() {
        let tool = tile_mode.tool.label();
        text.0 = match &tile_hover.0 {
            Some(readout) => format!("{tool} | {readout}"),
            None => tool.to_string(),
        };
        return;
    }

    if let Some(readout) = &tile_hover.0 {
        text.0 = readout.clone();
        return;
    }

    // Show brush edit mode info
    if let EditMode::BrushEdit(sub_mode) = *edit_mode {
        let sub_str = match sub_mode {
            BrushEditMode::Face => "Face",
            BrushEditMode::Vertex => "Vertex",
            BrushEditMode::Edge => "Edge",
            BrushEditMode::Clip => "Clip",
            BrushEditMode::Knife => "Knife",
        };
        text.0 = format!("Edit: {sub_str}");
        return;
    }

    // Show modal operation info when active
    if let Some(ref active) = modal.active {
        let op_str = match active.op {
            ModalOp::Grab => "Grab",
            ModalOp::Rotate => "Rotate",
            ModalOp::Scale => "Scale",
        };
        text.0 = format!("{op_str} | LMB confirm, RMB cancel");
        return;
    }

    let mode_str = match *mode {
        ActiveTool::Select => "Select",
        ActiveTool::Translate => "Translate",
        ActiveTool::Rotate => "Rotate",
        ActiveTool::Scale => "Scale",
    };
    let space_str = match *space {
        GizmoSpace::World => "World",
        GizmoSpace::Local => "Local",
    };

    text.0 = format!("{mode_str} ({space_str})");
}

/// How often the hierarchy footer counts the scene again.
const SCENE_STATS_REFRESH: std::time::Duration = std::time::Duration::from_millis(500);

/// System to update the scene stats text in the hierarchy panel footer.
pub fn update_scene_stats(
    scene_entities: Query<Entity, (With<Transform>, Without<EditorEntity>)>,
    meshes: Query<(), (With<Mesh3d>, Without<EditorEntity>)>,
    point_lights: Query<(), (With<PointLight>, Without<EditorEntity>)>,
    dir_lights: Query<(), (With<DirectionalLight>, Without<EditorEntity>)>,
    spot_lights: Query<(), (With<SpotLight>, Without<EditorEntity>)>,
    cameras: Query<(), (With<Camera3d>, Without<EditorEntity>)>,
    mut text_query: Query<&mut Text, With<SceneStatsText>>,
) {
    let Ok(mut text) = text_query.single_mut() else {
        return;
    };

    let total = scene_entities.iter().count();
    let mesh_count = meshes.iter().count();
    let light_count =
        point_lights.iter().count() + dir_lights.iter().count() + spot_lights.iter().count();
    let camera_count = cameras.iter().count();

    let new_text = format!(
        "{total} entities  {mesh_count} meshes  {light_count} lights  {camera_count} cameras"
    );
    if text.0 != new_text {
        text.0 = new_text;
    }
}

/// Height of the footer build-progress bar.
const BUILD_BAR_HEIGHT: f32 = 3.0;
/// Width of the sliding segment in the indeterminate animation, in percent.
const BUILD_BAR_SEGMENT: f32 = 22.0;
/// Seconds for one back-and-forth of the indeterminate segment.
const BUILD_BAR_CYCLE: f32 = 1.4;

/// Track (background) of the footer build-progress bar. A thin full-width
/// loading bar flush along the window's bottom edge.
#[derive(Component)]
struct BuildBarTrack;

/// Fill of the footer build-progress bar. Absolutely positioned so it can
/// either fill from the left (determinate) or slide (indeterminate).
#[derive(Component)]
struct BuildBarFill;

/// Spawn the build-progress bar once on entering the editor, hidden.
/// `update_build_bar` shows and drives it while a build runs.
fn spawn_build_bar(mut commands: Commands) {
    commands.spawn((
        BuildBarTrack,
        Node {
            position_type: PositionType::Absolute,
            bottom: Val::Px(0.0),
            left: Val::Px(0.0),
            width: Val::Percent(100.0),
            height: Val::Px(BUILD_BAR_HEIGHT),
            overflow: Overflow::clip(),
            ..default()
        },
        BackgroundColor(jackdaw_feathers::tokens::PANEL_HEADER_BG),
        Visibility::Hidden,
        ZIndex(1000),
        children![(
            BuildBarFill,
            Node {
                position_type: PositionType::Absolute,
                left: Val::Percent(0.0),
                width: Val::Percent(0.0),
                height: Val::Percent(100.0),
                ..default()
            },
            BackgroundColor(jackdaw_feathers::tokens::TEXT_ACCENT),
        )],
    ));
}

/// Show the build bar while a build runs: fill from the left when a total
/// is known, or slide a segment back and forth otherwise (the redirected
/// project build has no reliable unit total). Between builds it fills with the
/// share of LOD groups whose detail is in while that is still coming. Hide it
/// when idle.
fn update_build_bar(
    time: Res<Time>,
    build_status: Res<BuildStatus>,
    refining: Option<Res<jackdaw_runtime::LiveLevelProgress>>,
    mut track: Query<&mut Visibility, With<BuildBarTrack>>,
    mut fill: Query<&mut Node, With<BuildBarFill>>,
) {
    let Ok(mut visibility) = track.single_mut() else {
        return;
    };
    let fraction = match &build_status.state {
        BuildState::Building { progress, .. } => progress.lock().ok().and_then(|g| g.fraction()),
        _ => match refining.as_deref() {
            Some(refining) if refining.groups > 0 && !refining.is_refined() => {
                Some(refining.refined as f32 / refining.groups as f32)
            }
            _ => {
                if *visibility != Visibility::Hidden {
                    *visibility = Visibility::Hidden;
                }
                return;
            }
        },
    };
    *visibility = Visibility::Visible;

    let Ok(mut node) = fill.single_mut() else {
        return;
    };
    match fraction {
        Some(f) => {
            node.left = Val::Percent(0.0);
            node.width = Val::Percent((f * 100.0).clamp(0.0, 100.0));
        }
        None => {
            // Triangle wave in [0, 1]: 0 at the ends, 1 at the midpoint, so
            // the segment eases to the right edge and back.
            let phase = (time.elapsed_secs() % BUILD_BAR_CYCLE) / BUILD_BAR_CYCLE;
            let sweep = 1.0 - (2.0 * phase - 1.0).abs();
            node.left = Val::Percent(sweep * (100.0 - BUILD_BAR_SEGMENT));
            node.width = Val::Percent(BUILD_BAR_SEGMENT);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::scene_label;

    #[test]
    fn a_scene_reads_from_the_assets_folder_and_one_outside_by_its_name() {
        let assets = Path::new("/home/me/game/assets");
        assert_eq!(
            scene_label("/home/me/game/assets/levels/one.bsn", Some(assets)),
            "levels/one.bsn"
        );
        assert_eq!(
            scene_label("/tmp/a/very/long/folder/gizmo01b.bsn", Some(assets)),
            "gizmo01b.bsn"
        );
        assert_eq!(scene_label("/tmp/x/gizmo.bsn", None), "gizmo.bsn");
    }

    #[test]
    fn during_play_the_footer_names_the_phase_and_the_run_when_it_has_a_name() {
        use super::{PlayPhase, PlayStatus, play_line};

        let status = |phase, config: Option<&str>| PlayStatus {
            phase,
            config: config.map(str::to_string),
        };
        assert_eq!(play_line(&status(PlayPhase::Stopped, Some("Client"))), None);
        for (phase, named, unnamed) in [
            (PlayPhase::Building, "Building: Client", "Building"),
            (PlayPhase::Playing, "Playing: Client", "Playing"),
            (PlayPhase::Paused, "Paused: Client", "Paused"),
        ] {
            assert_eq!(
                play_line(&status(phase, Some("Client"))).as_deref(),
                Some(named)
            );
            assert_eq!(play_line(&status(phase, None)).as_deref(), Some(unnamed));
        }
    }
}

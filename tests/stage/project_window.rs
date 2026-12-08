//! The Project window: one window over the project's files, where a click
//! selects a file into the inspector and the kind filter stands in for the
//! catalog listing that used to be a window of its own. A divider the user
//! drags splits the window between the folder tree and the file tiles.

use std::path::{Path, PathBuf};

use bevy::asset::{Asset, Assets};
use bevy::prelude::*;
use bevy::ui::UiGlobalTransform;
use bevy::ui_widgets::SplitPaneHandle;
use bevy::window::{PrimaryWindow, WindowResolution};
use jackdaw::project_window::{KindFilter, ProjectFileGrid, ProjectFolderTree, ProjectWindowState};
use jackdaw::test_input::SyntheticInput;
use jackdaw_api::prelude::*;
use jackdaw_api_internal::operator::{CallOperatorSettings, ExecutionContext};
use jackdaw_scene_types::PropertyValue;

use crate::util;
use crate::util::OperatorResultExt as _;

#[derive(Asset, Reflect, Clone, Default)]
#[reflect(Default)]
struct ItemDef {
    stack_size: u32,
}

const SCENE_BODY: &str = "#Town\nbevy_transform::components::transform::Transform\n";

fn item_kind() -> AssetKind {
    AssetKind::extension("item", "Item", ItemDef::type_path())
}

/// An editor over a project holding a material, an item and a scene, with the
/// Project window and the inspector both up.
fn editor_with_a_project() -> (App, tempfile::TempDir) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let content = tmp.path().join("assets/content");
    std::fs::create_dir_all(&content).expect("the content folder is made");
    std::fs::write(content.join("town.bsn"), SCENE_BODY).expect("the scene is written");
    let item_body = format!("#torch\n{} {{ stack_size: 4 }}\n", ItemDef::type_path());
    std::fs::write(
        content.join("torch.item.bsn"),
        jackdaw::asset_files::asset_file_text(ItemDef::type_path(), &item_body),
    )
    .expect("the item is written");

    let mut app = util::editor_test_app();
    app.init_asset::<ItemDef>();
    app.register_asset_reflect::<ItemDef>();
    app.register_type::<ItemDef>();
    app.world_mut()
        .insert_resource(jackdaw::project::ProjectRoot {
            root: tmp.path().to_path_buf(),
            config: default(),
        });
    app.world_mut()
        .resource_mut::<AssetKinds>()
        .register(item_kind());
    app.world_mut()
        .resource_mut::<NextState<jackdaw::AppState>>()
        .set(jackdaw::AppState::Editor);
    app.update();
    settle(&mut app);
    let mut trees = app
        .world_mut()
        .query_filtered::<(), With<ProjectFolderTree>>();
    assert_eq!(
        trees.iter(app.world()).count(),
        1,
        "the dock builds one Project window"
    );
    let mut inspectors = app
        .world_mut()
        .query_filtered::<(), With<jackdaw::inspector::Inspector>>();
    assert_eq!(
        inspectors.iter(app.world()).count(),
        1,
        "the dock builds one inspector"
    );
    (app, tmp)
}

fn settle(app: &mut App) {
    for _ in 0..8 {
        app.update();
    }
}

#[track_caller]
fn call(app: &mut App, id: &'static str, params: &[(&'static str, PropertyValue)]) {
    let mut call = app.world_mut().operator(id).settings(CallOperatorSettings {
        execution_context: ExecutionContext::Invoke,
        creates_history_entry: false,
    });
    for (key, value) in params {
        call = call.param(*key, value.clone());
    }
    let result = call.call().expect("the operator dispatched");
    assert_eq!(result, OperatorResult::Finished, "{id} did not finish");
    settle(app);
}

fn content_dir(tmp: &tempfile::TempDir) -> PathBuf {
    tmp.path().join("assets/content")
}

/// Every line of text on screen, so a card can be recognised by what it says.
fn lines(app: &mut App) -> Vec<String> {
    let mut texts = app.world_mut().query::<&Text>();
    texts.iter(app.world()).map(|text| text.0.clone()).collect()
}

fn shows(app: &mut App, wanted: &str) -> bool {
    lines(app).iter().any(|line| line.contains(wanted))
}

/// The names the tiles are showing, after the search and the kind filter.
fn tiles(app: &App) -> Vec<String> {
    app.world()
        .resource::<ProjectWindowState>()
        .entries
        .iter()
        .map(|entry| entry.file_name.clone())
        .collect()
}

/// Save a material through the operator that owns it, which is what writes its
/// file and puts it in the index.
fn save_material(app: &mut App, name: &'static str) -> PathBuf {
    let handle = app
        .world_mut()
        .resource_mut::<Assets<StandardMaterial>>()
        .add(StandardMaterial::default());
    app.world_mut()
        .resource_mut::<jackdaw::material_assets::MaterialRegistry>()
        .add(name.to_string(), handle.clone());
    app.world_mut()
        .insert_resource(jackdaw::material_preview::MaterialPreviewState {
            active_material: Some(handle),
            ..default()
        });
    call(app, "material.save", &[("material", name.into())]);
    let path = app
        .world()
        .resource::<jackdaw::asset_index::AssetIndex>()
        .iter()
        .find(|entry| entry.name() == name)
        .map(|entry| entry.path.clone())
        .expect("the material is indexed");
    app.world()
        .resource::<jackdaw::project::ProjectRoot>()
        .assets_dir()
        .join(path)
}

#[test]
fn selecting_a_material_file_shows_its_card_in_the_inspector() {
    let (mut app, _tmp) = editor_with_a_project();
    let material = save_material(&mut app, "slate");

    call(
        &mut app,
        "project.select",
        &[("path", material.to_string_lossy().into_owned().into())],
    );

    assert!(
        shows(&mut app, "slate (Material)"),
        "the inspector shows the material's card, got {:?}",
        lines(&mut app)
    );
}

#[test]
fn selecting_a_definition_file_shows_its_card_in_the_inspector() {
    let (mut app, tmp) = editor_with_a_project();
    let item = content_dir(&tmp).join("torch.item.bsn");

    call(
        &mut app,
        "project.select",
        &[("path", item.to_string_lossy().into_owned().into())],
    );

    assert!(
        shows(&mut app, "torch (Item)"),
        "the inspector shows the item's card, got {:?}",
        lines(&mut app)
    );
}

#[test]
fn a_scene_file_card_carries_the_button_that_opens_it() {
    let (mut app, tmp) = editor_with_a_project();
    let scene = content_dir(&tmp).join("town.bsn");
    let path = scene.to_string_lossy().into_owned();

    call(&mut app, "project.select", &[("path", path.clone().into())]);

    assert!(
        shows(&mut app, "Town"),
        "the card names the scene's root, got {:?}",
        lines(&mut app)
    );
    assert!(shows(&mut app, "Open"), "the card carries an Open button");

    let tabs_before = app.world().resource::<jackdaw::scenes::Scenes>().tabs.len();
    call(&mut app, "project.open", &[("path", path.into())]);
    let tabs_after = app.world().resource::<jackdaw::scenes::Scenes>().tabs.len();
    assert!(
        tabs_after > tabs_before,
        "opening the scene from its card puts it in a tab"
    );
}

#[test]
fn filtering_by_kind_shows_only_the_files_of_that_kind() {
    let (mut app, tmp) = editor_with_a_project();
    call(
        &mut app,
        "project.select",
        &[(
            "path",
            content_dir(&tmp).to_string_lossy().into_owned().into(),
        )],
    );
    assert!(tiles(&app).iter().any(|name| name == "town.bsn"));

    call(
        &mut app,
        "project.filter",
        &[("kind", "definitions".into())],
    );

    assert_eq!(
        tiles(&app),
        vec!["torch.item.bsn".to_string()],
        "only the definitions are left"
    );
    assert_eq!(
        app.world().resource::<ProjectWindowState>().kind_filter,
        KindFilter::Definitions
    );
}

#[test]
fn searching_shows_only_the_files_whose_name_holds_the_text() {
    let (mut app, tmp) = editor_with_a_project();
    call(
        &mut app,
        "project.select",
        &[(
            "path",
            content_dir(&tmp).to_string_lossy().into_owned().into(),
        )],
    );

    call(&mut app, "project.search", &[("text", "town".into())]);

    assert_eq!(tiles(&app), vec!["town.bsn".to_string()]);
}

#[test]
fn the_folder_tree_lists_each_folder_once() {
    let (mut app, tmp) = editor_with_a_project();

    let mut rows = app
        .world_mut()
        .query::<&jackdaw::project_window::ProjectFolderNode>();
    let listed: Vec<PathBuf> = rows.iter(app.world()).map(|row| row.0.clone()).collect();

    let content = content_dir(&tmp);
    assert_eq!(
        listed.iter().filter(|path| **path == content).count(),
        1,
        "content is one row, got {listed:?}"
    );
    let mut unique = listed.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), listed.len(), "a folder is listed twice");
}

#[test]
fn a_folder_that_goes_while_it_is_showing_falls_back_to_the_root() {
    let (mut app, tmp) = editor_with_a_project();
    let folder = content_dir(&tmp);
    call(
        &mut app,
        "project.select",
        &[("path", folder.to_string_lossy().into_owned().into())],
    );
    std::fs::remove_dir_all(&folder).expect("the folder goes");

    app.world_mut()
        .resource_mut::<ProjectWindowState>()
        .needs_refresh = true;
    settle(&mut app);

    let state = app.world().resource::<ProjectWindowState>();
    assert_eq!(
        state.current_directory.as_path(),
        Path::new(&state.root_directory),
        "the window falls back to the project's assets"
    );
}

/// An editor drawing the Project window over everything else, in a window
/// 1600 by 1000 logical pixels.
fn project_window_on_top() -> (App, tempfile::TempDir, Entity) {
    let tmp = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(content_dir(&tmp)).expect("the content folder is made");
    let mut app = util::editor_test_app();
    {
        let mut windows = app
            .world_mut()
            .query_filtered::<&mut Window, With<PrimaryWindow>>();
        let mut window = windows
            .single_mut(app.world_mut())
            .expect("headless apps still have a primary window");
        window.resolution = WindowResolution::new(1600, 1000);
    }
    app.world_mut()
        .insert_resource(jackdaw::project::ProjectRoot {
            root: tmp.path().to_path_buf(),
            config: default(),
        });
    app.world_mut()
        .resource_mut::<NextState<jackdaw::AppState>>()
        .set(jackdaw::AppState::Editor);
    app.update();
    let icon_font = app
        .world()
        .resource::<jackdaw_feathers::icons::IconFont>()
        .0
        .clone();
    let layer = app
        .world_mut()
        .spawn((
            Node {
                width: percent(100),
                height: percent(100),
                ..default()
            },
            GlobalZIndex(10),
        ))
        .id();
    let panel = app
        .world_mut()
        .spawn((
            jackdaw::project_window::project_panel_content(icon_font),
            ChildOf(layer),
        ))
        .id();
    settle(&mut app);
    (app, tmp, panel)
}

fn run(app: &mut App, clause: &str) {
    jackdaw::boot_ops::run_op_clause(app.world_mut(), clause)
        .expect("the clause dispatches")
        .assert_finished();
    for _ in 0..300 {
        app.update();
        if app.world().resource::<SyntheticInput>().is_idle() {
            break;
        }
    }
    settle(app);
}

/// The one entity under `root` carrying `T`.
fn part<T: Component>(app: &App, root: Entity) -> Entity {
    let mut stack = vec![root];
    while let Some(entity) = stack.pop() {
        if app.world().get::<T>(entity).is_some() {
            return entity;
        }
        if let Some(children) = app.world().get::<Children>(entity) {
            stack.extend(children.iter());
        }
    }
    panic!("the Project window has a {}", std::any::type_name::<T>())
}

/// Where the middle of `entity` is drawn, in window logical pixels.
fn middle_of(app: &App, entity: Entity) -> Vec2 {
    let transform = app
        .world()
        .get::<UiGlobalTransform>(entity)
        .expect("the node is placed");
    let computed = app
        .world()
        .get::<ComputedNode>(entity)
        .expect("the node is laid out");
    transform.translation * computed.inverse_scale_factor() * app.world().resource::<UiScale>().0
}

fn width(app: &App, entity: Entity) -> f32 {
    let computed = app
        .world()
        .get::<ComputedNode>(entity)
        .expect("the node is laid out");
    computed.size().x * computed.inverse_scale_factor()
}

/// Press `button` on the divider and drag it to `x`.
fn drag_divider(app: &mut App, divider: Entity, x: f32, button: &str) {
    let from = middle_of(app, divider);
    run(
        app,
        &format!("input.pointer x={} y={} action=move", from.x, from.y),
    );
    run(
        app,
        &format!(
            "input.pointer x={x} y={} action=drag_to steps=10 button={button}",
            from.y
        ),
    );
}

#[track_caller]
fn assert_near(actual: f32, expected: f32, what: &str) {
    assert!(
        (actual - expected).abs() < 1.5,
        "{what}: {actual} is not {expected}"
    );
}

#[test]
fn dragging_the_column_divider_resizes_the_columns_and_stops_at_each_minimum() {
    let (mut app, _tmp, panel) = project_window_on_top();
    let divider = part::<SplitPaneHandle>(&app, panel);
    let tree = part::<ProjectFolderTree>(&app, panel);
    let grid = part::<ProjectFileGrid>(&app, panel);
    let (tree_before, grid_before) = (width(&app, tree), width(&app, grid));
    assert!(tree_before > 120.0 && grid_before > tree_before);

    let x = middle_of(&app, divider).x + 100.0;
    drag_divider(&mut app, divider, x, "primary");
    assert_near(width(&app, tree), tree_before + 100.0, "the folder tree");
    assert_near(width(&app, grid), grid_before - 100.0, "the file grid");

    drag_divider(&mut app, divider, 1590.0, "primary");
    assert_near(width(&app, grid), 160.0, "the file grid at its minimum");

    drag_divider(&mut app, divider, 10.0, "primary");
    assert_near(width(&app, tree), 120.0, "the folder tree at its minimum");
}

#[test]
fn a_secondary_button_drag_leaves_the_column_divider_where_it_is() {
    let (mut app, _tmp, panel) = project_window_on_top();
    let divider = part::<SplitPaneHandle>(&app, panel);
    let tree = part::<ProjectFolderTree>(&app, panel);
    let tree_before = width(&app, tree);

    let x = middle_of(&app, divider).x + 100.0;
    drag_divider(&mut app, divider, x, "secondary");
    assert_near(width(&app, tree), tree_before, "the folder tree");
}

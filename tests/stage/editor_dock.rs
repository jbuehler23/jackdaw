//! The editor dock shown with Bevy's dock: each tab's content lives as long
//! as the tab, document tabs are titled by their file, workspace switches
//! keep the viewport, and a saved layout opens in it.

use std::sync::Arc;

use super::editor_dock_input::{fill_window, group_entity};
use crate::util;

use bevy::prelude::*;
use bevy::ui::{ComputedNode, UiGlobalTransform};
use bevy::ui_widgets::DockPanelTitle;
use jackdaw::project_window::PROJECT_WINDOW_ID;
use jackdaw::viewport::VIEWPORT_WINDOW_ID;
use jackdaw_panels::{
    DockLayout, DockTabContent, DockView, DockWindowDescriptor, EditorDock, LayoutGroup, PanelTab,
    SavedDock, WindowRegistry, WorkspaceChanged, WorkspacePersist, WorkspaceRegistry,
    WorkspacesPersist,
};

const OUTLINER: &str = "jackdaw.hierarchy";
const COMPONENTS: &str = "jackdaw.inspector.components";

pub(crate) const FIRST: &str = "dock_test.first";
pub(crate) const SECOND: &str = "dock_test.second";
pub(crate) const DOCUMENT: &str = "dock_test.document";

/// An editor app with the dock host spawned and three test windows
/// registered, as the editor layout and its extensions do.
pub(crate) fn app_with_dock() -> App {
    let mut app = util::editor_test_app();
    let mut registry = app.world_mut().resource_mut::<WindowRegistry>();
    for (id, name) in [(FIRST, "First"), (SECOND, "Second"), (DOCUMENT, "Document")] {
        registry.register(DockWindowDescriptor {
            id: id.to_string(),
            name: name.to_string(),
            icon: None,
            default_area: "center".to_string(),
            priority: 0,
            build: Arc::new(|panel| {
                panel.spawn(Text::new("panel"));
            }),
            unlisted: true,
        });
    }
    app.world_mut().spawn(EditorDock);
    app
}

/// The content entity Bevy's dock keeps for `tab`.
fn content(app: &mut App, tab: PanelTab) -> Option<Entity> {
    let marker = DockView::of(app.world()).and_then(|dock| dock.content_marker(tab))?;
    let world = app.world_mut();
    world
        .query::<(Entity, &DockTabContent)>()
        .iter(world)
        .find(|(_, content)| content.tab_id == marker.tab_id)
        .map(|(entity, _)| entity)
}

fn title(app: &App, content: Entity) -> Option<String> {
    app.world()
        .get::<DockPanelTitle>(content)
        .map(|title| title.0.clone())
}

#[test]
fn a_tab_keeps_its_content_behind_another_and_loses_it_on_close() {
    let mut app = app_with_dock();
    let layout = LayoutGroup::new("center", [FIRST, SECOND]).persistent();
    let tabs =
        jackdaw_panels::dock::set_layout(app.world_mut(), &layout.into()).expect("a valid layout");
    app.update();
    let first = content(&mut app, tabs[0]).expect("the first tab's content");
    assert!(
        app.world().get::<Children>(first).is_some(),
        "the window built into it"
    );

    assert!(jackdaw_panels::dock::activate(app.world_mut(), tabs[1]));
    app.update();
    assert_eq!(content(&mut app, tabs[0]), Some(first));
    assert!(app.world().get_entity(first).is_ok());

    assert!(jackdaw_panels::dock::close(app.world_mut(), tabs[0]));
    app.update();
    assert!(app.world().get_entity(first).is_err());
}

#[test]
fn a_tab_is_titled_by_its_document_else_its_window() {
    let mut app = app_with_dock();
    let layout = LayoutGroup::new("center", [FIRST, "dock_test.unregistered"]).persistent();
    let tabs =
        jackdaw_panels::dock::set_layout(app.world_mut(), &layout.into()).expect("a valid layout");
    let document =
        jackdaw_panels::dock::open_document(app.world_mut(), DOCUMENT, "tiles/grass.tileset.ron")
            .expect("a document tab");
    app.update();

    let titles: Vec<Option<String>> = [tabs[0], tabs[1], document]
        .into_iter()
        .map(|tab| content(&mut app, tab).and_then(|content| title(&app, content)))
        .collect();
    assert_eq!(
        titles,
        [
            Some("First".to_string()),
            Some("dock_test.unregistered".to_string()),
            Some("grass.tileset.ron".to_string()),
        ]
    );
}

#[test]
fn the_viewport_keeps_its_content_across_workspace_switches() {
    let mut app = app_with_dock();
    jackdaw::init_layout(app.world_mut());
    app.update();
    let viewport = |app: &App| {
        DockView::of(app.world())
            .and_then(|dock| dock.window_tab(jackdaw::viewport::VIEWPORT_WINDOW_ID))
            .expect("a viewport tab")
    };
    let tab = viewport(&app);
    let before = content(&mut app, tab).expect("the viewport's content");

    for (old, new) in [("layout", "level_design"), ("level_design", "layout")] {
        app.world_mut().trigger(WorkspaceChanged {
            old: Some(old.to_string()),
            new: new.to_string(),
        });
        app.update();
        assert_eq!(
            app.world()
                .resource::<WorkspaceRegistry>()
                .active
                .as_deref(),
            Some(new)
        );
        assert_eq!(viewport(&app), tab, "{new} shows the same viewport tab");
        assert_eq!(content(&mut app, tab), Some(before), "{new}");
    }
    let dock = DockView::of(app.world()).expect("a dock");
    assert_eq!(
        dock.tabs_of(jackdaw::viewport::VIEWPORT_WINDOW_ID).count(),
        1
    );
}

#[test]
fn a_saved_layout_opens_in_the_dock() {
    let mut app = app_with_dock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let config = jackdaw::project::ProjectConfig {
        layout: Some(
            serde_json::from_str(include_str!(
                "../../crates/jackdaw_panels/src/saved_layout.json"
            ))
            .expect("the saved layout"),
        ),
        ..default()
    };
    app.world_mut()
        .insert_resource(jackdaw::project::ProjectRoot {
            root: tmp.path().to_path_buf(),
            config,
        });
    jackdaw::init_layout(app.world_mut());
    app.update();

    let dock = DockView::of(app.world()).expect("a dock");
    let layout = dock.layout().expect("a layout");
    let groups: Vec<(String, Vec<String>)> = (layout.groups().into_iter())
        .map(|group| {
            let windows = group.tabs.iter().map(|tab| tab.window_id.clone()).collect();
            (group.area.clone(), windows)
        })
        .collect();
    let group = |area: &str, windows: &[&str]| {
        (
            area.to_string(),
            windows.iter().map(ToString::to_string).collect::<Vec<_>>(),
        )
    };
    assert_eq!(
        groups,
        [
            group("left", &["jackdaw.hierarchy", "jackdaw.project"]),
            group("center", &["jackdaw.viewport"]),
            group("split.jackdaw.outliner.7", &["jackdaw.outliner"]),
            group(
                "bottom_dock",
                &["jackdaw.timeline", "jackdaw.build", "jackdaw.tileset"]
            ),
            group("right_sidebar", &["jackdaw.inspector.components"]),
        ]
    );
    let document = dock
        .document_tab("jackdaw.tileset", "tiles/grass.tileset.ron")
        .expect("the tileset document tab");
    let document = content(&mut app, document).expect("the document's content");
    assert_eq!(title(&app, document).as_deref(), Some("grass.tileset.ron"));
    let saved = serde_json::to_value(jackdaw_panels::dock::saved_dock(app.world()))
        .expect("the dock serializes");
    let (read, repairs) = SavedDock::read(&saved).expect("a readable record");
    assert!(repairs.is_empty(), "{repairs:?}");
    assert_eq!(read.layout().expect("a layout").groups(), layout.groups());
}

/// The dock laid out to fill the window, after `init_layout` showed the saved
/// layout of the project, if any, else the default one.
fn laid_out(mut app: App) -> App {
    jackdaw::init_layout(app.world_mut());
    fill_window(&mut app);
    for _ in 0..3 {
        app.update();
    }
    app
}

/// Where the group holding `window_id` is drawn.
fn group_rect(app: &mut App, window_id: &str) -> Rect {
    let leaf = DockView::of(app.world())
        .and_then(|dock| dock.find_group(window_id))
        .expect("a group holding the window");
    let entity = group_entity(app, leaf);
    let world = app.world();
    let size = world
        .get::<ComputedNode>(entity)
        .expect("a laid out group")
        .size();
    let center = world
        .get::<UiGlobalTransform>(entity)
        .expect("a placed group")
        .translation;
    assert!(size.x > 0.0 && size.y > 0.0, "{window_id} is laid out");
    Rect::from_center_size(center, size)
}

/// Whether `window_id` is the tab in front of its group.
fn in_front(app: &App, window_id: &str) -> bool {
    let dock = DockView::of(app.world()).expect("a dock");
    dock.window_tab(window_id)
        .is_some_and(|tab| dock.is_in_front(tab))
}

#[test]
fn a_fresh_start_puts_the_outliner_above_the_inspector_right_of_the_viewport() {
    let mut app = laid_out(app_with_dock());
    let viewport = group_rect(&mut app, VIEWPORT_WINDOW_ID);
    let outliner = group_rect(&mut app, OUTLINER);
    let inspector = group_rect(&mut app, COMPONENTS);

    assert!(
        outliner.max.y <= inspector.min.y,
        "the outliner {outliner:?} is above the inspector {inspector:?}"
    );
    assert!(outliner.height() < inspector.height());
    for (name, rect) in [("outliner", outliner), ("inspector", inspector)] {
        assert!(
            rect.min.x >= viewport.max.x,
            "the {name} {rect:?} is right of the viewport {viewport:?}"
        );
    }
    assert!(viewport.width() > 3.0 * inspector.width());
    assert!(in_front(&app, OUTLINER));
    assert!(in_front(&app, COMPONENTS));
}

#[test]
fn a_fresh_start_puts_the_bottom_group_under_the_viewport_left_of_the_inspector() {
    let mut app = laid_out(app_with_dock());
    let viewport = group_rect(&mut app, VIEWPORT_WINDOW_ID);
    let bottom = group_rect(&mut app, PROJECT_WINDOW_ID);
    let inspector = group_rect(&mut app, COMPONENTS);

    assert!(
        bottom.min.y >= viewport.max.y,
        "the bottom group {bottom:?} is under the viewport {viewport:?}"
    );
    assert!(
        bottom.max.x <= inspector.min.x,
        "the bottom group {bottom:?} is left of the inspector {inspector:?}"
    );
    assert!(bottom.height() < viewport.height());
    assert!(in_front(&app, PROJECT_WINDOW_ID));
}

/// Every split share of `layout`, depth first.
fn shares(layout: &DockLayout, out: &mut Vec<f32>) {
    if let DockLayout::Split(split) = layout {
        let total: f32 = split.children.iter().map(|(share, _)| share).sum();
        for (share, child) in &split.children {
            out.push(share / total);
            shares(child, out);
        }
    }
}

/// `actual` holds the groups of `expected`, split in the same places.
fn assert_same_layout(actual: &DockLayout, expected: &DockLayout) {
    assert_eq!(actual.groups(), expected.groups());
    let (mut actual_shares, mut expected_shares) = (Vec::new(), Vec::new());
    shares(actual, &mut actual_shares);
    shares(expected, &mut expected_shares);
    assert_eq!(actual_shares.len(), expected_shares.len());
    for (share, want) in actual_shares.iter().zip(&expected_shares) {
        assert!(
            (share - want).abs() < 1e-4,
            "{actual_shares:?} against {expected_shares:?}"
        );
    }
}

/// A project that saved the outliner on the left of the viewport opens with
/// it there, and saves it back as it was.
#[test]
fn an_existing_saved_layout_loads_unchanged() {
    let saved = DockLayout::row([
        (
            0.2,
            LayoutGroup::new("left", [OUTLINER]).persistent().into(),
        ),
        (
            0.55,
            DockLayout::column([
                (
                    0.75,
                    LayoutGroup::new("center", [VIEWPORT_WINDOW_ID])
                        .persistent()
                        .into(),
                ),
                (
                    0.25,
                    LayoutGroup::new("bottom_dock", [PROJECT_WINDOW_ID])
                        .persistent()
                        .into(),
                ),
            ]),
        ),
        (
            0.25,
            LayoutGroup::new("right_sidebar", [COMPONENTS])
                .persistent()
                .into(),
        ),
    ]);
    let dock = SavedDock::from_layout(&saved).expect("a valid layout");
    let persist = WorkspacesPersist {
        active: Some("layout".to_string()),
        workspaces: vec![WorkspacePersist {
            id: "layout".to_string(),
            name: "Main scene".to_string(),
            icon: None,
            accent_color: [1.0; 4],
            dock: Some(serde_json::to_value(&dock).expect("the dock serializes")),
            tree: None,
        }],
    };
    let mut app = app_with_dock();
    let tmp = tempfile::tempdir().expect("tempdir");
    app.world_mut()
        .insert_resource(jackdaw::project::ProjectRoot {
            root: tmp.path().to_path_buf(),
            config: jackdaw::project::ProjectConfig {
                layout: Some(serde_json::to_value(&persist).expect("the layout serializes")),
                ..default()
            },
        });
    let mut app = laid_out(app);

    let shown = DockView::of(app.world())
        .expect("a dock")
        .layout()
        .expect("a layout");
    assert_same_layout(&shown, &saved);
    let outliner = group_rect(&mut app, OUTLINER);
    let viewport = group_rect(&mut app, VIEWPORT_WINDOW_ID);
    let inspector = group_rect(&mut app, COMPONENTS);
    assert!(
        outliner.max.x <= viewport.min.x,
        "{outliner:?} {viewport:?}"
    );
    assert!(
        viewport.max.x <= inspector.min.x,
        "{viewport:?} {inspector:?}"
    );

    let written = saved_layout(&mut app);
    let workspace = (written["workspaces"].as_array().into_iter().flatten())
        .find(|workspace| workspace["id"] == "layout")
        .expect("the main workspace");
    let (read, repairs) = SavedDock::read(&workspace["dock"]).expect("a readable record");
    assert!(repairs.is_empty(), "{repairs:?}");
    assert_same_layout(&read.layout().expect("a layout"), &saved);
}

/// The saved layout of `app`'s project as written to disk.
fn project_file(app: &App) -> String {
    let root = &app.world().resource::<jackdaw::project::ProjectRoot>().root;
    let path = root.join(".jackdaw").join("project.json");
    std::fs::read_to_string(&path).expect("the project file")
}

/// A layout saved without a version is written back as records with a
/// version, which open as the same dock, with nothing to repair, and save to
/// the same bytes.
#[test]
fn a_layout_saved_without_a_version_is_saved_with_one_and_reads_back_the_same() {
    let saved: serde_json::Value = serde_json::from_str(include_str!(
        "../../crates/jackdaw_panels/src/saved_layout.json"
    ))
    .expect("the saved layout");
    let open = |layout: serde_json::Value| {
        let mut app = app_with_dock();
        let tmp = tempfile::tempdir().expect("tempdir");
        app.world_mut()
            .insert_resource(jackdaw::project::ProjectRoot {
                root: tmp.path().to_path_buf(),
                config: jackdaw::project::ProjectConfig {
                    layout: Some(layout),
                    ..default()
                },
            });
        jackdaw::init_layout(app.world_mut());
        app.update();
        jackdaw::scene_io::save_layout_to_project(app.world_mut());
        (app, tmp)
    };

    let (first, _first_dir) = open(saved);
    let written = (first.world().resource::<jackdaw::project::ProjectRoot>())
        .config
        .layout
        .clone()
        .expect("a saved layout");
    let workspaces = written["workspaces"].as_array().expect("a workspace list");
    let mut docks = 0;
    for workspace in workspaces {
        assert!(workspace.get("tree").is_none(), "{workspace}");
        if let Some(dock) = workspace.get("dock") {
            assert_eq!(dock["version"], serde_json::json!(SavedDock::VERSION));
            let (_, repairs) = SavedDock::read(dock).expect("a readable record");
            assert!(repairs.is_empty(), "{repairs:?}");
            docks += 1;
        }
    }
    assert!(docks > 0, "no workspace was written with a dock: {written}");
    assert!(
        !project_file(&first).contains("layout_backup"),
        "a layout read with repairs is not backed up"
    );

    let (second, _second_dir) = open(written.clone());
    assert_eq!(
        DockView::of(second.world()).expect("a dock").layout(),
        DockView::of(first.world()).expect("a dock").layout()
    );
    assert_eq!(project_file(&second), project_file(&first));
}

/// Opens a project whose `layout` field is `layout`, in a folder of its own.
fn open_project(layout: serde_json::Value) -> (App, tempfile::TempDir) {
    let mut app = app_with_dock();
    let tmp = tempfile::tempdir().expect("tempdir");
    app.world_mut()
        .insert_resource(jackdaw::project::ProjectRoot {
            root: tmp.path().to_path_buf(),
            config: jackdaw::project::ProjectConfig {
                layout: Some(layout),
                ..default()
            },
        });
    jackdaw::init_layout(app.world_mut());
    app.update();
    (app, tmp)
}

/// The `layout` field `app` saves.
fn saved_layout(app: &mut App) -> serde_json::Value {
    jackdaw::scene_io::save_layout_to_project(app.world_mut());
    (app.world().resource::<jackdaw::project::ProjectRoot>())
        .config
        .layout
        .clone()
        .expect("a saved layout")
}

/// The project settings `app` wrote to disk.
fn written_settings(app: &App) -> serde_json::Value {
    serde_json::from_str(&project_file(app)).expect("readable settings")
}

/// Whether `backup` is `original` as JSON text.
fn same_json(backup: &serde_json::Value, original: &serde_json::Value) -> bool {
    serde_json::to_string(backup).ok() == serde_json::to_string(original).ok()
}

/// A saved workspace with a field missing or of the wrong type sends the
/// whole layout to `layout_backup`, and the workspaces beside it open and
/// save as usual.
#[test]
fn a_saved_workspace_that_cannot_be_read_is_backed_up_with_the_layout() {
    let dock = SavedDock::from_layout(&LayoutGroup::new("center", [FIRST, SECOND]).into())
        .expect("a valid layout");
    let layout = serde_json::json!({
        "active": "custom",
        "workspaces": [
            { "id": "sketch", "accent_color": [1.0, 1.0, 1.0, 1.0] },
            {
                "id": "custom",
                "name": "Custom",
                "accent_color": [0.5, 0.5, 0.5, 1.0],
                "dock": serde_json::to_value(&dock).expect("the dock serializes"),
            },
            { "name": "Unnamed", "accent_color": "red" },
        ],
    });

    let (mut app, _project) = open_project(layout.clone());
    let view = DockView::of(app.world()).expect("a dock");
    assert!(view.window_tab(FIRST).is_some() && view.window_tab(SECOND).is_some());

    let written = saved_layout(&mut app);
    let settings = written_settings(&app);
    assert!(same_json(&settings["layout_backup"], &layout), "{settings}");
    let workspaces = written["workspaces"].as_array().expect("a workspace list");
    assert!(
        !workspaces
            .iter()
            .any(|workspace| workspace["id"] == "sketch")
    );
    let custom = (workspaces.iter())
        .find(|workspace| workspace["id"] == "custom")
        .expect("the custom workspace");
    let (read, repairs) = SavedDock::read(&custom["dock"]).expect("a readable record");
    assert!(repairs.is_empty(), "{repairs:?}");
    assert_eq!(
        read.layout().expect("a layout").groups(),
        dock.layout().expect("a layout").groups()
    );

    saved_layout(&mut app);
    assert!(same_json(&written_settings(&app)["layout_backup"], &layout));
}

/// A `layout` field that is not a workspace list or a dock goes to
/// `layout_backup`, the default layout shows, and saves write it.
#[test]
fn a_saved_layout_field_that_cannot_be_read_is_backed_up() {
    let unreadable = serde_json::json!({ "workspaces": "every one", "active": 3 });
    let (mut app, _project) = open_project(unreadable.clone());
    assert!(
        DockView::of(app.world()).is_some_and(|view| !view.groups().is_empty()),
        "the default layout shows"
    );
    let written = saved_layout(&mut app);
    assert!(written["workspaces"].is_array(), "{written}");
    assert!(same_json(
        &written_settings(&app)["layout_backup"],
        &unreadable
    ));
}

/// A second layout that cannot be read, different from the one already
/// backed up, goes to `layout_backup_2` and leaves the first as it was.
#[test]
fn a_second_unreadable_layout_is_backed_up_beside_the_first() {
    let first = serde_json::json!({ "workspaces": "first" });
    let second = serde_json::json!({ "workspaces": "second" });
    let mut app = app_with_dock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut config = jackdaw::project::ProjectConfig {
        layout: Some(second.clone()),
        ..default()
    };
    config
        .other
        .insert("layout_backup".to_string(), first.clone());
    app.world_mut()
        .insert_resource(jackdaw::project::ProjectRoot {
            root: tmp.path().to_path_buf(),
            config,
        });
    jackdaw::init_layout(app.world_mut());
    app.update();

    saved_layout(&mut app);
    let settings = written_settings(&app);
    assert!(same_json(&settings["layout_backup"], &first), "{settings}");
    assert!(
        same_json(&settings["layout_backup_2"], &second),
        "{settings}"
    );
}

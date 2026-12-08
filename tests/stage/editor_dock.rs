//! The editor dock shown with Bevy's dock: each tab's content lives as long
//! as the tab, document tabs are titled by their file, workspace switches
//! keep the viewport, and a saved layout opens in it.

use std::sync::Arc;

use crate::util;

use bevy::prelude::*;
use bevy::ui_widgets::DockPanelTitle;
use jackdaw_panels::{
    DockTabContent, DockView, DockWindowDescriptor, EditorDock, LayoutGroup, PanelTab, SavedDock,
    WindowRegistry, WorkspaceChanged, WorkspaceRegistry,
};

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
    for workspace in written["workspaces"].as_array().into_iter().flatten() {
        assert!(workspace.get("tree").is_none(), "{workspace}");
        if let Some(dock) = workspace.get("dock") {
            assert_eq!(dock["version"], serde_json::json!(SavedDock::VERSION));
            let (_, repairs) = SavedDock::read(dock).expect("a readable record");
            assert!(repairs.is_empty(), "{repairs:?}");
        }
    }

    let (second, _second_dir) = open(written.clone());
    assert_eq!(
        DockView::of(second.world()).expect("a dock").layout(),
        DockView::of(first.world()).expect("a dock").layout()
    );
    assert_eq!(project_file(&second), project_file(&first));
}

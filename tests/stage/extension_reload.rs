//! Reloading an extension, as a rebuild does, keeps the panels it had open.

use crate::util;

use bevy::prelude::*;
use jackdaw_api::prelude::*;
use jackdaw_api_internal::lifecycle::{
    DockLayoutSnapshot, ExtensionAppExt as _, disable_extension, enable_extension,
    load_static_extension,
};
use jackdaw_panels::{DockTabContent, DockView, PanelTab};

const PANEL: &str = "reload_sample.panel";

#[derive(Default)]
struct PanelExtension;

impl JackdawExtension for PanelExtension {
    fn id(&self) -> String {
        "reload_sample".to_string()
    }

    fn register(&self, ctx: &mut ExtensionContext) {
        ctx.register_window(
            WindowDescriptor::new(PANEL)
                .with_name("Sample Panel")
                .with_default_area(DefaultArea::BottomDock)
                .with_build(|window| {
                    window.spawn(Text::new("Sample panel"));
                }),
        );
    }
}

/// The same extension after a rebuild that changed what its panel shows.
struct RebuiltPanelExtension;

impl JackdawExtension for RebuiltPanelExtension {
    fn id(&self) -> String {
        "reload_sample".to_string()
    }

    fn register(&self, ctx: &mut ExtensionContext) {
        ctx.register_window(
            WindowDescriptor::new(PANEL)
                .with_name("Sample Panel")
                .with_default_area(DefaultArea::BottomDock)
                .with_build(|window| {
                    window.spawn(Text::new("Rebuilt panel"));
                }),
        );
    }
}

/// The text shown inside the panel's tab content.
fn panel_texts(app: &mut App) -> Vec<String> {
    let world = app.world_mut();
    let contents: Vec<Entity> = world
        .query::<(Entity, &DockTabContent)>()
        .iter(world)
        .filter(|(_, content)| content.window_id == PANEL)
        .map(|(entity, _)| entity)
        .collect();
    let mut texts = Vec::new();
    let mut stack = contents;
    while let Some(entity) = stack.pop() {
        if let Some(text) = world.get::<Text>(entity) {
            texts.push(text.0.clone());
        }
        if let Some(children) = world.get::<Children>(entity) {
            stack.extend(children.iter());
        }
    }
    texts
}

/// The windows of the tabs in the group holding `tab`, in order, and the one
/// in front.
fn tabs(app: &App, tab: PanelTab) -> (Vec<String>, Option<String>) {
    let dock = DockView::of(app.world()).expect("a dock");
    let window = |tab| dock.window_of(tab).map(str::to_string);
    let windows = dock
        .group_tabs(tab)
        .into_iter()
        .filter_map(window)
        .collect();
    (windows, dock.group_front(tab).and_then(window))
}

/// A bottom dock holding the panel and the Build panel, the panel in front.
/// Returns the Build tab, which names the group and stays while the panel
/// comes and goes.
fn panel_beside_build(app: &mut App) -> PanelTab {
    let layout = LayoutGroup::new("bottom_dock", [PANEL, "jackdaw.build"]);
    jackdaw_panels::dock::set_layout(app.world_mut(), &layout.into()).expect("a valid layout")[1]
}

#[test]
fn a_reloaded_extension_keeps_its_open_panel_where_it_was() {
    let mut app = util::editor_test_app();
    app.register_extension::<PanelExtension>();
    enable_extension(app.world_mut(), "reload_sample");
    app.update();
    let leaf = panel_beside_build(&mut app);
    app.update();

    let layout = DockLayoutSnapshot::capture(app.world());
    disable_extension(app.world_mut(), "reload_sample");
    app.update();
    assert_eq!(
        tabs(&app, leaf).0,
        vec!["jackdaw.build".to_string()],
        "unloading closes the panel"
    );
    load_static_extension(app.world_mut(), Box::new(PanelExtension));
    layout.restore(app.world_mut());
    app.update();

    assert_eq!(
        tabs(&app, leaf),
        (
            vec![PANEL.to_string(), "jackdaw.build".to_string()],
            Some(PANEL.to_string())
        ),
        "the reloaded panel is back in its place and in front"
    );
}

#[test]
fn a_panel_the_reloaded_extension_no_longer_offers_stays_closed() {
    let mut app = util::editor_test_app();
    app.register_extension::<PanelExtension>();
    enable_extension(app.world_mut(), "reload_sample");
    app.update();
    let leaf = panel_beside_build(&mut app);
    app.update();

    let layout = DockLayoutSnapshot::capture(app.world());
    disable_extension(app.world_mut(), "reload_sample");
    layout.restore(app.world_mut());
    app.update();

    assert_eq!(tabs(&app, leaf).0, vec!["jackdaw.build".to_string()]);
}

#[test]
fn a_reloaded_panel_shows_what_the_new_build_registers() {
    let mut app = util::editor_test_app();
    app.register_extension::<PanelExtension>();
    enable_extension(app.world_mut(), "reload_sample");
    app.update();
    app.world_mut().spawn(jackdaw_panels::EditorDock);
    panel_beside_build(&mut app);
    app.update();
    assert_eq!(panel_texts(&mut app), vec!["Sample panel".to_string()]);

    let layout = DockLayoutSnapshot::capture(app.world());
    disable_extension(app.world_mut(), "reload_sample");
    load_static_extension(app.world_mut(), Box::new(RebuiltPanelExtension));
    layout.restore(app.world_mut());
    app.update();

    assert_eq!(
        panel_texts(&mut app),
        vec!["Rebuilt panel".to_string()],
        "the open panel is built again from the new registration"
    );
}

/// Opens a project whose main workspace has a saved dock that cannot be
/// read, and returns that dock and the project's folder.
fn open_project_with_an_unreadable_dock(app: &mut App) -> (serde_json::Value, tempfile::TempDir) {
    let unread = serde_json::json!({
        "version": jackdaw_panels::SavedDock::VERSION,
        "tree": { "nodes": {}, "root": 4242, "next_node": 1, "next_tab": 0 },
        "areas": {}
    });
    let tmp = tempfile::tempdir().expect("tempdir");
    let persist = jackdaw_panels::WorkspacesPersist {
        active: Some("layout".to_string()),
        workspaces: vec![jackdaw_panels::WorkspacePersist {
            id: "layout".to_string(),
            name: "Main scene".to_string(),
            icon: None,
            accent_color: [1.0; 4],
            dock: Some(unread.clone()),
            tree: None,
        }],
    };
    app.world_mut()
        .insert_resource(jackdaw::project::ProjectRoot {
            root: tmp.path().to_path_buf(),
            config: jackdaw::project::ProjectConfig {
                layout: Some(serde_json::to_value(&persist).expect("serializes")),
                ..default()
            },
        });
    jackdaw::init_layout(app.world_mut());
    app.update();
    (unread, tmp)
}

/// The dock the project saves for its main workspace.
fn saved_main_dock(app: &mut App) -> serde_json::Value {
    jackdaw::scene_io::save_layout_to_project(app.world_mut());
    let saved = (app.world().resource::<jackdaw::project::ProjectRoot>())
        .config
        .layout
        .clone()
        .expect("a saved layout");
    let workspaces = saved["workspaces"].as_array().expect("a workspace list");
    let main = (workspaces.iter())
        .find(|workspace| workspace["id"] == "layout")
        .expect("the main workspace");
    main["dock"].clone()
}

fn docked(app: &App) -> Option<PanelTab> {
    DockView::of(app.world()).and_then(|dock| dock.window_tab(PANEL))
}

/// A saved layout that could not be read stays in the project when an
/// extension reload puts back the layout shown in its place.
#[test]
fn an_extension_reload_keeps_a_saved_layout_that_cannot_be_read() {
    let mut app = util::editor_test_app();
    app.register_extension::<PanelExtension>();
    enable_extension(app.world_mut(), "reload_sample");
    app.update();
    let (unread, _project) = open_project_with_an_unreadable_dock(&mut app);
    assert!(docked(&app).is_some(), "the default layout holds the panel");

    let layout = DockLayoutSnapshot::capture(app.world());
    disable_extension(app.world_mut(), "reload_sample");
    app.update();
    load_static_extension(app.world_mut(), Box::new(PanelExtension));
    layout.restore(app.world_mut());
    app.update();
    assert!(docked(&app).is_some(), "the reload puts the panel back");

    assert_eq!(saved_main_dock(&mut app), unread);
}

/// A window an extension docks after startup leaves a saved layout that
/// could not be read in the project. Closing a tab, a change the user makes,
/// replaces it.
#[test]
fn a_window_docked_after_startup_keeps_a_saved_layout_that_cannot_be_read() {
    let mut app = util::editor_test_app();
    app.register_extension::<PanelExtension>();
    let (unread, _project) = open_project_with_an_unreadable_dock(&mut app);
    enable_extension(app.world_mut(), "reload_sample");
    app.update();
    jackdaw::open_window_in_default_area_if_absent(app.world_mut(), PANEL);
    app.update();
    let tab = docked(&app).expect("the extension's window is docked");

    assert_eq!(saved_main_dock(&mut app), unread);

    let result = app
        .world_mut()
        .operator("dock.close_tab")
        .param("tab_id", tab.to_int().expect("an integer id"))
        .call()
        .expect("dock.close_tab dispatches");
    assert_eq!(result, OperatorResult::Finished);
    app.update();
    let saved = saved_main_dock(&mut app);
    assert_ne!(saved, unread);
    assert_eq!(saved["version"], jackdaw_panels::SavedDock::VERSION);
}

/// An extension's workspace comes and goes with the extension, and shows
/// the layout it was registered with.
#[test]
fn an_extension_workspace_is_registered_while_the_extension_is_enabled() {
    let mut app = util::editor_test_app();
    app.register_extension::<WorkspaceExtension>();
    jackdaw::init_layout(app.world_mut());
    let registered = |app: &App| {
        (app.world()
            .resource::<jackdaw_panels::WorkspaceRegistry>()
            .iter())
        .filter(|workspace| workspace.id == WORKSPACE)
        .count()
    };
    assert_eq!(registered(&app), 0);

    for _ in 0..2 {
        enable_extension(app.world_mut(), "workspace_sample");
        app.update();
        assert_eq!(registered(&app), 1);
        app.world_mut().trigger(jackdaw_panels::WorkspaceChanged {
            old: Some("layout".to_string()),
            new: WORKSPACE.to_string(),
        });
        app.update();
        let dock = DockView::of(app.world()).expect("a dock");
        assert_eq!(dock.groups().len(), 2);
        assert!(dock.window_tab(PANEL).is_some());
        assert!(dock.find_group("bottom_dock").is_some());

        app.world_mut().trigger(jackdaw_panels::WorkspaceChanged {
            old: Some(WORKSPACE.to_string()),
            new: "layout".to_string(),
        });
        app.update();
        disable_extension(app.world_mut(), "workspace_sample");
        app.update();
        assert_eq!(registered(&app), 0);
    }
}

const WORKSPACE: &str = "workspace_sample.workspace";

#[derive(Default)]
struct WorkspaceExtension;

impl JackdawExtension for WorkspaceExtension {
    fn id(&self) -> String {
        "workspace_sample".to_string()
    }

    fn register(&self, ctx: &mut ExtensionContext) {
        ctx.register_window(
            WindowDescriptor::new(PANEL)
                .with_name("Sample Panel")
                .with_default_area(DefaultArea::BottomDock),
        );
        let layout = DockLayout::column([
            (
                0.7,
                LayoutGroup::new("center", [jackdaw::viewport::VIEWPORT_WINDOW_ID]).into(),
            ),
            (
                0.3,
                LayoutGroup::new("bottom_dock", [PANEL]).persistent().into(),
            ),
        ]);
        match WorkspaceDescriptor::new(WORKSPACE, "Sample", &layout) {
            Ok(workspace) => {
                ctx.register_workspace(workspace);
            }
            Err(error) => error!("the sample workspace cannot be built: {error}"),
        }
    }
}

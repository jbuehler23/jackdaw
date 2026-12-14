#![doc(
    html_logo_url = "https://raw.githubusercontent.com/jbuehler23/jackdaw/main/editor/jackdaw_editor_core/assets/logo/jackdaw_icon_small.png",
    html_favicon_url = "https://raw.githubusercontent.com/jbuehler23/jackdaw/main/editor/jackdaw_editor_core/assets/logo/jackdaw_icon_small.png"
)]
//! Implementation of the official Jackdaw editor.
//!
//! Custom standalone editors should use `jackdaw_editor`; extension crates
//! should use `jackdaw_extension`; games should use `jackdaw_runtime`.
pub mod active_tool;
pub mod add_entity_picker;
pub mod alignment_guides;
pub mod animation_mode;
pub mod app_ops;
pub mod asset_catalog;
pub mod asset_drag;
pub mod asset_files;
pub mod asset_index;
pub mod asset_ingest;
pub mod asset_migration;
pub mod authored_widgets;
pub mod boot_ops;
pub mod brush;
pub mod brush_drag_ops;
pub mod build_panel;
pub mod build_status;
pub mod builtin_extensions;
pub mod cli;
pub mod clip_ops;
pub mod command_palette;
pub mod commands;
pub mod creation_taxonomy;
pub mod custom_properties;
pub mod default_style;
pub mod definition_assets;
pub mod draw_brush;
pub mod edit_mode_ops;
pub mod entity_ops;
pub mod entity_refs;
pub mod environment_ops;
pub mod face_grid;
pub use jackdaw_runtime::frame_work;
pub mod game_output;
pub mod game_output_window;
pub mod game_panel;
pub mod game_panel_header;
pub mod gizmo_ops;
pub mod gizmos;
pub mod grid_ops;
pub mod hierarchy;
pub mod history_ops;
pub mod image_sampling;
pub mod input_contexts;
pub mod inspector;
pub mod io_pool;
pub mod jsn_to_bsn;
pub mod keybind_focus;
pub mod keybind_settings;
pub mod keybinds;
pub mod migrate_dialog;
pub mod new_asset;
mod outliner_rows;
pub mod panel_focus;

use std::{collections::BTreeMap, marker::PhantomData};

pub use inspector::{
    EditorCategory, EditorDescription, EditorHidden, EditorPreview, SkipSerialization,
};

pub mod camera_capture;
pub mod camera_preview;
pub mod camera_settings;
pub mod canvas_grid;
pub mod canvas_snap;
pub mod core_extension;
pub mod dock_ops;
pub(crate) mod document_capture;
pub mod document_ops;
pub(crate) mod document_units;
pub mod editor_grid_depth_patch;
pub mod editor_log;
pub mod ext_build;
pub mod extension_build;
mod extension_lifecycle;
pub mod extension_resolution;
pub mod extension_slots;
pub mod extensions_dialog;
pub mod file_ops;
pub mod fps_overlay;
pub mod game_query;
pub mod hot_reload;
pub mod launch;
pub mod launcher_mode;
pub mod layout;
pub mod live_frame;
pub mod live_frame_view;
pub mod live_highlight;
pub mod live_input;
pub mod lod_bar;
pub mod lod_group;
pub mod lod_upgrade;
pub mod material_assets;
pub mod material_browser;
pub mod material_overrides;
pub mod material_palette;
pub mod material_params;
pub mod material_preview;
pub mod material_ui;
pub mod modal_inputs;
pub mod modal_transform;
pub mod model_lod;
pub mod modelling_mode;
pub mod module_picker;
pub mod native_dialog;
pub(crate) mod node_ops;
pub mod numeric_transform;
pub mod operator_calls;
pub mod operator_tabs;
pub mod operator_tooltip;
pub mod perf_probe;
pub mod pie;
pub mod pie_menu;
mod pie_outbox;
pub mod play_overlay;
pub mod play_revert;
pub mod play_scene;
pub mod play_settings;
mod play_structure;
pub mod play_sync;
pub mod prefab;
pub mod preflight;
pub mod preview_context;
pub(crate) mod preview_model;
pub(crate) mod primitive_ops;
pub use primitive_ops::{bool_param, float_param, int_param, scene_node, vec3_param};
pub mod probe_bake;
pub mod progress;
pub mod project;
pub mod project_build;
pub mod project_definitions;
pub mod project_modules;
pub mod project_settings;
pub mod project_types;
pub mod project_window;
pub mod recipes;
pub mod reference_image;
pub mod reflect_default;
pub mod remote_mode;
pub mod remote_ops;
pub mod render_diagnostics;
pub mod restart;
pub mod run_config;
pub mod runtime_outliner;
pub use jackdaw_scaffold as scaffold;
pub mod pixel_camera;
pub mod scene_io;
pub mod scene_nodes;
pub mod scene_ops;
pub mod scenes;
pub mod schema_preview;
pub mod schema_values;
pub mod screenshot;
pub mod scrolling_log;
pub mod sdk_paths;
pub mod sdk_setup;
pub mod selection;
pub mod snapping;
mod span_log;
pub mod sprite_gizmo;
pub mod sprite_ops;
pub mod sprite_props;
pub mod sprite_snap;
pub mod sprite_stage;
pub mod status_bar;
pub mod tags;
pub mod terrain_mode;
pub mod test_input;
#[doc(hidden)]
pub mod testing;
pub mod texture_files;
pub mod texture_import;
pub mod thumbnail;
pub mod tile_mode;
pub mod timestamps;
pub mod tool_ops;
pub mod toolbar_2d;
pub mod toolbar_overflow;
pub mod transform_ops;
pub mod type_metadata;
pub mod typed_values;
pub mod ui_align;
pub mod ui_asset_drop;
pub mod ui_grouping;
pub mod ui_layout_presets;
pub mod ui_palette;
pub mod ui_stage;
pub mod ui_text_edit;
pub(crate) mod undo_in_place;
pub mod undo_snapshot;
pub mod view_modes;
pub mod view_ops;
pub mod viewport;
pub mod viewport_2d;
pub mod viewport_host;
pub mod viewport_overlays;
pub mod viewport_quality;
pub mod viewport_redraw;
pub mod viewport_select;
pub mod viewport_settings;
pub mod viewport_settings_menu;
pub mod viewport_util;
pub mod views;
pub mod windowing;
mod worker_task;
pub mod workspace_dropdown;
pub mod world_units;
pub mod worn_material;

use bevy::{
    app::PluginGroupBuilder,
    ecs::system::SystemState,
    feathers::{FeathersCorePlugin, dark_theme::create_dark_theme, theme::UiTheme},
    input::mouse::{MouseScrollUnit, MouseWheel},
    input_focus::tab_navigation::TabNavigationPlugin,
    picking::hover::HoverMap,
    platform::collections::HashMap,
    prelude::*,
};
use jackdaw_api::prelude::*;
use jackdaw_api_internal::{
    ToAnchorId as _,
    lifecycle::{RegisteredMenuEntry, RegisteredWindow},
};
/// The camera controller the viewport drives, so a test can feed it the
/// pointer input the editor would.
pub use jackdaw_camera;
use jackdaw_feathers::EditorFeathersPlugin;
use jackdaw_feathers::dialog::EditorDialog;
pub use jackdaw_loader::DylibLoaderPlugin;
use jackdaw_panels::{DockLayout, LayoutGroup, SavedDock};
use jackdaw_widgets::menu_bar::MenuAction;
use selection::Selection;

/// Everything needed to start using Jackdaw.
pub mod prelude {
    pub use crate::windowing::{editor_window_plugin, primary_window_attributes};
    pub use crate::{
        AppState, DylibLoaderPlugin, EditorCategory, EditorCorePlugin, EditorDescription,
        EditorHidden, EditorPreview, ExtensionPlugin, JackdawEditorPlugins, SkipSerialization,
    };
    pub use jackdaw_api::prelude::*;
}

/// System set for all editor interaction systems (input handling, viewport clicks,
/// gizmo drags, etc.). Automatically disabled when any dialog is open.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct EditorInteractionSystems;

/// System set for drawing systems. Scheduled in [`PostUpdate`] after all propagation sets.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct JackdawDrawSystems;

/// Run condition: returns `true` when no `EditorDialog` and no
/// pointer-blocking overlay (`BlocksCameraInput`, e.g. the component and
/// entity pickers) exists. Both must freeze viewport interaction so a click on
/// an overlay row does not also fall through to viewport selection.
pub fn no_dialog_open(
    dialogs: Query<(), With<EditorDialog>>,
    overlays: Query<(), With<BlocksCameraInput>>,
) -> bool {
    dialogs.is_empty() && overlays.is_empty()
}

pub use jackdaw_api_internal::{AppState, EditorEntity};

/// Marker component for UI overlays that should block viewport camera input
/// (scroll, pan, orbit) while they exist. Add this to any overlay entity
/// (e.g. prefab picker, context menus) to automatically disable camera controls.
#[derive(Component, Default)]
pub struct BlocksCameraInput;

// `EditorHidden` is now defined in `jackdaw_scene_types`
// alongside `EditorCategory` / `EditorDescription`. It serves both
// roles: as a Bevy `Component` for hiding entities from the hierarchy
// (the original use), and as a `#[reflect(@EditorHidden)]` reflect
// attribute for hiding Component types from the Add Component picker.
// Re-exported via `inspector` module above.

/// Marker component for entities that should not be included in scene serialization.
/// Add this to runtime-generated child entities (brush face meshes, terrain chunks, etc.)
/// that are rebuilt automatically from their parent's component data.
#[derive(Component, Default)]
pub struct NonSerializable;

/// Marker for geometry that is rebuilt around the viewer, and so does not
/// describe the extent of what it draws.
///
/// The framing operators (`view.frame_all`, `view.frame_selected`) skip it. A
/// terrain's clipmap rings reach from the terrain to wherever the camera is
/// standing, so measuring them and moving the camera to suit walks the camera
/// further back on every call. An entity whose drawn geometry carries this
/// marker carries its own `Aabb` for the extent it occupies.
#[derive(Component, Default)]
pub struct ViewDependentBounds;

// `SkipSerialization` is defined in `jackdaw_scene_types`
// alongside `EditorHidden` so user game crates that only depend on
// `jackdaw_runtime` can reach it without pulling in the full editor
// crate. Re-exported via `inspector` module + `prelude` below.

/// The editor plugin group. Construct with [`JackdawEditorPlugins::default`] for the
/// builder, or add the default instance directly with
/// `app.add_plugins(EditorPlugin::default())`.
///
/// The builder lets callers opt out of the built-in extensions and
/// register their own:
///
/// ```ignore
/// App::new()
///     .add_plugins(jackdaw_editor::JackdawEditorPlugins::default()
///         .with_extension("my_tool", || Box::new(MyTool))
///         .build())
///     .run();
/// ```
///
/// To drop the built-in feature-area extensions (Scene Tree, Asset
/// Browser, etc.):
///
/// ```ignore
/// App::new()
///     .add_plugins(jackdaw_editor::JackdawEditorPlugins::default()
///         .with_builtin_extensions(false)
///         .with_extension("my_tool", || Box::new(MyTool))
///         .build())
///     .run();
/// ```
///
/// To additionally load extensions from disk at startup (dynamic
/// library extensions dropped into the user's config directory):
///
/// ```ignore
/// App::new()
///     .add_plugins(jackdaw_editor::JackdawEditorPlugins::default()
///         .with_dylib_loader()
///         .build())
///     .run();
/// ```
pub struct JackdawEditorPlugins {
    /// Reserved so callers use [`JackdawEditorPlugins::default`].
    /// ensuring forward compatibility in case we add fields in the future.
    _pd: PhantomData<()>,
}

impl Default for JackdawEditorPlugins {
    fn default() -> Self {
        Self { _pd: PhantomData }
    }
}

impl PluginGroup for JackdawEditorPlugins {
    fn build(self) -> PluginGroupBuilder {
        // DylibLoaderPlugin is intentionally NOT in this group. The
        // launcher binary (`jackdaw`) opts in by adding it directly,
        // because the launcher is the sole consumer of the
        // `~/.config/jackdaw/games/` and `~/.config/jackdaw/extensions/`
        // dylib install dirs. Per-project static editor binaries
        // Custom standalone editors choose whether to add the loader.
        PluginGroupBuilder::start::<Self>()
            .add(EditorCorePlugin)
            .add(ExtensionPlugin::default())
    }
}

/// Plugin required for the Jackdaw's core functionality.
#[derive(Default)]
pub struct EditorCorePlugin;

impl Plugin for EditorCorePlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<jackdaw_input::InputActionPlugin>() {
            app.add_plugins(jackdaw_input::InputActionPlugin);
        }
        app.init_state::<AppState>();
        jackdaw_runtime::propagate_into_reused_indices(app);
        // A game whose own UI is built on feathers adds the group itself,
        // and the editor loads that game's plugin into this app. Adding a
        // plugin twice is a panic, so the editor takes each of these only
        // where nothing else already has. `FeathersPlugins` is these two
        // together, and a game may have brought either on its own.
        if !app.is_plugin_added::<TabNavigationPlugin>() {
            app.add_plugins(TabNavigationPlugin);
        }
        if !app.is_plugin_added::<FeathersCorePlugin>() {
            app.add_plugins(FeathersCorePlugin);
        }
        if !app.is_plugin_added::<EditorFeathersPlugin>() {
            app.add_plugins(EditorFeathersPlugin);
        }
        // `JackdawBindPlugin` itself stays out: its observers would run
        // authored actions and value writes against the editor's own world.
        // Only the evaluator preview needs is registered here.
        app.register_type::<jackdaw_bind::Bindings>()
            .register_type::<jackdaw_bind::Binding>()
            .register_type::<jackdaw_bind::BindPath>()
            .register_type::<jackdaw_bind::BindContext>()
            .init_resource::<jackdaw_bind::BindFailures>()
            // Neither crate can name the other's half of a string Value
            // binding, so the editor declares both, as a game does.
            .insert_resource(jackdaw_bind::ValueTextTarget(jackdaw_bind::BindPath::new(
                jackdaw_widgets_runtime::text_value_write_path(),
            )))
            .configure_sets(
                PostUpdate,
                jackdaw_widgets_runtime::AuthoredTextSystems
                    .after(jackdaw_bind::BindEvaluationSystems),
            )
            .configure_sets(
                PostUpdate,
                jackdaw_widgets_runtime::AuthoredNodeSystems
                    .after(jackdaw_bind::BindEvaluationSystems),
            )
            .configure_sets(
                PostUpdate,
                jackdaw_widgets_runtime::AuthoredChromeSystems
                    .after(jackdaw_bind::BindEvaluationSystems),
            )
            .add_systems(
                PostUpdate,
                jackdaw_bind::evaluate_bindings
                    .in_set(jackdaw_bind::BindEvaluationSystems)
                    .before(bevy::ui::UiSystems::Layout)
                    .run_if(preview_context::preview_is_evaluating),
            );
        app.add_plugins((
            jackdaw_scene_types::SceneTypesPlugin {
                runtime_mesh_rebuild: false,
            },
            jackdaw_bsn::JackdawBsnPlugin,
            (
                sdk_setup::SdkSetupPlugin,
                scrolling_log::ScrollingLogPlugin,
                span_log::SpanLogPlugin,
                inspector::InspectorPlugin,
                hierarchy::HierarchyPlugin,
                viewport::ViewportPlugin,
                viewport_2d::Viewport2dPlugin,
                viewport_host::ViewportHostPlugin,
                ui_stage::UiStagePlugin,
                ui_text_edit::UiTextEditPlugin,
                preview_context::PreviewContextPlugin,
                authored_widgets::AuthoredWidgetPlugin,
                gizmos::TransformGizmosPlugin,
                commands::CommandHistoryPlugin,
            ),
            (
                selection::SelectionPlugin,
                entity_ops::EntityOpsPlugin,
                scene_io::SceneIoPlugin,
                scenes::ScenesPlugin,
                workspace_dropdown::WorkspaceDropdownPlugin,
                asset_drag::AssetDragPlugin,
                texture_files::TextureFilesPlugin,
                viewport_select::ViewportSelectPlugin,
                snapping::SnappingPlugin,
                jackdaw_localization::LocalizationPlugin,
            ),
        ))
        .add_plugins(sprite_stage::SpriteStagePlugin)
        .add_plugins(sprite_gizmo::SpriteGizmoPlugin)
        .add_plugins(prefab::PrefabPlugin)
        .add_plugins(prefab::watcher::PrefabWatcherPlugin)
        .add_plugins(jackdaw_surface::EnvironmentPlugin)
        .add_plugins(jackdaw_surface::ReflectionProbePlugin)
        .add_plugins(jackdaw_surface::ShadowViewCleanupPlugin)
        .add_plugins(probe_bake::plugin)
        .add_plugins(tags::plugin)
        .add_plugins(recipes::plugin)
        .add_plugins(tile_mode::plugin)
        .add_plugins(terrain_mode::plugin)
        .add_plugins(jackdaw_runtime::MaterialOverridesPlugin)
        .add_plugins(jackdaw_runtime::LodPlugin)
        .add_plugins((
            lod_group::plugin,
            model_lod::plugin,
            lod_upgrade::plugin,
            lod_bar::plugin,
        ))
        .add_plugins(file_ops::FileOpsPlugin)
        .add_plugins(keybinds::KeybindsPlugin)
        .add_plugins(keybind_settings::KeybindSettingsPlugin)
        .add_plugins(play_settings::PlaySettingsPlugin)
        .add_plugins(module_picker::ModulePickerPlugin)
        .add_plugins(project_modules::ProjectModulesPlugin)
        .add_plugins(panel_focus::PanelFocusPlugin)
        .add_plugins((
            (
                viewport_overlays::ViewportOverlaysPlugin,
                schema_preview::SchemaPreviewPlugin,
                type_metadata::TypeMetadataPlugin,
                view_modes::ViewModesPlugin,
                status_bar::StatusBarPlugin,
                build_panel::BuildPanelPlugin,
                game_output_window::GameOutputWindowPlugin,
                project_window::ProjectWindowPlugin,
                modal_transform::ModalTransformPlugin,
            ),
            (
                numeric_transform::NumericTransformPlugin,
                custom_properties::CustomPropertiesPlugin,
                brush::BrushPlugin,
                camera_preview::CameraPreviewPlugin,
                material_preview::MaterialPreviewPlugin,
                material_ui::plugin,
                canvas_snap::plugin,
                canvas_grid::plugin,
                pixel_camera::plugin,
                image_sampling::plugin,
                world_units::plugin,
                sprite_ops::plugin,
                undo_snapshot::plugin,
                migrate_dialog::plugin,
            ),
        ))
        .add_plugins((
            material_browser::MaterialBrowserPlugin,
            draw_brush::DrawBrushPlugin,
            face_grid::FaceGridPlugin,
            brush::mirror_plane_overlay::MirrorPlaneOverlayPlugin,
            asset_ingest::AssetIngestPlugin,
            alignment_guides::AlignmentGuidesPlugin,
            screenshot::plugin,
            reference_image::ReferenceImagePlugin,
            jackdaw_widgets::RadialMenuPlugin,
            camera_settings::plugin,
        ))
        .add_plugins((
            viewport_settings::plugin,
            viewport_quality::plugin,
            viewport_redraw::plugin,
            toolbar_overflow::plugin,
            toolbar_2d::plugin,
            extension_slots::plugin,
        ))
        .add_plugins(native_dialog::NativeDialogPlugin)
        .add_plugins(definition_assets::plugin)
        .add_plugins(asset_index::plugin)
        .add_plugins(thumbnail::plugin)
        .add_plugins(boot_ops::plugin)
        .add_plugins(fps_overlay::plugin)
        .add_plugins(progress::plugin)
        .add_plugins(render_diagnostics::plugin)
        .add_plugins(perf_probe::plugin)
        .add_systems(Update, view_ops::drive_dolly)
        .add_systems(Last, view_ops::track_pointer_focus)
        .add_plugins(operator_tooltip::OperatorTooltipPlugin)
        .add_plugins(jackdaw_node_graph::NodeGraphPlugin)
        .add_plugins(jackdaw_animation::AnimationPlugin)
        .add_plugins(jackdaw_animation_runtime::AnimationRuntimePlugin)
        .add_plugins(animation_mode::plugin)
        .add_plugins(windowing::WindowingPlugin)
        .add_plugins(jackdaw_panels::EditorDockPlugin)
        .add_plugins(input_contexts::InputContextsPlugin)
        .add_plugins(jackdaw_api_internal::ExtensionLoaderPlugin)
        .add_plugins(extensions_dialog::ExtensionsDialogPlugin)
        .add_plugins(hot_reload::HotReloadPlugin)
        .add_plugins(extension_build::ExtensionBuildPlugin)
        .add_plugins(pie::PiePlugin)
        .add_plugins(project_build::ProjectBuildPlugin)
        .add_plugins(play_sync::plugin)
        .add_plugins(play_revert::plugin)
        .add_plugins(live_frame_view::LiveFrameViewPlugin)
        .add_plugins(live_input::LiveInputPlugin)
        .add_plugins(game_panel::GamePanelPlugin)
        .add_plugins(game_panel_header::GamePanelHeaderPlugin)
        .add_plugins(pie_menu::PieMenuPlugin)
        .add_plugins(dock_ops::DockOpsPlugin)
        .add_systems(Startup, register_workspaces)
        .configure_sets(
            Update,
            EditorInteractionSystems
                .run_if(in_state(AppState::Editor))
                .run_if(no_dialog_open),
        )
        .configure_sets(
            PostUpdate,
            JackdawDrawSystems
                .after(bevy::transform::TransformSystems::Propagate)
                .after(bevy::camera::visibility::VisibilitySystems::VisibilityPropagate)
                .run_if(|| std::env::var_os("JD_PERF_NO_DRAW").is_none())
                .run_if(in_state(crate::AppState::Editor)),
        )
        .insert_resource(UiTheme(create_dark_theme()))
        .insert_resource(jackdaw_api_internal::load_active_keymap_preset())
        .init_resource::<layout::ActiveDocument>()
        .init_resource::<layout::SceneViewPreset>()
        .init_resource::<asset_catalog::AssetCatalog>()
        .init_resource::<MenuBarDirty>()
        .init_resource::<MenuBarSlots>()
        // Always available so the Extensions dialog's runtime
        // "Install from file" path can push into it even when
        // `with_dylib_loader()` wasn't called.
        .init_resource::<jackdaw_loader::LoadedDylibs>()
        .add_observer(flag_menu_dirty_on_window_add)
        .add_observer(flag_menu_dirty_on_window_remove)
        .add_observer(flag_menu_dirty_on_menu_entry_add)
        .add_observer(flag_menu_dirty_on_menu_entry_remove)
        .add_systems(
            OnEnter(AppState::Editor),
            (
                layout::spawn_editor_layout,
                ApplyDeferred,
                init_layout,
                populate_menu,
            )
                .chain(),
        )
        .add_systems(
            OnEnter(AppState::Editor),
            (
                run_config::read_run_configs,
                project_definitions::register_project_definitions,
            ),
        )
        // Outside the editor state, since the launcher opens and closes
        // projects too.
        .add_systems(First, project::mirror_open_project)
        .add_systems(
            Update,
            rebuild_menu_if_dirty.run_if(in_state(AppState::Editor)),
        )
        .add_systems(OnExit(AppState::Editor), cleanup_editor)
        .add_systems(
            Update,
            (
                send_scroll_events,
                layout::update_grid_size_label,
                layout::update_active_document_display,
                layout::update_playing_edge,
                layout::update_play_controls,
                layout::theme_transport_text,
                layout::spin_play_icon,
                auto_hide_internal_entities,
                register_animation_entities_in_ast,
                drop_imported_clip_entities.after(register_animation_entities_in_ast),
                auto_save_layout_on_change,
            )
                .run_if(in_state(AppState::Editor)),
        )
        .add_systems(Update, keybind_focus::disable_keyboard_input_when_typing)
        .add_observer(layout::update_toolbar_button_variants)
        .add_observer(on_workspace_changed)
        .add_observer(on_scroll)
        .add_observer(handle_menu_action);
        app.add_plugins(extension_lifecycle::plugin);
    }
}

pub struct ExtensionPlugin {
    pub user_extensions: Vec<std::sync::Arc<dyn Fn() -> Box<dyn JackdawExtension> + Send + Sync>>,
    pub enable_builtin_extensiosn: bool,
}

impl Default for ExtensionPlugin {
    fn default() -> Self {
        Self {
            user_extensions: Vec::new(),
            enable_builtin_extensiosn: true,
        }
    }
}

impl ExtensionPlugin {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register an extension. May be called any number of times.
    pub fn with_extension<T: JackdawExtension + Default>(mut self) -> Self {
        const {
            assert!(size_of::<T>() == 0, "Extension must be a zero-sized type.");
        }
        self.user_extensions
            .push(std::sync::Arc::new(|| Box::new(T::default())));
        self
    }

    /// Control whether Jackdaw's built-in feature-area extensions
    /// (Scene Tree, Project, Timeline, Terminal, Inspector) are
    /// registered. Defaults to `true`.
    pub fn with_builtin_extensions(mut self, enable: bool) -> Self {
        self.enable_builtin_extensiosn = enable;
        self
    }
}

impl Plugin for ExtensionPlugin {
    fn build(&self, app: &mut App) {
        // Extension registration runs during `build()`, before any plugin's
        // `finish()`. Built-ins override
        // `kind()` to `Builtin`; user-supplied extensions default to
        // `Custom`.
        use jackdaw_api_internal::lifecycle::ExtensionAppExt as _;
        if self.enable_builtin_extensiosn {
            app.add_plugins(core_extension::plugin)
                .register_extension::<builtin_extensions::CoreWindowsExtension>()
                .register_extension::<builtin_extensions::ViewportExtension>()
                .register_extension::<builtin_extensions::UiPaletteExtension>()
                .register_extension::<builtin_extensions::ProjectWindowExtension>()
                .register_extension::<builtin_extensions::GamePanelExtension>()
                .register_extension::<build_panel::BuildPanelExtension>()
                .register_extension::<game_output_window::GameOutputExtension>()
                .register_extension::<builtin_extensions::InspectorExtension>()
                .register_extension::<test_input::TestInputExtension>();
        }

        // Bundled behind the default-on `multiplayer` feature. Registers the
        // proxy reflection types the networking authoring components need
        // (`Replication`, `NetworkRoom`) plus the user-toggleable networking
        // extension. Kept a separate gated `if` so the cfg stays localized off
        // the method chain above; `ExtensionAppExt` is already in scope from
        // the `use` above.
        #[cfg(feature = "multiplayer")]
        if self.enable_builtin_extensiosn {
            app.add_plugins(jackdaw_multiplayer::JackdawMultiplayerTypesPlugin)
                .register_extension::<jackdaw_multiplayer_editor::MultiplayerExtension>();
        }

        // Bundled behind the default-on `camera_rig` feature: registers the
        // authorable camera-rig component types (ThirdPersonCamera / FirstPersonCamera /
        // CameraTarget) so they appear in the inspector's component picker under "Camera".
        // No runtime camera systems run in the editor (only the types plugin is added).
        #[cfg(feature = "camera_rig")]
        if self.enable_builtin_extensiosn {
            app.add_plugins(jackdaw_camera_rig::JackdawCameraRigTypesPlugin);
        }

        for ctor in &self.user_extensions {
            let ctor = std::sync::Arc::clone(ctor);
            app.register_extension_with(move || (*ctor)());
        }
    }
}

/// Drained once per frame so multiple registrations coalesce into a
/// single menu-bar rebuild.
#[derive(Resource, Default)]
pub struct MenuBarDirty(pub bool);

/// A top-level menu a feature shows after Edit while the editor is in a state
/// it answers for: its title and rows, or `None` to leave it out.
pub type MenuBarSlot = fn(&World) -> Option<(String, Vec<(String, String)>)>;

/// The registered [`MenuBarSlot`]s, shown in registration order. A feature
/// whose menu comes or goes sets [`MenuBarDirty`] when its state changes.
#[derive(Resource, Default)]
pub struct MenuBarSlots(Vec<MenuBarSlot>);

impl MenuBarSlots {
    pub fn register(&mut self, slot: MenuBarSlot) {
        self.0.push(slot);
    }
}

fn rebuild_menu_if_dirty(world: &mut World) {
    if !world.resource::<MenuBarDirty>().0 {
        return;
    }
    world.resource_mut::<MenuBarDirty>().0 = false;
    if let Err(err) = world.run_system_cached(populate_menu) {
        error!("Failed to rebuild menu: {err:?}");
    }
}

fn flag_menu_dirty_on_window_add(_: On<Add<RegisteredWindow>>, mut dirty: ResMut<MenuBarDirty>) {
    dirty.0 = true;
}

fn flag_menu_dirty_on_window_remove(
    _: On<Remove<RegisteredWindow>>,
    mut dirty: ResMut<MenuBarDirty>,
) {
    dirty.0 = true;
}

fn flag_menu_dirty_on_menu_entry_add(
    _: On<Add<RegisteredMenuEntry>>,
    mut dirty: ResMut<MenuBarDirty>,
) {
    dirty.0 = true;
}

fn flag_menu_dirty_on_menu_entry_remove(
    _: On<Remove<RegisteredMenuEntry>>,
    mut dirty: ResMut<MenuBarDirty>,
) {
    dirty.0 = true;
}

/// Auto-hide unnamed child entities (likely Bevy internals like shadow cascades).
/// Skips GLTF descendants so they appear in the hierarchy panel, and prefab
/// instances: one whose prefab the project has not got inherits no name, and
/// hiding it takes the only sign a reference is dangling out of the scene.
fn auto_hide_internal_entities(
    mut commands: Commands,
    new_entities: Query<
        (Entity, Option<&Name>, Option<&ChildOf>),
        (
            Added<Transform>,
            Without<EditorEntity>,
            Without<EditorHidden>,
            Without<brush::BrushMeshChunk>,
            Without<prefab::IsA>,
        ),
    >,
    parent_query: Query<&ChildOf>,
    gltf_sources: Query<(), With<entity_ops::GltfSource>>,
) {
    for (entity, name, parent) in &new_entities {
        if name.is_none() && parent.is_some() {
            // Skip GLTF descendants, they'll be shown in the hierarchy.
            let mut current = entity;
            let mut is_gltf_descendant = false;
            while let Ok(&ChildOf(p)) = parent_query.get(current) {
                if gltf_sources.contains(p) {
                    is_gltf_descendant = true;
                    break;
                }
                current = p;
            }
            if is_gltf_descendant {
                continue;
            }

            // Something later this frame may despawn a transient entity.
            if let Ok(mut ec) = commands.get_entity(entity) {
                ec.try_insert(EditorHidden);
            }
        }
    }
}

/// After the animation crate spawns new clip/track/keyframe entities,
/// register them in the JSN AST so they participate in save/load and
/// undo/redo snapshotting. Runs every frame; cheap because
/// `register_entity_in_ast` is a no-op for already-registered entities.
fn register_animation_entities_in_ast(
    world: &mut World,
    params: &mut QueryState<
        Entity,
        Or<(
            Added<jackdaw_animation::Clip>,
            Added<jackdaw_animation::AnimationTrack>,
            Added<jackdaw_animation::Vec3Keyframe>,
            Added<jackdaw_animation::QuatKeyframe>,
            Added<jackdaw_animation::F32Keyframe>,
            Added<jackdaw_animation::AnimationBlendGraph>,
            Added<jackdaw_node_graph::GraphNode>,
            Added<jackdaw_node_graph::Connection>,
        )>,
    >,
) {
    let entities: Vec<Entity> = params.iter(world).collect();
    for entity in entities {
        scene_io::register_entity_in_ast(world, entity);
    }
}

/// Drop the glTF clip entities an earlier version of the editor wrote into
/// documents.
///
/// Those children were the answer to "what can this model play", which is now
/// the editor's animation library rather than anything the document holds. A
/// document that still carries them loads, loses them, and resaves without
/// them.
fn drop_imported_clip_entities(
    world: &mut World,
    stale: &mut QueryState<Entity, With<jackdaw_animation::GltfClipRef>>,
) {
    let stale: Vec<Entity> = stale.iter(world).collect();
    for entity in stale {
        crate::commands::despawn_scene_entity(world, entity);
    }
}

/// The View menu's viewport camera rows: field of view and far clip presets, and looking through a scene camera.
fn viewport_lens_rows(lens: &camera_settings::CameraPreferences) -> Vec<(String, String)> {
    let id = camera_settings::ViewportCameraOp::ID;
    let fov = [30.0_f32, 45.0, 60.0, 75.0, 90.0].map(|degrees| {
        jackdaw_feathers::menu_bar::checked_row(
            (lens.fov_degrees - degrees).abs() < 0.01,
            format!("{OP_PREFIX}{id}?fov={degrees}"),
            format!("{degrees} degrees"),
        )
    });
    let far = [1000.0_f32, 5000.0, 10000.0, 50000.0].map(|metres| {
        jackdaw_feathers::menu_bar::checked_row(
            (lens.far - metres).abs() < 0.01,
            format!("{OP_PREFIX}{id}?far={metres}"),
            format!("{metres} m"),
        )
    });
    [
        jackdaw_feathers::menu_bar::submenu_row("Field of View", fov),
        jackdaw_feathers::menu_bar::submenu_row("Far Clip", far),
        vec![op_entry::<camera_settings::ViewportLookThroughOp>(
            "Look Through Selected Camera",
        )],
    ]
    .concat()
}

/// One View-menu row for a canvas view toggle.
fn canvas_view_row<O: jackdaw_api::op::Operator>(on: bool, label: &str) -> (String, String) {
    jackdaw_feathers::menu_bar::checked_row(
        on,
        format!("{OP_PREFIX}{}?on={}", O::ID, !on),
        label.to_string(),
    )
}

fn populate_menu(
    world: &mut World,
    menu_bar_entity: &mut SystemState<
        Single<Entity, With<jackdaw_feathers::menu_bar::MenuBarRoot>>,
    >,
) {
    let Ok(menu_bar_entity) = menu_bar_entity.get(world).map(Single::into_inner) else {
        return;
    };

    // Collect extension-contributed menu entries for menus OTHER than
    // "Add". The "Add" menu goes through the shared
    // `collect_add_menu_items` helper below so the toolbar and the
    // scene-tree picker present identical content.
    let mut ext_menu_entries = HashMap::<_, Vec<ExtensionMenuEntry>>::new();
    {
        // The heading is the extension's own label, not its id: an id like
        // `jackdaw.core` names the package, not a menu group.
        let extension_labels = world
            .resource::<jackdaw_api_internal::lifecycle::ExtensionCatalog>()
            .iter_with_content()
            .map(|(id, label, ..)| (id, label))
            .collect::<HashMap<_, _>>();
        let mut q = world.query::<(&RegisteredMenuEntry, Option<&ChildOf>)>();
        let registered: Vec<_> = q
            .iter(world)
            .filter(|(entry, _)| entry.menu != TopLevelMenu::Add)
            .map(|(entry, parent)| {
                (
                    entry.menu.clone(),
                    format!("{OP_PREFIX}{}", entry.operator_id),
                    entry.label.clone(),
                    parent.map(ChildOf::parent),
                )
            })
            .collect();
        for (menu, action, label, owner) in registered {
            let heading = owner
                .and_then(|owner| world.get::<jackdaw_api_internal::lifecycle::Extension>(owner))
                .and_then(|extension| extension_labels.get(&extension.id).cloned())
                .unwrap_or_else(|| add_entity_picker::EXTENSIONS_SECTION.to_string());
            ext_menu_entries
                .entry(menu)
                .or_default()
                .push(ExtensionMenuEntry {
                    heading,
                    action,
                    label,
                });
        }
    }

    // Collect window entries from WindowRegistry grouped by default_area.
    // Built-in windows have a default_area, extension windows don't (empty string).
    let window_registry = world.resource::<jackdaw_panels::WindowRegistry>();
    let mut by_area: std::collections::BTreeMap<String, Vec<(String, String)>> =
        std::collections::BTreeMap::new();
    for descriptor in window_registry.iter().filter(|d| !d.unlisted) {
        let area_key = if is_remote_window(&descriptor.id) {
            "zy_remote".to_string()
        } else if descriptor.default_area.is_empty() {
            "zz_extensions".to_string()
        } else {
            descriptor.default_area.clone()
        };
        by_area.entry(area_key).or_default().push((
            format!("{OP_PREFIX}window.open?window_id={}", descriptor.id),
            descriptor.name.clone(),
        ));
    }
    // Build the Window menu with separators between area groups, followed
    // by Reset Layout at the bottom.
    let mut window_entries: Vec<(String, String)> = Vec::new();
    let area_order = [
        DefaultArea::Left.anchor_id(),
        DefaultArea::Center.anchor_id(),
        DefaultArea::BottomDock.anchor_id(),
        DefaultArea::RightSidebar.anchor_id(),
        "zy_remote".to_string(),
        "zz_extensions".to_string(),
    ];
    let mut first = true;
    for area in area_order {
        let Some(entries) = by_area.get(&area) else {
            continue;
        };
        if !first {
            window_entries.push(separator());
        }
        first = false;
        for (id, name) in entries {
            window_entries.push((id.clone(), name.clone()));
        }
    }
    if !window_entries.is_empty() {
        window_entries.push(separator());
    }
    window_entries.push((
        format!("{OP_PREFIX}window.reset_layout"),
        "Reset Layout".to_string(),
    ));

    // Shared with the scene-tree Add Entity picker, so the two stay in
    // lockstep.
    let add_menu = add_entity_picker::add_menu_rows(world);

    // The same two switches the canvas's own Snap menu carries.
    let canvas = world
        .get_resource::<canvas_snap::CanvasSnap>()
        .copied()
        .unwrap_or_default();
    let lens = world
        .get_resource::<camera_settings::CameraPreferences>()
        .copied()
        .unwrap_or_default();

    // Current hot-reload state ->reflect in the menu label.
    let hot_reload_on = world
        .get_resource::<hot_reload::HotReloadEnabled>()
        .map(|h| h.0)
        .unwrap_or(false);
    let hot_reload_label = if hot_reload_on {
        "Hot Reload: On"
    } else {
        "Hot Reload: Off"
    };

    let mut menu_items = [
        (
            TopLevelMenu::File,
            file_menu_rows(hot_reload_label, recent_projects_rows()),
        ),
        (
            TopLevelMenu::Edit,
            vec![
                op_entry::<history_ops::HistoryUndoOp>("Undo"),
                op_entry::<history_ops::HistoryRedoOp>("Redo"),
                separator(),
                op_entry::<entity_ops::EntityDeleteOp>("Delete"),
                op_entry::<entity_ops::EntityDuplicateOp>("Duplicate"),
                separator(),
                op_entry::<ui_grouping::UiGroupIntoOp>("Group Into Container"),
                op_entry::<ui_grouping::UiUngroupOp>("Ungroup"),
                separator(),
                op_entry::<ui_align::UiAlignLeftOp>("Align Left"),
                op_entry::<ui_align::UiAlignCenterXOp>("Align Center Horizontally"),
                op_entry::<ui_align::UiAlignRightOp>("Align Right"),
                op_entry::<ui_align::UiAlignTopOp>("Align Top"),
                op_entry::<ui_align::UiAlignCenterYOp>("Align Center Vertically"),
                op_entry::<ui_align::UiAlignBottomOp>("Align Bottom"),
                op_entry::<ui_align::UiDistributeHorizontalOp>("Distribute Horizontally"),
                op_entry::<ui_align::UiDistributeVerticalOp>("Distribute Vertically"),
                separator(),
                op_entry::<draw_brush::BrushJoinOp>("Join (Convex Merge)"),
                op_entry::<draw_brush::BrushCsgSubtractOp>("CSG Subtract"),
                op_entry::<draw_brush::BrushCsgIntersectOp>("CSG Intersect"),
                op_entry::<draw_brush::BrushExtendFaceToBrushOp>("Extend to Brush"),
            ],
        ),
        (
            TopLevelMenu::View,
            [
                vec![
                    op_entry::<view_ops::ViewToggleWireframeOp>("Toggle Wireframe"),
                    op_entry::<view_ops::ViewToggleXrayOp>("Toggle X-Ray"),
                    op_entry::<view_ops::ViewToggleBoundingBoxesOp>("Toggle Bounding Boxes"),
                    op_entry::<view_ops::ViewCycleBoundingBoxModeOp>("Cycle Bounding Box Mode"),
                    op_entry::<view_ops::ViewToggleFaceGridOp>("Toggle Face Grid"),
                    op_entry::<view_ops::ViewToggleBrushWireframeOp>("Toggle Brush Wireframe"),
                    op_entry::<view_ops::ViewToggleBrushOutlineOp>("Toggle Brush Outline"),
                    op_entry::<view_ops::ViewToggleAlignmentGuidesOp>("Toggle Alignment Guides"),
                ],
                vec![
                    op_entry::<lod_group::ViewCycleForcedLodOp>("Cycle Forced LOD"),
                    op_entry::<lod_bar::ViewToggleLodColorsOp>("Toggle LOD Colors"),
                    op_entry::<view_ops::ViewTogglePerspOrthoOp>(
                        "Toggle Perspective / Orthographic",
                    ),
                    op_entry::<view_ops::ViewFrameSelectedOp>("Frame Selected"),
                    op_entry::<view_ops::ViewFrameAllOp>("Frame All"),
                    separator(),
                ],
                viewport_lens_rows(&lens),
                vec![
                    separator(),
                    op_entry::<viewport_settings::ViewportStatsToggleOp>("Toggle Stats"),
                    separator(),
                    op_entry::<view_ops::ViewUiZoomInOp>("Zoom UI In"),
                    op_entry::<view_ops::ViewUiZoomOutOp>("Zoom UI Out"),
                    op_entry::<view_ops::ViewUiZoomResetOp>("Reset UI Zoom"),
                    separator(),
                    canvas_view_row::<canvas_snap::CanvasRulersOp>(
                        canvas.show_rulers,
                        "Canvas Rulers",
                    ),
                    canvas_view_row::<canvas_snap::CanvasGuidesOp>(
                        canvas.show_guides,
                        "Canvas Guides",
                    ),
                ],
            ]
            .concat(),
        ),
        (TopLevelMenu::Add, add_menu),
        (TopLevelMenu::Window, window_entries),
    ]
    .map(|(menu, actions)| (menu.order(), [(menu.id(), actions)].into_iter().collect()))
    .into_iter()
    .collect::<BTreeMap<u8, HashMap<String, Vec<(String, String)>>>>();

    for (menu, entries) in ext_menu_entries {
        let rows = menu_items
            .entry(menu.order())
            .or_default()
            .entry(menu.id())
            .or_default();
        append_extension_entries(rows, entries);
    }
    let mut menu_items: Vec<(String, Vec<(String, String)>)> =
        menu_items.into_values().flatten().collect();
    let slots = world
        .get_resource::<MenuBarSlots>()
        .map(|slots| slots.0.clone())
        .unwrap_or_default();
    let at = menu_items
        .iter()
        .position(|(id, _)| *id == TopLevelMenu::Edit.id())
        .map_or(0, |edit| edit + 1);
    let slot_menus: Vec<_> = slots.into_iter().filter_map(|slot| slot(world)).collect();
    menu_items.splice(at..at, slot_menus);

    jackdaw_feathers::menu_bar::populate_menu_bar(world, menu_bar_entity, menu_items);
}

/// Open a registered dock window by id.
#[operator(
    id = "window.open",
    label = "Open Window",
    description = "Open a dock window.",
    allows_undo = false,
    params(window_id(String, doc = "Catalog id of the dock window to open."))
)]
pub(crate) fn window_open(
    params: In<OperatorParameters>,
    registry: Res<jackdaw_panels::WindowRegistry>,
    mut commands: bevy::prelude::Commands,
) -> Option<OperatorResult> {
    let window_id = params
        .as_str("window_id")
        .map(viewport::canonical_window_id)
        .map(str::to_string)?;
    // Reject unknown ids up front so callers get `Cancelled` rather
    // than a silent no-op + `Finished`. Lets the menu/tooltip pipeline
    // distinguish "user opened a window" from "user clicked a stale
    // menu entry whose extension unloaded."
    registry.get(&window_id)?;
    // Focus the tab if this window already has one, rather than docking a
    // second tab for it.
    commands.queue(move |world: &mut World| {
        open_window_in_default_area_if_absent(world, &window_id);
    });
    Some(OperatorResult::Finished)
}

/// Turn the Preview Context session on or off, and optionally scrub one
/// numeric field of the scratch entity, which is editor-only state.
#[operator(
    id = "preview.set",
    label = "Set Preview Context",
    description = "Toggle the preview session, optionally scrubbing one field.",
    allows_undo = false,
    params(
        on(bool, default = true, doc = "`true` starts the session."),
        type_path(String, default = "", doc = "Component to scrub, e.g. \"Transform\"."),
        field(String, default = "", doc = "Field path within that component."),
        value(f64, default = 0.0, doc = "Number to write into that field.")
    )
)]
pub(crate) fn preview_set(
    params: In<OperatorParameters>,
    mut commands: bevy::prelude::Commands,
) -> OperatorResult {
    let on = params.as_bool("on").unwrap_or(true);
    let scrub = match (params.as_str("type_path"), params.as_str("field")) {
        (Some(type_path), Some(field)) if !type_path.is_empty() && !field.is_empty() => Some((
            preview_context::PreviewField::new(type_path, field),
            params.as_float("value").unwrap_or_default(),
        )),
        _ => None,
    };
    commands.queue(move |world: &mut World| {
        preview_context::set_preview(world, on);
        if let Some((field, value)) = scrub
            && let Err(err) = preview_context::write_scratch_field(
                world,
                &field,
                preview_context::PreviewValue::Number(value),
            )
        {
            warn!("preview.set: {err}");
        }
    });
    OperatorResult::Finished
}

/// Open a top-level menu by its label, as a click on it would. Writes the
/// menu bar's own open state and nothing else. Of menus sharing a label, the
/// one in the viewport panel under the pointer opens.
#[operator(
    id = "menu.open",
    label = "Open Menu",
    description = "Open the top-level menu with this label.",
    allows_undo = false,
    params(name(String, doc = "Menu label as the bar shows it, e.g. \"File\"."))
)]
pub(crate) fn menu_open(
    params: In<OperatorParameters>,
    mut commands: bevy::prelude::Commands,
    mut state: ResMut<jackdaw_widgets::menu_bar::MenuBarState>,
    items: Query<(
        Entity,
        &jackdaw_widgets::menu_bar::MenuBarItem,
        &bevy::ui::ComputedNode,
        &bevy::ui::ui_transform::UiGlobalTransform,
    )>,
    windows: Query<&Window>,
    mut backgrounds: Query<
        (Entity, &mut BackgroundColor),
        With<jackdaw_widgets::menu_bar::MenuBarItem>,
    >,
    parents: Query<&ChildOf>,
    active: Option<Res<viewport::ActiveViewport>>,
) -> Option<OperatorResult> {
    let name = params.as_str("name").map(str::to_string)?;
    let in_focused_panel = |entity: Entity| {
        let host = active.as_ref().and_then(|active| active.host);
        host.is_some_and(|host| parents.iter_ancestors(entity).any(|parent| parent == host))
    };
    if jackdaw_feathers::menu_bar::open_menu_named(
        &name,
        &mut commands,
        &mut state,
        &items,
        &windows,
        &mut backgrounds,
        in_focused_panel,
    ) {
        Some(OperatorResult::Finished)
    } else {
        warn!("menu.open: no menu labelled '{name}'");
        None
    }
}

/// Expand a group of an open menu by its label, as resting the pointer on
/// its row does. Writes the menu's own open state and nothing else.
#[operator(
    id = "menu.hover",
    label = "Expand Menu Group",
    description = "Expand the open menu's group with this label.",
    allows_undo = false,
    params(name(String, doc = "Group label as the menu shows it, e.g. \"3D\"."))
)]
pub(crate) fn menu_hover(
    params: In<OperatorParameters>,
    mut commands: bevy::prelude::Commands,
    mut state: ResMut<jackdaw_feathers::menu_bar::SubmenuState>,
    rows: Query<(
        &jackdaw_feathers::menu_bar::SubmenuRow,
        &bevy::ui::ComputedNode,
        &bevy::ui::ui_transform::UiGlobalTransform,
        &ChildOf,
    )>,
    row_ids: Query<(Entity, &jackdaw_feathers::menu_bar::SubmenuRow)>,
    dropdowns: Query<
        (
            &bevy::ui::ComputedNode,
            &bevy::ui::ui_transform::UiGlobalTransform,
        ),
        With<jackdaw_widgets::menu_bar::MenuBarDropdown>,
    >,
    windows: Query<&Window>,
) -> Option<OperatorResult> {
    let name = params.as_str("name").map(str::to_string)?;
    if jackdaw_feathers::menu_bar::open_submenu_named(
        &name,
        &mut commands,
        &mut state,
        &rows,
        &row_ids,
        &dropdowns,
        &windows,
    ) {
        Some(OperatorResult::Finished)
    } else {
        warn!("menu.hover: no open menu has a group labelled '{name}'");
        None
    }
}

/// Open one of the recent projects, the way the Open Recent list does.
#[operator(
    id = "project.open_recent",
    label = "Open Recent Project",
    description = "Open a project from the recent list.",
    allows_undo = false,
    params(path(String, doc = "Directory the project lives in."))
)]
pub(crate) fn project_open_recent(
    params: In<OperatorParameters>,
    mut commands: bevy::prelude::Commands,
) -> Option<OperatorResult> {
    let path = std::path::PathBuf::from(unescape_action_value(params.as_str("path")?));
    commands.insert_resource(launcher_mode::PendingAutoOpen {
        path,
        skip_build: false,
    });
    commands.queue(|world: &mut World| {
        world
            .resource_mut::<NextState<AppState>>()
            .set(AppState::ProjectSelect);
    });
    Some(OperatorResult::Finished)
}

/// Reset the dock layout to its default.
#[operator(
    id = "window.reset_layout",
    label = "Reset Layout",
    description = "Restore the default panel layout.",
    allows_undo = false
)]
pub(crate) fn window_reset_layout(
    _: In<OperatorParameters>,
    mut commands: bevy::prelude::Commands,
) -> OperatorResult {
    commands.queue(reset_layout);
    OperatorResult::Finished
}

/// Build a menu-entry tuple whose action id is the given operator's
/// `ID` wrapped in the feathers `op:` prefix. Keeps operator ids out
/// of UI code; callers pass the `Op` type, not a hand-typed string.
fn op_entry<O: Operator>(label: impl Into<String>) -> (String, String) {
    (format!("op:{}", O::ID), label.into())
}

/// One extension-contributed menu row, and the section it belongs under.
struct ExtensionMenuEntry {
    heading: String,
    action: String,
    label: String,
}

/// Append extension-contributed rows to a menu, each extension opening its
/// own labelled section.
///
/// An entry naming an operator the built-in list already carries is
/// dropped. The comparison is on the operator alone, so a parametrised
/// built-in row still counts as carrying it.
fn append_extension_entries(
    rows: &mut Vec<(String, String)>,
    mut entries: Vec<ExtensionMenuEntry>,
) {
    entries.sort_by(|a, b| (&a.heading, &a.label).cmp(&(&b.heading, &b.label)));
    // Deduplicated against the rows already there and within the batch:
    // two extensions can register the same operator.
    let mut seen: std::collections::HashSet<String> = rows
        .iter()
        .map(|(action, _)| action_operator_id(action).to_string())
        .collect();
    entries.retain(|entry| seen.insert(action_operator_id(&entry.action).to_string()));

    let mut current: Option<String> = None;
    for entry in entries {
        if current.as_deref() != Some(entry.heading.as_str()) {
            if !rows.is_empty() {
                rows.push(separator());
            }
            rows.push(section_label(&entry.heading));
            current = Some(entry.heading);
        }
        rows.push((entry.action, entry.label));
    }
}

/// The operator an `op:` action names, without its parameters. A row that
/// is not an operator action answers with itself.
fn action_operator_id(action: &str) -> &str {
    let Some(rest) = action.strip_prefix(OP_PREFIX) else {
        return action;
    };
    rest.split_once('?').map_or(rest, |(id, _)| id)
}

/// Menu separator row. Feathers renders any `(---, _)` entry as a
/// horizontal divider.
fn separator() -> (String, String) {
    (
        jackdaw_feathers::menu_bar::SEPARATOR_ACTION.to_string(),
        String::new(),
    )
}

/// Non-interactive section heading row.
fn section_label(name: &str) -> (String, String) {
    (
        format!(
            "{}{name}",
            jackdaw_feathers::menu_bar::SECTION_ACTION_PREFIX
        ),
        String::new(),
    )
}

/// The File menu: entries and dividers, no headings.
fn file_menu_rows(hot_reload_label: &str, recent: Vec<(String, String)>) -> Vec<(String, String)> {
    [
        new_scene_rows(),
        vec![op_entry::<crate::scenes::operators::SceneOpenOp>("Open")],
        recent,
        vec![
            op_entry::<crate::scenes::operators::SceneCloseOp>("Close Tab"),
            separator(),
            op_entry::<scene_ops::SceneSaveOp>("Save"),
            op_entry::<scene_ops::SceneSaveAsOp>("Save As..."),
            op_entry::<crate::scenes::operators::SceneSaveAllOp>("Save All"),
            op_entry::<scene_ops::SceneSaveSelectionAsPrefabOp>("Save Selection as Prefab"),
            separator(),
            op_entry::<app_ops::AppOpenKeybindsOp>("Keybinds..."),
            op_entry::<app_ops::AppOpenExtensionsOp>("Extensions..."),
            op_entry::<project_modules::ProjectModulesOp>("Modules..."),
            op_entry::<app_ops::AppToggleHotReloadOp>(hot_reload_label),
            op_entry::<app_ops::AppGoHomeOp>("Home"),
        ],
    ]
    .concat()
}

/// The File menu's `New` group: one row per scene kind, expanding on
/// hover. Each row is `scene.new` with an `op:<id>?key=value` clause naming
/// the kind.
pub fn new_scene_rows() -> Vec<(String, String)> {
    let kinds = ["3d", "2d", "ui"]
        .into_iter()
        .zip(["3D", "2D", "UI"])
        .map(|(kind, label)| {
            (
                format!(
                    "{OP_PREFIX}{}?kind={kind}",
                    crate::scenes::operators::SceneNewOp::ID
                ),
                label.to_string(),
            )
        })
        .collect::<Vec<_>>();
    jackdaw_feathers::menu_bar::submenu_row("New", kinds)
}

/// How many recent projects the File menu lists before the rest stay in
/// the dialog.
const RECENT_MENU_LIMIT: usize = 10;

/// The File menu's Open Recent group: a row per recent project, expanding
/// on hover. With nothing to list it is a plain row that opens the dialog.
fn recent_projects_rows() -> Vec<(String, String)> {
    let recent = project::read_recent_projects();
    if recent.projects.is_empty() {
        return vec![op_entry::<scene_ops::SceneOpenRecentOp>("Open Recent...")];
    }
    let projects = recent
        .projects
        .iter()
        .take(RECENT_MENU_LIMIT)
        .map(|entry| {
            (
                format!(
                    "{OP_PREFIX}{}?path={}",
                    ProjectOpenRecentOp::ID,
                    escape_action_value(&entry.path.to_string_lossy())
                ),
                entry.name.clone(),
            )
        })
        .collect::<Vec<_>>();
    jackdaw_feathers::menu_bar::submenu_row("Open Recent", projects)
}

/// Percent-escape the characters an `op:` action string gives meaning to
/// (`?`, `&`, `=`, `%`), so a parameter carrying one arrives whole.
fn escape_action_value(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '%' => escaped.push_str("%25"),
            '?' => escaped.push_str("%3F"),
            '&' => escaped.push_str("%26"),
            '=' => escaped.push_str("%3D"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// Undo `escape_action_value`. Text that was never escaped comes back
/// unchanged, including a bare `%`.
fn unescape_action_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(index) = rest.find('%') {
        out.push_str(&rest[..index]);
        let escape = rest
            .get(index + 1..index + 3)
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        match escape {
            Some(byte) => {
                out.push(byte as char);
                rest = &rest[index + 3..];
            }
            None => {
                out.push('%');
                rest = &rest[index + 1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Dispatch `op:`-prefixed [`MenuAction`] events emitted by callers that
/// don't go through feathers' button click path (e.g. the Add Entity
/// picker). The feathers menu bar dispatches op-actions through
/// [`jackdaw_feathers::button::ButtonOperatorCall`] directly and does
/// not fire `MenuAction` for those, so this handler only sees
/// free-standing `op:` events. Always plain `op:OP_ID` form ;
/// parametrised dispatch goes through `ButtonOperatorCall.params`.
fn handle_menu_action(event: On<MenuAction>, mut commands: Commands) {
    // An Assets row creates a file of its kind in the folder the browser is
    // showing, which is what `asset.new` does with no path of its own.
    if let Some(kind) = event
        .action
        .strip_prefix(creation_taxonomy::ASSET_ACTION_PREFIX)
    {
        commands
            .operator(definition_assets::AssetNewOp::ID)
            .param("type", kind.to_string())
            .call();
        return;
    }
    // The UI Widgets rows go through `instantiate_widget` so the new node
    // is authored, undoable, and in the document.
    if let Some(widget_id) = event
        .action
        .strip_prefix(add_entity_picker::WIDGET_ACTION_PREFIX)
    {
        let widget_id = widget_id.to_string();
        commands.queue(move |world: &mut World| {
            if let Err(error) = ui_palette::instantiate_widget(world, &widget_id) {
                warn!("could not add `{widget_id}`: {error}");
            }
        });
        return;
    }
    let Some(op_id) = event.action.strip_prefix(OP_PREFIX) else {
        return;
    };
    let op_id = op_id.to_string();
    commands.queue(move |world: &mut World| {
        if let Err(err) = world.operator(op_id.clone()).call() {
            error!("operator dispatch failed for `{op_id}`: {err}");
        }
    });
}

/// TODO: This should not exist. All actions should be operators.
/// Remove this once the operatorification is done.
const OP_PREFIX: &str = "op:";

/// Wrap an entity-spawning closure in a `SpawnEntity` command so Ctrl+Z can undo it.
pub(crate) fn spawn_undoable<F>(world: &mut World, label: &str, spawn: F)
where
    F: Fn(&mut World) -> Entity + Send + Sync + 'static,
{
    let mut cmd: Box<dyn jackdaw_commands::EditorCommand> =
        Box::new(commands::SpawnEntity::new(spawn, label.to_string()));
    cmd.execute(world);
    world
        .resource_mut::<commands::CommandHistory>()
        .push_executed(cmd);
}

fn cleanup_editor(world: &mut World) {
    // 1. Clear scene entities
    scene_io::clear_scene_entities(world);

    // 2. Despawn all EditorEntity entities
    let editor_entities: Vec<Entity> = world
        .query_filtered::<Entity, With<EditorEntity>>()
        .iter(world)
        .collect();
    for entity in editor_entities {
        if let Ok(ec) = world.get_entity_mut(entity) {
            ec.despawn();
        }
    }

    // 3. Despawn Camera2d entities (editor UI camera)
    let cameras: Vec<Entity> = world
        .query_filtered::<Entity, With<Camera2d>>()
        .iter(world)
        .collect();
    for entity in cameras {
        if let Ok(ec) = world.get_entity_mut(entity) {
            ec.despawn();
        }
    }

    // 4. Despawn any open dialogs
    let dialogs: Vec<Entity> = world
        .query_filtered::<Entity, With<jackdaw_feathers::dialog::EditorDialog>>()
        .iter(world)
        .collect();
    for entity in dialogs {
        if let Ok(ec) = world.get_entity_mut(entity) {
            ec.despawn();
        }
    }

    // 5. Reset resources. The catalog, the asset index and the material
    // registry all describe the project being closed.
    world.insert_resource(scene_io::SceneFilePath::default());
    world.insert_resource(Selection::default());
    world.insert_resource(commands::CommandHistory::default());
    world.insert_resource(asset_catalog::AssetCatalog::default());
    world.insert_resource(material_assets::MaterialRegistry::default());
    project_definitions::forget_project_definitions(world);
    world.insert_resource(asset_files::AssetKindCache::default());
    world.insert_resource(asset_index::AssetIndex::default());
    world.insert_resource(definition_assets::OpenDefinition::default());
    // The open tabs, and the per-tab state the active one keeps in the world,
    // all belong to the project being closed; the next project opens its own.
    world.insert_resource(scenes::Scenes::default());
    world.insert_resource(scenes::confirm_dialog::PendingTabClose::default());
    scene_io::hooks::forget_project(world);
    scenes::reset_scene_resources(world);
    world.insert_resource(brush::BrushSelection::default());
    project_build::forget_project_types(world);

    // 6. Remove project root
    world.remove_resource::<project::ProjectRoot>();

    // 7. Reset menu bar state
    let dropdown_to_despawn = {
        let mut menu_state = world.resource_mut::<jackdaw_widgets::menu_bar::MenuBarState>();
        menu_state.open_menu = None;
        menu_state.dropdown_entity.take()
    };
    if let Some(dropdown) = dropdown_to_despawn
        && let Ok(ec) = world.get_entity_mut(dropdown)
    {
        ec.despawn();
    }
}

pub(crate) fn open_recent_dialog(world: &mut World) {
    let recent = project::read_recent_projects();

    let mut dialog_event = jackdaw_feathers::dialog::OpenDialogEvent::new("Open Recent", "")
        .without_cancel()
        .with_close_button(true)
        .without_content_padding();
    dialog_event.action = None;
    world.commands().trigger(dialog_event);
    world.flush();

    // Find the DialogChildrenSlot and spawn rows inside it
    let slot_entity = world
        .query_filtered::<Entity, With<jackdaw_feathers::dialog::DialogChildrenSlot>>()
        .iter(world)
        .next();

    let Some(slot_entity) = slot_entity else {
        return;
    };

    let editor_font = world
        .resource::<jackdaw_feathers::icons::EditorFont>()
        .0
        .clone();

    // A first run has nothing to list, and the dialog still opens to say so.
    if recent.projects.is_empty() {
        world.commands().spawn((
            Node {
                width: Val::Percent(100.0),
                padding: UiRect::all(Val::Px(16.0)),
                ..Default::default()
            },
            children![(
                Text::new("No projects opened yet."),
                TextFont {
                    font: editor_font.clone().into(),
                    font_size: jackdaw_feathers::tokens::TEXT_SIZE,
                    ..Default::default()
                },
                TextColor(jackdaw_feathers::tokens::TEXT_SECONDARY),
                Pickable::IGNORE,
            )],
            ChildOf(slot_entity),
        ));
        world.flush();
        return;
    }

    for entry in &recent.projects {
        let path = entry.path.clone();
        let name = entry.name.clone();
        let path_display = entry.path.to_string_lossy().to_string();
        let font = editor_font.clone();

        let row = world
            .commands()
            .spawn((
                Node {
                    flex_direction: FlexDirection::Column,
                    width: Val::Percent(100.0),
                    padding: UiRect::all(Val::Px(10.0)),
                    row_gap: Val::Px(2.0),
                    ..Default::default()
                },
                BackgroundColor(jackdaw_feathers::tokens::TOOLBAR_BG),
                children![
                    (
                        Text::new(name),
                        TextFont {
                            font: font.clone().into(),
                            font_size: jackdaw_feathers::tokens::TEXT_SIZE_LG,
                            ..Default::default()
                        },
                        TextColor(jackdaw_feathers::tokens::TEXT_PRIMARY),
                        Pickable::IGNORE,
                    ),
                    (
                        Text::new(path_display),
                        TextFont {
                            font: font.into(),
                            font_size: jackdaw_feathers::tokens::TEXT_SIZE_SM,
                            ..Default::default()
                        },
                        TextColor(jackdaw_feathers::tokens::TEXT_SECONDARY),
                        Pickable::IGNORE,
                    ),
                ],
            ))
            .id();

        // Hover effects
        world.commands().entity(row).observe(
            |hover: On<PointerOver>, mut bg: Query<&mut BackgroundColor>| {
                if let Ok(mut bg) = bg.get_mut(hover.event_target()) {
                    bg.0 = jackdaw_feathers::tokens::HOVER_BG;
                }
            },
        );
        world.commands().entity(row).observe(
            |out: On<PointerOut>, mut bg: Query<&mut BackgroundColor>| {
                if let Ok(mut bg) = bg.get_mut(out.event_target()) {
                    bg.0 = jackdaw_feathers::tokens::TOOLBAR_BG;
                }
            },
        );

        // Click: open the project
        world
            .commands()
            .entity(row)
            .observe(move |_: On<PointerClick>, mut commands: Commands| {
                let path = path.clone();
                commands.insert_resource(launcher_mode::PendingAutoOpen {
                    path: path.clone(),
                    skip_build: false,
                });
                commands.trigger(jackdaw_feathers::dialog::CloseDialogEvent);
                commands.queue(move |world: &mut World| {
                    // Cancelling at the prompt drops the pick above.
                    if scenes::confirm_dialog::leave_project_or_confirm(world) {
                        world
                            .resource_mut::<NextState<AppState>>()
                            .set(AppState::ProjectSelect);
                    }
                });
            });

        world.commands().entity(slot_entity).add_child(row);
    }

    world.flush();
}

const SCROLL_LINE_HEIGHT: f32 = 21.0;

#[derive(EntityEvent, Debug)]
#[entity_event(propagate, auto_propagate)]
struct Scroll {
    entity: Entity,
    delta: Vec2,
}

fn send_scroll_events(
    mut mouse_wheel: MessageReader<MouseWheel>,
    hover_map: Res<HoverMap>,
    keyboard: Res<ButtonInput<KeyCode>>,
    mut commands: Commands,
) {
    for event in mouse_wheel.read() {
        let mut delta = -Vec2::new(event.x, event.y);
        if event.unit == MouseScrollUnit::Line {
            delta *= SCROLL_LINE_HEIGHT;
        }
        if keyboard.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]) {
            std::mem::swap(&mut delta.x, &mut delta.y);
        }
        for pointer_map in hover_map.values() {
            for entity in pointer_map.keys().copied() {
                commands.trigger(Scroll { entity, delta });
            }
        }
    }
}

fn on_scroll(
    mut scroll: On<Scroll>,
    mut query: Query<
        (&mut ScrollPosition, &Node, &ComputedNode),
        Without<bevy::ui_widgets::ScrollArea>,
    >,
) {
    // A `ScrollArea` is the widget's to scroll; moving it here as well
    // would move it twice for one turn of the wheel.
    let Ok((mut scroll_position, node, computed)) = query.get_mut(scroll.entity) else {
        return;
    };
    let max_offset = (computed.content_size() - computed.size()) * computed.inverse_scale_factor();
    let delta = &mut scroll.delta;

    // On a horizontal-only-scroll container (e.g. tab strips), a
    // plain vertical mouse wheel should drive horizontal scrolling.
    // This matches what browsers / VSCode do for overflowing tab
    // strips and means users don't need to hold Ctrl to scroll
    // through tabs.
    let scroll_x = node.overflow.x == OverflowAxis::Scroll;
    let scroll_y = node.overflow.y == OverflowAxis::Scroll;
    if scroll_x && !scroll_y && delta.x == 0. && delta.y != 0. {
        std::mem::swap(&mut delta.x, &mut delta.y);
    }

    if scroll_x && delta.x != 0. {
        let at_limit = if delta.x > 0. {
            scroll_position.x >= max_offset.x
        } else {
            scroll_position.x <= 0.
        };
        if !at_limit {
            scroll_position.x += delta.x;
            delta.x = 0.;
        }
    }

    if scroll_y && delta.y != 0. {
        let at_limit = if delta.y > 0. {
            scroll_position.y >= max_offset.y
        } else {
            scroll_position.y <= 0.
        };
        if !at_limit {
            scroll_position.y += delta.y;
            delta.y = 0.;
        }
    }

    if *delta == Vec2::ZERO {
        scroll.propagate(false);
    }
}

fn register_workspaces(mut registry: ResMut<jackdaw_panels::WorkspaceRegistry>) {
    use jackdaw_feathers::icons::Icon;

    registry.register(jackdaw_panels::WorkspaceDescriptor {
        id: "layout".into(),
        name: "Main scene".into(),
        icon: Some(String::from(Icon::File.unicode())),
        accent_color: Color::srgba(0.35, 0.55, 1.0, 0.8),
        dock: None,
    });

    registry.register(jackdaw_panels::WorkspaceDescriptor {
        id: "level_design".into(),
        name: "Level Design".into(),
        icon: Some(String::from(Icon::Box.unicode())),
        accent_color: Color::srgba(0.55, 0.85, 0.45, 0.8),
        dock: workspace_dock("level_design", level_design_layout()),
    });

    registry.register(jackdaw_panels::WorkspaceDescriptor {
        id: "animation".into(),
        name: "Animation".into(),
        icon: Some(String::from(Icon::Film.unicode())),
        accent_color: Color::srgba(0.85, 0.55, 0.85, 0.8),
        dock: workspace_dock("animation", animation_layout()),
    });

    registry.register(jackdaw_panels::WorkspaceDescriptor {
        id: "2d".into(),
        name: "2D".into(),
        icon: Some(String::from(Icon::Grid2x2.unicode())),
        accent_color: Color::srgba(0.95, 0.75, 0.3, 0.8),
        dock: workspace_dock("two_d", two_d_layout()),
    });

    registry.register(jackdaw_panels::WorkspaceDescriptor {
        id: "debug".into(),
        name: "Remote Debug".into(),
        icon: Some(String::from(Icon::CalendarSearch.unicode())),
        accent_color: Color::srgba(0.8, 0.55, 0.35, 0.8),
        dock: workspace_dock("debug", debug_layout()),
    });
}

/// The dock a built-in workspace opens with. A layout that cannot be built
/// is logged and leaves the workspace without one, so switching to it keeps
/// the layout on screen.
fn workspace_dock(name: &str, layout: DockLayout) -> Option<SavedDock> {
    SavedDock::from_layout(&layout)
        .inspect_err(|error| error!("the {name} workspace layout cannot be built: {error}"))
        .ok()
}

/// A persistent group for `area` holding `windows`, the first in front.
fn built_in_group<'a>(area: &str, windows: impl IntoIterator<Item = &'a str>) -> DockLayout {
    LayoutGroup::new(area, windows).persistent().into()
}

/// 2D workspace: a large viewport over the Tile Palette beside the Project
/// window, the Outliner on the left and the Inspector on the right.
fn two_d_layout() -> DockLayout {
    let bottom = DockLayout::row([
        (
            0.55,
            built_in_group("bottom_dock", [crate::tile_mode::TILE_PALETTE_WINDOW_ID]),
        ),
        (
            0.45,
            built_in_group(
                "split.jackdaw.project.two_d",
                [crate::project_window::PROJECT_WINDOW_ID],
            ),
        ),
    ]);
    let center = DockLayout::column([
        (
            0.72,
            built_in_group("center", [crate::viewport::VIEWPORT_WINDOW_ID]),
        ),
        (0.28, bottom),
    ]);
    DockLayout::row([
        (0.16, built_in_group("left", ["jackdaw.hierarchy"])),
        (
            0.84,
            DockLayout::row([
                (0.70, center),
                (
                    0.30,
                    built_in_group("right_sidebar", ["jackdaw.inspector.components"]),
                ),
            ]),
        ),
    ])
}

/// Remote debug workspace: the streamed entity browser on the left, the live
/// queries panel in the centre, and the remote inspector on the right.
fn debug_layout() -> DockLayout {
    let entities = built_in_group(
        "left",
        ["jackdaw.remote.entities", "jackdaw.debug.diagnostics"],
    );
    let queries = built_in_group(
        "center",
        [
            "jackdaw.debug.queries",
            "jackdaw.debug.archetypes",
            "jackdaw.debug.schedules",
            "jackdaw.debug.graph",
            "jackdaw.debug.relationships",
        ],
    );
    let inspector = built_in_group("right_sidebar", ["jackdaw.remote.inspector"]);
    DockLayout::row([
        (0.3, entities),
        (0.7, DockLayout::row([(0.6, queries), (0.4, inspector)])),
    ])
}

/// Quad-view workspace: one perspective viewport + three orthographic
/// viewports (the user toggles each to top / front / right via Numpad
/// 7 / 1 / 3 once activated). Inspector on the right, hierarchy +
/// the outliner on the left, project/build/timeline on the bottom.
fn level_design_layout() -> DockLayout {
    let viewport = |area: &str| -> DockLayout {
        LayoutGroup::new(area, [crate::viewport::VIEWPORT_WINDOW_ID]).into()
    };
    let quad = DockLayout::column([
        (
            0.5,
            DockLayout::row([
                (
                    0.5,
                    built_in_group("center", [crate::viewport::VIEWPORT_WINDOW_ID]),
                ),
                (0.5, viewport("split.jackdaw.viewport.qv_top")),
            ]),
        ),
        (
            0.5,
            DockLayout::row([
                (0.5, viewport("split.jackdaw.viewport.qv_front")),
                (0.5, viewport("split.jackdaw.viewport.qv_right")),
            ]),
        ),
    ]);
    let bottom = built_in_group(
        "bottom_dock",
        [
            crate::project_window::PROJECT_WINDOW_ID,
            "jackdaw.build",
            "jackdaw.timeline",
        ],
    );
    let right = built_in_group(
        "right_sidebar",
        [
            "jackdaw.inspector.components",
            "jackdaw.inspector.materials",
            "jackdaw.inspector.resources",
            "jackdaw.inspector.systems",
        ],
    );
    DockLayout::row([
        (
            0.15,
            built_in_group("left", ["jackdaw.hierarchy", "jackdaw.import"]),
        ),
        (
            0.85,
            DockLayout::row([
                (0.85, DockLayout::column([(0.75, quad), (0.25, bottom)])),
                (0.15, right),
            ]),
        ),
    ])
}

/// Stacked viewports for animation work: top viewport renders the
/// camera POV, bottom viewport is the scene/bone manipulation view.
/// Timeline + Project window docked at the bottom; hierarchy on the
/// left, inspector on the right.
fn animation_layout() -> DockLayout {
    let viewports = DockLayout::column([
        (
            0.5,
            built_in_group("center", [crate::viewport::VIEWPORT_WINDOW_ID]),
        ),
        (
            0.5,
            LayoutGroup::new(
                "split.jackdaw.viewport.anim_scene",
                [crate::viewport::VIEWPORT_WINDOW_ID],
            )
            .into(),
        ),
    ]);
    let bottom = built_in_group(
        "bottom_dock",
        ["jackdaw.timeline", crate::project_window::PROJECT_WINDOW_ID],
    );
    DockLayout::row([
        (0.15, built_in_group("left", ["jackdaw.hierarchy"])),
        (
            0.85,
            DockLayout::row([
                (0.85, DockLayout::column([(0.7, viewports), (0.3, bottom)])),
                (
                    0.15,
                    built_in_group("right_sidebar", ["jackdaw.inspector.components"]),
                ),
            ]),
        ),
    ])
}

fn on_workspace_changed(
    _trigger: On<jackdaw_panels::WorkspaceChanged>,
    mut active: ResMut<layout::ActiveDocument>,
) {
    // Every workspace hosts the single Scene document; panels differ only
    // by their dock tree.
    active.kind = layout::TabKind::Scene;
}

#[derive(Resource, Default)]
struct LayoutAutoSaveState {
    pending_since: Option<f64>,
}

fn auto_save_layout_on_change(
    mut commands: Commands,
    mut state: Local<LayoutAutoSaveState>,
    time: Res<Time>,
    dock: Res<jackdaw_panels::LiveDock>,
    registry: Res<jackdaw_panels::WorkspaceRegistry>,
) {
    let now = time.elapsed_secs_f64();

    let any_change = dock.is_changed() || registry.is_changed();

    if any_change {
        state.pending_since = Some(now);
    }

    // Debounce: wait 0.5s of no changes before writing.
    if let Some(since) = state.pending_since
        && now - since >= 0.5
    {
        state.pending_since = None;
        commands.queue(|world: &mut World| {
            scene_io::save_layout_to_project(world);
        });
    }
}

/// Show the saved layout, or the default one, before the dock builds any
/// content, so each window's `build_fn` runs once into its final home.
///
/// The project's `layout` field holds every workspace, each dock a
/// [`SavedDock`] record, or a dock saved without a version, which is
/// converted. A bare dock saved without a version is shown in the active
/// workspace. When any part of the field cannot be read, the whole field is
/// copied to a layout backup in the project settings, and the editor carries
/// on with what it could read: a registered workspace keeps its built-in
/// layout, and any other unreadable workspace is left out.
///
/// Public so a test can load a layout without driving the whole
/// `OnEnter(AppState::Editor)` transition.
pub fn init_layout(world: &mut World) {
    let layout_json = world
        .get_resource::<crate::project::ProjectRoot>()
        .and_then(|p| p.config.layout.clone());

    let mut shown = None;
    if let Some(json) = layout_json {
        let mut skipped = Vec::new();
        match jackdaw_panels::WorkspacesPersist::read(&json) {
            Some((persist, unread)) => {
                skipped.extend(unread);
                let mut registry = world.resource_mut::<jackdaw_panels::WorkspaceRegistry>();
                skipped.extend(persist.apply_to_registry(&mut registry));
                for workspace in &mut registry.workspaces {
                    if let Some(dock) = &mut workspace.dock
                        && let Err(error) = canonicalize_persisted_windows(dock)
                    {
                        warn!(
                            "the saved layout of workspace {} names retired windows: {error}",
                            workspace.id
                        );
                    }
                }
                shown = registry.active_workspace().and_then(|ws| ws.dock.clone());
            }
            None => match jackdaw_panels::SavedDock::read_without_version(&json) {
                Ok(Some((mut dock, repairs))) => {
                    for repair in repairs {
                        warn!("the saved dock layout: {repair}");
                    }
                    if let Err(error) = canonicalize_persisted_windows(&mut dock) {
                        warn!("the saved dock layout names retired windows: {error}");
                    }
                    shown = Some(dock);
                }
                Ok(None) => {}
                Err(error) => skipped.push(format!("the whole layout ({error})")),
            },
        }
        if !skipped.is_empty() {
            back_up_layout(world, json, &skipped);
        }
    }

    let shown = shown.is_some_and(|dock| {
        jackdaw_panels::dock::show_saved_dock(world, &dock)
            .inspect_err(|error| warn!("the saved dock layout cannot be shown: {error}"))
            .is_ok()
    });
    if !shown {
        apply_default_layout(world);
    }

    // Make sure the active workspace's dock matches the one on screen, so
    // subsequent workspace switches save/restore correctly.
    sync_active_workspace_from_live_tree(world);
}

/// Keep `layout`, a saved layout that could not be read in full, in the
/// project settings, to be written with them on the next save.
fn back_up_layout(world: &mut World, layout: serde_json::Value, skipped: &[String]) {
    let Some(mut project) = world.get_resource_mut::<crate::project::ProjectRoot>() else {
        return;
    };
    let field = project.config.back_up_layout(layout);
    warn!(
        "the saved layout could not be read in full and these parts were skipped: {}. The original is kept under `{field}` in .jackdaw/project.json",
        skipped.join("; ")
    );
}

/// Point a saved layout's tabs at the windows that answer for them today:
/// a tab naming the retired canvas panel becomes a viewport tab, without
/// giving a group two tabs on the same panel. A dock naming none of the
/// retired windows is left as it is.
fn canonicalize_persisted_windows(dock: &mut SavedDock) -> Result<(), jackdaw_panels::LayoutError> {
    let retired = [viewport::VIEWPORT_2D_WINDOW_ID]
        .into_iter()
        .chain(project_window::RETIRED_WINDOW_IDS)
        .chain(WITHDRAWN_WINDOW_IDS);
    if !retired.into_iter().any(|id| dock.names_window(id)) {
        return Ok(());
    }
    let mut layout = dock.layout()?;
    layout.rename_window(
        viewport::VIEWPORT_2D_WINDOW_ID,
        viewport::VIEWPORT_WINDOW_ID,
    );
    // The file tree and the asset browser became one window. The first tab
    // naming either becomes it; a second one would only put the same panel in
    // two places, so it goes.
    let mut claimed = layout.names_window(project_window::PROJECT_WINDOW_ID);
    for retired in project_window::RETIRED_WINDOW_IDS {
        if claimed {
            layout.remove_window(retired);
            continue;
        }
        layout.rename_window(retired, project_window::PROJECT_WINDOW_ID);
        claimed = layout.names_window(project_window::PROJECT_WINDOW_ID);
    }
    for withdrawn in WITHDRAWN_WINDOW_IDS {
        layout.remove_window(withdrawn);
    }
    *dock = SavedDock::from_layout(&layout)?;
    Ok(())
}

/// Windows the editor no longer offers. A saved layout's tabs on them are
/// dropped rather than left empty.
const WITHDRAWN_WINDOW_IDS: [&str; 1] = ["jackdaw.terminal"];

/// Open a registered dock window, or bring its tab to the front when one
/// already exists in the live tree.
///
/// For programmatic auto-open triggers. A fresh workspace is seeded with a
/// tab per registered window, so the tab usually exists already and only
/// needs focusing.
pub fn open_window_in_default_area_if_absent(world: &mut World, window_id: &str) {
    jackdaw_panels::dock::open_or_front_window(world, viewport::canonical_window_id(window_id));
}

/// Reset the active workspace to the default layout built from the
/// registered windows. Same path `init_layout` takes for a fresh editor
/// launch.
fn reset_layout(world: &mut World) {
    apply_default_layout(world);
    sync_active_workspace_from_live_tree(world);
    game_panel::forget_tab_behind_game(world);
}

fn sync_active_workspace_from_live_tree(world: &mut World) {
    let live = jackdaw_panels::dock::saved_dock(world);
    let active_id = world
        .resource::<jackdaw_panels::WorkspaceRegistry>()
        .active
        .clone();
    if let Some(id) = active_id {
        (world.resource_mut::<jackdaw_panels::WorkspaceRegistry>()).save_dock(&id, live);
    }
}

/// True for the debugger's dock windows (remote panels and debug views), which
/// group together in the Window menu and stay out of the default scene layout.
fn is_remote_window(id: &str) -> bool {
    id.starts_with("jackdaw.remote.") || id.starts_with("jackdaw.debug.")
}

/// The share of the window the outliner and inspector column takes in the
/// default layout.
const SIDEBAR_SHARE: f32 = 0.24;

/// The narrowest the outliner and inspector column opens, in logical pixels.
const SIDEBAR_MIN_WIDTH: f32 = 300.0;

/// The share of the primary window the outliner and inspector column takes:
/// [`SIDEBAR_SHARE`], widened to [`SIDEBAR_MIN_WIDTH`] in a narrow window.
fn sidebar_share(world: &World) -> f32 {
    let width = world
        .try_query_filtered::<&Window, With<bevy::window::PrimaryWindow>>()
        .and_then(|mut windows| windows.single(world).ok().map(Window::width))
        .filter(|width| *width > 0.0);
    width.map_or(SIDEBAR_SHARE, |width| {
        (SIDEBAR_MIN_WIDTH / width).clamp(SIDEBAR_SHARE, 0.5)
    })
}

/// First-run and reset layout: the viewport over the bottom dock on the left,
/// and the outliner over the inspector in a column on the right, each group
/// holding the registered windows whose default area it is.
fn default_layout(world: &World) -> DockLayout {
    // Remote/debug windows live in the Remote Debug workspace, and unlisted
    // windows open per document, so keep them out of the default scene layout.
    let windows_for = |area: &str| -> Vec<String> {
        world
            .resource::<jackdaw_panels::WindowRegistry>()
            .by_area(area)
            .iter()
            .filter(|d| !d.unlisted && !is_remote_window(&d.id))
            .map(|d| d.id.clone())
            .collect()
    };
    let group = |area: &str| -> DockLayout {
        LayoutGroup::new(area, windows_for(area))
            .persistent()
            .into()
    };

    let sidebar = sidebar_share(world);
    DockLayout::row([
        (
            1.0 - sidebar,
            DockLayout::column([(0.68, group("center")), (0.32, group("bottom_dock"))]),
        ),
        (
            sidebar,
            DockLayout::column([(0.32, group("left")), (0.68, group("right_sidebar"))]),
        ),
    ])
}

/// Replace the live dock with the default layout. A default layout that
/// cannot be built is logged and replaced by one group holding its windows.
fn apply_default_layout(world: &mut World) {
    let layout = default_layout(world);
    let Err(error) = jackdaw_panels::dock::set_layout(world, &layout) else {
        return;
    };
    error!("the default dock layout cannot be built: {error}");
    let mut fallback = LayoutGroup::new("center", Vec::<String>::new()).persistent();
    fallback.tabs = (layout.groups().into_iter())
        .flat_map(|group| group.tabs.iter().cloned())
        .collect();
    if let Err(error) = jackdaw_panels::dock::set_layout(world, &fallback.into()) {
        error!("the fallback dock layout cannot be built: {error}");
        jackdaw_panels::dock::clear(world);
    }
}

#[cfg(test)]
mod retired_window_tests {
    use super::*;

    /// A layout saved when the file tree and the asset browser were separate
    /// windows: one in the left sidebar, one in the bottom dock.
    fn dock_naming_the_retired_windows() -> SavedDock {
        let layout = DockLayout::column([
            (
                0.75,
                LayoutGroup::new("left", ["jackdaw.hierarchy", "jackdaw.project_files"]).into(),
            ),
            (
                0.25,
                LayoutGroup::new(
                    "bottom_dock",
                    ["jackdaw.assets", "jackdaw.timeline", "jackdaw.terminal"],
                )
                .into(),
            ),
        ]);
        SavedDock::from_layout(&layout).expect("a valid layout")
    }

    fn windows(dock: &SavedDock) -> Vec<String> {
        (dock.tree().tabs())
            .map(|(_, tab)| {
                jackdaw_panels::parse_panel_key(tab.panel.as_str())
                    .0
                    .to_string()
            })
            .collect()
    }

    /// A saved layout naming the retired ids opens the one window they became,
    /// in one place, rather than asking for panels nobody offers.
    #[test]
    fn a_layout_naming_the_retired_windows_loads_with_one_project_window() {
        let mut dock = dock_naming_the_retired_windows();

        canonicalize_persisted_windows(&mut dock).expect("a readable dock");

        let windows = windows(&dock);
        let project = windows
            .iter()
            .filter(|id| *id == project_window::PROJECT_WINDOW_ID)
            .count();
        assert_eq!(project, 1, "the two panels became one tab");
        for retired in project_window::RETIRED_WINDOW_IDS {
            assert!(!dock.names_window(retired), "{retired} is still named");
        }
        assert!(
            dock.names_window("jackdaw.timeline"),
            "the rest of the layout is untouched"
        );
    }

    /// A saved layout with a tab on a window the editor no longer offers
    /// loads without that tab.
    #[test]
    fn a_layout_naming_a_withdrawn_window_loads_without_its_tab() {
        let mut dock = dock_naming_the_retired_windows();

        canonicalize_persisted_windows(&mut dock).expect("a readable dock");

        assert!(!dock.names_window("jackdaw.terminal"));
    }

    /// A saved layout naming no retired window keeps its ids and sizes.
    #[test]
    fn a_layout_naming_no_retired_window_is_left_as_it_is() {
        let layout = DockLayout::row([
            (0.3, LayoutGroup::new("left", ["jackdaw.hierarchy"]).into()),
            (0.7, LayoutGroup::new("center", ["jackdaw.viewport"]).into()),
        ]);
        let saved = SavedDock::from_layout(&layout).expect("a valid layout");
        let mut dock = saved.clone();

        canonicalize_persisted_windows(&mut dock).expect("a readable dock");

        assert_eq!(dock, saved);
    }
}

#[cfg(test)]
mod dock_open_tests {
    use jackdaw_panels::DockView;

    use super::*;

    /// Mirrors the default layout's `right_sidebar` group: every registered
    /// window as a tab, Components in front.
    fn world_with_right_sidebar_seeded() -> World {
        let mut world = World::new();
        let layout = LayoutGroup::new(
            "right_sidebar",
            [
                "jackdaw.inspector",
                "jackdaw.inspector.terrain",
                "jackdaw.inspector.materials",
            ],
        );
        jackdaw_panels::dock::set_layout(&mut world, &layout.into()).expect("a valid layout");
        world
    }

    /// The window in front of the one group, and how many tabs the group holds.
    fn front_and_count(world: &World) -> (Option<String>, usize) {
        let view = DockView::of(world).expect("a dock");
        let groups = view.groups();
        assert_eq!(groups.len(), 1, "the dock keeps its one group");
        let front = view
            .group_front(groups[0][0])
            .and_then(|tab| view.window_of(tab))
            .map(str::to_string);
        (front, groups[0].len())
    }

    /// A tab that is present but not focused is brought to the front.
    #[test]
    fn a_present_but_unfocused_tab_is_brought_to_front() {
        let mut world = world_with_right_sidebar_seeded();

        open_window_in_default_area_if_absent(&mut world, "jackdaw.inspector.terrain");

        // No duplicate tab was pushed: still exactly the three seeded.
        assert_eq!(
            front_and_count(&world),
            (Some("jackdaw.inspector.terrain".to_string()), 3)
        );
    }

    /// Calling it again once Terrain is the active tab leaves it active,
    /// with no duplicate.
    #[test]
    fn calling_it_again_when_already_active_stays_stable() {
        let mut world = world_with_right_sidebar_seeded();
        open_window_in_default_area_if_absent(&mut world, "jackdaw.inspector.terrain");
        open_window_in_default_area_if_absent(&mut world, "jackdaw.inspector.terrain");

        assert_eq!(
            front_and_count(&world),
            (Some("jackdaw.inspector.terrain".to_string()), 3)
        );
    }
}

#[cfg(test)]
mod preset_tree_tests {
    use bevy::ui_widgets::{ControlOrientation, DockNode, DockNodeId};
    use jackdaw_panels::{DockWindowDescriptor, WindowRegistry};

    use super::*;
    use crate::viewport::{VIEWPORT_2D_WINDOW_ID, VIEWPORT_WINDOW_ID};

    /// The window ids the group with this area holds, in tab order.
    fn windows_in(layout: &DockLayout, area: &str) -> Vec<String> {
        layout
            .groups()
            .into_iter()
            .find(|group| group.area == area)
            .map(|group| group.tabs.iter().map(|tab| tab.window_id.clone()).collect())
            .unwrap_or_default()
    }

    /// Every window id anywhere in the layout.
    fn all_windows(layout: &DockLayout) -> Vec<String> {
        layout
            .groups()
            .into_iter()
            .flat_map(|group| group.tabs.iter().map(|tab| tab.window_id.clone()))
            .collect()
    }

    /// The canvas is a mode of the viewport panel, so a preset asks for the
    /// panel once and never for a second window beside it.
    fn assert_one_viewport_panel(layout: &DockLayout, preset: &str) {
        let center = windows_in(layout, "center");
        assert_eq!(
            center.iter().filter(|id| *id == VIEWPORT_WINDOW_ID).count(),
            1,
            "{preset}'s center group holds one viewport tab, got {center:?}",
        );
        assert!(
            !all_windows(layout)
                .iter()
                .any(|id| id == VIEWPORT_2D_WINDOW_ID),
            "{preset} must not dock a window the editor no longer registers",
        );
    }

    #[test]
    fn the_level_design_preset_docks_one_viewport_panel_in_the_center() {
        assert_one_viewport_panel(&level_design_layout(), "level design");
    }

    #[test]
    fn the_2d_preset_docks_one_viewport_panel_in_the_center() {
        assert_one_viewport_panel(&two_d_layout(), "2d");
    }

    #[test]
    fn the_animation_preset_docks_one_viewport_panel_in_the_center() {
        assert_one_viewport_panel(&animation_layout(), "animation");
    }

    fn world_with_windows(windows: &[(&str, &str, bool)]) -> World {
        let mut registry = WindowRegistry::default();
        for (id, area, unlisted) in windows {
            registry.register(DockWindowDescriptor {
                id: id.to_string(),
                name: id.to_string(),
                icon: None,
                default_area: area.to_string(),
                priority: 0,
                build: std::sync::Arc::new(|_| {}),
                unlisted: *unlisted,
            });
        }
        let mut world = World::new();
        world.insert_resource(registry);
        world
    }

    /// The default layout takes its center tabs from the registry, driven
    /// here against a registry holding one center window.
    #[test]
    fn the_default_layout_docks_one_viewport_panel_in_the_center() {
        let world = world_with_windows(&[
            (VIEWPORT_WINDOW_ID, "center", false),
            ("jackdaw.inspector", "right_sidebar", false),
        ]);
        assert_one_viewport_panel(&default_layout(&world), "the default layout");
    }

    /// The width the group of `area` gets in a window `width` wide, from the
    /// split shares alone.
    fn area_width(layout: &DockLayout, width: f32, area: &str) -> Option<f32> {
        match layout {
            DockLayout::Group(group) => (group.area == area).then_some(width),
            DockLayout::Split(split) => {
                let total: f32 = split.children.iter().map(|(share, _)| share).sum();
                split.children.iter().find_map(|(share, child)| {
                    let child_width = match split.orientation {
                        ControlOrientation::Horizontal => width * share / total,
                        ControlOrientation::Vertical => width,
                    };
                    area_width(child, child_width, area)
                })
            }
        }
    }

    #[test]
    fn the_default_layouts_give_the_inspector_room_at_1280_wide() {
        let mut world = world_with_windows(&[]);
        world.spawn((
            Window {
                resolution: bevy::window::WindowResolution::new(1280, 720),
                ..default()
            },
            bevy::window::PrimaryWindow,
        ));
        for (name, layout) in [("default", default_layout(&world)), ("2d", two_d_layout())] {
            let inspector = area_width(&layout, 1280.0, "right_sidebar").expect("an inspector");
            assert!(
                (280.0..=340.0).contains(&inspector),
                "{name}: the inspector gets {inspector} px"
            );
            let viewport = area_width(&layout, 1280.0, "center").expect("a viewport");
            assert!(viewport >= 600.0, "{name}: the viewport gets {viewport} px");
        }
    }

    /// Each group of a tree recorded in `built_in_layouts.json`: its area,
    /// windows, front tab, whether it stays when empty, and its left, top,
    /// width and height in a 1280 by 720 window.
    fn recorded_groups(node: &serde_json::Value, rect: Vec4, out: &mut Vec<(String, Vec4)>) {
        let Some(fraction) = node["fraction"].as_f64() else {
            let windows: Vec<&str> = (node["windows"].as_array().into_iter().flatten())
                .filter_map(|tab| tab["window_id"].as_str())
                .collect();
            let front = (node["windows"].as_array().into_iter().flatten())
                .position(|tab| tab["id"] == node["active"]);
            let persistent = node["persistent"].as_bool().unwrap_or_default();
            let area = node["area_id"].as_str().unwrap_or_default();
            out.push((format!("{area} {windows:?} {front:?} {persistent}"), rect));
            return;
        };
        let fraction = fraction as f32;
        let horizontal = node["axis"] == "Horizontal";
        recorded_groups(&node["a"], part(rect, horizontal, 0.0, fraction), out);
        recorded_groups(
            &node["b"],
            part(rect, horizontal, fraction, 1.0 - fraction),
            out,
        );
    }

    /// The same for a built dock.
    fn built_groups(dock: &SavedDock, node: DockNodeId, rect: Vec4, out: &mut Vec<(String, Vec4)>) {
        match dock.tree().node(node) {
            Some(DockNode::Leaf(leaf)) => {
                let windows: Vec<&str> = (leaf.tabs().iter())
                    .map(|tab| jackdaw_panels::parse_panel_key(tab.panel.as_str()).0)
                    .collect();
                let front = leaf.active().and_then(|tab| leaf.tab_index(tab));
                let area = dock.areas().name_of(node).unwrap_or_default();
                let persistent = leaf.is_persistent();
                out.push((format!("{area} {windows:?} {front:?} {persistent}"), rect));
            }
            Some(DockNode::Split(split)) => {
                let horizontal = split.orientation() == ControlOrientation::Horizontal;
                let total: f32 = split.children().iter().map(|child| child.size).sum();
                let mut start = 0.0;
                for child in split.children() {
                    let share = child.size / total;
                    built_groups(dock, child.node, part(rect, horizontal, start, share), out);
                    start += share;
                }
            }
            None => {}
        }
    }

    fn part(rect: Vec4, horizontal: bool, start: f32, share: f32) -> Vec4 {
        if horizontal {
            Vec4::new(rect.x + start * rect.z, rect.y, share * rect.z, rect.w)
        } else {
            Vec4::new(rect.x, rect.y + start * rect.w, rect.z, share * rect.w)
        }
    }

    /// The built-in layouts build docks with the groups recorded in
    /// `built_in_layouts.json`: the same areas, tabs, front tabs and places.
    #[test]
    fn the_built_in_layouts_build_the_recorded_groups() {
        let world = world_with_windows(&[
            ("jackdaw.hierarchy", "left", false),
            ("jackdaw.remote.entities", "left", false),
            ("jackdaw.import", "left", false),
            (VIEWPORT_WINDOW_ID, "center", false),
            ("jackdaw.debug.queries", "center", false),
            (
                crate::project_window::PROJECT_WINDOW_ID,
                "bottom_dock",
                false,
            ),
            ("jackdaw.build", "bottom_dock", false),
            ("jackdaw.tileset", "bottom_dock", true),
            ("jackdaw.timeline", "bottom_dock", false),
            ("jackdaw.inspector.components", "right_sidebar", false),
            ("jackdaw.inspector.materials", "right_sidebar", false),
        ]);
        let expected: serde_json::Value =
            serde_json::from_str(include_str!("built_in_layouts.json")).expect("the snapshot");
        let window = Vec4::new(0.0, 0.0, 1280.0, 720.0);
        for (name, layout) in [
            ("default", default_layout(&world)),
            ("level_design", level_design_layout()),
            ("animation", animation_layout()),
            ("2d", two_d_layout()),
            ("debug", debug_layout()),
        ] {
            let dock = SavedDock::from_layout(&layout).expect("a valid layout");
            let (mut built, mut recorded) = (Vec::new(), Vec::new());
            built_groups(&dock, dock.tree().root(), window, &mut built);
            recorded_groups(&expected[name]["root"], window, &mut recorded);
            assert_eq!(built.len(), recorded.len(), "{name}");
            for ((group, rect), (expected_group, expected_rect)) in built.iter().zip(&recorded) {
                assert_eq!(group, expected_group, "{name}");
                assert!(
                    rect.abs_diff_eq(*expected_rect, 1e-2),
                    "{name}: `{group}` at {rect} against {expected_rect}"
                );
            }
        }
    }

    fn built_in_layouts() -> Vec<(&'static str, DockLayout)> {
        let world = world_with_windows(&[
            ("jackdaw.hierarchy", "left", false),
            (VIEWPORT_WINDOW_ID, "center", false),
            ("jackdaw.timeline", "bottom_dock", false),
            ("jackdaw.inspector.components", "right_sidebar", false),
        ]);
        vec![
            ("default", default_layout(&world)),
            (
                "default, no windows",
                default_layout(&world_with_windows(&[])),
            ),
            ("level_design", level_design_layout()),
            ("animation", animation_layout()),
            ("2d", two_d_layout()),
            ("debug", debug_layout()),
        ]
    }

    /// Each group's area and its left, top, width and height in a 1280 by 720
    /// window, from the split shares alone.
    fn group_rects(layout: &DockLayout, rect: Vec4, rects: &mut Vec<(String, Vec4)>) {
        match layout {
            DockLayout::Group(group) => rects.push((group.area.clone(), rect)),
            DockLayout::Split(split) => {
                let total: f32 = split.children.iter().map(|(share, _)| share).sum();
                let mut start = 0.0;
                for (share, child) in &split.children {
                    let part = share / total;
                    let child_rect = match split.orientation {
                        ControlOrientation::Horizontal => {
                            Vec4::new(rect.x + start * rect.z, rect.y, part * rect.z, rect.w)
                        }
                        ControlOrientation::Vertical => {
                            Vec4::new(rect.x, rect.y + start * rect.w, rect.z, part * rect.w)
                        }
                    };
                    start += part;
                    group_rects(child, child_rect, rects);
                }
            }
        }
    }

    fn assert_same_group_rects(actual: &DockLayout, expected: &DockLayout, name: &str) {
        let window = Vec4::new(0.0, 0.0, 1280.0, 720.0);
        let (mut actual_rects, mut expected_rects) = (Vec::new(), Vec::new());
        group_rects(actual, window, &mut actual_rects);
        group_rects(expected, window, &mut expected_rects);
        assert_eq!(actual_rects.len(), expected_rects.len(), "{name}");
        for ((area, rect), (expected_area, expected_rect)) in
            actual_rects.iter().zip(&expected_rects)
        {
            assert_eq!(area, expected_area, "{name}");
            assert!(
                rect.abs_diff_eq(*expected_rect, 1e-2),
                "{name}: `{area}` at {rect} against {expected_rect}"
            );
        }
    }

    /// Every built-in layout builds a Bevy dock that Bevy keeps as it is, with
    /// each group in the order, place and size the layout gives it, holding its
    /// tabs and front tab.
    #[test]
    fn the_built_in_layouts_build_bevy_docks_keeping_every_group_in_place() {
        for (name, layout) in built_in_layouts() {
            let (tree, areas) = layout.build_bevy().expect("a valid layout");
            let json = serde_json::to_string(&tree).expect("the tree serializes");
            let reread: bevy::ui_widgets::DockTree =
                serde_json::from_str(&json).expect("the tree deserializes");
            assert_eq!(reread, tree, "{name}");
            let mut simplified = tree.clone();
            simplified.simplify();
            assert_eq!(simplified, tree, "{name}: in Bevy's simplified form");
            assert_eq!(areas.0.len(), layout.groups().len(), "{name}");

            let read = DockLayout::from_bevy(&tree, &areas).expect("a readable tree");
            assert_eq!(read.groups(), layout.groups(), "{name}");
            assert_same_group_rects(&read, &layout, name);
            for group in layout.groups() {
                let leaf = areas.get(&group.area).and_then(|leaf| tree.leaf(leaf));
                let leaf = leaf.expect("a leaf for every group");
                assert_eq!(leaf.is_persistent(), group.persistent, "{name}");
                let keys: Vec<&str> = leaf.tabs().iter().map(|tab| tab.panel.as_str()).collect();
                let windows: Vec<&str> = group
                    .tabs
                    .iter()
                    .map(|tab| tab.window_id.as_str())
                    .collect();
                assert_eq!(keys, windows, "{name}");
            }
        }
    }

    /// The default layout is a row of two columns: the viewport over the
    /// bottom dock, and the outliner over the inspector.
    #[test]
    fn the_default_layout_builds_a_bevy_dock_with_a_row_of_two_columns() {
        let (_, layout) = &built_in_layouts()[0];
        let (tree, areas) = layout.build_bevy().expect("a valid layout");
        let split = |node: DockNodeId| {
            let split = tree.node(node).and_then(|node| node.as_split());
            let split = split.expect("a split");
            let sizes: Vec<f32> = split.children().iter().map(|child| child.size).collect();
            let total: f32 = sizes.iter().sum();
            let shares: Vec<f32> = sizes.iter().map(|size| size / total).collect();
            (split.orientation(), shares)
        };
        let close = |shares: &[f32], expected: &[f32]| {
            shares.len() == expected.len()
                && (shares.iter().zip(expected)).all(|(share, want)| (share - want).abs() < 1e-5)
        };
        let column_of = |area: &str| {
            areas
                .get(area)
                .and_then(|leaf| tree.parent_of(leaf))
                .expect("a column")
        };

        let (orientation, shares) = split(tree.root());
        assert_eq!(orientation, ControlOrientation::Horizontal);
        assert!(close(&shares, &[0.76, 0.24]), "{shares:?}");
        for (above, below, expected) in [
            ("center", "bottom_dock", [0.68, 0.32]),
            ("left", "right_sidebar", [0.32, 0.68]),
        ] {
            let column = column_of(above);
            assert_eq!(column, column_of(below));
            assert_eq!(tree.parent_of(column), Some(tree.root()));
            let (orientation, shares) = split(column);
            assert_eq!(orientation, ControlOrientation::Vertical);
            assert!(close(&shares, &expected), "{above}: {shares:?}");
        }
    }
}

#[cfg(test)]
mod file_menu_tests {
    use super::*;
    use jackdaw_feathers::menu_bar::{
        SECTION_ACTION_PREFIX, SEPARATOR_ACTION, SUBMENU_ACTION_PREFIX, SUBMENU_END_ACTION,
        submenu_row,
    };

    fn recent() -> Vec<(String, String)> {
        submenu_row(
            "Open Recent",
            [(
                String::from("op:project.open_recent?path=/tmp/game"),
                String::from("game"),
            )],
        )
    }

    #[test]
    fn the_file_menu_names_no_sections() {
        let rows = file_menu_rows("Hot Reload: On", recent());
        assert!(
            !rows
                .iter()
                .any(|(action, _)| action.starts_with(SECTION_ACTION_PREFIX)),
            "the dividers do the grouping: {rows:?}",
        );
        assert!(
            rows.iter().any(|(action, _)| action == SEPARATOR_ACTION),
            "the groups are still divided: {rows:?}",
        );
    }

    #[test]
    fn the_recent_projects_are_a_group_of_the_menus_two() {
        let rows = file_menu_rows("Hot Reload: On", recent());
        let openers = rows
            .iter()
            .filter(|(action, _)| action.starts_with(SUBMENU_ACTION_PREFIX))
            .map(|(action, _)| action.clone())
            .collect::<Vec<_>>();
        assert_eq!(
            openers,
            vec![
                format!("{SUBMENU_ACTION_PREFIX}New"),
                format!("{SUBMENU_ACTION_PREFIX}Open Recent"),
            ],
            "the scene kinds and the recent list: {rows:?}",
        );
        assert_eq!(
            rows.iter()
                .filter(|(action, _)| action == SUBMENU_END_ACTION)
                .count(),
            openers.len(),
            "every group is closed: {rows:?}",
        );

        let opened = rows
            .iter()
            .position(|(action, _)| action == &format!("{SUBMENU_ACTION_PREFIX}Open Recent"))
            .expect("the group is in the menu");
        let open = rows
            .iter()
            .position(|(_, label)| label == "Open")
            .expect("Open is in the menu");
        assert!(opened > open, "the recent list follows Open: {rows:?}");
    }

    /// A project directory is arbitrary text travelling through an action
    /// string that splits on `?`, `&` and `=`.
    #[test]
    fn a_path_with_the_encodings_own_characters_survives_it() {
        for path in [
            "/home/joe/games/a&b",
            "/home/joe/games/rate=1?x",
            "/home/joe/100% real",
            "/home/joe/plain",
        ] {
            let escaped = escape_action_value(path);
            assert!(
                !escaped.contains('&') && !escaped.contains('=') && !escaped.contains('?'),
                "`{escaped}` still splits the action string",
            );
            assert_eq!(unescape_action_value(&escaped), path, "round trip");
        }
    }

    /// An operator called by hand carries whatever the caller typed.
    #[test]
    fn text_that_was_never_escaped_comes_back_unchanged() {
        assert_eq!(unescape_action_value("/home/50%"), "/home/50%");
        assert_eq!(unescape_action_value("/home/%zz/x"), "/home/%zz/x");
    }

    /// With no recent projects there is no list to expand, so the row goes
    /// back to being the one that opens the dialog.
    #[test]
    fn an_empty_recent_list_is_no_group_at_all() {
        let rows = file_menu_rows(
            "Hot Reload: Off",
            vec![op_entry::<scene_ops::SceneOpenRecentOp>("Open Recent...")],
        );
        assert!(
            !rows
                .iter()
                .any(|(action, _)| action == &format!("{SUBMENU_ACTION_PREFIX}Open Recent")),
            "nothing expands there: {rows:?}",
        );
        assert!(
            rows.iter().any(|(_, label)| label == "Open Recent..."),
            "the dialog is still reachable: {rows:?}",
        );
    }

    /// Each row is `scene.new` with the clause that names its scene kind.
    #[test]
    fn the_new_group_offers_the_three_scene_kinds() {
        use jackdaw_feathers::button::ButtonOperatorCall;

        let rows = file_menu_rows("Hot Reload: On", recent());
        let open = rows
            .iter()
            .position(|(action, _)| action == &format!("{SUBMENU_ACTION_PREFIX}New"))
            .expect("the File menu makes scenes");
        let close = rows
            .iter()
            .skip(open)
            .position(|(action, _)| action == SUBMENU_END_ACTION)
            .expect("the group is closed")
            + open;
        let kinds = &rows[open + 1..close];

        assert_eq!(
            kinds.iter().map(|(_, label)| label).collect::<Vec<_>>(),
            vec!["3D", "2D", "UI"],
            "exactly the three kinds, in that order: {kinds:?}",
        );
        for (expected, (action, label)) in ["3d", "2d", "ui"].into_iter().zip(kinds) {
            let call = ButtonOperatorCall::try_from(action.as_str())
                .expect("the row is an operator action");
            assert_eq!(call.id, crate::scenes::operators::SceneNewOp::ID);
            let kind = call
                .params
                .iter()
                .find(|(key, _)| key == "kind")
                .map(|(_, value)| value.clone());
            assert!(
                matches!(kind, Some(jackdaw_scene_types::PropertyValue::String(ref v)) if v == expected),
                "`{label}` carries the clause that decides its kind: {action}",
            );
        }

        assert!(
            !rows.iter().any(|(_, label)| label == "New UI Scene"),
            "the flat UI row is gone, its kind now a row of the group: {rows:?}",
        );
    }
}

#[cfg(test)]
mod extension_menu_tests {
    use super::*;

    fn entry(heading: &str, action: &str, label: &str) -> ExtensionMenuEntry {
        ExtensionMenuEntry {
            heading: heading.to_string(),
            action: action.to_string(),
            label: label.to_string(),
        }
    }

    fn actions(rows: &[(String, String)]) -> Vec<&str> {
        rows.iter().map(|(action, _)| action.as_str()).collect()
    }

    /// An operator the built-in File menu already lists gets one row, in the
    /// built-in placement.
    #[test]
    fn an_entry_for_an_operator_the_menu_already_lists_is_dropped() {
        let mut rows = vec![
            section_label("Scene"),
            ("op:scene.new".to_string(), "New".to_string()),
        ];

        append_extension_entries(
            &mut rows,
            vec![
                entry("Jackdaw Core", "op:scene.new", "New Scene"),
                entry("Jackdaw Core", "op:tools.bake", "Bake"),
            ],
        );

        assert_eq!(
            actions(&rows),
            vec![
                "##Scene",
                "op:scene.new",
                "---",
                "##Jackdaw Core",
                "op:tools.bake",
            ],
        );
    }

    /// The `New` group's parametrised rows carry `scene.new`, so an
    /// extension's bare row for it is dropped.
    #[test]
    fn a_parametrised_built_in_row_carries_its_operator() {
        let mut rows = new_scene_rows();
        rows.push(("op:scene.open".to_string(), "Open".to_string()));
        let before = actions(&rows).len();

        append_extension_entries(
            &mut rows,
            vec![
                entry("Jackdaw Core Functionality", "op:scene.new", "New Scene"),
                entry("Jackdaw Core Functionality", "op:scene.open", "Open Scene"),
            ],
        );

        assert_eq!(
            actions(&rows).len(),
            before,
            "nothing appended, and no section for it: {rows:?}",
        );
        assert!(
            !rows
                .iter()
                .any(|(_, label)| label == "Jackdaw Core Functionality" || label == "New Scene"),
            "{rows:?}",
        );
    }

    /// What is left opens a section of its own, named for the extension that
    /// contributed it.
    #[test]
    fn what_an_extension_adds_opens_its_own_labelled_section() {
        let mut rows = vec![("op:scene.new".to_string(), "New".to_string())];

        append_extension_entries(
            &mut rows,
            vec![
                entry("Terrain", "op:terrain.paint", "Paint"),
                entry("Jackdaw Core", "op:tools.bake", "Bake"),
                entry("Terrain", "op:terrain.flatten", "Flatten"),
            ],
        );

        assert_eq!(
            actions(&rows),
            vec![
                "op:scene.new",
                "---",
                "##Jackdaw Core",
                "op:tools.bake",
                "---",
                "##Terrain",
                "op:terrain.flatten",
                "op:terrain.paint",
            ],
            "one section per extension, and no divider before the first row \
             of a menu with nothing built in ahead of it",
        );
    }

    /// Two extensions naming the same operator produce one row, as an
    /// extension naming a built-in does.
    #[test]
    fn two_extensions_registering_one_operator_get_one_row() {
        let mut rows = Vec::new();

        append_extension_entries(
            &mut rows,
            vec![
                entry("Terrain", "op:tools.bake", "Bake"),
                entry("Zebra", "op:tools.bake", "Bake Lighting"),
            ],
        );

        assert_eq!(
            actions(&rows),
            vec!["##Terrain", "op:tools.bake"],
            "the first section to name it keeps it",
        );
    }

    /// A menu an extension owns outright opens with its heading rather than
    /// with a leading divider.
    #[test]
    fn a_menu_with_no_built_in_rows_starts_with_the_heading() {
        let mut rows = Vec::new();

        append_extension_entries(
            &mut rows,
            vec![entry("Terrain", "op:terrain.paint", "Paint")],
        );

        assert_eq!(actions(&rows), vec!["##Terrain", "op:terrain.paint"]);
    }
}

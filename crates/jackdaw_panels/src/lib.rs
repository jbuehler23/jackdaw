pub mod area;
pub mod chrome;
pub mod dock;
pub mod dock_convert;
pub mod dock_layout;
pub mod panels;
pub mod registry;
pub mod saved_dock;
mod saved_tree;
pub mod workspace;
pub mod workspace_tabs;

pub use area::{DockTabContent, DockWindow, IconFontHandle};
pub use chrome::{
    AddWindowButton, AddWindowMenuItem, DockTabClose, GroupMenuPopup, GroupTabMenuItem,
    MIN_GROUP_SIZE, PANE_GAP, PaneMenuButton, PaneMenuItem, SPLIT_HANDLE_SIZE, minimum_extent,
};
pub use dock::{Dock, DockSnapshot, DockView, LiveDock, PanelTab};
pub use dock_convert::{DockAreas, LayoutRepair, is_valid_window_id, panel_key, parse_panel_key};
pub use dock_layout::{DockLayout, LayoutError, LayoutGroup, LayoutSplit, LayoutTab};
pub use panels::EditorDock;
pub use registry::{DockWindowBuildFn, DockWindowDescriptor, WindowRegistry};
pub use saved_dock::SavedDock;
pub use workspace::{
    WorkspaceChanged, WorkspaceDescriptor, WorkspacePersist, WorkspaceRegistry, WorkspaceTab,
    WorkspaceTabStrip, WorkspacesPersist,
};

use bevy::prelude::*;
use bevy::ui_widgets::DockSystems;

/// The editor dock: a [`LiveDock`] shown on the [`EditorDock`] entity with
/// Bevy's dock, and the workspaces it switches between.
pub struct EditorDockPlugin;

impl Plugin for EditorDockPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<LiveDock>()
            .init_resource::<WindowRegistry>()
            .init_resource::<WorkspaceRegistry>()
            .init_resource::<workspace_tabs::WorkspaceClickTracker>()
            .init_resource::<workspace_tabs::WorkspaceListSnapshot>()
            .add_systems(
                Update,
                (
                    workspace_tabs::populate_workspace_tabs,
                    workspace_tabs::show_workspace_close_on_hover,
                    workspace_tabs::auto_focus_workspace_rename,
                    workspace_tabs::update_workspace_tab_visuals,
                    chrome::release_tab_focus
                        .run_if(resource_changed::<bevy::input_focus::InputFocus>),
                    chrome::close_group_menus
                        .run_if(resource_changed::<LiveDock>)
                        .before(chrome::release_tab_focus),
                ),
            )
            .add_systems(
                PostUpdate,
                (
                    panels::show_live_dock
                        .run_if(resource_changed::<LiveDock>)
                        .before(DockSystems::Structure),
                    (
                        panels::build_dock_panels.run_if(panels::dock_or_registry_changed),
                        chrome::add_tab_close_buttons,
                        chrome::add_group_add_buttons,
                        chrome::add_pane_menu_buttons,
                        chrome::round_groups,
                    )
                        .in_set(DockSystems::Panels),
                    (
                        chrome::keep_group_minimum,
                        chrome::show_close_on_hover,
                        chrome::fit_tab_strips,
                    )
                        .in_set(DockSystems::Titles),
                ),
            )
            .add_observer(panels::on_add_editor_dock)
            .add_observer(chrome::keep_close_press_off_the_tab)
            .add_observer(chrome::keep_close_click_off_the_tab)
            .add_observer(chrome::keep_close_drag_off_the_tab)
            .add_observer(chrome::open_chosen_window)
            .add_observer(chrome::front_chosen_tab)
            .add_observer(workspace_tabs::on_workspace_tab_chosen)
            .add_observer(workspace_tabs::on_add_workspace_activated)
            .add_observer(workspace_tabs::on_workspace_changed_swap_tree)
            .add_observer(workspace_tabs::on_workspace_close_click)
            .add_observer(workspace_tabs::detect_workspace_double_click)
            .add_observer(workspace_tabs::handle_workspace_rename_commit);
    }
}

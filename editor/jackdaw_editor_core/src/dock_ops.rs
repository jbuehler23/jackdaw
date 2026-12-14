//! Operators for the panel docking system.

use bevy::picking::pointer::PointerButton;
use bevy::prelude::*;
use bevy::ui_widgets::{
    Activate, ControlOrientation, DockEdge, DockNode, DockNodeBinding, DockNodeId, DockTabBinding,
};
use jackdaw_api::prelude::*;
use jackdaw_panels::{
    Dock, DockTabClose, DockView, EditorDock, PANE_GAP, PaneMenuItem, PanelTab, SPLIT_HANDLE_SIZE,
};

pub struct DockOpsPlugin;

impl Plugin for DockOpsPlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(on_close_button_click)
            .add_observer(on_tab_middle_click)
            .add_observer(on_pane_menu_choice);
    }
}

pub(crate) fn add_to_extension(ctx: &mut ExtensionContext) {
    ctx.register_operator::<DockCloseTabOp>();
    ctx.register_operator::<DockMoveTabToNewGroupOp>();
    ctx.register_operator::<WindowResizePanelOp>();
}

#[operator(
    id = "dock.close_tab",
    label = "Close Tab",
    description = "Close the specified docked tab.",
    allows_undo = false,
    params(tab_id(i64, doc = "Id of the tab to close."))
)]
pub(crate) fn dock_close_tab(
    In(params): In<OperatorParameters>,
    world: &mut World,
) -> OperatorResult {
    let Some(tab) = params.as_int("tab_id").and_then(PanelTab::from_int) else {
        warn!("dock.close_tab: missing or invalid 'tab_id' parameter");
        return OperatorResult::Cancelled;
    };
    jackdaw_panels::dock::close(world, tab);
    OperatorResult::Finished
}

#[operator(
    id = "dock.move_tab_to_new_group",
    label = "Move Tab to New Group",
    description = "Move a docked tab into a new group beside the group holding it.",
    allows_undo = false,
    params(
        tab_id(i64, doc = "Id of the tab to move."),
        edge(
            String,
            doc = "Side of its group the new group goes: \"right\", \"below\", \"left\" or \"above\"."
        ),
    )
)]
pub(crate) fn dock_move_tab_to_new_group(
    In(params): In<OperatorParameters>,
    world: &mut World,
) -> OperatorResult {
    let refuse = |world: &mut World, reason: String| {
        warn_caller(world, format!("dock.move_tab_to_new_group: {reason}"));
        OperatorResult::Cancelled
    };
    let Some(id) = params.as_int("tab_id") else {
        return refuse(world, "missing 'tab_id' parameter".to_string());
    };
    let Some(tab) = PanelTab::from_int(id) else {
        return refuse(world, format!("{id} is not a tab id"));
    };
    let name = params.as_str("edge").unwrap_or_default().to_string();
    let Some(edge) = edge_named(&name) else {
        return refuse(
            world,
            format!("'{name}' is not an edge; use right, below, left or above"),
        );
    };
    let group = DockView::of(world).map(|view| view.group_tabs(tab).len());
    match group {
        None | Some(0) => refuse(world, format!("no docked tab has id {id}")),
        Some(1) => refuse(world, "the tab is alone in its group".to_string()),
        Some(_) => {
            if jackdaw_panels::dock::move_to_edge(world, tab, edge) {
                OperatorResult::Finished
            } else {
                refuse(world, "the dock refused the move".to_string())
            }
        }
    }
}

/// The edge an operator parameter names.
fn edge_named(name: &str) -> Option<DockEdge> {
    match name {
        "right" => Some(DockEdge::Right),
        "below" => Some(DockEdge::Bottom),
        "left" => Some(DockEdge::Left),
        "above" => Some(DockEdge::Top),
        _ => None,
    }
}

/// The operator parameter naming `edge`.
fn edge_name(edge: DockEdge) -> &'static str {
    match edge {
        DockEdge::Right => "right",
        DockEdge::Bottom => "below",
        DockEdge::Left => "left",
        DockEdge::Top => "above",
    }
}

/// The smallest share of a split either side keeps.
const MIN_SHARE: f32 = 0.05;

#[operator(
    id = "window.resize_panel",
    label = "Resize Panel",
    description = "Size the dock panel a window sits in, in logical pixels.",
    allows_undo = false,
    params(
        window_id(
            String,
            doc = "Window the panel holds, such as \"jackdaw.inspector.components\", \
                   or the dock area it sits in, such as \"right_sidebar\"."
        ),
        width(
            f64,
            doc = "Width in logical pixels, for a panel beside its neighbor. A panel \
                   in a column sizes the column."
        ),
        height(
            f64,
            doc = "Height in logical pixels, for a panel above or below its neighbor. \
                   A panel in a row sizes the row."
        ),
    )
)]
pub(crate) fn window_resize_panel(
    In(params): In<OperatorParameters>,
    world: &mut World,
) -> OperatorResult {
    let Some(window_id) = params.as_str("window_id") else {
        refuse(world, "missing 'window_id' parameter".to_string());
        return OperatorResult::Cancelled;
    };
    let Some(view) = DockView::of(world) else {
        return OperatorResult::Cancelled;
    };
    let Some(group) = view.find_group(window_id) else {
        let offer = view.describe_groups();
        refuse(
            world,
            format!("no dock panel holds '{window_id}'; this layout has {offer:?}"),
        );
        return OperatorResult::Cancelled;
    };
    let Some((_, first_orientation)) = view.split_of(group) else {
        refuse(
            world,
            format!("'{window_id}' fills the layout and has nothing to share with"),
        );
        return OperatorResult::Cancelled;
    };
    let dimension = |orientation| match orientation {
        ControlOrientation::Horizontal => "width",
        ControlOrientation::Vertical => "height",
    };
    let mut node = group;
    let (split, orientation, wanted) = loop {
        let Some((split, orientation)) = view.split_of(node) else {
            let asked = dimension(first_orientation);
            refuse(world, format!("'{window_id}' is sized by its {asked}"));
            return OperatorResult::Cancelled;
        };
        if let Some(wanted) = params.as_float(dimension(orientation)) {
            break (split, orientation, wanted);
        }
        node = split;
    };
    let asked = dimension(orientation);
    if !wanted.is_finite() || wanted <= 0.0 {
        refuse(world, format!("{asked} {wanted} is not a valid size"));
        return OperatorResult::Cancelled;
    }

    let handles = (world.resource::<jackdaw_panels::LiveDock>().tree())
        .node(split)
        .and_then(DockNode::as_split)
        .map_or(0, |split| split.children().len().saturating_sub(1));
    let total = split_extent(world, split, orientation) - handles as f32 * SPLIT_HANDLE_SIZE;
    if total <= 0.0 {
        refuse(world, "the layout has no size to divide yet".to_string());
        return OperatorResult::Cancelled;
    }
    let share = (wanted as f32 / total).clamp(MIN_SHARE, 1.0 - MIN_SHARE);
    if !jackdaw_panels::dock::set_group_share(world, node, share, MIN_SHARE) {
        refuse(
            world,
            format!("'{window_id}' and its neighbor have no room to give"),
        );
        return OperatorResult::Cancelled;
    }
    OperatorResult::Finished
}

/// Tell the caller why the panel was not sized, which a caller with no log to
/// read has no other way of learning.
fn refuse(world: &mut World, reason: String) {
    warn_caller(world, format!("window.resize_panel: {reason}"));
}

/// How many logical pixels a split has to divide: what the laid-out split
/// measures, and the window it lives in before the first layout pass.
fn split_extent(world: &mut World, split: DockNodeId, orientation: ControlOrientation) -> f32 {
    let along = |size: Vec2| match orientation {
        ControlOrientation::Horizontal => size.x,
        ControlOrientation::Vertical => size.y,
    };
    let laid_out = world
        .query::<(&DockNodeBinding, &ComputedNode)>()
        .iter(world)
        .filter(|(binding, _)| {
            binding.node == split && world.get::<EditorDock>(binding.dock).is_some()
        })
        .map(|(_, computed)| along(computed.size() * computed.inverse_scale_factor()))
        .find(|extent| *extent > 0.0);
    laid_out
        .or_else(|| {
            world
                .query_filtered::<&Window, With<bevy::window::PrimaryWindow>>()
                .single(world)
                .ok()
                .map(|window| along(Vec2::new(window.width(), window.height())) - 2.0 * PANE_GAP)
        })
        .unwrap_or_default()
}

fn on_close_button_click(
    activate: On<Activate>,
    close_buttons: Query<&DockTabClose>,
    mut commands: Commands,
) {
    let Some(tab_id) = (close_buttons.get(activate.entity).ok()).and_then(|close| close.0.to_int())
    else {
        return;
    };
    commands
        .operator(DockCloseTabOp::ID)
        .param("tab_id", tab_id)
        .call();
}

fn on_tab_middle_click(
    trigger: On<PointerClick>,
    tabs: Query<&DockTabBinding>,
    docks: Query<(), With<EditorDock>>,
    mut commands: Commands,
) {
    if trigger.event().button != PointerButton::Middle {
        return;
    }
    let Some(tab_id) = (tabs.get(trigger.event_target()).ok())
        .filter(|binding| docks.contains(binding.dock))
        .and_then(|binding| PanelTab::from(binding.tab).to_int())
    else {
        return;
    };
    commands
        .operator(DockCloseTabOp::ID)
        .param("tab_id", tab_id)
        .call();
}

/// Runs the pane menu item that was chosen.
fn on_pane_menu_choice(
    chosen: On<Activate>,
    items: Query<&PaneMenuItem>,
    dock: Dock,
    mut commands: Commands,
) {
    let Ok(item) = items.get(chosen.entity).copied() else {
        return;
    };
    match item {
        PaneMenuItem::CloseTab(tab) => close_tab(&mut commands, tab),
        PaneMenuItem::CloseOtherTabs(kept) => {
            for tab in dock.view().group_tabs(kept) {
                if tab != kept {
                    close_tab(&mut commands, tab);
                }
            }
        }
        PaneMenuItem::MoveToNewGroup(tab, edge) => {
            let Some(tab_id) = tab.to_int() else {
                return;
            };
            commands
                .operator(DockMoveTabToNewGroupOp::ID)
                .param("tab_id", tab_id)
                .param("edge", edge_name(edge).to_string())
                .call();
        }
        PaneMenuItem::ResetLayout => {
            commands.operator(crate::WindowResetLayoutOp::ID).call();
        }
    }
}

fn close_tab(commands: &mut Commands, tab: PanelTab) {
    let Some(tab_id) = tab.to_int() else {
        return;
    };
    commands
        .operator(DockCloseTabOp::ID)
        .param("tab_id", tab_id)
        .call();
}

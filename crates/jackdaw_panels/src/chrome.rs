//! What the editor adds to Bevy's dock: a close button on each tab, an add
//! button on each group, a minimum group size, and no keyboard focus left
//! on a tab after a click.

use bevy::feathers::controls::FeathersTabList;
use bevy::input_focus::{InputFocus, InputFocusVisible};
use bevy::picking::hover::Hovered;
use bevy::prelude::*;
use bevy::ui_widgets::{
    ControlOrientation, DockNode, DockNodeBinding, DockNodeId, DockSplit, DockTabBinding,
    DockTabTitle, DockTree, Pane, SplitPane, TabDragging,
};
use jackdaw_feathers::button::{ButtonSize, ButtonVariant, IconButtonProps, icon_button};
use jackdaw_feathers::icons::{Icon, IconFont};

use crate::dock::PanelTab;
use crate::panels::EditorDock;

/// The smallest a group of the editor dock may be dragged, in logical pixels.
pub const MIN_GROUP_SIZE: f32 = 80.0;

/// The width of the handle between two children of a split.
pub const SPLIT_HANDLE_SIZE: f32 = 5.0;

const ADD_BUTTON_SIZE: f32 = 20.0;
const ADD_BUTTON_INSET: f32 = 4.0;
const CLOSE_BUTTON_SIZE: f32 = 16.0;
const CLOSE_BUTTON_GAP: f32 = 6.0;

/// The close button on a tab of the editor dock.
#[derive(Component, Clone, Copy, Debug)]
pub struct DockTabClose(pub PanelTab);

/// The button at the top right of a group of the editor dock that adds a
/// window to it.
#[derive(Component, Clone, Copy, Debug)]
pub struct AddWindowButton {
    /// The group entity Bevy's dock built.
    pub group: Entity,
}

/// Keeps every pane of the editor dock at least as large as the groups it
/// holds need along its split.
pub(crate) fn keep_group_minimum(
    mut panes: Query<(&mut Pane, &DockNodeBinding), Changed<Pane>>,
    docks: Query<&DockTree, With<EditorDock>>,
) {
    for (mut pane, binding) in &mut panes {
        let Ok(tree) = docks.get(binding.dock) else {
            continue;
        };
        let Some(axis) = (tree.parent_of(binding.node))
            .and_then(|split| tree.node(split))
            .and_then(DockNode::as_split)
            .map(DockSplit::orientation)
        else {
            continue;
        };
        let minimum = minimum_extent(tree, binding.node, axis);
        if pane.min_size != minimum {
            pane.min_size = minimum;
        }
    }
}

/// The smallest `node` can be along `axis`: [`MIN_GROUP_SIZE`] for a group,
/// and for a split its children's minimums with the handles between them
/// along its own axis, else the largest of them.
pub fn minimum_extent(tree: &DockTree, node: DockNodeId, axis: ControlOrientation) -> f32 {
    let Some(split) = tree.node(node).and_then(DockNode::as_split) else {
        return MIN_GROUP_SIZE;
    };
    let children = split.children();
    let minimums = children
        .iter()
        .map(|child| minimum_extent(tree, child.node, axis));
    if split.orientation() == axis {
        let handles = children.len().saturating_sub(1) as f32 * SPLIT_HANDLE_SIZE;
        minimums.sum::<f32>() + handles
    } else {
        minimums.fold(MIN_GROUP_SIZE, f32::max)
    }
}

/// Drops the keyboard focus a pointer press gives a tab of the editor dock,
/// so editor shortcuts keep working. Focus reached from the keyboard stays.
pub(crate) fn release_tab_focus(
    mut focus: ResMut<InputFocus>,
    visible: Res<InputFocusVisible>,
    tabs: Query<&DockTabBinding>,
    docks: Query<(), With<EditorDock>>,
) {
    let on_tab = focus
        .get()
        .and_then(|entity| tabs.get(entity).ok())
        .is_some_and(|binding| docks.contains(binding.dock));
    if on_tab && !visible.0 {
        focus.clear();
    }
}

/// Puts a close button after each editor dock tab's caption, once the title
/// has moved into it. The button sits beside the caption so a narrow tab
/// clips its title and keeps the button. It shows while the tab is hovered.
pub(crate) fn add_tab_close_buttons(
    titles: Query<&ChildOf, (With<DockTabTitle>, Changed<ChildOf>)>,
    parents: Query<&ChildOf>,
    tabs: Query<(&DockTabBinding, Option<&Hovered>, Has<TabDragging>)>,
    docks: Query<(), With<EditorDock>>,
    icon_font: Option<Res<IconFont>>,
    mut commands: Commands,
) {
    let Some(icon_font) = icon_font else {
        return;
    };
    for title in &titles {
        let caption = title.parent();
        let Ok(tab) = parents.get(caption).map(ChildOf::parent) else {
            continue;
        };
        let Some((binding, hovered, dragging)) =
            (tabs.get(tab).ok()).filter(|(binding, _, _)| docks.contains(binding.dock))
        else {
            continue;
        };
        let props = IconButtonProps::new(Icon::X)
            .variant(ButtonVariant::Ghost)
            .with_size(ButtonSize::IconSM);
        commands
            .spawn((
                DockTabClose(PanelTab::from(binding.tab)),
                icon_button(props, &icon_font.0),
                close_visibility(hovered, dragging),
                ChildOf(tab),
            ))
            .insert(Node {
                width: px(CLOSE_BUTTON_SIZE),
                height: px(CLOSE_BUTTON_SIZE),
                margin: UiRect::left(px(CLOSE_BUTTON_GAP)),
                flex_shrink: 0.0,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                border_radius: BorderRadius::all(px(2)),
                ..default()
            });
    }
}

/// Shows a tab's close button while the pointer is over the tab and the tab
/// is not being dragged.
pub(crate) fn show_close_on_hover(
    changed: Query<
        Entity,
        (
            With<DockTabBinding>,
            Or<(Changed<Hovered>, Added<TabDragging>)>,
        ),
    >,
    mut dropped: RemovedComponents<TabDragging>,
    tabs: Query<(&DockTabBinding, Option<&Hovered>, Has<TabDragging>)>,
    docks: Query<(), With<EditorDock>>,
    mut buttons: Query<(&DockTabClose, &mut Visibility)>,
) {
    for tab in changed.iter().chain(dropped.read()) {
        let Ok((binding, hovered, dragging)) = tabs.get(tab) else {
            continue;
        };
        if !docks.contains(binding.dock) {
            continue;
        }
        let shown = close_visibility(hovered, dragging);
        let tab = PanelTab::from(binding.tab);
        for (button, mut visibility) in &mut buttons {
            if button.0 == tab {
                visibility.set_if_neq(shown);
            }
        }
    }
}

fn close_visibility(hovered: Option<&Hovered>, dragging: bool) -> Visibility {
    if hovered.is_some_and(Hovered::get) && !dragging {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    }
}

/// A press on a close button neither selects nor starts to drag its tab.
pub(crate) fn keep_close_press_off_the_tab(
    mut press: On<PointerPress>,
    buttons: Query<(), With<DockTabClose>>,
) {
    if buttons.contains(press.entity) {
        press.propagate(false);
    }
}

/// A click on a close button does not select its tab. A middle click goes on
/// to the tab, which closes it.
pub(crate) fn keep_close_click_off_the_tab(
    mut click: On<PointerClick>,
    buttons: Query<(), With<DockTabClose>>,
) {
    if click.button == PointerButton::Primary && buttons.contains(click.entity) {
        click.propagate(false);
    }
}

/// A drag that starts on a close button does not drag its tab.
pub(crate) fn keep_close_drag_off_the_tab(
    mut drag: On<PointerDragStart>,
    buttons: Query<(), With<DockTabClose>>,
) {
    if buttons.contains(drag.entity) {
        drag.propagate(false);
    }
}

/// Puts an add button at the top right of each new group of the editor dock.
pub(crate) fn add_group_add_buttons(
    groups: Query<(Entity, &DockNodeBinding), (Added<DockNodeBinding>, Without<SplitPane>)>,
    docks: Query<(), With<EditorDock>>,
    icon_font: Option<Res<IconFont>>,
    mut commands: Commands,
) {
    let Some(icon_font) = icon_font else {
        return;
    };
    for (group, binding) in &groups {
        if !docks.contains(binding.dock) {
            continue;
        }
        let props = IconButtonProps::new(Icon::Plus)
            .variant(ButtonVariant::Ghost)
            .with_size(ButtonSize::IconSM);
        commands
            .spawn((
                AddWindowButton { group },
                icon_button(props, &icon_font.0),
                ChildOf(group),
            ))
            .insert(Node {
                position_type: PositionType::Absolute,
                top: px(6),
                right: px(ADD_BUTTON_INSET),
                width: px(ADD_BUTTON_SIZE),
                height: px(ADD_BUTTON_SIZE),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                border_radius: BorderRadius::all(px(3)),
                ..default()
            });
    }
}

/// Keeps the tabs of each editor dock group clear of its add button.
pub(crate) fn reserve_add_button_space(
    mut lists: Query<(&mut Node, &ChildOf), Added<FeathersTabList>>,
    groups: Query<&DockNodeBinding>,
    docks: Query<(), With<EditorDock>>,
) {
    let reserved = px(ADD_BUTTON_SIZE + 2.0 * ADD_BUTTON_INSET);
    for (mut node, parent) in &mut lists {
        let in_editor_dock =
            (groups.get(parent.parent())).is_ok_and(|binding| docks.contains(binding.dock));
        if in_editor_dock && node.padding.right != reserved {
            node.padding.right = reserved;
        }
    }
}

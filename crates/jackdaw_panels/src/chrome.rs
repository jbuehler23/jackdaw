//! What the editor adds to Bevy's dock: a close button on each tab, a menu
//! on each group to add a window or bring a tab to the front, a minimum
//! group size, and no keyboard focus left on the dock after a click.

use bevy::feathers::controls::{
    ButtonVariant as FeathersButtonVariant, FeathersMenu, FeathersMenuDivider, FeathersMenuItem,
    FeathersMenuItemCheckbox, FeathersMenuPopup, FeathersMenuToolButton, FeathersTabList,
};
use bevy::feathers::theme::ThemedText;
use bevy::input_focus::{InputFocus, InputFocusVisible};
use bevy::picking::hover::Hovered;
use bevy::prelude::*;
use bevy::ui::Checked;
use bevy::ui_widgets::popover::{Popover, PopoverAlign, PopoverPlacement, PopoverSide};
use bevy::ui_widgets::{
    Activate, ControlOrientation, DockNode, DockNodeBinding, DockNodeId, DockSplit, DockTabBinding,
    DockTabTitle, DockTree, MenuAction, MenuEvent, Pane, SplitPane, TabDragging, ValueChange,
};
use jackdaw_feathers::button::{ButtonSize, ButtonVariant, IconButtonProps, icon_button};
use jackdaw_feathers::icons::{Icon, IconFont, icon_scene};
use jackdaw_feathers::tokens;

use crate::dock::{self, LiveDock, PanelTab};
use crate::dock_convert::parse_panel_key;
use crate::panels::{EditorDock, panel_title};
use crate::registry::WindowRegistry;

/// The smallest a group of the editor dock may be dragged, in logical pixels.
pub const MIN_GROUP_SIZE: f32 = 80.0;

/// The width of the handle between two children of a split.
pub const SPLIT_HANDLE_SIZE: f32 = 5.0;

const ADD_BUTTON_SIZE: f32 = 20.0;
const ADD_BUTTON_INSET: f32 = 4.0;
const ADD_BUTTON_TOP: f32 = 6.0;
const MENU_ICON_SIZE: f32 = 16.0;
const MENU_Z_INDEX: i32 = 1000;
const CLOSE_BUTTON_SIZE: f32 = 16.0;
const CLOSE_BUTTON_GAP: f32 = 6.0;

/// The close button on a tab of the editor dock.
#[derive(Component, Clone, Copy, Debug)]
pub struct DockTabClose(pub PanelTab);

/// The button at the top right of a group of the editor dock that opens its
/// menu of the group's tabs and the windows that can be added to it.
#[derive(Component, Clone, Copy, Debug)]
pub struct AddWindowButton {
    /// The group entity Bevy's dock built.
    pub group: Entity,
}

/// An item of a group's menu that opens a new tab of a window in the group.
#[derive(Component, Clone, Debug)]
pub struct AddWindowMenuItem {
    /// The window the item opens.
    pub window_id: String,
    leaf: DockNodeId,
}

/// The popup of a group's menu.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct GroupMenuPopup;

/// An item of a group's menu that brings one of the group's tabs to the front.
#[derive(Component, Clone, Copy, Debug)]
pub struct GroupTabMenuItem(pub PanelTab);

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

/// Drops the keyboard focus a pointer press or a menu choice gives a tab or
/// an add button of the editor dock, so editor shortcuts keep working. Focus
/// reached from the keyboard stays.
pub(crate) fn release_tab_focus(
    mut focus: ResMut<InputFocus>,
    visible: Res<InputFocusVisible>,
    tabs: Query<&DockTabBinding>,
    add_buttons: Query<(), With<AddWindowButton>>,
    docks: Query<(), With<EditorDock>>,
) {
    let Some(focused) = focus.get() else {
        return;
    };
    let on_tab = (tabs.get(focused)).is_ok_and(|binding| docks.contains(binding.dock));
    if (on_tab || add_buttons.contains(focused)) && !visible.0 {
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

/// Puts an add button at the top right of each new group of the editor
/// dock, opening a menu that is filled each time it opens.
pub(crate) fn add_group_add_buttons(
    groups: Query<(Entity, &DockNodeBinding), (Added<DockNodeBinding>, Without<SplitPane>)>,
    docks: Query<(), With<EditorDock>>,
    mut commands: Commands,
) {
    for (group, binding) in &groups {
        if !docks.contains(binding.dock) {
            continue;
        }
        let menu = commands
            .spawn_scene(bsn! { @FeathersMenu })
            .insert((
                Node {
                    position_type: PositionType::Absolute,
                    top: px(ADD_BUTTON_TOP),
                    right: px(ADD_BUTTON_INSET),
                    width: px(ADD_BUTTON_SIZE),
                    height: px(ADD_BUTTON_SIZE),
                    ..default()
                },
                ChildOf(group),
            ))
            .id();
        let glyph = String::from(Icon::Plus.unicode());
        commands
            .spawn_scene(bsn! {
                @FeathersMenuToolButton {
                    @caption: bsn! { @icon_scene(glyph, tokens::TEXT_SIZE_SM_PX) ThemedText },
                    @arrow: {false}
                }
                FeathersButtonVariant::Plain
                bevy::feathers::font_styles::InheritableFont {
                    font: bevy::text::FontSourceTemplate::Handle(jackdaw_feathers::icons::font_paths::LUCIDE),
                    font_size: bevy::text::FontSize::Px(tokens::TEXT_SIZE_SM_PX),
                }
            })
            .insert((
                AddWindowButton { group },
                Node {
                    width: px(ADD_BUTTON_SIZE),
                    height: px(ADD_BUTTON_SIZE),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border_radius: BorderRadius::all(px(3)),
                    ..default()
                },
                ChildOf(menu),
            ))
            .observe(fill_group_menu);
        commands.spawn_scene(bsn! { @FeathersMenuPopup }).insert((
            GroupMenuPopup,
            group_menu_placement(),
            GlobalZIndex(MENU_Z_INDEX),
            ChildOf(menu),
        ));
    }
}

/// Where a group's menu opens: under or over its button, right edges aligned
/// first, since the button sits at the right of its group.
fn group_menu_placement() -> Popover {
    let placement = |side, align| PopoverPlacement {
        side,
        align,
        gap: 2.0,
    };
    Popover {
        positions: vec![
            placement(PopoverSide::Bottom, PopoverAlign::End),
            placement(PopoverSide::Top, PopoverAlign::End),
            placement(PopoverSide::Bottom, PopoverAlign::Start),
            placement(PopoverSide::Top, PopoverAlign::Start),
        ],
        window_margin: 10.0,
    }
}

/// Closes every open group menu when the editor dock changes, so no item
/// names a tab or group that has moved or gone.
pub(crate) fn close_group_menus(
    popups: Query<(Entity, &Visibility), With<GroupMenuPopup>>,
    mut commands: Commands,
) {
    for (popup, visibility) in &popups {
        if *visibility == Visibility::Hidden {
            continue;
        }
        commands.trigger(MenuEvent {
            source: popup,
            action: MenuAction::CloseAll,
        });
        commands.trigger(MenuEvent {
            source: popup,
            action: MenuAction::FocusRoot,
        });
    }
}

/// Fills a group's menu as it opens: an item per tab of the group, the one
/// in front checked, then an item per window that can be added to it. A
/// menu with nothing to list does not open.
fn fill_group_menu(
    mut opened: On<MenuEvent>,
    buttons: Query<(&AddWindowButton, &ChildOf)>,
    children: Query<&Children>,
    popups: Query<&Visibility, With<FeathersMenuPopup>>,
    groups: Query<&DockNodeBinding>,
    live: Res<LiveDock>,
    registry: Res<WindowRegistry>,
    mut commands: Commands,
) -> Result {
    if !matches!(opened.action, MenuAction::Open(_) | MenuAction::Toggle) {
        return Ok(());
    }
    let (button, menu) = buttons.get(opened.source)?;
    let popup = (children.get(menu.parent())?.iter()).find(|child| {
        popups
            .get(*child)
            .is_ok_and(|shown| *shown == Visibility::Hidden)
    });
    let Some(popup) = popup else {
        return Ok(());
    };
    let leaf = groups.get(button.group)?.node;
    let tabs = live
        .tree
        .leaf(leaf)
        .map(|leaf| (leaf.tabs(), leaf.active()));
    let (tabs, front) = tabs.unwrap_or_default();
    let mut windows: Vec<_> = registry.iter().filter(|window| !window.unlisted).collect();
    windows.sort_by_key(|window| window.name.to_lowercase());
    if tabs.is_empty() && windows.is_empty() {
        opened.propagate(false);
        return Ok(());
    }
    commands.entity(popup).despawn_related::<Children>();

    for tab in tabs {
        let (window_id, payload) = parse_panel_key(tab.panel.as_str());
        let name = registry.get(window_id).map(|window| window.name.as_str());
        let title = panel_title(window_id, payload, name);
        let mut item = commands.spawn_scene(bsn! {
            @FeathersMenuItemCheckbox {
                @caption: bsn! { Text({title}) ThemedText },
            }
        });
        item.insert((GroupTabMenuItem(PanelTab::from(tab.id)), ChildOf(popup)));
        if front == Some(tab.id) {
            item.insert(Checked);
        }
    }

    if !tabs.is_empty() && !windows.is_empty() {
        commands
            .spawn_scene(bsn! { @FeathersMenuDivider })
            .insert(ChildOf(popup));
    }
    let reserve_icon = windows.iter().any(|window| window.icon.is_some());
    for window in windows {
        commands
            .spawn_scene(window_menu_item(
                window.name.clone(),
                window.icon.clone(),
                reserve_icon,
            ))
            .insert((
                AddWindowMenuItem {
                    window_id: window.id.clone(),
                    leaf,
                },
                ChildOf(popup),
            ));
    }
    Ok(())
}

/// A menu item titled `name`, after a slot showing `icon` that takes space
/// only when `reserve_icon` is set.
fn window_menu_item(name: String, icon: Option<String>, reserve_icon: bool) -> impl Scene {
    let display = if reserve_icon {
        Display::Flex
    } else {
        Display::None
    };
    let glyph = icon.unwrap_or_default();
    bsn! {
        @FeathersMenuItem {
            @caption: bsn_list! {
                Node {
                    display: {display},
                    width: px(MENU_ICON_SIZE),
                    flex_shrink: 0.0,
                    justify_content: JustifyContent::Center,
                    margin: UiRect::right(px(6)),
                }
                Children [ @icon_scene(glyph, tokens::TEXT_SIZE_SM_PX) ThemedText ]
                --
                Text({name}) ThemedText
            }
        }
    }
}

/// Opens the window a group's menu item names as a new tab in the group, in
/// front, unless the window is no longer registered.
pub(crate) fn open_chosen_window(
    chosen: On<Activate>,
    items: Query<&AddWindowMenuItem>,
    registry: Res<WindowRegistry>,
    mut commands: Commands,
) {
    let Ok(item) = items.get(chosen.entity) else {
        return;
    };
    if registry.get(&item.window_id).is_none() {
        warn!(
            "{} is no longer registered, so it was not opened",
            item.window_id
        );
        return;
    }
    let (leaf, window_id) = (item.leaf, item.window_id.clone());
    commands.queue(move |world: &mut World| {
        if dock::open_in_leaf(world, leaf, &window_id).is_none() {
            warn!("could not open {window_id} in a group the dock no longer holds");
        }
    });
}

/// Brings the tab a group's menu item names to the front of its group.
pub(crate) fn front_chosen_tab(
    chosen: On<ValueChange<bool>>,
    items: Query<&GroupTabMenuItem>,
    mut commands: Commands,
) {
    let Ok(GroupTabMenuItem(tab)) = items.get(chosen.source).copied() else {
        return;
    };
    commands.queue(move |world: &mut World| {
        dock::activate(world, tab);
    });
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

//! What the editor adds to Bevy's dock: rounded groups with a gap between
//! them, a close button on each tab, a pane menu for the front tab of each
//! group, a menu on each group to add a window or bring a tab to the front, a
//! minimum group size, and no keyboard focus left on the dock after a click.

use bevy::feathers::controls::{
    ButtonVariant as FeathersButtonVariant, FeathersMenu, FeathersMenuDivider, FeathersMenuItem,
    FeathersMenuItemCheckbox, FeathersMenuPopup, FeathersMenuToolButton, FeathersTabList,
};
use bevy::feathers::theme::ThemedText;
use bevy::input_focus::{InputFocus, InputFocusVisible};
use bevy::picking::hover::Hovered;
use bevy::prelude::*;
use bevy::ui::{Checked, InteractionDisabled};
use bevy::ui_widgets::popover::{Popover, PopoverAlign, PopoverPlacement, PopoverSide};
use bevy::ui_widgets::{
    Activate, ControlOrientation, DockEdge, DockNode, DockNodeBinding, DockNodeId, DockSplit,
    DockTabBinding, DockTabTitle, DockTree, MenuAction, MenuEvent, Pane, SplitPane, TabDragging,
    ValueChange,
};
use jackdaw_feathers::button::{ButtonSize, ButtonVariant, IconButtonProps, icon_button};
use jackdaw_feathers::icons::{Icon, IconFont, icon_scene};
use jackdaw_feathers::tokens;

use crate::dock::{self, LiveDock, PanelTab};
use crate::dock_convert::parse_panel_key;
use crate::panels::{EditorDock, panel_title};
use crate::registry::WindowRegistry;

/// The smallest a group of the editor dock may be dragged, in logical pixels:
/// room for one tab of the smallest width between the header buttons.
pub const MIN_GROUP_SIZE: f32 =
    PANE_MENU_SPACE + TAB_MIN_WIDTH + ADD_BUTTON_SPACE + 2.0 * TAB_STRIP_BORDER;

/// The width of the handle between two children of a split.
pub const SPLIT_HANDLE_SIZE: f32 = 5.0;

/// The space between groups of the editor dock and around them. Between two
/// groups the split handle fills it.
pub const PANE_GAP: f32 = SPLIT_HANDLE_SIZE;

const HEADER_BUTTON_SIZE: f32 = 20.0;
const HEADER_BUTTON_INSET: f32 = 4.0;
const HEADER_BUTTON_TOP: f32 = 6.0;
const PANE_MENU_BUTTON_WIDTH: f32 = 32.0;
const PANE_MENU_SPACE: f32 = PANE_MENU_BUTTON_WIDTH + 2.0 * HEADER_BUTTON_INSET;
const ADD_BUTTON_SPACE: f32 = HEADER_BUTTON_SIZE + 2.0 * HEADER_BUTTON_INSET;
/// The narrowest a feathers tab shrinks to.
const TAB_MIN_WIDTH: f32 = 44.0;
/// The border at each side of a feathers tab strip.
const TAB_STRIP_BORDER: f32 = 1.0;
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

/// The button at the top left of a group of the editor dock that opens the
/// pane menu for the group's front tab.
#[derive(Component, Clone, Copy, Debug)]
pub struct PaneMenuButton {
    /// The group entity Bevy's dock built.
    pub group: Entity,
}

/// An item of a pane menu.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneMenuItem {
    /// Closes the tab.
    CloseTab(PanelTab),
    /// Closes every tab of the tab's group but this one.
    CloseOtherTabs(PanelTab),
    /// Moves the tab into a new group at this edge of its group.
    MoveToNewGroup(PanelTab, DockEdge),
    /// Puts the default layout back.
    ResetLayout,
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

/// Drops the keyboard focus a pointer press or a menu choice gives a tab or
/// an add button of the editor dock, so editor shortcuts keep working. Focus
/// reached from the keyboard stays.
pub(crate) fn release_tab_focus(
    mut focus: ResMut<InputFocus>,
    visible: Res<InputFocusVisible>,
    tabs: Query<&DockTabBinding>,
    header_buttons: Query<(), Or<(With<AddWindowButton>, With<PaneMenuButton>)>>,
    docks: Query<(), With<EditorDock>>,
) {
    let Some(focused) = focus.get() else {
        return;
    };
    let on_tab = (tabs.get(focused)).is_ok_and(|binding| docks.contains(binding.dock));
    if (on_tab || header_buttons.contains(focused)) && !visible.0 {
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
                    top: px(HEADER_BUTTON_TOP),
                    right: px(HEADER_BUTTON_INSET),
                    width: px(HEADER_BUTTON_SIZE),
                    height: px(HEADER_BUTTON_SIZE),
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
                    width: px(HEADER_BUTTON_SIZE),
                    height: px(HEADER_BUTTON_SIZE),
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
            group_menu_placement(PopoverAlign::End, PopoverAlign::Start),
            GlobalZIndex(MENU_Z_INDEX),
            ChildOf(menu),
        ));
    }
}

/// Puts a pane menu button at the top left of each new group of the editor
/// dock, opening a menu for the group's front tab that is filled each time it
/// opens.
pub(crate) fn add_pane_menu_buttons(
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
                    top: px(HEADER_BUTTON_TOP),
                    left: px(HEADER_BUTTON_INSET),
                    width: px(PANE_MENU_BUTTON_WIDTH),
                    height: px(HEADER_BUTTON_SIZE),
                    ..default()
                },
                ChildOf(group),
            ))
            .id();
        let glyph = String::from(Icon::AppWindow.unicode());
        commands
            .spawn_scene(bsn! {
                @FeathersMenuToolButton {
                    @caption: bsn! { @icon_scene(glyph, tokens::TEXT_SIZE_SM_PX) ThemedText },
                    @arrow: {true}
                }
                FeathersButtonVariant::Plain
                bevy::feathers::font_styles::InheritableFont {
                    font: bevy::text::FontSourceTemplate::Handle(jackdaw_feathers::icons::font_paths::LUCIDE),
                    font_size: bevy::text::FontSize::Px(tokens::TEXT_SIZE_SM_PX),
                }
            })
            .insert((
                PaneMenuButton { group },
                Node {
                    width: px(PANE_MENU_BUTTON_WIDTH),
                    height: px(HEADER_BUTTON_SIZE),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border_radius: BorderRadius::all(px(3)),
                    ..default()
                },
                ChildOf(menu),
            ))
            .observe(fill_pane_menu);
        commands.spawn_scene(bsn! { @FeathersMenuPopup }).insert((
            GroupMenuPopup,
            group_menu_placement(PopoverAlign::Start, PopoverAlign::End),
            GlobalZIndex(MENU_Z_INDEX),
            ChildOf(menu),
        ));
    }
}

/// Rounds the corners of each new group of the editor dock.
pub(crate) fn round_groups(
    mut groups: Query<(&mut Node, &DockNodeBinding), (Added<DockNodeBinding>, Without<SplitPane>)>,
    docks: Query<(), With<EditorDock>>,
) {
    for (mut node, binding) in &mut groups {
        if docks.contains(binding.dock) {
            node.border_radius = BorderRadius::all(tokens::CORNER_RADIUS_LG);
        }
    }
}

/// Where a group's menu opens: under or over its button, with the edges
/// `first` names aligned, then those `then` names.
fn group_menu_placement(first: PopoverAlign, then: PopoverAlign) -> Popover {
    let placement = |side, align| PopoverPlacement {
        side,
        align,
        gap: 2.0,
    };
    Popover {
        positions: vec![
            placement(PopoverSide::Bottom, first),
            placement(PopoverSide::Top, first),
            placement(PopoverSide::Bottom, then),
            placement(PopoverSide::Top, then),
        ],
        window_margin: 10.0,
    }
}

/// The popup of the menu holding `button`, while it is closed.
fn closed_popup(
    button_menu: &ChildOf,
    children: &Query<&Children>,
    popups: &Query<&Visibility, With<FeathersMenuPopup>>,
) -> Result<Option<Entity>> {
    let popup = (children.get(button_menu.parent())?.iter()).find(|child| {
        popups
            .get(*child)
            .is_ok_and(|shown| *shown == Visibility::Hidden)
    });
    Ok(popup)
}

/// Fills a pane menu as it opens: closing and moving the group's front tab
/// when it has one, then resetting the layout. Items that would leave the
/// group empty beside a new one are disabled.
fn fill_pane_menu(
    opened: On<MenuEvent>,
    buttons: Query<(&PaneMenuButton, &ChildOf)>,
    children: Query<&Children>,
    popups: Query<&Visibility, With<FeathersMenuPopup>>,
    groups: Query<&DockNodeBinding>,
    live: Res<LiveDock>,
    mut commands: Commands,
) -> Result {
    if !matches!(opened.action, MenuAction::Open(_) | MenuAction::Toggle) {
        return Ok(());
    }
    let (button, menu) = buttons.get(opened.source)?;
    let Some(popup) = closed_popup(menu, &children, &popups)? else {
        return Ok(());
    };
    let leaf = groups.get(button.group)?.node;
    let (count, front) = (live.tree.leaf(leaf))
        .map(|leaf| (leaf.tabs().len(), leaf.active()))
        .unwrap_or_default();
    commands.entity(popup).despawn_related::<Children>();

    if let Some(front) = front.map(PanelTab::from) {
        let alone = count < 2;
        let close = [
            ("Close tab", PaneMenuItem::CloseTab(front), false),
            (
                "Close other tabs",
                PaneMenuItem::CloseOtherTabs(front),
                alone,
            ),
        ];
        let moves = [
            (
                "Move to new group right",
                PaneMenuItem::MoveToNewGroup(front, DockEdge::Right),
                alone,
            ),
            (
                "Move to new group below",
                PaneMenuItem::MoveToNewGroup(front, DockEdge::Bottom),
                alone,
            ),
        ];
        for section in [close, moves] {
            for (label, item, disabled) in section {
                spawn_pane_menu_item(&mut commands, popup, label, item, disabled);
            }
            spawn_menu_divider(&mut commands, popup);
        }
    }
    spawn_pane_menu_item(
        &mut commands,
        popup,
        "Reset layout",
        PaneMenuItem::ResetLayout,
        false,
    );
    Ok(())
}

fn spawn_menu_divider(commands: &mut Commands, popup: Entity) {
    commands
        .spawn_scene(bsn! { @FeathersMenuDivider })
        .insert(ChildOf(popup));
}

fn spawn_pane_menu_item(
    commands: &mut Commands,
    popup: Entity,
    label: &str,
    item: PaneMenuItem,
    disabled: bool,
) {
    let label = label.to_string();
    let mut entity = commands.spawn_scene(bsn! {
        @FeathersMenuItem {
            @caption: bsn! { Text({label}) ThemedText },
        }
    });
    entity.insert((item, ChildOf(popup)));
    if disabled {
        entity.insert(InteractionDisabled);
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
    let Some(popup) = closed_popup(menu, &children, &popups)? else {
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

/// Keeps the tabs of each editor dock group clear of its pane menu and add
/// buttons, and rounds the strip's top corners with the group's.
pub(crate) fn fit_tab_strips(
    mut lists: Query<(&mut Node, &ChildOf), Added<FeathersTabList>>,
    groups: Query<&DockNodeBinding>,
    docks: Query<(), With<EditorDock>>,
) {
    for (mut node, parent) in &mut lists {
        let in_editor_dock =
            (groups.get(parent.parent())).is_ok_and(|binding| docks.contains(binding.dock));
        if in_editor_dock {
            node.padding.left = px(PANE_MENU_SPACE);
            node.padding.right = px(ADD_BUTTON_SPACE);
            node.border_radius = BorderRadius::top(tokens::CORNER_RADIUS_LG);
        }
    }
}

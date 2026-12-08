//! What the editor adds to Bevy's dock: a close button on each tab, an add
//! button on each group, a minimum group size, and no keyboard focus left
//! on a tab after a click.

use bevy::input_focus::{InputFocus, InputFocusVisible};
use bevy::prelude::*;
use bevy::ui_widgets::{DockNodeBinding, DockTabBinding, DockTabTitle, Pane, SplitPane};
use jackdaw_feathers::icons::{Icon, IconFont};
use jackdaw_feathers::tokens;

use crate::dock::PanelTab;
use crate::panels::EditorDock;

/// The smallest a group of the editor dock may be dragged, in logical pixels.
pub const MIN_GROUP_SIZE: f32 = 80.0;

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

/// Keeps every group and split of the editor dock at least
/// [`MIN_GROUP_SIZE`] along its split.
pub(crate) fn keep_group_minimum(
    mut panes: Query<(&mut Pane, &DockNodeBinding), Changed<Pane>>,
    docks: Query<(), With<EditorDock>>,
) {
    for (mut pane, binding) in &mut panes {
        if docks.contains(binding.dock) && pane.min_size != MIN_GROUP_SIZE {
            pane.min_size = MIN_GROUP_SIZE;
        }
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

/// Puts a close button after each editor dock tab's title, once the title
/// has moved into the tab's caption.
pub(crate) fn add_tab_close_buttons(
    titles: Query<&ChildOf, (With<DockTabTitle>, Changed<ChildOf>)>,
    parents: Query<&ChildOf>,
    tabs: Query<&DockTabBinding>,
    docks: Query<(), With<EditorDock>>,
    icon_font: Option<Res<IconFont>>,
    mut commands: Commands,
) {
    let Some(icon_font) = icon_font else {
        return;
    };
    for title in &titles {
        let caption = title.parent();
        let Some(binding) = (parents.get(caption).ok())
            .and_then(|header| tabs.get(header.parent()).ok())
            .filter(|binding| docks.contains(binding.dock))
        else {
            continue;
        };
        commands.spawn((
            DockTabClose(PanelTab::from(binding.tab)),
            Node {
                width: px(14),
                height: px(14),
                flex_shrink: 0.0,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            ChildOf(caption),
            children![(
                Text::new(String::from(Icon::X.unicode())),
                TextFont {
                    font: icon_font.0.clone().into(),
                    font_size: tokens::TEXT_SIZE_XS,
                    ..default()
                },
                TextColor(tokens::TAB_INACTIVE_TEXT),
                Pickable::IGNORE,
            )],
        ));
    }
}

/// A press on a close button closes its tab without selecting or dragging it.
pub(crate) fn keep_close_press_off_the_tab(
    mut press: On<PointerPress>,
    buttons: Query<(), With<DockTabClose>>,
) {
    if buttons.contains(press.entity) {
        press.propagate(false);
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
        commands.spawn((
            AddWindowButton { group },
            Node {
                position_type: PositionType::Absolute,
                top: px(0),
                right: px(4),
                width: px(20),
                height: px(24),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            ChildOf(group),
            children![(
                Text::new(String::from(Icon::Plus.unicode())),
                TextFont {
                    font: icon_font.0.clone().into(),
                    font_size: tokens::ICON_SM,
                    ..default()
                },
                TextColor(tokens::TAB_INACTIVE_TEXT),
                Pickable::IGNORE,
            )],
        ));
    }
}

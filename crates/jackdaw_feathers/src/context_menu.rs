use bevy::feathers::controls::{FeathersMenuItem, FeathersMenuPopup};
use bevy::feathers::rounded_corners::RoundedCorners;
use bevy::feathers::theme::ThemedText;
use bevy::picking::hover::HoverMap;
use bevy::picking::pointer::PointerId;
use bevy::prelude::*;
use bevy::ui::ComputedUiTargetCamera;
use bevy::ui_widgets::Activate;
use bevy::ui_widgets::popover::{PopoverAlign, PopoverAnchor, PopoverSide};
use jackdaw_widgets::context_menu::{ContextMenu, ContextMenuAction, ContextMenuItem};

use crate::button::ButtonOperatorCall;
use crate::menu::MENU_Z_INDEX;
use crate::popover::popover_placement;

/// How close to the window edge a context menu may open.
const WINDOW_MARGIN: f32 = 4.0;

pub fn plugin(app: &mut App) {
    app.add_observer(on_context_menu_item_activate)
        .add_observer(draw_context_menu_on_pointer_camera);
}

/// Draw a context menu with the UI camera of what the pointer is over, so a
/// menu opened in another window opens in that window.
fn draw_context_menu_on_pointer_camera(
    add: On<Add<ContextMenu>>,
    hover_map: Option<Res<HoverMap>>,
    cameras: Query<&ComputedUiTargetCamera>,
    mut commands: Commands,
) {
    let camera = hover_map
        .as_deref()
        .and_then(|map| map.get(&PointerId::Mouse))
        .and_then(|hits| {
            hits.keys().find_map(|entity| {
                cameras
                    .get(*entity)
                    .ok()
                    .and_then(ComputedUiTargetCamera::get)
            })
        });
    if let Some(camera) = camera {
        commands.entity(add.entity).insert(UiTargetCamera(camera));
    }
}

fn on_context_menu_item_activate(
    event: On<Activate>,
    items: Query<(&ContextMenuItem, Option<&ButtonOperatorCall>)>,
    mut commands: Commands,
) {
    let Ok((item, button_op)) = items.get(event.entity) else {
        return;
    };
    // Items that dispatch an operator are handled by the editor-side
    // ButtonOperatorCall observer; firing ContextMenuAction here would
    // double-dispatch.
    if button_op.is_some() {
        return;
    }
    commands.trigger(ContextMenuAction {
        action: item.action.clone(),
        target_entity: item.target_entity,
    });
}

/// Spawn a context menu at `position`, in UI logical pixels, with the given
/// items.
///
/// The menu is a [`FeathersMenuPopup`] and each item a
/// [`FeathersMenuItem`]. It opens below and after the point and is moved to
/// another side of it near a window edge by [`popover_placement`].
///
/// Each item is `(action_id, label)`. Actions starting with `op:` are
/// parsed via [`ButtonOperatorCall`]'s `TryFrom<&str>` impl into a
/// `ButtonOperatorCall` (id + any embedded `?key=value` params)
/// attached to the item.
pub fn spawn_context_menu(
    commands: &mut Commands,
    position: Vec2,
    target_entity: Option<Entity>,
    items: &[(&str, &str)],
) -> Entity {
    let menu = commands
        .spawn_scene(bsn! { @FeathersMenuPopup })
        .insert((
            ContextMenu,
            Node {
                position_type: PositionType::Absolute,
                flex_direction: FlexDirection::Column,
                min_width: px(160.0),
                padding: UiRect::axes(px(0.0), px(4.0)),
                border: UiRect::all(px(1.0)),
                border_radius: RoundedCorners::All.to_border_radius(4.0),
                ..default()
            },
            popover_placement(PopoverSide::Bottom, PopoverAlign::Start, 0.0, WINDOW_MARGIN),
            PopoverAnchor::Point(position),
            Visibility::Visible,
            GlobalZIndex(MENU_Z_INDEX),
        ))
        .id();

    for &(action, label) in items {
        let item = ContextMenuItem {
            action: action.to_string(),
            target_entity,
        };
        let mut row = commands.spawn_scene(bsn! {
            @FeathersMenuItem {
                @caption: bsn! { Text({label.to_string()}) ThemedText },
            }
        });
        row.insert((item, ChildOf(menu)));
        if let Ok(call) = ButtonOperatorCall::try_from(action) {
            row.insert(call);
        }
    }

    menu
}

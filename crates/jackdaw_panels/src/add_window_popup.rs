use bevy::picking::hover::Hovered;
use bevy::prelude::*;
use bevy::ui::UiGlobalTransform;
use jackdaw_feathers::tokens;

use bevy::ui_widgets::{Activate, DockNodeBinding};

use crate::{WindowRegistry, chrome::AddWindowButton};

#[derive(Component)]
pub struct AddWindowPopup {
    pub area_entity: Entity,
}

#[derive(Component)]
pub struct AddWindowPopupItem {
    pub window_id: String,
    pub area_entity: Entity,
}

#[derive(Component)]
pub struct AddWindowPopupBackdrop;

pub struct AddWindowPopupPlugin;

impl Plugin for AddWindowPopupPlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(on_add_button_click)
            .add_observer(on_item_click)
            .add_observer(on_backdrop_click)
            .add_systems(Update, hover_popup_items);
    }
}

fn on_add_button_click(
    activate: On<Activate>,
    buttons: Query<(&AddWindowButton, &UiGlobalTransform, &ComputedNode)>,
    existing_popups: Query<Entity, With<AddWindowPopup>>,
    registry: Res<WindowRegistry>,
    mut commands: Commands,
) {
    let entity = activate.entity;
    let Ok((button, global_transform, computed)) = buttons.get(entity) else {
        return;
    };

    for popup in &existing_popups {
        commands.entity(popup).despawn();
    }

    let area_entity = button.group;

    // Every listed window, including ones the group already holds: a pick
    // always adds a fresh tab.
    let available: Vec<(String, String)> = registry
        .iter()
        .filter(|w| !w.unlisted)
        .map(|w| (w.id.clone(), w.name.clone()))
        .collect();

    if available.is_empty() {
        return;
    }

    let (_scale, _angle, center) = global_transform.to_scale_angle_translation();
    let size = computed.size() * computed.inverse_scale_factor();
    let pos = center;

    commands.spawn((
        AddWindowPopupBackdrop,
        Node {
            position_type: PositionType::Absolute,
            left: Val::Px(0.0),
            top: Val::Px(0.0),
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            ..default()
        },
        GlobalZIndex(250),
        BackgroundColor(Color::NONE),
    ));

    let popup = commands
        .spawn((
            AddWindowPopup { area_entity },
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(pos.x - 100.0),
                top: Val::Px(pos.y + size.y / 2.0 + 4.0),
                min_width: Val::Px(160.0),
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(Val::Px(4.0)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(6.0)),
                ..default()
            },
            BackgroundColor(tokens::MENU_BG),
            BorderColor::all(tokens::BORDER_SUBTLE),
            GlobalZIndex(300),
        ))
        .id();

    for (window_id, name) in &available {
        commands.spawn((
            AddWindowPopupItem {
                window_id: window_id.clone(),
                area_entity,
            },
            Hovered::default(),
            Node {
                padding: UiRect::axes(Val::Px(10.0), Val::Px(5.0)),
                border_radius: BorderRadius::all(Val::Px(3.0)),
                ..default()
            },
            BackgroundColor(Color::NONE),
            ChildOf(popup),
            children![(
                Text::new(name.clone()),
                TextFont {
                    font_size: tokens::TEXT_SIZE_SM,
                    ..default()
                },
                TextColor(tokens::TEXT_PRIMARY),
            )],
        ));
    }
}

fn on_item_click(
    trigger: On<PointerClick>,
    items: Query<&AddWindowPopupItem>,
    popups: Query<Entity, With<AddWindowPopup>>,
    backdrops: Query<Entity, With<AddWindowPopupBackdrop>>,
    mut commands: Commands,
) {
    let entity = trigger.event_target();
    let Ok(item) = items.get(entity) else { return };

    let window_id = item.window_id.clone();
    let area_entity = item.area_entity;

    for popup in &popups {
        commands.entity(popup).despawn();
    }
    for backdrop in &backdrops {
        commands.entity(backdrop).despawn();
    }

    commands.queue(move |world: &mut World| {
        add_window_to_area(world, &window_id, area_entity);
    });
}

fn on_backdrop_click(
    trigger: On<PointerClick>,
    backdrops: Query<(), With<AddWindowPopupBackdrop>>,
    popups: Query<Entity, With<AddWindowPopup>>,
    backdrop_entities: Query<Entity, With<AddWindowPopupBackdrop>>,
    mut commands: Commands,
) {
    if backdrops.get(trigger.event_target()).is_err() {
        return;
    }
    for popup in &popups {
        commands.entity(popup).despawn();
    }
    for backdrop in &backdrop_entities {
        commands.entity(backdrop).despawn();
    }
}

fn hover_popup_items(
    mut items: Query<
        (&Hovered, &mut BackgroundColor),
        (Changed<Hovered>, With<AddWindowPopupItem>),
    >,
) {
    for (hovered, mut bg) in &mut items {
        bg.0 = if hovered.get() {
            tokens::HOVER_BG
        } else {
            Color::NONE
        };
    }
}

fn add_window_to_area(world: &mut World, window_id: &str, area_entity: Entity) {
    let Some(binding) = world.get::<DockNodeBinding>(area_entity).copied() else {
        return;
    };
    crate::dock::open_in_leaf(world, binding.node, window_id);
}

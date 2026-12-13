//! Lists and scrolling containers.
//!
//! A list is `FeathersListView`, and a scrolling pair is `ScrollArea` beside
//! `FeathersScrollbar`: the wheel and the thumb are the widgets', not the
//! editor's.

use crate::util;

use bevy::camera::{NormalizedRenderTarget, RenderTarget};
use bevy::feathers::controls::{FeathersListView, FeathersScrollbar};
use bevy::picking::{
    backend::HitData,
    events::{Pointer, PointerScroll},
    pointer::{Location, PointerId},
};
use bevy::prelude::*;
use bevy::ui_widgets::{ControlOrientation, ListBox, ScrollArea, Scrollbar, ScrollbarThumb};
use bevy::window::{PrimaryWindow, WindowRef};

use jackdaw_editor_remote::debug::style::spawn_rows_list;

/// A vertical feathers scrollbar for `container`, sized to sit beside it in a row.
fn scrollbar_beside(container: Entity) -> impl Scene {
    bsn! {
        @FeathersScrollbar {
            @target: {container},
            @orientation: {ControlOrientation::Vertical},
        }
        Node {
            width: px(jackdaw_feathers::tokens::SCROLLBAR_WIDTH),
            flex_shrink: 0.0,
        }
    }
}

fn window_target(app: &mut App) -> NormalizedRenderTarget {
    let window = app
        .world_mut()
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(app.world())
        .expect("headless apps still have a primary window");
    RenderTarget::Window(WindowRef::Primary)
        .normalize(Some(window))
        .expect("the primary window normalizes")
}

#[derive(Component, Clone, Default)]
struct PanelRows;

/// A debug panel's rows sit in a feathers list view that fills the rest of
/// the panel and scrolls them, with the list's own scrollbar.
#[test]
fn a_debug_panel_scrolls_its_rows_in_a_list_view() {
    let mut app = util::editor_test_app();

    let panel = app
        .world_mut()
        .spawn(Node {
            width: px(300.0),
            height: px(200.0),
            flex_direction: FlexDirection::Column,
            ..default()
        })
        .id();
    app.world_mut().spawn((
        Node {
            height: px(50.0),
            ..default()
        },
        ChildOf(panel),
    ));
    spawn_rows_list::<PanelRows>(app.world_mut(), panel);
    let rows = app
        .world_mut()
        .query_filtered::<Entity, With<PanelRows>>()
        .single(app.world())
        .expect("the list holds one rows column");
    for _ in 0..20 {
        app.world_mut().spawn((
            Node {
                height: px(30.0),
                ..default()
            },
            ChildOf(rows),
        ));
    }
    app.update();
    app.update();

    let scroll_area = app
        .world()
        .get::<ChildOf>(rows)
        .expect("the rows column has a parent")
        .parent();
    assert!(
        app.world().get::<ScrollArea>(scroll_area).is_some(),
        "the rows sit in the list's scroll area",
    );
    let list = app
        .world()
        .get::<ChildOf>(scroll_area)
        .expect("the scroll area has a parent")
        .parent();
    assert!(
        app.world().get::<FeathersListView>(list).is_some()
            && app.world().get::<ListBox>(list).is_some(),
        "which belongs to a feathers list view",
    );
    assert_eq!(
        app.world().get::<ChildOf>(list).map(ChildOf::parent),
        Some(panel),
        "spawned into the panel",
    );
    let has_bar = app
        .world()
        .get::<Children>(list)
        .expect("the list holds its scroll area and bar")
        .iter()
        .any(|child| {
            app.world()
                .get::<Scrollbar>(child)
                .is_some_and(|bar| bar.target == scroll_area)
        });
    assert!(has_bar, "the list's scrollbar moves its scroll area");

    let list_height = app
        .world()
        .get::<ComputedNode>(list)
        .expect("the list is laid out")
        .size()
        .y;
    let panel_height = app
        .world()
        .get::<ComputedNode>(panel)
        .expect("the panel is laid out")
        .size()
        .y;
    assert!(
        list_height < panel_height,
        "the list fits in the panel below its header rather than growing to its rows, got {list_height} of {panel_height}",
    );
    let scroll = app
        .world()
        .get::<ComputedNode>(scroll_area)
        .expect("the scroll area is laid out");
    assert!(
        scroll.content_size().y > scroll.size().y,
        "so rows that do not fit scroll",
    );
}

/// The bar beside a scrolling container is the feathers scrollbar, aimed
/// at that container, with the widget's own draggable thumb inside it.
#[test]
fn a_scrollbar_is_the_widget_aimed_at_its_container() {
    let mut app = util::editor_test_app();

    let container = app
        .world_mut()
        .spawn((
            Node {
                overflow: Overflow::scroll_y(),
                ..default()
            },
            ScrollArea,
        ))
        .id();
    let bar = app
        .world_mut()
        .spawn_scene(scrollbar_beside(container))
        .expect("the scrollbar scene spawns")
        .id();
    app.update();

    assert!(
        app.world().get::<FeathersScrollbar>(bar).is_some(),
        "the bar is the feathers scrollbar",
    );
    let widget = app
        .world()
        .get::<Scrollbar>(bar)
        .expect("the bar is the scrollbar widget");
    assert_eq!(widget.target, container, "and it scrolls its container");
    let thumb = app
        .world()
        .get::<Children>(bar)
        .expect("a scrollbar holds a thumb")
        .iter()
        .next()
        .expect("a scrollbar holds a thumb");
    assert!(
        app.world().get::<ScrollbarThumb>(thumb).is_some(),
        "the thumb is the widget's, so it can be dragged",
    );
    assert!(
        app.world().get::<ScrollArea>(container).is_some(),
        "and the wheel over the container is the widget's too",
    );
    assert_eq!(
        app.world().get::<Node>(bar).map(|node| node.position_type),
        Some(PositionType::Relative),
        "the bar is in-flow, so a row can sit it beside the container",
    );
}

/// A wheel over the container moves it, through the scroll area rather
/// than through the editor's own handler.
#[test]
fn scrolling_a_scroll_area_moves_its_scroll_position() {
    let mut app = util::editor_test_app();

    let container = app
        .world_mut()
        .spawn((
            Node {
                width: px(100.0),
                height: px(100.0),
                overflow: Overflow::scroll_y(),
                ..default()
            },
            ScrollArea,
            children![Node {
                width: px(100.0),
                height: px(1000.0),
                ..default()
            }],
        ))
        .id();
    app.update();
    app.update();

    let target = window_target(&mut app);
    app.world_mut().trigger(PointerScroll {
        entity: container,
        pointer: Pointer::new(
            PointerId::Mouse,
            Location {
                target,
                position: Vec2::ZERO,
            },
        ),
        unit: bevy::input::mouse::MouseScrollUnit::Pixel,
        x: 0.0,
        y: -40.0,
        hit: HitData::new(Entity::PLACEHOLDER, 0.0, None, None),
        phase: bevy::input::touch::TouchPhase::Moved,
    });
    app.update();

    let position = app
        .world()
        .get::<ScrollPosition>(container)
        .expect("a scroll area carries its position");
    assert!(
        position.y > 0.0,
        "the wheel moved the scroll area, got {}",
        position.y,
    );
}

/// A bar is shown while its container has more to show than fits, and
/// hidden while everything fits.
#[test]
fn a_scrollbar_shows_only_while_its_container_overflows() {
    let mut app = util::editor_test_app();

    let row = app
        .world_mut()
        .spawn(Node {
            width: px(200.0),
            height: px(100.0),
            ..default()
        })
        .id();
    let content = app
        .world_mut()
        .spawn(Node {
            width: px(100.0),
            height: px(50.0),
            ..default()
        })
        .id();
    let container = app
        .world_mut()
        .spawn((
            Node {
                flex_grow: 1.0,
                overflow: Overflow::scroll_y(),
                ..default()
            },
            ScrollArea,
            ChildOf(row),
        ))
        .add_child(content)
        .id();
    let bar = app
        .world_mut()
        .spawn_scene(scrollbar_beside(container))
        .expect("the scrollbar scene spawns")
        .insert(ChildOf(row))
        .id();
    app.update();
    app.update();

    assert_eq!(
        app.world().get::<Visibility>(bar),
        Some(&Visibility::Hidden),
        "everything fits, so the bar is hidden",
    );

    app.world_mut()
        .entity_mut(content)
        .get_mut::<Node>()
        .expect("the content has a node")
        .height = px(1000.0);
    app.update();
    app.update();

    assert_eq!(
        app.world().get::<Visibility>(bar),
        Some(&Visibility::Inherited),
        "the content overflows, so the bar is shown",
    );
}

fn picker_row(
    input: In<jackdaw_feathers::picker::SpawnItemInput>,
    mut commands: Commands,
) -> Result {
    commands
        .entity(input.entities.list)
        .with_child(jackdaw_feathers::picker::picker_item(input.matched.index));
    Ok(())
}

fn picked(_: In<jackdaw_feathers::picker::SelectInput>) -> Result {
    Ok(())
}

/// The picker's list scrolls in a `ScrollArea` with a feathers scrollbar
/// beside it, aimed at that list.
#[test]
fn the_picker_list_has_a_feathers_scrollbar_aimed_at_it() {
    let mut app = util::editor_test_app();
    app.world_mut().spawn(
        jackdaw_feathers::picker::PickerProps::new(picker_row, picked)
            .items((0..40).map(|row| format!("Row {row}"))),
    );
    for _ in 0..4 {
        app.update();
    }

    let picker = app
        .world_mut()
        .query_filtered::<Entity, With<jackdaw_feathers::picker::Picker>>()
        .single(app.world())
        .expect("one picker");
    let under_picker = |world: &World, mut entity: Entity| {
        while let Some(parent) = world.get::<ChildOf>(entity) {
            entity = parent.parent();
            if entity == picker {
                return true;
            }
        }
        false
    };
    let world = app.world_mut();
    let lists: Vec<Entity> = world
        .query_filtered::<Entity, With<ScrollArea>>()
        .iter(world)
        .filter(|list| under_picker(world, *list))
        .collect();
    assert_eq!(lists.len(), 1, "the picker has one scrolling list");
    let bars: Vec<Entity> = world
        .query_filtered::<(Entity, &Scrollbar), With<FeathersScrollbar>>()
        .iter(world)
        .filter(|(bar, scrollbar)| under_picker(world, *bar) && scrollbar.target == lists[0])
        .map(|(bar, _)| bar)
        .collect();
    assert_eq!(bars.len(), 1, "one feathers scrollbar is aimed at the list");
    assert_eq!(
        world.get::<Scrollbar>(bars[0]).map(|bar| bar.orientation),
        Some(ControlOrientation::Vertical)
    );
}

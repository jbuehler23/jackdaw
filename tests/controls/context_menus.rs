//! Context menus.
//!
//! A menu opened at the cursor is a `FeathersMenuPopup` of
//! `FeathersMenuItem` rows: the frame, the row painting, the placement
//! and the activation are the widget's, and the editor supplies the actions.

use crate::util;

use bevy::ecs::world::CommandQueue;
use bevy::feathers::controls::{FeathersMenuItem, FeathersMenuPopup};
use bevy::prelude::*;
use bevy::ui::UiGlobalTransform;
use bevy::ui_widgets::popover::PopoverAnchor;
use bevy::ui_widgets::{Activate, MenuItem, MenuPopup};

use jackdaw_feathers::context_menu::spawn_context_menu;
use jackdaw_widgets::context_menu::{ContextMenuAction, ContextMenuState};

fn open_menu(app: &mut App, items: &[(&str, &str)]) -> (Entity, Vec<Entity>) {
    let mut queue = CommandQueue::default();
    let mut commands = Commands::new(&mut queue, app.world());
    spawn_context_menu(&mut commands, Vec2::new(40.0, 60.0), None, items);
    queue.apply(app.world_mut());
    app.update();
    app.update();

    let menu = app
        .world_mut()
        .query_filtered::<Entity, With<FeathersMenuPopup>>()
        .single(app.world())
        .expect("the menu is the only popup");
    let rows = app
        .world()
        .get::<Children>(menu)
        .expect("the menu has rows")
        .iter()
        .collect::<Vec<_>>();
    (menu, rows)
}

/// The menu and its rows are the feathers menu widgets.
#[test]
fn a_context_menu_is_a_feathers_menu_popup_of_menu_items() {
    let mut app = util::editor_test_app();
    let (menu, rows) = open_menu(&mut app, &[("rename", "Rename"), ("delete", "Delete")]);

    assert!(
        app.world().get::<MenuPopup>(menu).is_some(),
        "the menu is the widget's popup",
    );
    assert_eq!(rows.len(), 2, "one row per item");
    for row in rows {
        assert!(
            app.world().get::<FeathersMenuItem>(row).is_some(),
            "each row is a feathers menu item",
        );
        assert!(
            app.world().get::<MenuItem>(row).is_some(),
            "so the widget knows it as a menu item",
        );
    }
}

/// The menu opens below and after the point it was opened at.
#[test]
fn a_context_menu_stands_where_it_was_opened() {
    let mut app = util::editor_test_app();
    let (menu, _) = open_menu(&mut app, &[("rename", "Rename")]);

    assert_eq!(
        app.world().get::<PopoverAnchor>(menu),
        Some(&PopoverAnchor::Point(Vec2::new(40.0, 60.0))),
        "the menu is placed against the point it was opened at",
    );
    let computed = app
        .world()
        .get::<ComputedNode>(menu)
        .expect("the menu is laid out");
    let center = app
        .world()
        .get::<UiGlobalTransform>(menu)
        .expect("the menu is placed")
        .translation
        * computed.inverse_scale_factor();
    let top_left = center - computed.size() * computed.inverse_scale_factor() / 2.0;
    assert!(
        top_left.distance(Vec2::new(40.0, 60.0)) < 0.5,
        "with its top left corner on it: {top_left}",
    );
}

/// A menu opened near the bottom right corner of the window opens above and
/// before the point instead, inside the window.
#[test]
fn a_context_menu_opened_in_a_corner_stays_in_the_window() {
    let mut app = util::editor_test_app();
    let window = app
        .world_mut()
        .query_filtered::<&Window, With<bevy::window::PrimaryWindow>>()
        .single(app.world())
        .expect("headless apps still have a primary window")
        .size();
    let at = window / app.world().resource::<UiScale>().0 - Vec2::splat(8.0);
    let mut queue = CommandQueue::default();
    let mut commands = Commands::new(&mut queue, app.world());
    let menu = spawn_context_menu(&mut commands, at, None, &[("rename", "Rename")]);
    queue.apply(app.world_mut());
    app.update();
    app.update();

    let computed = app
        .world()
        .get::<ComputedNode>(menu)
        .expect("the menu is laid out");
    let scale = computed.inverse_scale_factor();
    let center = app
        .world()
        .get::<UiGlobalTransform>(menu)
        .expect("the menu is placed")
        .translation
        * scale;
    let rect = Rect::from_center_size(center, computed.size() * scale);
    assert!(
        rect.min.x >= 0.0
            && rect.min.y >= 0.0
            && rect.max.x <= at.x + 0.5
            && rect.max.y <= at.y + 0.5,
        "the menu at {rect:?} opens up and to the left of {at}",
    );
}

/// Activating a row dispatches its action.
#[test]
fn activating_a_row_dispatches_its_action() {
    let mut app = util::editor_test_app();
    let (_, rows) = open_menu(&mut app, &[("rename", "Rename"), ("delete", "Delete")]);

    let fired = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen = fired.clone();
    app.world_mut()
        .add_observer(move |action: On<ContextMenuAction>| {
            seen.lock()
                .expect("no other thread holds it")
                .push(action.action.clone());
        });

    app.world_mut().trigger(Activate { entity: rows[1] });
    app.update();

    assert_eq!(
        fired.lock().expect("no other thread holds it").as_slice(),
        ["delete".to_string()],
        "the row that was activated is the action that fired",
    );
}

/// Activating a row closes the menu it sits in.
#[test]
fn activating_a_row_closes_the_menu() {
    let mut app = util::editor_test_app();
    let (menu, rows) = open_menu(&mut app, &[("rename", "Rename")]);
    app.world_mut()
        .resource_mut::<ContextMenuState>()
        .menu_entity = Some(menu);

    app.world_mut().trigger(Activate { entity: rows[0] });
    app.update();

    assert!(
        app.world().get_entity(menu).is_err(),
        "the menu is gone once a row is chosen",
    );
    assert_eq!(
        app.world().resource::<ContextMenuState>().menu_entity,
        None,
        "and the state no longer points at it",
    );
}

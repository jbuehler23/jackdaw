//! A component card's header holds the chevron at the left, the icon and name
//! centered and the "..." menu at the right, in a wide panel and a narrow one.

use crate::util;

use bevy::feathers::controls::FeathersDisclosureToggle;
use bevy::prelude::*;
use bevy::ui::{ComputedNode, UiGlobalTransform};
use jackdaw::inspector::ComponentDisplay;
use jackdaw::selection::Selection;
use jackdaw_feathers::panel_card::{PanelCardHeader, PanelCardMenuButton};

/// The inspector mounted in a dock leaf `width` wide, with an entity carrying
/// a `Transform` selected.
fn panel(width: f32) -> App {
    let mut app = util::editor_test_app();
    let leaf = app
        .world_mut()
        .spawn(Node {
            position_type: PositionType::Absolute,
            width: Val::Px(width),
            height: Val::Px(900.0),
            flex_direction: FlexDirection::Column,
            overflow: Overflow::clip(),
            ..default()
        })
        .id();
    let content = app
        .world_mut()
        .spawn(jackdaw::layout::inspector_components_content())
        .id();
    app.world_mut().entity_mut(content).insert(ChildOf(leaf));
    let entity = app
        .world_mut()
        .spawn((Name::new("moved"), Transform::default()))
        .id();
    jackdaw::scene_io::register_entity_in_ast(app.world_mut(), entity);
    let world = app.world_mut();
    world.resource_scope(|world, mut selection: Mut<Selection>| {
        let mut commands = world.commands();
        selection.select_single(&mut commands, entity);
    });
    world.flush();
    for _ in 0..4 {
        app.update();
    }
    app
}

/// Left edge, right edge and vertical center, in logical pixels.
fn bounds(app: &App, entity: Entity) -> (f32, f32, f32) {
    let computed = app.world().get::<ComputedNode>(entity).unwrap();
    let transform = app.world().get::<UiGlobalTransform>(entity).unwrap();
    let scale = computed.inverse_scale_factor();
    let half = computed.size().x / 2.0;
    let x = transform.translation.x;
    (
        (x - half) * scale,
        (x + half) * scale,
        transform.translation.y * scale,
    )
}

fn descendant_with<C: Component>(app: &App, root: Entity) -> Option<Entity> {
    let mut stack = vec![root];
    while let Some(entity) = stack.pop() {
        if app.world().get::<C>(entity).is_some() {
            return Some(entity);
        }
        if let Some(children) = app.world().get::<Children>(entity) {
            stack.extend(children.iter());
        }
    }
    None
}

/// Each shown card's header with its chevron, title row and menu button.
fn headers(app: &mut App) -> Vec<(Entity, Entity, Entity, Entity)> {
    let mut cards = app
        .world_mut()
        .query_filtered::<(Entity, &ComputedNode), With<ComponentDisplay>>();
    let cards: Vec<Entity> = cards
        .iter(app.world())
        .filter(|(_, computed)| computed.size().x > 0.0)
        .map(|(card, _)| card)
        .collect();
    cards
        .into_iter()
        .filter_map(|card| {
            let header = app
                .world()
                .get::<Children>(card)?
                .iter()
                .find(|&child| app.world().get::<PanelCardHeader>(child).is_some())?;
            let title_row = app.world().get::<Children>(header)?.get(1).copied()?;
            let chevron = descendant_with::<FeathersDisclosureToggle>(app, header)?;
            let menu = descendant_with::<PanelCardMenuButton>(app, header)?;
            Some((header, chevron, title_row, menu))
        })
        .collect()
}

#[test]
fn the_header_puts_the_chevron_left_the_title_centered_and_the_menu_right() {
    let mut app = panel(320.0);
    let headers = headers(&mut app);
    assert!(!headers.is_empty(), "the selection builds a card");
    for (header, chevron, title_row, menu) in headers {
        let (header_left, header_right, header_y) = bounds(&app, header);
        let (chevron_left, chevron_right, chevron_y) = bounds(&app, chevron);
        let (title_left, title_right, title_y) = bounds(&app, title_row);
        let (menu_left, menu_right, menu_y) = bounds(&app, menu);
        assert!(chevron_left >= header_left && chevron_right <= title_left);
        assert!(title_right <= menu_left && menu_right <= header_right + 0.5);
        assert!(
            (chevron_left - header_left) < (title_left - header_left) / 2.0,
            "the chevron sits at the header's left"
        );
        assert!(
            (header_right - menu_right) < (header_right - title_right) / 2.0,
            "the menu sits at the header's right"
        );
        let title_center = (title_left + title_right) / 2.0;
        let header_center = (header_left + header_right) / 2.0;
        assert!(
            (title_center - header_center).abs() < 1.0,
            "the title is centered: {title_center} against {header_center}"
        );
        for y in [title_y, menu_y] {
            assert!(
                (y - chevron_y).abs() < 1.0,
                "one row: {y} against the chevron's {chevron_y}"
            );
        }
        assert!(
            (chevron_y - header_y).abs() < 1.5,
            "the row sits in the header, below its top border"
        );
    }
}

#[test]
fn a_narrow_panel_clips_the_title_and_keeps_the_menu_in_the_header() {
    let mut app = panel(110.0);
    let headers = headers(&mut app);
    assert!(!headers.is_empty(), "the selection builds a card");
    for (header, chevron, title_row, menu) in headers {
        let (header_left, header_right, header_y) = bounds(&app, header);
        let (chevron_left, chevron_right, chevron_y) = bounds(&app, chevron);
        let (title_left, title_right, _) = bounds(&app, title_row);
        let (menu_left, menu_right, menu_y) = bounds(&app, menu);
        assert!(chevron_left >= header_left - 0.5);
        assert!(chevron_right <= title_left + 0.5);
        assert!(title_right <= menu_left + 0.5, "the title gives way");
        assert!(menu_right <= header_right + 0.5, "the menu stays in view");
        assert!(
            (chevron_y - menu_y).abs() < 1.0 && (chevron_y - header_y).abs() < 1.5,
            "one row: chevron {chevron_y}, menu {menu_y}, header {header_y}"
        );
    }
}

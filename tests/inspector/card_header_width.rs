//! A component card's header holds the chevron at the left, the icon and name
//! centered and the "..." menu at the right, in a wide panel and a narrow one.
//! In the narrowest pane the header's actions move under the title, so the
//! title stays readable and every action stays in the card.

use crate::util::{self, OperatorResultExt as _};

use bevy::feathers::controls::FeathersDisclosureToggle;
use bevy::prelude::*;
use bevy::ui::{ComputedNode, UiGlobalTransform};
use jackdaw::inspector::ComponentDisplay;
use jackdaw::selection::Selection;
use jackdaw_feathers::icons::{Icon, IconFont};
use jackdaw_feathers::panel_card::{
    PANEL_CARD_TITLE_MIN_WIDTH, PanelCardActions, PanelCardHeader, PanelCardMenuButton,
};
use jackdaw_feathers::tokens;
use jackdaw_panels::MIN_GROUP_SIZE;

/// The inspector mounted in a dock leaf `width` wide, with an entity carrying
/// a `Transform` selected.
fn panel(width: f32) -> App {
    panel_showing(width, ())
}

/// [`panel`] with the selected entity also carrying `extra`.
fn panel_showing(width: f32, extra: impl Bundle) -> App {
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
        .spawn((Name::new("moved"), Transform::default(), extra))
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
    card_headers(app)
        .into_iter()
        .filter_map(|(header, chevron, title_row, menu)| Some((header, chevron, title_row, menu?)))
        .collect()
}

/// Each shown card's header with its chevron, title row and menu button, if
/// the card has a menu.
fn card_headers(app: &mut App) -> Vec<(Entity, Entity, Entity, Option<Entity>)> {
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
            let menu = descendant_with::<PanelCardMenuButton>(app, header);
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

fn rect(app: &App, entity: Entity) -> Rect {
    let (left, right, y) = bounds(app, entity);
    let computed = app.world().get::<ComputedNode>(entity).unwrap();
    let half = computed.size().y * computed.inverse_scale_factor() / 2.0;
    Rect::new(left, y - half, right, y + half)
}

fn contains(outer: Rect, inner: Rect) -> bool {
    inner.min.x >= outer.min.x - 0.5
        && inner.max.x <= outer.max.x + 0.5
        && inner.min.y >= outer.min.y - 0.5
        && inner.max.y <= outer.max.y + 0.5
}

fn settle(app: &mut App) {
    for _ in 0..6 {
        app.update();
    }
}

/// A revert icon and a Live badge in the header's actions, as an overridden
/// component that differs in the running game shows them.
fn add_revert_and_live(app: &mut App, header: Entity) {
    let actions = descendant_with::<PanelCardActions>(app, header).expect("the header has actions");
    let icon_font = app.world().resource::<IconFont>().0.clone();
    app.world_mut().spawn((
        Text::new(String::from(Icon::RotateCcw.unicode())),
        TextFont {
            font: icon_font.into(),
            font_size: tokens::TEXT_SIZE_SM,
            ..default()
        },
        ChildOf(actions),
    ));
    app.world_mut().spawn((
        Node {
            padding: UiRect::axes(Val::Px(tokens::SPACING_SM), Val::Px(1.0)),
            ..default()
        },
        ChildOf(actions),
        children![(
            Text::new("Live"),
            TextFont {
                font_size: tokens::TEXT_SIZE_SM,
                ..default()
            },
        )],
    ));
    settle(app);
}

/// The title keeps at least its minimum width, and the menu and every action
/// sit inside the card without covering the title, with the menu on the
/// chevron's row at the right.
fn assert_fits(
    app: &App,
    header: Entity,
    chevron: Entity,
    title_row: Entity,
    menu: Option<Entity>,
) {
    let card = app.world().get::<ChildOf>(header).unwrap().parent();
    let card_rect = rect(app, card);
    let title = rect(app, title_row);
    assert!(
        title.width() >= PANEL_CARD_TITLE_MIN_WIDTH - 0.5,
        "the title keeps {PANEL_CARD_TITLE_MIN_WIDTH} px: {}",
        title.width()
    );
    let menu_rect = menu.map(|menu| rect(app, menu));
    if let Some(menu_rect) = menu_rect {
        assert!(contains(card_rect, menu_rect), "the menu is in the card");
        assert!(
            (menu_rect.center().y - rect(app, chevron).center().y).abs() < 1.0,
            "the menu stays on the chevron's row"
        );
        assert!(
            menu_rect.min.x >= title.max.x - 0.5,
            "the menu sits right of the title"
        );
    }
    let actions = descendant_with::<PanelCardActions>(app, header).unwrap();
    let items: Vec<Entity> = app
        .world()
        .get::<Children>(actions)
        .map(|children| children.iter().collect())
        .unwrap_or_default();
    assert!(!items.is_empty(), "the header has actions");
    for item in items {
        let item_rect = rect(app, item);
        assert!(
            contains(card_rect, item_rect),
            "the action {item_rect:?} is in the card {card_rect:?}"
        );
        assert!(
            item_rect.intersect(title).is_empty(),
            "the action does not cover the title"
        );
        assert!(
            menu_rect.is_none_or(|menu_rect| item_rect.intersect(menu_rect).is_empty()),
            "the action does not cover the menu"
        );
    }
}

#[test]
fn at_the_narrowest_pane_a_revert_icon_and_live_badge_leave_the_title_readable() {
    let mut app = panel(MIN_GROUP_SIZE);
    let (header, _, _, _) = headers(&mut app)[0];
    add_revert_and_live(&mut app, header);
    let (header, chevron, title_row, menu) = headers(&mut app)
        .into_iter()
        .find(|parts| parts.0 == header)
        .expect("the card is still shown");
    assert_fits(&app, header, chevron, title_row, Some(menu));
}

#[test]
fn at_the_narrowest_pane_a_modifier_cards_toggles_stay_in_the_card() {
    let mut app = panel_showing(
        MIN_GROUP_SIZE,
        jackdaw_geometry::ModifierStack {
            modifiers: vec![jackdaw_geometry::ModifierEntry::new(
                jackdaw_geometry::Modifier::Mirror(jackdaw_geometry::MeshMirror::default()),
            )],
        },
    );
    jackdaw::boot_ops::run_op_clause(app.world_mut(), "inspector.category category=modifiers")
        .expect("the clause dispatches")
        .assert_finished();
    settle(&mut app);
    let modifier_cards: Vec<_> = card_headers(&mut app)
        .into_iter()
        .filter(|(header, ..)| {
            descendant_with::<PanelCardActions>(&app, *header).is_some_and(|actions| {
                app.world()
                    .get::<Children>(actions)
                    .is_some_and(|children| !children.is_empty())
            })
        })
        .collect();
    assert!(!modifier_cards.is_empty(), "the mirror modifier has a card");
    for (header, chevron, title_row, menu) in modifier_cards {
        assert_fits(&app, header, chevron, title_row, menu);
    }
}

#[test]
fn the_title_stays_centered_when_the_actions_fit_beside_it() {
    let mut app = panel(320.0);
    let (header, _, _, _) = headers(&mut app)[0];
    add_revert_and_live(&mut app, header);
    let (header, _, title_row, _) = headers(&mut app)
        .into_iter()
        .find(|parts| parts.0 == header)
        .expect("the card is still shown");
    let header_rect = rect(&app, header);
    let title = rect(&app, title_row);
    assert!(
        (title.center().x - header_rect.center().x).abs() < 1.0,
        "the title is centered: {} against {}",
        title.center().x,
        header_rect.center().x
    );
    let actions = descendant_with::<PanelCardActions>(&app, header).unwrap();
    assert!(
        (rect(&app, actions).center().y - title.center().y).abs() < 1.0,
        "the actions sit on the title's row"
    );
}

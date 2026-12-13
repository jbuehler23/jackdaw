//! Panel cards fold and unfold from a real click on the chevron or the title,
//! and a click on the header's menu button or one of its entries, or with
//! another button, leaves the card as it was.

use crate::util;
use crate::util::OperatorResultExt as _;

use bevy::prelude::*;
use bevy::ui::{Checked, UiGlobalTransform};
use bevy::ui_widgets::Activate;
use bevy::window::{PrimaryWindow, WindowResolution};
use jackdaw::test_input::SyntheticInput;
use jackdaw_feathers::icons::IconFont;
use jackdaw_feathers::panel_card::{
    InspectorCardEntities, InspectorCardOpts, PanelCardMenuButton, spawn_inspector_card,
};

fn settle(app: &mut App) {
    for _ in 0..8 {
        app.update();
    }
}

fn click_on(app: &mut App, entity: Entity) {
    click_with(app, entity, "primary");
}

fn click_with(app: &mut App, entity: Entity, button: &str) {
    let transform = app
        .world()
        .get::<UiGlobalTransform>(entity)
        .expect("the target is placed");
    let computed = app
        .world()
        .get::<ComputedNode>(entity)
        .expect("the target is laid out");
    let at = transform.translation
        * computed.inverse_scale_factor()
        * app.world().resource::<UiScale>().0;
    jackdaw::boot_ops::run_op_clause(
        app.world_mut(),
        &format!(
            "input.pointer x={} y={} action=click button={button}",
            at.x, at.y
        ),
    )
    .expect("the clause dispatches")
    .assert_finished();
    for _ in 0..200 {
        app.update();
        if app.world().resource::<SyntheticInput>().is_idle() {
            break;
        }
    }
    settle(app);
}

fn removable_card(app: &mut App) -> InspectorCardEntities {
    {
        let mut windows = app
            .world_mut()
            .query_filtered::<&mut Window, With<PrimaryWindow>>();
        let mut window = windows
            .single_mut(app.world_mut())
            .expect("headless apps still have a primary window");
        window.resolution = WindowResolution::new(1600, 1000);
    }
    let icon_font = app.world().resource::<IconFont>().0.clone();
    let root = app
        .world_mut()
        .spawn(Node {
            width: px(400.0),
            flex_direction: FlexDirection::Column,
            ..default()
        })
        .id();
    let mut commands = app.world_mut().commands();
    let card = spawn_inspector_card(
        &mut commands,
        root,
        "Folding",
        &icon_font,
        InspectorCardOpts {
            remove_label: Some("Remove".into()),
            collapsible: true,
            ..default()
        },
    );
    commands.spawn((Text::new("Inside"), ChildOf(card.body)));
    app.world_mut().flush();
    settle(app);
    card
}

fn is_open(app: &App, card: &InspectorCardEntities) -> bool {
    let disclosure = card.disclosure.expect("the card folds");
    let checked = app.world().get::<Checked>(disclosure).is_some();
    let shown = app
        .world()
        .get::<Node>(card.body)
        .is_some_and(|node| node.display != Display::None);
    assert_eq!(checked, shown, "the chevron and the body agree");
    checked
}

fn title(app: &mut App, card: &InspectorCardEntities) -> Entity {
    let mut texts = app.world_mut().query::<(Entity, &Text, &ChildOf)>();
    let found: Vec<(Entity, Entity)> = texts
        .iter(app.world())
        .filter(|(_, text, _)| text.0 == "Folding")
        .map(|(entity, _, child_of)| (entity, child_of.parent()))
        .collect();
    let (entity, row) = found[0];
    assert_eq!(
        app.world().get::<ChildOf>(row).map(ChildOf::parent),
        Some(card.header)
    );
    entity
}

/// The "..." button that opens the card's menu.
fn menu_button(app: &mut App, card: &InspectorCardEntities) -> Entity {
    let mut stack = vec![card.header];
    while let Some(entity) = stack.pop() {
        if app.world().get::<PanelCardMenuButton>(entity).is_some() {
            return entity;
        }
        if let Some(children) = app.world().get::<Children>(entity) {
            stack.extend(children.iter());
        }
    }
    panic!("the card has a menu button");
}

#[test]
fn clicking_the_chevron_or_the_title_folds_and_unfolds_the_card() {
    let mut app = util::editor_test_app();
    let card = removable_card(&mut app);
    assert!(is_open(&app, &card), "the card starts open");

    click_on(&mut app, card.disclosure.expect("the card folds"));
    assert!(!is_open(&app, &card), "the chevron folds the card");

    let title = title(&mut app, &card);
    click_on(&mut app, title);
    assert!(is_open(&app, &card), "the title unfolds the card");

    click_on(&mut app, title);
    assert!(!is_open(&app, &card), "the title folds it again");
}

#[test]
fn clicking_the_menu_button_leaves_the_card_open() {
    let mut app = util::editor_test_app();
    let card = removable_card(&mut app);
    let button = menu_button(&mut app, &card);
    click_on(&mut app, button);
    assert!(is_open(&app, &card));
}

#[derive(Resource, Default)]
struct Chosen(usize);

#[test]
fn choosing_a_menu_entry_leaves_the_card_as_it_is() {
    let mut app = util::editor_test_app();
    let card = removable_card(&mut app);
    let entry = card.remove_item.expect("the card has a remove entry");
    app.init_resource::<Chosen>();
    app.world_mut()
        .entity_mut(entry)
        .observe(|_: On<Activate>, mut chosen: ResMut<Chosen>| chosen.0 += 1);
    let button = menu_button(&mut app, &card);
    click_on(&mut app, button);
    let popup = app
        .world()
        .get::<ChildOf>(entry)
        .map(ChildOf::parent)
        .expect("the entry sits in the popup");
    assert_eq!(
        app.world().get::<Visibility>(popup),
        Some(&Visibility::Visible),
        "the menu is open"
    );

    click_on(&mut app, entry);
    assert_eq!(
        app.world().resource::<Chosen>().0,
        1,
        "the click chose the entry"
    );
    assert!(is_open(&app, &card), "the card stays open");
}

#[test]
fn a_secondary_click_on_the_header_or_its_buttons_leaves_the_card_as_it_is() {
    let mut app = util::editor_test_app();
    let card = removable_card(&mut app);
    let button = menu_button(&mut app, &card);
    click_with(&mut app, button, "secondary");
    assert!(is_open(&app, &card), "a right click on the menu button");
    let title = title(&mut app, &card);
    click_with(&mut app, title, "secondary");
    assert!(is_open(&app, &card), "a right click on the title");
    click_with(&mut app, card.header, "secondary");
    assert!(is_open(&app, &card), "a right click on the header");
}

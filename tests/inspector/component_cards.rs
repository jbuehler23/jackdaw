//! Component cards driven the way the user drives them: the chevron folds and
//! unfolds a card, "Remove component" in its "..." menu opens inside the window
//! and takes the component off, and undo brings it back, "Type settings" shows
//! the settings of that card alone, the Add Component button under the filter
//! opens the picker, and the filter hides the cards that do not match.

use crate::util::{self, OperatorResultExt as _};

use bevy::feathers::controls::{FeathersDisclosureToggle, FeathersMenuItem};
use bevy::prelude::*;
use bevy::ui::{ComputedNode, UiGlobalTransform};
use bevy::window::{PrimaryWindow, WindowResolution};
use jackdaw::inspector::component_display::{ComponentDisplaySpec, spawn_component_display};
use jackdaw::inspector::component_picker::InspectorAddComponentButton;
use jackdaw::inspector::type_metadata_pane::{TypeMetadataPane, TypeMetadataToggle};
use jackdaw::inspector::{ComponentDisplay, InspectorSearch};
use jackdaw::selection::Selection;
use jackdaw::test_input::SyntheticInput;
use jackdaw::type_metadata::{TypeChrome, TypeMetadata};
use jackdaw_api::prelude::*;
use jackdaw_feathers::button::ButtonOperatorCall;
use jackdaw_feathers::panel_card::{PanelCardBody, PanelCardMenuButton, panel_card_open};
use jackdaw_feathers::picker::Picker;
use jackdaw_feathers::tooltip::Tooltip;

#[derive(Component, Reflect, Default)]
#[reflect(Component, Default)]
struct CardLantern;

#[derive(Component, Reflect, Default)]
#[reflect(Component, Default)]
struct CardBeacon;

fn settle(app: &mut App) {
    for _ in 0..8 {
        app.update();
    }
}

fn run(app: &mut App, clause: &str) {
    jackdaw::boot_ops::run_op_clause(app.world_mut(), clause)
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

/// Where `entity` is drawn, in window logical pixels.
fn center_of(app: &App, entity: Entity) -> Vec2 {
    let transform = app
        .world()
        .get::<UiGlobalTransform>(entity)
        .expect("the target is placed");
    let computed = app
        .world()
        .get::<ComputedNode>(entity)
        .expect("the target is laid out");
    transform.translation * computed.inverse_scale_factor() * app.world().resource::<UiScale>().0
}

/// Left edge, right edge, top and bottom, in window logical pixels.
fn rect(app: &App, entity: Entity) -> Rect {
    let computed = app.world().get::<ComputedNode>(entity).expect("laid out");
    let size = computed.size() * computed.inverse_scale_factor();
    Rect::from_center_size(center_of(app, entity), size)
}

/// The primary window's size in logical pixels.
fn window_size(app: &mut App) -> Vec2 {
    let window = app
        .world_mut()
        .query_filtered::<&Window, With<PrimaryWindow>>()
        .single(app.world())
        .expect("a primary window");
    Vec2::new(window.width(), window.height())
}

fn click(app: &mut App, entity: Entity) {
    let at = center_of(app, entity);
    run(
        app,
        &format!("input.pointer x={} y={} action=click", at.x, at.y),
    );
}

/// The editor's inspector with an entity named "Crate" selected that carries a
/// `CardLantern` and a `CardBeacon` the document authors, showing their
/// category. Returns the app, the entity and the root of the editor's UI.
fn inspector() -> (App, Entity, Entity) {
    let mut app = util::editor_test_app();
    app.register_type::<CardLantern>()
        .register_type::<CardBeacon>();
    {
        let mut windows = app
            .world_mut()
            .query_filtered::<&mut Window, With<PrimaryWindow>>();
        let mut window = windows
            .single_mut(app.world_mut())
            .expect("headless apps still have a primary window");
        window.resolution = WindowResolution::new(1600, 1000);
    }
    app.world_mut()
        .resource_mut::<NextState<jackdaw::AppState>>()
        .set(jackdaw::AppState::Editor);
    settle(&mut app);
    let search = app
        .world_mut()
        .query_filtered::<Entity, With<InspectorSearch>>()
        .single(app.world())
        .expect("the editor has one inspector");
    let mut content = search;
    while let Some(child_of) = app.world().get::<ChildOf>(content) {
        content = child_of.parent();
    }

    let entity = app
        .world_mut()
        .spawn((Name::new("Crate"), Transform::default()))
        .id();
    jackdaw::scene_io::register_entity_in_ast(app.world_mut(), entity);
    let world = app.world_mut();
    world.resource_scope(|world, mut selection: Mut<Selection>| {
        let mut commands = world.commands();
        selection.select_single(&mut commands, entity);
    });
    world.flush();
    settle(&mut app);
    for type_path in [CardLantern::type_path(), CardBeacon::type_path()] {
        app.world_mut()
            .operator("component.add")
            .param("entity", entity)
            .param("type_path", type_path.to_string())
            .call()
            .expect("component.add dispatches")
            .assert_finished();
        settle(&mut app);
    }
    app.world_mut()
        .operator("inspector.category")
        .param("category", "components")
        .call()
        .expect("inspector.category dispatches")
        .assert_finished();
    settle(&mut app);
    (app, entity, content)
}

fn inside(app: &App, mut entity: Entity, root: Entity) -> bool {
    loop {
        if entity == root {
            return true;
        }
        match app.world().get::<ChildOf>(entity) {
            Some(child_of) => entity = child_of.parent(),
            None => return false,
        }
    }
}

/// The one `C` inside `panel`.
fn in_panel<C: Component>(app: &mut App, panel: Entity) -> Entity {
    let found: Vec<Entity> = app
        .world_mut()
        .query_filtered::<Entity, With<C>>()
        .iter(app.world())
        .collect();
    let found: Vec<Entity> = found
        .into_iter()
        .filter(|&entity| inside(app, entity, panel))
        .collect();
    assert_eq!(
        found.len(),
        1,
        "one {} in the panel",
        std::any::type_name::<C>()
    );
    found[0]
}

fn card_for(app: &mut App, panel: Entity, type_path: &str) -> Option<Entity> {
    let mut cards = app
        .world_mut()
        .query_filtered::<Entity, With<ComponentDisplay>>();
    let cards: Vec<Entity> = cards.iter(app.world()).collect();
    cards.into_iter().find(|&card| {
        inside(app, card, panel)
            && jackdaw::inspector::component_card_type_path(app.world(), card) == Some(type_path)
    })
}

fn descendants(app: &App, root: Entity) -> Vec<Entity> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(entity) = stack.pop() {
        out.push(entity);
        if let Some(children) = app.world().get::<Children>(entity) {
            stack.extend(children.iter());
        }
    }
    out
}

fn descendant_with<C: Component>(app: &App, root: Entity) -> Entity {
    descendants(app, root)
        .into_iter()
        .find(|&entity| app.world().get::<C>(entity).is_some())
        .unwrap_or_else(|| panic!("a {} under the card", std::any::type_name::<C>()))
}

fn popup(app: &App, item: Entity) -> Entity {
    app.world()
        .get::<ChildOf>(item)
        .map(ChildOf::parent)
        .expect("the entry sits in the popup")
}

fn shown(app: &App, card: Entity) -> bool {
    app.world()
        .get::<Node>(card)
        .is_some_and(|node| node.display != Display::None)
}

#[test]
fn the_chevron_folds_and_unfolds_a_component_card() {
    let (mut app, _, panel) = inspector();
    let card = card_for(&mut app, panel, CardLantern::type_path()).expect("the lantern has a card");
    let body = descendant_with::<PanelCardBody>(&app, card);
    let chevron = descendant_with::<FeathersDisclosureToggle>(&app, card);
    let start = panel_card_open(app.world(), card).expect("the card folds");

    click(&mut app, chevron);
    assert_eq!(panel_card_open(app.world(), card), Some(!start));
    assert_eq!(shown(&app, body), !start, "the body follows the chevron");

    click(&mut app, chevron);
    assert_eq!(panel_card_open(app.world(), card), Some(start));
    assert_eq!(shown(&app, body), start, "and comes back with it");
}

#[test]
fn remove_component_in_the_card_menu_removes_it_and_undo_brings_it_back() {
    let (mut app, entity, panel) = inspector();
    let card = card_for(&mut app, panel, CardLantern::type_path()).expect("the lantern has a card");
    let menu = descendant_with::<PanelCardMenuButton>(&app, card);
    let remove = descendants(&app, card)
        .into_iter()
        .find(|&item| {
            app.world().get::<FeathersMenuItem>(item).is_some()
                && app
                    .world()
                    .get::<ButtonOperatorCall>(item)
                    .is_some_and(|call| call.id == "component.remove")
        })
        .expect("the card menu offers Remove component");

    let window = window_size(&mut app);
    assert!(
        rect(&app, card).max.x > window.x * 0.75,
        "the inspector is the right-most group"
    );
    click(&mut app, menu);
    let popup = popup(&app, remove);
    assert_eq!(
        app.world().get::<Visibility>(popup),
        Some(&Visibility::Visible),
        "the menu button opens the menu"
    );
    let shown_at = rect(&app, popup);
    assert!(
        shown_at.min.x >= 0.0
            && shown_at.min.y >= 0.0
            && shown_at.max.x <= window.x
            && shown_at.max.y <= window.y,
        "the menu opens inside the window: {shown_at:?} in {window:?}"
    );
    click(&mut app, remove);
    assert!(
        !app.world().entity(entity).contains::<CardLantern>(),
        "the entry removes the component"
    );
    assert!(card_for(&mut app, panel, CardLantern::type_path()).is_none());

    app.world_mut()
        .operator("history.undo")
        .call()
        .expect("history.undo dispatches")
        .assert_finished();
    settle(&mut app);
    assert!(
        app.world().entity(entity).contains::<CardLantern>(),
        "undo brings the component back"
    );
    assert!(card_for(&mut app, panel, CardLantern::type_path()).is_some());
}

/// A second card for the lantern on `entity`, outside the inspector, at the
/// left of the window.
fn spawn_second_lantern_card(app: &mut App, entity: Entity) -> Entity {
    let spawn = app.world_mut().register_system(
        move |mut commands: Commands, type_metadata: Res<TypeMetadata>| {
            let root = commands
                .spawn(Node {
                    position_type: PositionType::Absolute,
                    left: Val::Px(0.0),
                    top: Val::Px(0.0),
                    width: Val::Px(300.0),
                    flex_direction: FlexDirection::Column,
                    ..default()
                })
                .id();
            let font = Handle::<Font>::default();
            let chrome = TypeChrome::default();
            let card = spawn_component_display(
                &mut commands,
                ComponentDisplaySpec {
                    name: "CardLantern",
                    type_path: CardLantern::type_path(),
                    entity,
                    is_overridden: false,
                    is_derived: false,
                    removable: false,
                    type_settings: Some((&chrome, &*type_metadata)),
                    prefab_ctx: None,
                    revert_through_prefab: false,
                    icon_font: &font,
                    editor_font: &font,
                    collapse_state: &default(),
                },
            );
            commands.entity(card.section).insert(ChildOf(root));
            card.section
        },
    );
    let card = app.world_mut().run_system(spawn).expect("the card spawns");
    settle(app);
    card
}

fn pane_shown(app: &App, card: Entity) -> bool {
    shown(app, descendant_with::<TypeMetadataPane>(app, card))
}

#[test]
fn type_settings_from_the_card_menu_shows_the_settings_of_that_card_alone() {
    let (mut app, entity, panel) = inspector();
    let card = card_for(&mut app, panel, CardLantern::type_path()).expect("the lantern has a card");
    let other = spawn_second_lantern_card(&mut app, entity);
    assert!(!pane_shown(&app, card) && !pane_shown(&app, other));
    if panel_card_open(app.world(), card) == Some(false) {
        let chevron = descendant_with::<FeathersDisclosureToggle>(&app, card);
        click(&mut app, chevron);
    }
    assert_eq!(
        panel_card_open(app.world(), card),
        Some(true),
        "the card is open"
    );

    let menu = descendant_with::<PanelCardMenuButton>(&app, card);
    let entry = descendant_with::<TypeMetadataToggle>(&app, card);
    click(&mut app, menu);
    click(&mut app, entry);
    assert!(
        pane_shown(&app, card),
        "the entry shows the card's settings"
    );
    assert!(
        !pane_shown(&app, other),
        "another card of the same type keeps its settings hidden"
    );
    assert_eq!(
        panel_card_open(app.world(), card),
        Some(true),
        "choosing the entry leaves the card open"
    );

    click(&mut app, menu);
    click(&mut app, entry);
    assert!(!pane_shown(&app, card), "choosing it again hides them");
}

#[test]
fn the_card_menu_entries_carry_no_tooltip() {
    let (mut app, _, panel) = inspector();
    let card = card_for(&mut app, panel, CardLantern::type_path()).expect("the lantern has a card");
    let entries: Vec<Entity> = descendants(&app, card)
        .into_iter()
        .filter(|&entity| app.world().get::<FeathersMenuItem>(entity).is_some())
        .collect();
    assert_eq!(entries.len(), 2, "Type settings and Remove component");
    for entry in entries {
        assert!(
            app.world().get::<Tooltip>(entry).is_none(),
            "a tooltip would draw under the open menu"
        );
    }
}

#[test]
fn the_add_component_button_is_centered_under_the_filter_and_opens_the_picker() {
    let (mut app, _, panel) = inspector();
    let filter = in_panel::<InspectorSearch>(&mut app, panel);
    let button = in_panel::<InspectorAddComponentButton>(&mut app, panel);
    let filter_rect = rect(&app, filter);
    let button_rect = rect(&app, button);
    assert!(
        button_rect.min.y >= filter_rect.max.y,
        "the button sits below the filter"
    );
    assert!(
        (button_rect.center().x - filter_rect.center().x).abs() < 1.0,
        "the button is centered under the filter"
    );

    click(&mut app, button);
    let pickers = app
        .world_mut()
        .query_filtered::<(), With<Picker>>()
        .iter(app.world())
        .count();
    assert_eq!(pickers, 1, "the button opens the component picker");
}

#[test]
fn the_filter_hides_cards_that_do_not_match() {
    let (mut app, _, panel) = inspector();
    let lantern =
        card_for(&mut app, panel, CardLantern::type_path()).expect("the lantern has a card");
    let beacon = card_for(&mut app, panel, CardBeacon::type_path()).expect("the beacon has a card");
    assert!(shown(&app, lantern) && shown(&app, beacon));

    let filter = in_panel::<InspectorSearch>(&mut app, panel);
    click(&mut app, filter);
    run(&mut app, "input.text text=lantern");

    assert!(shown(&app, lantern), "the matching card stays");
    assert!(!shown(&app, beacon), "the other card is hidden");
}

//! A card's type settings: shown from the "Type settings" entry of the card's
//! "..." menu between the header and the body, and writing only the type's
//! settings.

use crate::util;

use bevy::prelude::*;
use bevy::ui_widgets::Activate;
use jackdaw::commands::CommandHistory;
use jackdaw::inspector::ComponentDisplay;
use jackdaw::inspector::type_metadata_pane::{
    TypeMetadataInput, TypeMetadataKind, TypeMetadataPane, TypeMetadataToggle,
};
use jackdaw_bsn::SceneBsnAst;
use jackdaw_feathers::panel_card::{PanelCardBody, PanelCardHeader, panel_card_open};
use jackdaw_feathers::text_edit::{EditorTextEdit, TextEditCommitEvent};

fn settle(app: &mut App) {
    for _ in 0..6 {
        app.update();
    }
}

/// A selected document entity whose node authors its `Name` and `Transform`,
/// so both get a card.
fn app_with_selection() -> (App, Entity) {
    let mut app = util::editor_test_app();
    app.world_mut()
        .spawn(jackdaw::layout::inspector_components_content());
    app.world_mut()
        .resource_mut::<NextState<jackdaw::AppState>>()
        .set(jackdaw::AppState::Editor);
    settle(&mut app);
    let entity = app
        .world_mut()
        .spawn((Name::new("moved"), Transform::default()))
        .id();
    jackdaw::scene_io::register_entity_in_ast(app.world_mut(), entity);
    author(&mut app, entity, "bevy_ecs::name::Name");
    jackdaw::selection::select_only(app.world_mut(), entity);
    settle(&mut app);
    (app, entity)
}

fn author(app: &mut App, entity: Entity, type_path: &str) {
    let mut ast = app.world_mut().resource_mut::<SceneBsnAst>();
    let node = ast.ast_for(entity).expect("the entity is in the document");
    if ast.find_patch_by_type_path(node, type_path).is_some() {
        return;
    }
    let patch = ast
        .world
        .spawn(jackdaw_bsn::BsnPatch::Struct(jackdaw_bsn::BsnStructData {
            type_path: type_path.to_string(),
            fields: jackdaw_bsn::BsnStructFields(Vec::new()),
        }))
        .id();
    if let Some(patches) = ast.get_patches_mut(node) {
        patches.0.push(patch);
    }
}

fn descendants(world: &mut World, root: Entity) -> Vec<Entity> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    let mut query = world.query::<&Children>();
    while let Some(entity) = stack.pop() {
        if entity != root {
            out.push(entity);
        }
        if let Ok(children) = query.get(world, entity) {
            stack.extend(children.iter());
        }
    }
    out
}

/// The component card whose header reads `title`.
fn card_titled(app: &mut App, title: &str) -> Entity {
    let mut cards = app
        .world_mut()
        .query_filtered::<Entity, With<ComponentDisplay>>();
    let cards: Vec<Entity> = cards.iter(app.world()).collect();
    cards
        .into_iter()
        .find(|&card| {
            let header = app.world().get::<Children>(card).and_then(|children| {
                children
                    .iter()
                    .find(|&child| app.world().get::<PanelCardHeader>(child).is_some())
            });
            header.is_some_and(|header| {
                descendants(app.world_mut(), header)
                    .into_iter()
                    .any(|entity| {
                        app.world()
                            .get::<Text>(entity)
                            .is_some_and(|text| text.0 == title)
                    })
            })
        })
        .unwrap_or_else(|| panic!("a card titled {title}"))
}

fn find_in<C: Component>(app: &mut App, root: Entity) -> Entity {
    descendants(app.world_mut(), root)
        .into_iter()
        .find(|&entity| app.world().get::<C>(entity).is_some())
        .unwrap_or_else(|| panic!("a {} under the card", std::any::type_name::<C>()))
}

fn show_type_settings(app: &mut App, card: Entity) -> Entity {
    let toggle = find_in::<TypeMetadataToggle>(app, card);
    app.world_mut().trigger(Activate { entity: toggle });
    settle(app);
    find_in::<TypeMetadataPane>(app, card)
}

#[test]
fn committing_a_category_on_the_name_card_leaves_the_name_alone() {
    let (mut app, entity) = app_with_selection();
    let card = card_titled(&mut app, "Name");
    let pane = show_type_settings(&mut app, card);

    let category = descendants(app.world_mut(), pane)
        .into_iter()
        .find(|&entity| {
            app.world()
                .get::<TypeMetadataInput>(entity)
                .is_some_and(|input| input.kind == TypeMetadataKind::Category)
        })
        .expect("the type settings hold a Category field");
    let input = find_in::<EditorTextEdit>(&mut app, category);
    let before = app.world().resource::<CommandHistory>().undo_stack.len();
    app.world_mut().trigger(TextEditCommitEvent {
        entity: input,
        text: "Gameplay".to_string(),
    });
    settle(&mut app);

    assert_eq!(
        app.world().get::<Name>(entity).map(Name::as_str),
        Some("moved"),
        "the category does not rename the entity",
    );
    assert_eq!(
        app.world().resource::<CommandHistory>().undo_stack.len(),
        before,
        "nor records a rename",
    );
}

#[test]
fn the_type_settings_sit_between_the_header_and_the_body_and_open_the_card() {
    let (mut app, _) = app_with_selection();
    let card = card_titled(&mut app, "Transform");
    let pane = show_type_settings(&mut app, card);

    assert_eq!(panel_card_open(app.world(), card), Some(true));
    assert_eq!(
        app.world().get::<Node>(pane).map(|node| node.display),
        Some(Display::Flex),
    );
    let mut at = pane;
    while let Some(child_of) = app.world().get::<ChildOf>(at) {
        assert!(
            app.world()
                .get::<PanelCardBody>(child_of.parent())
                .is_none(),
            "the type settings are not inside the card body",
        );
        if child_of.parent() == card {
            return;
        }
        at = child_of.parent();
    }
    panic!("the type settings are part of the card");
}

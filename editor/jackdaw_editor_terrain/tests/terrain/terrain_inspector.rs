//! The fields the Terrain component card shows for a selected terrain.

use bevy::feathers::controls::FeathersDisclosureToggle;
use bevy::prelude::*;
use jackdaw_api::prelude::*;
use jackdaw_editor_core::selection::Selection;
use jackdaw_editor_terrain::inspector::TerrainInspectorContainer;

use crate::util;

fn descendants(app: &App, root: Entity) -> Vec<Entity> {
    let mut found = Vec::new();
    let mut stack = vec![root];
    while let Some(entity) = stack.pop() {
        found.push(entity);
        if let Some(children) = app.world().get::<Children>(entity) {
            stack.extend(children.iter());
        }
    }
    found
}

#[test]
fn a_selected_terrain_lists_its_fields_in_its_component_card() {
    let mut app = util::editor_test_app();
    app.world_mut()
        .resource_mut::<NextState<jackdaw_editor_core::AppState>>()
        .set(jackdaw_editor_core::AppState::Editor);
    app.world_mut().spawn((
        Node {
            width: px(300.0),
            height: px(900.0),
            flex_direction: FlexDirection::Column,
            ..default()
        },
        children![jackdaw_editor_core::layout::inspector_components_content()],
    ));
    for id in ["scene.new", "entity.add.terrain"] {
        let result = app.world_mut().operator(id).call().expect("dispatch");
        assert_eq!(result, OperatorResult::Finished, "{id} did not finish");
        app.update();
    }
    let mut terrains = app
        .world_mut()
        .query_filtered::<Entity, With<jackdaw_scene_types::Terrain>>();
    let terrain = terrains.single(app.world()).expect("one terrain");
    let world = app.world_mut();
    world.resource_scope(|world, mut selection: Mut<Selection>| {
        let mut commands = world.commands();
        selection.select_single(&mut commands, terrain);
    });
    world.flush();
    for _ in 0..8 {
        app.update();
    }

    let mut containers = app
        .world_mut()
        .query_filtered::<Entity, With<TerrainInspectorContainer>>();
    let container = containers
        .iter(app.world())
        .next()
        .expect("the inspector shows the terrain's container");
    let inside = descendants(&app, container);

    assert!(
        !inside.iter().any(|&entity| app
            .world()
            .get::<FeathersDisclosureToggle>(entity)
            .is_some()),
        "the fields sit in the Terrain component card, with no card of their own"
    );
    let labels: Vec<String> = inside
        .iter()
        .filter_map(|&entity| app.world().get::<Text>(entity))
        .map(|text| text.0.clone())
        .collect();
    for wanted in ["Cell Size", "Cells", "Ground", "Max Height"] {
        assert!(
            labels.iter().any(|label| label == wanted),
            "{wanted} is shown: {labels:?}"
        );
    }
}

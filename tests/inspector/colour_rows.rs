//! A colour field in the generic card reads as a labelled swatch row.

use bevy::prelude::*;

use crate::util;

#[derive(Component, Reflect, Clone, PartialEq, Debug, Default)]
#[reflect(Component, Default)]
struct Tint {
    color: Color,
}

fn settle(app: &mut App) {
    for _ in 0..4 {
        app.update();
    }
}

fn inspected() -> (App, Entity) {
    let mut app = util::editor_test_app();
    app.register_type::<Tint>();
    app.world_mut()
        .spawn(jackdaw::layout::inspector_components_content());
    let entity = app
        .world_mut()
        .spawn((Name::new("tinted"), Transform::default(), Tint::default()))
        .id();
    jackdaw::scene_io::register_entity_in_ast(app.world_mut(), entity);
    jackdaw::selection::select_only(app.world_mut(), entity);
    settle(&mut app);
    (app, entity)
}

/// The label text of the generic colour row and its node.
fn label_named(app: &mut App, text: &str) -> Option<Entity> {
    app.world_mut()
        .query::<(Entity, &Text)>()
        .iter(app.world())
        .find(|(_, label)| label.0 == text)
        .map(|(entity, _)| entity)
}

#[test]
fn a_generic_colour_row_labels_itself_like_the_other_generic_rows() {
    let (mut app, _entity) = inspected();
    let label = label_named(&mut app, "color:").expect("a `color:` label");
    let node = app.world().get::<Node>(label).expect("a node");
    assert_eq!(node.width, Val::Auto, "the label is sized by its text");
}

/// A user component whose colour field has a long name.
#[derive(Component, Reflect, Clone, PartialEq, Debug, Default)]
#[reflect(Component, Default)]
struct Swatches {
    a_rather_long_user_colour_field_name: Color,
}

/// The custom properties card is hidden from the inspector, so a user
/// component's long colour field stands in for a long property name: both take
/// the same inline label.
#[test]
fn a_long_colour_field_name_is_not_clipped() {
    const LONG: &str = "a_rather_long_user_colour_field_name";
    let mut app = util::editor_test_app();
    app.register_type::<Swatches>();
    app.world_mut()
        .spawn(jackdaw::layout::inspector_components_content());
    let entity = app
        .world_mut()
        .spawn((Name::new("swatches"), Swatches::default()))
        .id();
    jackdaw::scene_io::register_entity_in_ast(app.world_mut(), entity);
    jackdaw::selection::select_only(app.world_mut(), entity);
    settle(&mut app);
    let label = app
        .world_mut()
        .query::<(Entity, &Text)>()
        .iter(app.world())
        .find(|(_, text)| text.0.starts_with(LONG))
        .map(|(entity, _)| entity)
        .expect("the field's label");
    assert_eq!(
        app.world().get::<Text>(label).map(|t| t.0.as_str()),
        Some(format!("{LONG}:").as_str())
    );
    let node = app.world().get::<Node>(label).expect("a node");
    assert_eq!(node.width, Val::Auto, "the label is as wide as its name");
    assert_ne!(node.overflow, Overflow::clip(), "nothing cuts the name off");
}

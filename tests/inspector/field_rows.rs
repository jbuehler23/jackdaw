//! Field rows laid out in a docked inspector: a field's label sits above its
//! control, the control spans the row, a row's trailing buttons stay inside
//! the card at the narrowest a pane can be, and a vector keeps its label above
//! one line of axis inputs.

use crate::util;

use bevy::prelude::*;
use bevy::ui::{ComputedNode, UiGlobalTransform};
use jackdaw::selection::Selection;
use jackdaw_feathers::button::EditorButton;
use jackdaw_feathers::field_row::FieldRowNode;
use jackdaw_feathers::panel_card::PanelCardBody;

/// The shipped right sidebar's width.
const PANEL_WIDTH: f32 = 231.0;

fn settle(app: &mut App) {
    for _ in 0..8 {
        app.update();
    }
}

/// Left edge, right edge, top and bottom, in window logical pixels.
fn rect(app: &App, entity: Entity) -> Rect {
    let computed = app.world().get::<ComputedNode>(entity).expect("laid out");
    let transform = app
        .world()
        .get::<UiGlobalTransform>(entity)
        .expect("placed");
    let scale = computed.inverse_scale_factor();
    Rect::from_center_size(transform.translation * scale, computed.size() * scale)
}

/// An inspector mounted in a dock leaf `width` wide, showing `bundle` on a
/// selected entity. Returns the app and the leaf.
fn inspector_showing(width: f32, bundle: impl Bundle) -> (App, Entity) {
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

    let entity = app.world_mut().spawn((Name::new("shown"), bundle)).id();
    jackdaw::scene_io::register_entity_in_ast(app.world_mut(), entity);
    let world = app.world_mut();
    world.resource_scope(|world, mut selection: Mut<Selection>| {
        let mut commands = world.commands();
        selection.select_single(&mut commands, entity);
    });
    world.flush();
    settle(&mut app);
    (app, leaf)
}

/// Show every folded ancestor of `entity`, the way opening its card would.
fn unfold(app: &mut App, entity: Entity) {
    let mut cursor = Some(entity);
    while let Some(at) = cursor {
        if let Some(mut node) = app.world_mut().get_mut::<Node>(at)
            && node.display == Display::None
        {
            node.display = Display::Flex;
        }
        cursor = app.world().get::<ChildOf>(at).map(ChildOf::parent);
    }
    settle(app);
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

fn all_entities(app: &mut App) -> Vec<Entity> {
    app.world_mut()
        .query::<Entity>()
        .iter(app.world())
        .collect()
}

/// The nearest ancestor of `entity` carrying `C`.
fn ancestor_with<C: Component>(app: &App, entity: Entity) -> Entity {
    let mut at = entity;
    loop {
        if app.world().get::<C>(at).is_some() {
            return at;
        }
        at = app
            .world()
            .get::<ChildOf>(at)
            .map(ChildOf::parent)
            .unwrap_or_else(|| panic!("a {} above", std::any::type_name::<C>()));
    }
}

/// The shared field row in `leaf` whose label reads `label`.
fn field_row(app: &mut App, leaf: Entity, label: &str) -> Entity {
    let rows: Vec<Entity> = app
        .world_mut()
        .query_filtered::<Entity, With<FieldRowNode>>()
        .iter(app.world())
        .collect();
    rows.into_iter()
        .filter(|&row| inside(app, row, leaf))
        .find(|&row| {
            app.world()
                .get::<Children>(row)
                .and_then(|children| app.world().get::<Text>(children[0]))
                .is_some_and(|text| text.0 == label)
        })
        .unwrap_or_else(|| panic!("a `{label}` field row in the inspector"))
}

#[test]
fn a_scalar_fields_label_sits_above_a_control_spanning_the_row() {
    let (mut app, leaf) = inspector_showing(PANEL_WIDTH, Node::default());
    let row = field_row(&mut app, leaf, "width");
    unfold(&mut app, row);

    let children = app
        .world()
        .get::<Children>(row)
        .expect("a row has children");
    let (label, control) = (children[0], children[1]);
    let (row_at, label_at, control_at) = (rect(&app, row), rect(&app, label), rect(&app, control));

    assert!(
        label_at.max.y <= control_at.min.y + 0.5,
        "the label sits above its control: {label_at:?} over {control_at:?}",
    );
    assert!(
        (label_at.min.x - control_at.min.x).abs() <= 0.5,
        "label and control start at one x: {label_at:?}, {control_at:?}",
    );
    assert!(
        (control_at.min.x - row_at.min.x).abs() <= 0.5
            && (control_at.max.x - row_at.max.x).abs() <= 0.5,
        "the control spans the row: {control_at:?} in {row_at:?}",
    );
    let widest = app
        .world()
        .get::<Children>(control)
        .map(|children| {
            children
                .iter()
                .map(|child| rect(&app, child).width())
                .fold(0.0, f32::max)
        })
        .unwrap_or_default();
    assert!(
        widest >= control_at.width() - 0.5,
        "the widget fills its control: {widest} of {}",
        control_at.width(),
    );
}

#[test]
fn a_rows_trailing_buttons_stay_inside_the_card_at_the_narrowest_pane() {
    let (mut app, leaf) = inspector_showing(
        jackdaw_panels::chrome::MIN_GROUP_SIZE,
        (
            Mesh3d::default(),
            MeshMaterial3d(Handle::<StandardMaterial>::default()),
        ),
    );
    let row = all_entities(&mut app)
        .into_iter()
        .filter(|&entity| inside(&app, entity, leaf))
        .find(|&entity| {
            jackdaw::inspector::asset_field_shown_by(app.world(), entity)
                .is_some_and(|(_, field)| field == "material")
        })
        .expect("a mesh entity shows the material it wears");
    unfold(&mut app, row);

    let card = rect(&app, ancestor_with::<PanelCardBody>(&app, row));
    let row_at = rect(&app, row);
    let label = app
        .world()
        .get::<Children>(row)
        .expect("a row has children")[0];
    let buttons: Vec<Entity> = descendants(&app, row)
        .into_iter()
        .filter(|&entity| app.world().get::<EditorButton>(entity).is_some())
        .collect();
    assert_eq!(buttons.len(), 3, "browse, clear and add");

    for button in buttons {
        let at = rect(&app, button);
        assert!(at.width() > 0.0, "a button keeps its size: {at:?}");
        assert!(
            at.min.x >= card.min.x - 0.5 && at.max.x <= card.max.x + 0.5,
            "a button stays inside the card: {at:?} in {card:?}",
        );
        assert!(
            at.min.y >= rect(&app, label).max.y - 0.5 && at.max.y <= row_at.max.y + 0.5,
            "a button sits under the label, in the row: {at:?} in {row_at:?}",
        );
    }
}

#[test]
fn a_vector_keeps_its_label_above_one_line_of_axis_inputs() {
    let (mut app, leaf) = inspector_showing(PANEL_WIDTH, Transform::default());
    let mut axes: Vec<Entity> = Vec::new();
    for field in ["translation.x", "translation.y", "translation.z"] {
        let input = all_entities(&mut app)
            .into_iter()
            .filter(|&entity| inside(&app, entity, leaf))
            .find(|&entity| {
                jackdaw::inspector::field_edited_by(app.world(), entity).is_some_and(
                    |(type_path, path)| type_path == Transform::type_path() && path == field,
                )
            })
            .unwrap_or_else(|| panic!("an input editing {field}"));
        axes.push(input);
    }
    unfold(&mut app, axes[0]);

    let line = app
        .world()
        .get::<ChildOf>(axes[0])
        .map(ChildOf::parent)
        .expect("an axis input sits in its line");
    let column = app
        .world()
        .get::<ChildOf>(line)
        .map(ChildOf::parent)
        .expect("the line sits under its label");
    let label = app.world().get::<Children>(column).expect("children")[0];
    assert!(
        app.world()
            .get::<Text>(label)
            .is_some_and(|text| text.0.eq_ignore_ascii_case("translation")),
        "the vector's label leads its column",
    );

    let label_at = rect(&app, label);
    let line_at = rect(&app, line);
    assert!(
        label_at.max.y <= line_at.min.y + 0.5,
        "the label sits above the axis inputs: {label_at:?} over {line_at:?}",
    );
    let centers: Vec<Vec2> = axes.iter().map(|&axis| rect(&app, axis).center()).collect();
    for pair in centers.windows(2) {
        assert!(
            (pair[0].y - pair[1].y).abs() <= 0.5 && pair[0].x < pair[1].x,
            "X, Y and Z share one line, left to right: {centers:?}",
        );
    }
}

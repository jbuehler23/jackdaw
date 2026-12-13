//! Field rows laid out in a docked inspector: a field's label sits above its
//! control, the control spans the row, a long name gives way to the row's
//! trailing buttons, the buttons stay inside the card at the narrowest a pane
//! can be, and a vector keeps its label above one line of axis inputs.

use crate::util;

use bevy::prelude::*;
use bevy::ui::{ComputedNode, UiGlobalTransform};
use jackdaw::selection::Selection;
use jackdaw_api::prelude::*;
use jackdaw_api_internal::operator::{CallOperatorSettings, ExecutionContext};
use jackdaw_feathers::button::EditorButton;
use jackdaw_feathers::field_row::FieldRowNode;
use jackdaw_feathers::panel_card::PanelCardBody;
use jackdaw_feathers::tokens;
use jackdaw_scene_types::PropertyValue;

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

/// A material file name of 24 characters, before its extension.
const LONG_NAME: &str = "weathered_oak_plank_trim";

/// What a real font measures that name at. A headless app has no font, so a
/// stand-in of this width rides beside the name's text.
const LONG_NAME_WIDTH: f32 = 180.0;

fn call(app: &mut App, id: &'static str, params: &[(&'static str, PropertyValue)]) {
    let mut call = app.world_mut().operator(id).settings(CallOperatorSettings {
        execution_context: ExecutionContext::Invoke,
        creates_history_entry: true,
    });
    for (name, value) in params {
        call = call.param(*name, value.clone());
    }
    let result = call.call().expect("the operator dispatched");
    assert_eq!(result, OperatorResult::Finished, "{id} ran");
    settle(app);
}

/// An inspector in a dock leaf showing a mesh that wears a material file with
/// a long name, whose text is given the width a font would measure. Returns
/// the app, the project folder, the leaf and the material row.
fn inspector_wearing_a_long_material() -> (App, tempfile::TempDir, Entity, Entity) {
    let tmp = tempfile::tempdir().expect("tempdir");
    std::fs::copy(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/definition_project/jackdaw.toml"),
        tmp.path().join("jackdaw.toml"),
    )
    .expect("the manifest copies");
    std::fs::create_dir_all(tmp.path().join("assets/materials")).expect("a materials folder");

    let (mut app, leaf) = inspector_showing(PANEL_WIDTH, Visibility::default());
    app.world_mut()
        .insert_resource(jackdaw::project::ProjectRoot {
            root: tmp.path().to_path_buf(),
            config: default(),
        });
    app.world_mut()
        .resource_mut::<NextState<jackdaw::AppState>>()
        .set(jackdaw::AppState::Editor);
    settle(&mut app);
    call(
        &mut app,
        "asset.new",
        &[
            ("type", "material".into()),
            ("name", LONG_NAME.into()),
            ("path", "materials".into()),
        ],
    );

    let entity = app
        .world_mut()
        .spawn((
            Name::new("crate"),
            Mesh3d::default(),
            MeshMaterial3d(Handle::<StandardMaterial>::default()),
        ))
        .id();
    jackdaw::scene_io::register_entity_in_ast(app.world_mut(), entity);
    app.world_mut().resource_mut::<Selection>().entities = vec![entity];
    settle(&mut app);
    call(
        &mut app,
        "asset.pick",
        &[
            ("field", "material".into()),
            ("value", format!("materials/{LONG_NAME}.bsn").into()),
        ],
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

    let name = descendants(&app, row)
        .into_iter()
        .find(|&entity| {
            app.world()
                .get::<Text>(entity)
                .is_some_and(|text| text.0.contains(LONG_NAME))
        })
        .expect("the row names the file it points at");
    let name_box = app
        .world()
        .get::<ChildOf>(name)
        .map(ChildOf::parent)
        .expect("the name rides in its box");
    app.world_mut().spawn((
        Node {
            width: Val::Px(LONG_NAME_WIDTH),
            height: Val::Px(1.0),
            flex_shrink: 0.0,
            ..default()
        },
        ChildOf(name_box),
    ));
    settle(&mut app);
    (app, tmp, leaf, row)
}

/// Resize the dock leaf and lay the inspector out again.
fn resize(app: &mut App, leaf: Entity, width: f32) {
    if let Some(mut node) = app.world_mut().get_mut::<Node>(leaf) {
        node.width = Val::Px(width);
    }
    settle(app);
}

/// The row's buttons and the box its name is clipped to.
fn buttons_and_name_box(app: &App, row: Entity) -> (Vec<Entity>, Entity) {
    let buttons: Vec<Entity> = descendants(app, row)
        .into_iter()
        .filter(|&entity| app.world().get::<EditorButton>(entity).is_some())
        .collect();
    assert_eq!(buttons.len(), 3, "browse, clear and add");
    let name_box = descendants(app, row)
        .into_iter()
        .find(|&entity| {
            app.world()
                .get::<Text>(entity)
                .is_some_and(|text| text.0.contains(LONG_NAME))
        })
        .and_then(|name| app.world().get::<ChildOf>(name).map(ChildOf::parent))
        .expect("the name rides in its box");
    (buttons, name_box)
}

#[test]
fn a_long_name_gives_way_to_the_buttons_on_one_line() {
    let (mut app, _tmp, leaf, row) = inspector_wearing_a_long_material();
    resize(&mut app, leaf, PANEL_WIDTH);
    let card = rect(&app, ancestor_with::<PanelCardBody>(&app, row));
    let (buttons, name_box) = buttons_and_name_box(&app, row);
    let name_at = rect(&app, name_box);
    let stand_in = app.world().get::<Children>(name_box).expect("children")[1];

    assert!(
        rect(&app, stand_in).max.x > name_at.max.x,
        "the name is clipped at its box: {:?} in {name_at:?}",
        rect(&app, stand_in),
    );
    assert!(
        name_at.width() >= tokens::FIELD_NAME_MIN_WIDTH - 0.5,
        "the name keeps its floor: {name_at:?}",
    );
    let first = rect(&app, buttons[0]);
    for &button in &buttons {
        let at = rect(&app, button);
        assert!(
            (at.center().y - first.center().y).abs() <= 0.5,
            "the buttons share one line: {at:?} against {first:?}",
        );
        assert!(
            at.min.x >= name_at.max.x - 0.5,
            "a button sits after the name: {at:?} after {name_at:?}",
        );
        assert!(
            at.min.x >= card.min.x - 0.5 && at.max.x <= card.max.x + 0.5,
            "a button stays inside the card: {at:?} in {card:?}",
        );
    }
}

#[test]
fn a_rows_trailing_buttons_stay_inside_the_card_at_the_narrowest_pane() {
    let (mut app, _tmp, leaf, row) = inspector_wearing_a_long_material();
    resize(&mut app, leaf, jackdaw_panels::chrome::MIN_GROUP_SIZE);
    let card = rect(&app, ancestor_with::<PanelCardBody>(&app, row));
    let (buttons, _) = buttons_and_name_box(&app, row);
    let placed: Vec<Rect> = buttons.iter().map(|&button| rect(&app, button)).collect();

    for at in &placed {
        assert!(
            at.min.x >= card.min.x - 0.5 && at.max.x <= card.max.x + 0.5,
            "a button stays inside the card: {at:?} in {card:?}",
        );
    }
    for (index, at) in placed.iter().enumerate() {
        for other in &placed[index + 1..] {
            assert!(
                at.intersect(*other).is_empty(),
                "no two buttons overlap: {at:?} and {other:?}",
            );
        }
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

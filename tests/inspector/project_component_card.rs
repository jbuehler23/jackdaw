//! The entity card for a component only the open project knows.
//!
//! A project component is no ECS component in the editor: it lives in the
//! scene document and is drawn from the extracted schema. The card has to
//! stand whether the schema arrived before the scene or after it.

use std::path::{Path, PathBuf};

use bevy::prelude::*;
use bevy::ui_widgets::{ListItem, ValueChange};
use jackdaw::selection::Selection;
use jackdaw_api::prelude::*;
use jackdaw_api_internal::operator::{CallOperatorSettings, ExecutionContext};
use jackdaw_bsn::BsnValue;
use jackdaw_feathers::panel_card::{DisclosureSection, panel_card_open};
use jackdaw_scene_types::PropertyValue;

use crate::util;

const REGION: &str = "definition_project::markers::SpawnRegion";

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/definition_project")
}

fn settle(app: &mut App) {
    for _ in 0..8 {
        app.update();
    }
}

#[track_caller]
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

/// An editor with the fixture project open, whose schema reports one
/// component of the project's own.
fn app_with_project_schema() -> (App, tempfile::TempDir) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let fixture = fixture_dir();
    std::fs::copy(
        fixture.join("jackdaw.toml"),
        tmp.path().join("jackdaw.toml"),
    )
    .expect("the manifest copies");
    let jackdaw_dir = tmp.path().join(".jackdaw");
    std::fs::create_dir_all(&jackdaw_dir).expect("the jackdaw directory is made");
    std::fs::copy(fixture.join("schema.json"), jackdaw_dir.join("schema.json"))
        .expect("the schema copies");
    std::fs::create_dir_all(tmp.path().join("assets")).expect("an assets folder");

    let mut app = util::editor_test_app();
    app.world_mut()
        .insert_resource(jackdaw::project::ProjectRoot {
            root: tmp.path().to_path_buf(),
            config: default(),
        });
    app.world_mut()
        .spawn(jackdaw::layout::inspector_components_content());
    app.world_mut()
        .resource_mut::<NextState<jackdaw::AppState>>()
        .set(jackdaw::AppState::Editor);
    app.update();
    jackdaw::project_build::refresh_project_types(app.world_mut());
    settle(&mut app);
    (app, tmp)
}

/// A scene holding one group that carries the project component, saved and
/// closed, as an author leaves it.
fn scene_with_a_region(app: &mut App, tmp: &tempfile::TempDir) -> PathBuf {
    let scene = tmp.path().join("assets/camp.bsn");
    let path = scene.display().to_string();
    call(
        app,
        "scene.new",
        &[
            ("kind", "3d".into()),
            ("path", PropertyValue::from(path.clone())),
        ],
    );
    call(app, "entity.add.group", &[("name", "Camp".into())]);
    let group = named_entity(app, "Camp");
    call(
        app,
        "component.add",
        &[
            ("entity", PropertyValue::Entity(group)),
            ("type_path", REGION.into()),
        ],
    );
    call(
        app,
        "component.set",
        &[
            ("entity", PropertyValue::Entity(group)),
            ("type_path", REGION.into()),
            ("field", "radius".into()),
            ("value", "4.0".into()),
        ],
    );
    call(app, "scene.save", &[]);
    scene
}

/// The entity this scene calls `wanted`.
#[track_caller]
fn named_entity(app: &mut App, wanted: &str) -> Entity {
    let mut query = app.world_mut().query::<(Entity, &Name)>();
    query
        .iter(app.world())
        .find(|(_, name)| name.as_str() == wanted)
        .map(|(entity, _)| entity)
        .unwrap_or_else(|| panic!("the scene holds `{wanted}`"))
}

fn select_the_group(app: &mut App) -> Entity {
    let group = named_entity(app, "Camp");
    let world = app.world_mut();
    world.resource_scope(|world, mut selection: Mut<Selection>| {
        let mut commands = world.commands();
        selection.select_single(&mut commands, group);
    });
    world.flush();
    settle(app);
    group
}

#[test]
fn a_project_component_the_document_holds_is_on_the_card_after_a_reopen() {
    let (mut app, tmp) = app_with_project_schema();
    let scene = scene_with_a_region(&mut app, &tmp);

    let path = scene.display().to_string();
    call(&mut app, "scene.close", &[]);
    call(
        &mut app,
        "scene.open",
        &[
            ("path", PropertyValue::from(path.clone())),
            ("reload", PropertyValue::Bool(true)),
        ],
    );
    select_the_group(&mut app);

    let showing = jackdaw::inspector::component_cards_showing(app.world_mut());
    assert!(
        showing.iter().any(|type_path| type_path == REGION),
        "the card lists the component the document holds, got {showing:?}",
    );
}

#[test]
fn a_project_component_card_shows_the_fields_its_schema_reports() {
    let (mut app, tmp) = app_with_project_schema();
    let scene = scene_with_a_region(&mut app, &tmp);

    let path = scene.display().to_string();
    call(&mut app, "scene.close", &[]);
    call(
        &mut app,
        "scene.open",
        &[
            ("path", PropertyValue::from(path.clone())),
            ("reload", PropertyValue::Bool(true)),
        ],
    );
    let group = select_the_group(&mut app);

    let lines = jackdaw::inspector::component_card_text(app.world_mut(), REGION);
    assert!(
        lines.iter().any(|line| line.contains("radius")),
        "the card draws the field the schema reports, got {lines:?}",
    );
    assert!(
        app.world().get::<Name>(group).is_some(),
        "the group is still the entity the card stands for",
    );
}

/// Take the schema away, as a project whose build stopped reporting the type
/// leaves the editor.
fn forget_the_schema(app: &mut App) {
    let native = jackdaw::project_types::native_type_paths(
        &app.world().resource::<AppTypeRegistry>().read(),
    );
    app.world_mut()
        .resource_mut::<jackdaw::project_types::ProjectTypes>()
        .update(&jackdaw_schema::ProjectSchema::default(), &native);
}

#[test]
fn a_component_the_schema_no_longer_describes_still_shows_what_it_holds() {
    let (mut app, tmp) = app_with_project_schema();
    let scene = scene_with_a_region(&mut app, &tmp);
    forget_the_schema(&mut app);

    let path = scene.display().to_string();
    call(&mut app, "scene.close", &[]);
    call(
        &mut app,
        "scene.open",
        &[
            ("path", PropertyValue::from(path.clone())),
            ("reload", PropertyValue::Bool(true)),
        ],
    );
    select_the_group(&mut app);

    let showing = jackdaw::inspector::component_cards_showing(app.world_mut());
    assert!(
        showing.iter().any(|type_path| type_path == REGION),
        "a type nothing describes is still on the card, got {showing:?}",
    );
    let lines = jackdaw::inspector::component_card_text(app.world_mut(), REGION);
    assert!(
        lines.iter().any(|line| line.contains("radius")),
        "and it says what the document holds, got {lines:?}",
    );
}

/// The schema of a project that reports one enum component beside the region.
fn schema_with_an_enum() -> jackdaw_schema::ProjectSchema {
    serde_json::from_value(serde_json::json!({
        "components": [{
            "type_path": "definition_project::markers::Stance",
            "short_name": "Stance",
            "module_path": "definition_project::markers",
            "category": "",
            "description": "",
            "editor_description": "",
            "hidden": false,
            "preview": "",
            "default_constructible": true,
            "fields": [],
            "kind": "Enum",
            "default": null,
            "variants": [{ "name": "Guard", "fields": [] }],
            "entity_fields": [],
            "fills_gaps": true,
            "asset": false
        }],
        "resources": [],
        "events": [],
        "functions": [],
        "assets": []
    }))
    .expect("the schema reads")
}

/// A scene whose group carries one authored enum variant, as a document the
/// game's own types spell it.
fn scene_with_a_stance(app: &mut App, tmp: &tempfile::TempDir) -> PathBuf {
    let scene = tmp.path().join("assets/watch.bsn");
    let path = scene.display().to_string();
    call(
        app,
        "scene.new",
        &[
            ("kind", "3d".into()),
            ("path", PropertyValue::from(path.clone())),
        ],
    );
    call(app, "entity.add.group", &[("name", "Camp".into())]);
    call(app, "scene.save", &[]);
    let written = std::fs::read_to_string(&scene).expect("the scene is on disk");
    let authored = written.replace(
        "#Camp\n",
        "#Camp\n    definition_project::markers::Stance::Guard\n",
    );
    assert_ne!(authored, written, "the variant went into the document");
    std::fs::write(&scene, authored).expect("the scene is written back");
    scene
}

#[test]
fn an_authored_variant_of_a_reported_enum_is_named_by_its_type() {
    let (mut app, tmp) = app_with_project_schema();
    let native = jackdaw::project_types::native_type_paths(
        &app.world().resource::<AppTypeRegistry>().read(),
    );
    app.world_mut()
        .resource_mut::<jackdaw::project_types::ProjectTypes>()
        .update(&schema_with_an_enum(), &native);
    jackdaw::project_types::publish_document_only_types(app.world_mut());
    let scene = scene_with_a_stance(&mut app, &tmp);

    call(&mut app, "scene.close", &[]);
    call(
        &mut app,
        "scene.open",
        &[
            ("path", PropertyValue::from(scene.display().to_string())),
            ("reload", PropertyValue::Bool(true)),
        ],
    );
    select_the_group(&mut app);

    let variant = "definition_project::markers::Stance::Guard";
    let showing = jackdaw::inspector::component_cards_showing(app.world_mut());
    assert!(
        showing.iter().any(|type_path| type_path == variant),
        "the variant the document holds is on the card, got {showing:?}",
    );
    let lines = jackdaw::inspector::component_card_text(app.world_mut(), variant);
    assert!(
        lines.iter().any(|line| line.contains("Stance::Guard")),
        "headed by the type it belongs to, got {lines:?}",
    );
    assert!(
        !lines
            .iter()
            .any(|line| line.contains("does not describe this type")),
        "and not called a type nothing describes, got {lines:?}",
    );
}

const TRIGGER: &str = "definition_project::markers::ActionTrigger";
const WHEN: &str = "definition_project::markers::ActionWhen";

/// A struct component holding a unit enum, the shape an action timer trigger
/// uses: a string plus when/action enums the editor has no registration for.
fn schema_with_a_trigger() -> jackdaw_schema::ProjectSchema {
    serde_json::from_value(serde_json::json!({
        "components": [{
            "type_path": TRIGGER,
            "short_name": "ActionTrigger",
            "module_path": "definition_project::markers",
            "category": "",
            "description": "",
            "editor_description": "",
            "hidden": false,
            "preview": "",
            "default_constructible": true,
            "fields": [
                { "name": "timer_key", "type_path": "alloc::string::String" },
                { "name": "when", "type_path": WHEN }
            ],
            "kind": "Struct",
            "default": {
                "definition_project::markers::ActionTrigger": {
                    "timer_key": "",
                    "when": "Interact"
                }
            },
            "variants": [],
            "entity_fields": [],
            "fills_gaps": true,
            "asset": false
        }],
        "field_types": [{
            "type_path": WHEN,
            "short_name": "ActionWhen",
            "module_path": "definition_project::markers",
            "category": "",
            "description": "",
            "editor_description": "",
            "hidden": false,
            "preview": "",
            "default_constructible": true,
            "fields": [],
            "kind": "Enum",
            "default": {
                "definition_project::markers::ActionWhen": "Interact"
            },
            "variants": [
                { "name": "Interact", "fields": [] },
                { "name": "PlayerEnter", "fields": [] },
                { "name": "PlayerLeave", "fields": [] }
            ],
            "entity_fields": [],
            "fills_gaps": true,
            "asset": false
        }],
        "resources": [],
        "events": [],
        "functions": [],
        "assets": []
    }))
    .expect("the schema reads")
}

fn scene_with_a_trigger(app: &mut App, tmp: &tempfile::TempDir) -> Entity {
    let scene = tmp.path().join("assets/timed.bsn");
    let path = scene.display().to_string();
    call(
        app,
        "scene.new",
        &[("kind", "3d".into()), ("path", PropertyValue::from(path))],
    );
    call(app, "entity.add.group", &[("name", "Gate".into())]);
    let group = named_entity(app, "Gate");
    call(
        app,
        "component.add",
        &[
            ("entity", PropertyValue::Entity(group)),
            ("type_path", TRIGGER.into()),
        ],
    );
    group
}

/// Choose a dropdown row the way the list does on a click.
fn choose(app: &mut App, row: Entity) {
    let mut select = row;
    while app
        .world()
        .get::<bevy::feathers::controls::FeathersSelect>(select)
        .is_none()
    {
        select = app
            .world()
            .get::<ChildOf>(select)
            .expect("the row sits in a dropdown")
            .parent();
    }
    app.world_mut().trigger(bevy::ui_widgets::SetSelected {
        entity: select,
        row,
    });
}

fn menu_items(app: &mut App) -> Vec<(Entity, String)> {
    let mut items = Vec::new();
    for entity in app
        .world_mut()
        .query::<Entity>()
        .iter(app.world())
        .collect::<Vec<_>>()
    {
        if app.world().get::<ListItem>(entity).is_none() {
            continue;
        }
        let mut stack = vec![entity];
        let mut caption = String::new();
        while let Some(next) = stack.pop() {
            if let Some(text) = app.world().get::<Text>(next) {
                caption = text.0.clone();
                break;
            }
            if let Some(children) = app.world().get::<Children>(next) {
                stack.extend(children.iter());
            }
        }
        items.push((entity, caption));
    }
    items
}

fn authored_when(app: &App, entity: Entity) -> Option<String> {
    let ast = app.world().resource::<jackdaw_bsn::SceneBsnAst>();
    let node = ast.ast_for(entity)?;
    match jackdaw_bsn::get_bsn_field(ast, node, TRIGGER, "when")? {
        BsnValue::Type(path) => Some(path),
        BsnValue::String(name) => Some(name),
        _ => None,
    }
}

#[test]
fn an_enum_field_on_a_project_component_is_editable() {
    let (mut app, tmp) = app_with_project_schema();
    let native = jackdaw::project_types::native_type_paths(
        &app.world().resource::<AppTypeRegistry>().read(),
    );
    app.world_mut()
        .resource_mut::<jackdaw::project_types::ProjectTypes>()
        .update(&schema_with_a_trigger(), &native);
    jackdaw::project_types::publish_document_only_types(app.world_mut());
    let group = scene_with_a_trigger(&mut app, &tmp);
    app.world_mut()
        .resource_scope(|world, mut selection: Mut<Selection>| {
            let mut commands = world.commands();
            selection.select_single(&mut commands, group);
        });
    app.world_mut().flush();
    settle(&mut app);

    let items = menu_items(&mut app);
    let captions: Vec<&str> = items.iter().map(|(_, caption)| caption.as_str()).collect();
    assert!(
        captions.contains(&"Interact")
            && captions.contains(&"PlayerEnter")
            && captions.contains(&"PlayerLeave"),
        "the menu offers the reported variants, got {captions:?}"
    );

    let enter = items
        .iter()
        .find(|(_, caption)| caption == "PlayerEnter")
        .map(|(entity, _)| *entity)
        .expect("the menu offers PlayerEnter");
    choose(&mut app, enter);
    settle(&mut app);

    assert_eq!(
        authored_when(&app, group).as_deref(),
        Some("definition_project::markers::ActionWhen::PlayerEnter"),
        "picking a variant authors it on the document"
    );
}

const SHAPED: &str = "definition_project::markers::Shaped";
const PLACED: &str = "definition_project::markers::Placed";
const SHAPE: &str = "definition_project::markers::Shape";

fn tuple_component(
    type_path: &str,
    fields: serde_json::Value,
    default: serde_json::Value,
) -> serde_json::Value {
    serde_json::json!({
        "type_path": type_path,
        "short_name": type_path.rsplit("::").next(),
        "module_path": "definition_project::markers",
        "category": "",
        "description": "",
        "editor_description": "",
        "hidden": false,
        "preview": "",
        "default_constructible": true,
        "fields": fields,
        "kind": "TupleStruct",
        "default": { type_path: default },
        "variants": [],
        "entity_fields": [],
        "fills_gaps": true,
        "asset": false
    })
}

/// A newtype around a unit enum, the shape of a physics collider component,
/// and a two-field tuple whose second field is that enum.
fn schema_with_tuples() -> jackdaw_schema::ProjectSchema {
    serde_json::from_value(serde_json::json!({
        "components": [
            tuple_component(
                SHAPED,
                serde_json::json!([{ "name": "0", "type_path": SHAPE }]),
                serde_json::json!("TrimeshFromMesh"),
            ),
            tuple_component(
                PLACED,
                serde_json::json!([
                    { "name": "0", "type_path": "f32" },
                    { "name": "1", "type_path": SHAPE }
                ]),
                serde_json::json!([1.5, "TrimeshFromMesh"]),
            ),
        ],
        "field_types": [{
            "type_path": SHAPE,
            "short_name": "Shape",
            "module_path": "definition_project::markers",
            "category": "",
            "description": "",
            "editor_description": "",
            "hidden": false,
            "preview": "",
            "default_constructible": true,
            "fields": [],
            "kind": "Enum",
            "default": { SHAPE: "TrimeshFromMesh" },
            "variants": [
                { "name": "TrimeshFromMesh", "fields": [] },
                { "name": "ConvexHullFromMesh", "fields": [] }
            ],
            "entity_fields": [],
            "fills_gaps": true,
            "asset": false
        }],
        "resources": [],
        "events": [],
        "functions": [],
        "assets": []
    }))
    .expect("the schema reads")
}

/// A new scene holding the group `Camp`, with the tuple schema in place.
fn app_with_tuple_schema() -> (App, tempfile::TempDir, PathBuf, Entity) {
    let (mut app, tmp) = app_with_project_schema();
    let native = jackdaw::project_types::native_type_paths(
        &app.world().resource::<AppTypeRegistry>().read(),
    );
    app.world_mut()
        .resource_mut::<jackdaw::project_types::ProjectTypes>()
        .update(&schema_with_tuples(), &native);
    jackdaw::project_types::publish_document_only_types(app.world_mut());
    let scene = tmp.path().join("assets/shaped.bsn");
    call(
        &mut app,
        "scene.new",
        &[
            ("kind", "3d".into()),
            ("path", PropertyValue::from(scene.display().to_string())),
        ],
    );
    call(&mut app, "entity.add.group", &[("name", "Camp".into())]);
    let group = named_entity(&mut app, "Camp");
    (app, tmp, scene, group)
}

fn add_component(app: &mut App, entity: Entity, type_path: &str) {
    call(
        app,
        "component.add",
        &[
            ("entity", PropertyValue::Entity(entity)),
            ("type_path", type_path.to_string().into()),
        ],
    );
}

fn set_field(app: &mut App, entity: Entity, type_path: &str, field: &str, value: &str) {
    call(
        app,
        "component.set",
        &[
            ("entity", PropertyValue::Entity(entity)),
            ("type_path", type_path.to_string().into()),
            ("field", field.to_string().into()),
            ("value", value.to_string().into()),
        ],
    );
}

/// Save, close and reopen the scene, answering with the text it saved and the
/// group as the reopened scene holds it.
fn save_and_reopen(app: &mut App, scene: &Path) -> (String, Entity) {
    call(app, "scene.save", &[]);
    let written = std::fs::read_to_string(scene).expect("the scene is on disk");
    call(app, "scene.close", &[]);
    call(
        app,
        "scene.open",
        &[
            ("path", PropertyValue::from(scene.display().to_string())),
            ("reload", PropertyValue::Bool(true)),
        ],
    );
    let group = named_entity(app, "Camp");
    (written, group)
}

fn authored(app: &App, entity: Entity, type_path: &str, field: &str) -> Option<BsnValue> {
    let ast = app.world().resource::<jackdaw_bsn::SceneBsnAst>();
    let node = ast.ast_for(entity)?;
    jackdaw_bsn::get_bsn_field(ast, node, type_path, field)
}

#[test]
fn a_tuple_project_component_saves_its_value_in_tuple_form() {
    let (mut app, _tmp, scene, group) = app_with_tuple_schema();
    add_component(&mut app, group, SHAPED);
    set_field(&mut app, group, SHAPED, "0", "ConvexHullFromMesh");

    let (written, group) = save_and_reopen(&mut app, &scene);
    assert!(
        written.contains(&format!("{SHAPED}({SHAPE}::ConvexHullFromMesh)")),
        "the value is written by position, got:\n{written}"
    );
    assert!(!written.contains("0:"), "no field is named by a number");
    assert!(
        matches!(
            authored(&app, group, SHAPED, "0"),
            Some(BsnValue::Type(path)) if path == format!("{SHAPE}::ConvexHullFromMesh")
        ),
        "the reopened scene holds the value"
    );
}

#[test]
fn a_tuple_project_component_added_without_an_edit_reopens() {
    let (mut app, _tmp, scene, group) = app_with_tuple_schema();
    add_component(&mut app, group, SHAPED);

    let (written, group) = save_and_reopen(&mut app, &scene);
    assert!(
        written.lines().any(|line| line.trim() == SHAPED),
        "the component is written as its bare type, got:\n{written}"
    );
    let ast = app.world().resource::<jackdaw_bsn::SceneBsnAst>();
    let node = ast.ast_for(group).expect("the group is in the document");
    assert!(
        ast.find_patch_by_type_path(node, SHAPED).is_some(),
        "the reopened scene still holds the component"
    );
}

#[test]
fn a_later_tuple_position_is_written_after_the_defaults_before_it() {
    let (mut app, _tmp, scene, group) = app_with_tuple_schema();
    add_component(&mut app, group, PLACED);
    set_field(&mut app, group, PLACED, "1", "ConvexHullFromMesh");

    let (written, group) = save_and_reopen(&mut app, &scene);
    assert!(
        written.contains(&format!("{PLACED}(1.5, {SHAPE}::ConvexHullFromMesh)")),
        "the earlier position holds its default, got:\n{written}"
    );
    assert!(matches!(
        authored(&app, group, PLACED, "1"),
        Some(BsnValue::Type(path)) if path == format!("{SHAPE}::ConvexHullFromMesh")
    ));
}

#[test]
fn undoing_the_first_edit_of_a_tuple_project_component_leaves_the_bare_type() {
    let (mut app, _tmp, scene, group) = app_with_tuple_schema();
    add_component(&mut app, group, SHAPED);
    set_field(&mut app, group, SHAPED, "0", "ConvexHullFromMesh");
    call(&mut app, "history.undo", &[]);

    let (written, _) = save_and_reopen(&mut app, &scene);
    assert!(
        written.lines().any(|line| line.trim() == SHAPED),
        "the component is back to its defaults, got:\n{written}"
    );
}

#[test]
fn a_named_project_component_still_saves_its_fields_by_name() {
    let (_app, tmp) = {
        let (mut app, tmp) = app_with_project_schema();
        scene_with_a_region(&mut app, &tmp);
        (app, tmp)
    };
    let written =
        std::fs::read_to_string(tmp.path().join("assets/camp.bsn")).expect("the scene is on disk");
    assert!(
        written.contains(&format!("{REGION} {{")) && written.contains("radius: 4.0"),
        "the field is written by name, got:\n{written}"
    );
}

const STANCE: &str = "definition_project::markers::Stance";

/// An enum component with a unit variant besides its default and one carrying
/// a value.
fn schema_with_stances() -> jackdaw_schema::ProjectSchema {
    serde_json::from_value(serde_json::json!({
        "components": [{
            "type_path": STANCE,
            "short_name": "Stance",
            "module_path": "definition_project::markers",
            "category": "",
            "description": "",
            "editor_description": "",
            "hidden": false,
            "preview": "",
            "default_constructible": true,
            "fields": [],
            "kind": "Enum",
            "default": { STANCE: "Guard" },
            "variants": [
                { "name": "Guard", "fields": [] },
                { "name": "Rest", "fields": [] },
                { "name": "Hold", "fields": [{ "name": "0", "type_path": "f32" }] }
            ],
            "entity_fields": [],
            "fills_gaps": true,
            "asset": false
        }],
        "resources": [],
        "events": [],
        "functions": [],
        "assets": []
    }))
    .expect("the schema reads")
}

fn app_with_stances() -> (App, tempfile::TempDir, PathBuf, Entity) {
    let (mut app, tmp) = app_with_project_schema();
    let native = jackdaw::project_types::native_type_paths(
        &app.world().resource::<AppTypeRegistry>().read(),
    );
    app.world_mut()
        .resource_mut::<jackdaw::project_types::ProjectTypes>()
        .update(&schema_with_stances(), &native);
    jackdaw::project_types::publish_document_only_types(app.world_mut());
    let scene = tmp.path().join("assets/stance.bsn");
    call(
        &mut app,
        "scene.new",
        &[
            ("kind", "3d".into()),
            ("path", PropertyValue::from(scene.display().to_string())),
        ],
    );
    call(&mut app, "entity.add.group", &[("name", "Camp".into())]);
    let group = named_entity(&mut app, "Camp");
    add_component(&mut app, group, STANCE);
    (app, tmp, scene, group)
}

#[test]
fn a_project_enum_switched_to_a_unit_variant_saves_that_variant() {
    let (mut app, _tmp, scene, group) = app_with_stances();
    set_field(&mut app, group, STANCE, "", "Rest");

    let (written, group) = save_and_reopen(&mut app, &scene);
    assert!(
        written
            .lines()
            .any(|line| line.trim() == format!("{STANCE}::Rest")),
        "the variant is written, got:\n{written}"
    );
    assert!(matches!(
        authored(&app, group, STANCE, ""),
        Some(BsnValue::Type(path)) if path == format!("{STANCE}::Rest")
    ));
}

#[test]
fn a_project_enum_switched_to_a_tuple_variant_saves_that_variant() {
    let (mut app, _tmp, scene, group) = app_with_stances();
    set_field(&mut app, group, STANCE, "", r#"{"Hold":[2.5]}"#);

    let (written, _) = save_and_reopen(&mut app, &scene);
    assert!(
        written.contains(&format!("{STANCE}::Hold(2.5)")),
        "the variant and its value are written, got:\n{written}"
    );
}

#[test]
fn undoing_a_project_enum_variant_change_puts_the_patch_back() {
    let (mut app, _tmp, scene, group) = app_with_stances();
    set_field(&mut app, group, STANCE, "", "Rest");
    call(&mut app, "history.undo", &[]);

    let (written, _) = save_and_reopen(&mut app, &scene);
    assert!(
        !written.contains("Stance::Rest") && written.contains(STANCE),
        "the component is back as it was added, got:\n{written}"
    );
}

/// Pick `variant` on the stance card, and return the value rows the card then
/// shows, by field path.
fn pick_stance(app: &mut App, variant: &str) -> Vec<String> {
    let items = menu_items(app);
    let (row, _) = items
        .iter()
        .find(|(_, caption)| caption == variant)
        .unwrap_or_else(|| panic!("the menu offers {variant}, got {items:?}"));
    choose(app, *row);
    settle(app);
    stance_rows(app)
}

fn stance_rows(app: &mut App) -> Vec<String> {
    let mut rows = app
        .world_mut()
        .query::<&jackdaw::inspector::InspectorFieldRow>();
    let mut paths: Vec<String> = rows
        .iter(app.world())
        .filter(|row| row.type_path == STANCE)
        .map(|row| row.field_path.clone())
        .collect();
    // The app under test shows the entity in two inspectors.
    paths.sort();
    paths.dedup();
    paths
}

/// The value the stance is held at, when it is on `Hold`.
fn held_at(app: &App, group: Entity) -> Option<BsnValue> {
    match authored(app, group, STANCE, "")? {
        BsnValue::TupleStruct(hold) if hold.type_path == format!("{STANCE}::Hold") => {
            hold.values.first().cloned()
        }
        _ => None,
    }
}

#[test]
fn an_enum_component_changes_variant_from_its_card() {
    let (mut app, _tmp, scene, _) = app_with_stances();
    let group = select_the_group(&mut app);
    pick_stance(&mut app, "Rest");
    assert_eq!(
        authored(&app, group, STANCE, ""),
        Some(BsnValue::Type(format!("{STANCE}::Rest")))
    );

    save_and_reopen(&mut app, &scene);
    let group = select_the_group(&mut app);
    pick_stance(&mut app, "Guard");
    assert_eq!(
        authored(&app, group, STANCE, ""),
        Some(BsnValue::Type(format!("{STANCE}::Guard")))
    );
}

#[test]
fn an_enum_component_edits_the_value_its_variant_carries() {
    let (mut app, _tmp, _, _) = app_with_stances();
    let group = select_the_group(&mut app);
    let added = authored(&app, group, STANCE, "");
    assert_eq!(pick_stance(&mut app, "Hold"), [".Hold[0]"]);
    set_field(&mut app, group, STANCE, ".Hold[0]", "2.5");
    assert_eq!(held_at(&app, group), Some(BsnValue::Float(2.5)));

    call(&mut app, "history.undo", &[]);
    assert_eq!(held_at(&app, group), Some(BsnValue::Float(0.0)));
    call(&mut app, "history.undo", &[]);
    assert_eq!(authored(&app, group, STANCE, ""), added);
    assert!(stance_rows(&mut app).is_empty(), "the card follows");
}

#[test]
fn an_enum_component_left_at_its_default_shows_the_value_that_carries() {
    let (mut app, _tmp, _, _) = app_with_stances();
    let mut schema = schema_with_stances();
    schema.components[0].default = Some(serde_json::json!({ STANCE: { "Hold": 1.5 } }));
    app.world_mut()
        .resource_mut::<jackdaw::project_types::ProjectTypes>()
        .update(&schema, &default());
    let group = select_the_group(&mut app);
    app.world_mut()
        .entity_mut(group)
        .insert(jackdaw::inspector::InspectorDirty);
    settle(&mut app);
    assert_eq!(stance_rows(&mut app), [".Hold[0]"]);
    toggle_stance_cards(&mut app, true);
    set_field(&mut app, group, STANCE, ".Hold[0]", "2.5");
    assert_eq!(held_at(&app, group), Some(BsnValue::Float(2.5)));
    assert_stance_cards(&mut app, &format!("{STANCE}::Hold"), true);
}

/// Every stance card: its disclosure toggle, the card, and the type path it
/// stands for.
fn stance_cards(app: &mut App) -> Vec<(Entity, Entity, String)> {
    let mut toggles = app.world_mut().query::<(Entity, &DisclosureSection)>();
    let world = app.world();
    toggles
        .iter(world)
        .filter_map(|(toggle, card)| {
            let type_path = jackdaw::inspector::component_card_type_path(world, card.0)?;
            let is_stance = type_path.starts_with(STANCE);
            is_stance.then(|| (toggle, card.0, type_path.to_string()))
        })
        .collect()
}

/// Open or fold the stance cards with the toggle in their headers.
fn toggle_stance_cards(app: &mut App, open: bool) {
    for (toggle, ..) in stance_cards(app) {
        app.world_mut().trigger(ValueChange {
            source: toggle,
            value: open,
            is_final: true,
        });
    }
    settle(app);
}

#[track_caller]
fn assert_stance_cards(app: &mut App, type_path: &str, open: bool) {
    let cards = stance_cards(app);
    assert!(!cards.is_empty(), "a stance card stands");
    for (_, card, shown) in cards {
        assert_eq!(shown, type_path, "the variant the card stands for");
        assert_eq!(panel_card_open(app.world(), card), Some(open), "{shown}");
    }
}

#[test]
fn an_enum_component_card_stays_as_it_was_left_when_its_variant_changes() {
    let (mut app, _tmp, _, _) = app_with_stances();
    let group = select_the_group(&mut app);
    assert_stance_cards(&mut app, STANCE, false);

    toggle_stance_cards(&mut app, true);
    pick_stance(&mut app, "Hold");
    assert_stance_cards(&mut app, &format!("{STANCE}::Hold"), true);
    pick_stance(&mut app, "Rest");
    assert_stance_cards(&mut app, &format!("{STANCE}::Rest"), true);

    // Folding the card on one variant holds on the others too.
    toggle_stance_cards(&mut app, false);
    set_field(&mut app, group, STANCE, "", "Guard");
    assert_stance_cards(&mut app, &format!("{STANCE}::Guard"), false);
    for _ in 0..3 {
        call(&mut app, "history.undo", &[]);
    }
    assert_stance_cards(&mut app, STANCE, false);

    // The operator takes the name the card shows.
    let name = PropertyValue::from("Stance::Hold".to_string());
    call(&mut app, "inspector.card", &[("name", name)]);
    assert_stance_cards(&mut app, STANCE, true);
}

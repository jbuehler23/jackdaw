//! F2 renames what is selected. The chord is pressed through the window's own
//! key stream: an operator called by hand always finds its target, and the
//! friction was that a bare F2 found nothing unless a row had been clicked.

use crate::util;
use crate::util::OperatorResultExt as _;

use bevy::{
    prelude::*,
    window::{PrimaryWindow, WindowResolution},
};
use jackdaw::hierarchy::{HierarchyShowAll, HierarchyTreeContainer};
use jackdaw::test_input::SyntheticInput;
use jackdaw_widgets::tree_view::TreeIndex;

fn settle(app: &mut App) {
    for _ in 0..8 {
        app.update();
    }
}

fn play(app: &mut App) {
    for _ in 0..600 {
        app.update();
        if app.world().resource::<SyntheticInput>().is_idle() {
            break;
        }
    }
    assert!(
        app.world().resource::<SyntheticInput>().is_idle(),
        "the gesture drained",
    );
    settle(app);
}

fn run(app: &mut App, clause: &str) {
    jackdaw::boot_ops::run_op_clause(app.world_mut(), clause)
        .expect("the clause dispatches")
        .assert_finished();
    play(app);
}

/// An editor with one outliner list and one named node in the document.
fn outliner_app() -> (App, Entity, Entity) {
    let mut app = util::editor_test_app();
    {
        let mut windows = app
            .world_mut()
            .query_filtered::<&mut Window, With<PrimaryWindow>>();
        let mut window = windows
            .single_mut(app.world_mut())
            .expect("headless apps still have a primary window");
        window.resolution = WindowResolution::new(1600, 1000);
    }
    app.world_mut().insert_resource(HierarchyShowAll(true));
    let panel = app
        .world_mut()
        .spawn((
            HierarchyTreeContainer,
            Node {
                width: px(320),
                height: px(600),
                flex_direction: FlexDirection::Column,
                ..default()
            },
            BackgroundColor(Color::NONE),
        ))
        .id();
    let node = app
        .world_mut()
        .spawn((Name::new("Panel"), Node::default()))
        .id();
    jackdaw::scene_io::register_entity_in_ast(app.world_mut(), node);
    settle(&mut app);
    (app, panel, node)
}

/// Whether the outliner is showing an open rename entry.
fn entry_open(app: &mut App) -> bool {
    use jackdaw_widgets::tree_view::TreeRowInlineRename;
    app.world_mut()
        .query_filtered::<Entity, With<TreeRowInlineRename>>()
        .iter(app.world())
        .next()
        .is_some()
}

/// F2 renames the primary selection with nothing clicked in the outliner first:
/// selecting a node is already how a user says which one they mean.
#[test]
fn f2_opens_the_entry_on_the_selected_row() {
    let (mut app, panel, node) = outliner_app();
    jackdaw::selection::select_only(app.world_mut(), node);
    settle(&mut app);
    assert!(
        app.world()
            .resource::<TreeIndex>()
            .get(panel, node)
            .is_some(),
        "the selected node has a row to rename",
    );

    run(&mut app, "input.key key=F2");

    assert!(
        entry_open(&mut app),
        "F2 opens the entry on the row the selection names",
    );
}

/// The same chord on a selection whose row is not on screen yet. A node selected
/// on the canvas, or added under a closed parent, has no row until the outliner
/// is opened down to it.
#[test]
fn f2_reaches_a_selection_whose_row_is_not_open_yet() {
    let (mut app, panel, parent) = outliner_app();
    let child = app
        .world_mut()
        .spawn((Name::new("Child"), Node::default(), ChildOf(parent)))
        .id();
    jackdaw::scene_io::register_entity_in_ast(app.world_mut(), child);
    settle(&mut app);
    assert!(
        app.world()
            .resource::<TreeIndex>()
            .get(panel, child)
            .is_none(),
        "the parent is closed, so the child has no row",
    );

    jackdaw::selection::select_only(app.world_mut(), child);
    settle(&mut app);
    run(&mut app, "input.key key=F2");

    assert!(
        entry_open(&mut app),
        "F2 opens the entry on the selected node, opening the outliner down to it",
    );
}

/// The entry stands where the name stood: the label's own place in the row and
/// its width. Appended to the row instead, it landed past the lock and the eye in
/// whatever room they left. Typing replaces the name rather than adding to it,
/// because the entry opens with the old name selected.
#[test]
fn the_entry_takes_the_labels_place_with_the_name_selected() {
    use jackdaw_widgets::tree_view::{
        TreeRowContent, TreeRowLabel, TreeRowLockToggle, TreeRowVisibilityToggle,
    };

    let (mut app, panel, node) = outliner_app();
    jackdaw::selection::select_only(app.world_mut(), node);
    settle(&mut app);
    run(&mut app, "input.key key=F2");
    assert!(entry_open(&mut app), "the entry is open to be measured");

    let row = app
        .world()
        .resource::<TreeIndex>()
        .get(panel, node)
        .expect("the renamed node has a row");
    let world = app.world();
    let children_of = |parent: Entity| -> Vec<Entity> {
        world
            .get::<Children>(parent)
            .map(|children| children.iter().collect())
            .unwrap_or_default()
    };
    let content = children_of(row)
        .into_iter()
        .find(|&child| world.get::<TreeRowContent>(child).is_some())
        .expect("a row has content");
    let slots = children_of(content);
    let slot_of =
        |has: &dyn Fn(Entity) -> bool| -> Option<usize> { slots.iter().position(|&e| has(e)) };
    let entry = slot_of(&|e| {
        world
            .get::<jackdaw_feathers::text_edit::TextEditConfig>(e)
            .is_some()
    })
    .expect("the entry is one of the row's children");
    let label = slot_of(&|e| world.get::<TreeRowLabel>(e).is_some()).expect("so is the label");
    let lock = slot_of(&|e| world.get::<TreeRowLockToggle>(e).is_some()).expect("and the lock");
    let eye = slot_of(&|e| world.get::<TreeRowVisibilityToggle>(e).is_some()).expect("and the eye");

    assert_eq!(
        entry + 1,
        label,
        "the entry stands immediately where the label does, not past the row's glyphs",
    );
    assert!(
        entry < lock && entry < eye,
        "and in front of the lock ({lock}) and the eye ({eye}), not after them",
    );

    let width = world
        .get::<ComputedNode>(slots[entry])
        .expect("the entry is laid out")
        .size()
        .x;
    assert!(
        width >= jackdaw_feathers::tree_view::LABEL_MIN_WIDTH,
        "the entry is given the label's width, not what the glyphs left over: {width}",
    );

    // What a keystroke amounts to once the entry has the keyboard: on the old
    // name with the caret at its end this appends, on it selected it replaces.
    let field = descendants(app.world(), slots[entry])
        .into_iter()
        .find(|&e| {
            app.world()
                .get::<jackdaw_feathers::text_edit::EditorTextEdit>(e)
                .is_some()
        })
        .expect("the entry holds an editable field");
    // The editor's own auto-focus pass runs behind `AppState::Editor`, which a
    // headless app does not enter, so the keyboard is put on the entry here.
    app.world_mut()
        .resource_mut::<bevy::input_focus::InputFocus>()
        .set(field, bevy::input_focus::FocusCause::Pressed);
    settle(&mut app);
    app.world_mut()
        .get_mut::<bevy::text::EditableText>(field)
        .expect("the field is editable")
        .queue_edit(bevy::text::TextEdit::Insert("Title".into()));
    settle(&mut app);
    app.world_mut()
        .resource_mut::<bevy::input_focus::InputFocus>()
        .clear();
    settle(&mut app);

    assert_eq!(
        app.world()
            .get::<Name>(node)
            .expect("the node keeps a name")
            .as_str(),
        "Title",
        "typing replaced the selected name rather than appending to it",
    );
}

/// Every entity under `root`, `root` itself included.
fn descendants(world: &World, root: Entity) -> Vec<Entity> {
    let mut found = vec![root];
    let mut index = 0;
    while index < found.len() {
        if let Some(children) = world.get::<Children>(found[index]) {
            found.extend(children.iter());
        }
        index += 1;
    }
    found
}

/// The text a row is drawing, and the tooltip hung off it.
fn label_of(app: &mut App, panel: Entity, source: Entity) -> (String, Option<String>) {
    use jackdaw_feathers::tooltip::Tooltip;
    use jackdaw_widgets::tree_view::{TreeRowContent, TreeRowLabel};

    let row = app
        .world()
        .resource::<TreeIndex>()
        .get(panel, source)
        .expect("the outliner shows a row for the entity");
    let world = app.world();
    let child_with = |parent: Entity, has: &dyn Fn(Entity) -> bool| -> Option<Entity> {
        world
            .get::<Children>(parent)?
            .iter()
            .find(|&child| has(child))
    };
    let content =
        child_with(row, &|e| world.get::<TreeRowContent>(e).is_some()).expect("a row has content");
    let label = child_with(content, &|e| world.get::<TreeRowLabel>(e).is_some())
        .expect("a row has a label");
    (
        world
            .get::<Text>(label)
            .expect("the label holds text")
            .0
            .clone(),
        world.get::<Tooltip>(label).map(|tip| tip.title.clone()),
    )
}

/// A name too long for the panel is cut down to what the row can show, and the
/// whole of it is a hover away. Uncut, the label was the row's own minimum width:
/// it pushed the lock and the eye out and left the rename entry a few pixels.
#[test]
fn a_long_row_name_is_cut_down_with_the_whole_of_it_in_a_tooltip() {
    let (mut app, panel, _node) = outliner_app();
    let long = "AVeryLongWidgetNameThatNoOutlinerPanelCouldEverShowInFull";
    let wordy = app
        .world_mut()
        .spawn((Name::new(long.to_string()), Node::default()))
        .id();
    jackdaw::scene_io::register_entity_in_ast(app.world_mut(), wordy);
    let brief = app
        .world_mut()
        .spawn((Name::new("Short"), Node::default()))
        .id();
    jackdaw::scene_io::register_entity_in_ast(app.world_mut(), brief);
    settle(&mut app);

    let (shown, tooltip) = label_of(&mut app, panel, wordy);
    assert!(
        shown.len() < long.len(),
        "the name is cut to fit the row: {shown}",
    );
    assert!(shown.ends_with("..."), "and says so: {shown}");
    assert!(
        long.starts_with(shown.trim_end_matches('.')),
        "what is left is the front of the name: {shown}",
    );
    assert_eq!(
        tooltip.as_deref(),
        Some(long),
        "and the whole of it is on the tooltip",
    );

    let (shown, tooltip) = label_of(&mut app, panel, brief);
    assert_eq!(shown, "Short", "a name that fits is left alone");
    assert_eq!(tooltip, None, "and carries no tooltip repeating itself");
}

/// Resting the pointer on a cut label brings the whole name up. The tooltip is a
/// dwell, not a move, which is what `input.pointer action=rest` is for.
#[test]
fn resting_on_a_cut_label_shows_the_whole_name() {
    use bevy::ui::UiGlobalTransform;
    use jackdaw_feathers::popover::EditorPopover;
    use jackdaw_widgets::tree_view::{TreeRowContent, TreeRowLabel};

    let (mut app, panel, _node) = outliner_app();
    let long = "AVeryLongWidgetNameThatNoOutlinerPanelCouldEverShowInFull";
    let wordy = app
        .world_mut()
        .spawn((Name::new(long.to_string()), Node::default()))
        .id();
    jackdaw::scene_io::register_entity_in_ast(app.world_mut(), wordy);
    settle(&mut app);

    let row = app
        .world()
        .resource::<TreeIndex>()
        .get(panel, wordy)
        .expect("the long name has a row");
    let label = {
        let world = app.world();
        let child_with = |parent: Entity, has: &dyn Fn(Entity) -> bool| -> Option<Entity> {
            world
                .get::<Children>(parent)?
                .iter()
                .find(|&child| has(child))
        };
        let content = child_with(row, &|e| world.get::<TreeRowContent>(e).is_some())
            .expect("a row has content");
        child_with(content, &|e| world.get::<TreeRowLabel>(e).is_some()).expect("a row has a label")
    };
    let at = {
        let transform = app
            .world()
            .get::<UiGlobalTransform>(label)
            .expect("the label is placed");
        let computed = app
            .world()
            .get::<ComputedNode>(label)
            .expect("the label is laid out");
        transform.translation
            * computed.inverse_scale_factor()
            * app.world().resource::<UiScale>().0
    };

    let popovers = |app: &mut App| {
        app.world_mut()
            .query_filtered::<Entity, With<EditorPopover>>()
            .iter(app.world())
            .count()
    };
    let hovered = |app: &App| {
        app.world()
            .get::<bevy::picking::hover::Hovered>(label)
            .map(|hovered| hovered.0)
    };
    assert_eq!(hovered(&app), Some(false), "nothing is hovered yet");
    assert_eq!(popovers(&mut app), 0);

    run(
        &mut app,
        &format!("input.pointer x={} y={} action=move", at.x, at.y),
    );
    run(&mut app, "input.pointer action=rest steps=8 frames=2");

    assert_eq!(
        hovered(&app),
        Some(true),
        "the label the whole name hangs off is what the pointer rests on",
    );
    assert_eq!(
        app.world()
            .get::<jackdaw_feathers::tooltip::Tooltip>(label)
            .map(|tip| tip.title.clone()),
        Some(long.to_string()),
        "and what it is resting on carries the name in full",
    );
}

/// The whole gesture, F2 then a typed name committed, leaves one undo entry.
#[test]
fn a_committed_f2_rename_is_one_history_entry() {
    use jackdaw::commands::CommandHistory;
    use jackdaw_feathers::text_edit::{EditorTextEdit, TextEditCommitEvent};

    let (mut app, _panel, node) = outliner_app();
    jackdaw::selection::select_only(app.world_mut(), node);
    settle(&mut app);
    let entries = app.world().resource::<CommandHistory>().undo_stack.len();

    run(&mut app, "input.key key=F2");
    assert!(entry_open(&mut app), "the entry is open");
    let input = app
        .world_mut()
        .query_filtered::<Entity, With<EditorTextEdit>>()
        .iter(app.world())
        .next()
        .expect("the rename entry has a text field");
    app.world_mut().trigger(TextEditCommitEvent {
        entity: input,
        text: "Door".to_string(),
    });
    settle(&mut app);

    assert_eq!(
        app.world().get::<Name>(node).map(Name::as_str),
        Some("Door")
    );
    assert_eq!(
        app.world().resource::<CommandHistory>().undo_stack.len(),
        entries + 1
    );
}

/// Where the pointer goes to land on `entity`, in window pixels.
fn pointer_at(app: &App, entity: Entity) -> Vec2 {
    use bevy::ui::UiGlobalTransform;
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

/// An outliner showing a node named `name`, with the editor's per-frame passes
/// running.
fn editing_outliner_app(name: &str) -> (App, Entity, Entity) {
    let (mut app, panel, _) = outliner_app();
    app.world_mut()
        .resource_mut::<NextState<jackdaw::AppState>>()
        .set(jackdaw::AppState::Editor);
    let node = app
        .world_mut()
        .spawn((Name::new(name.to_string()), Node::default()))
        .id();
    jackdaw::scene_io::register_entity_in_ast(app.world_mut(), node);
    settle(&mut app);
    (app, panel, node)
}

/// Right-click the row of `node` and choose the entry whose action is `action`.
fn choose_from_row_menu(app: &mut App, panel: Entity, node: Entity, action: &str) {
    use jackdaw_widgets::context_menu::ContextMenuItem;
    use jackdaw_widgets::tree_view::TreeRowContent;

    let row = app
        .world()
        .resource::<TreeIndex>()
        .get(panel, node)
        .expect("the node has a row");
    let content = app
        .world()
        .get::<Children>(row)
        .expect("a row has children")
        .iter()
        .find(|&child| app.world().get::<TreeRowContent>(child).is_some())
        .expect("a row has content");
    let at = pointer_at(app, content);
    run(
        app,
        &format!(
            "input.pointer x={} y={} action=click button=secondary",
            at.x, at.y
        ),
    );

    let item = app
        .world_mut()
        .query::<(Entity, &ContextMenuItem)>()
        .iter(app.world())
        .find_map(|(entity, item)| (item.action == action).then_some(entity))
        .unwrap_or_else(|| panic!("the row menu offers `{action}`"));
    let at = pointer_at(app, item);
    run(
        app,
        &format!("input.pointer x={} y={} action=click", at.x, at.y),
    );
}

/// No context menu is left open or standing.
fn assert_menu_closed(app: &mut App) {
    use jackdaw_widgets::context_menu::{ContextMenu, ContextMenuState};

    assert_eq!(
        app.world().resource::<ContextMenuState>().menu_entity,
        None,
        "the menu is closed",
    );
    assert_eq!(
        app.world_mut()
            .query_filtered::<Entity, With<ContextMenu>>()
            .iter(app.world())
            .count(),
        0,
        "and gone",
    );
}

/// Rename from a row's context menu opens the entry on that row with the
/// keyboard on it, as F2 does.
#[test]
fn rename_from_the_row_menu_opens_a_focused_entry() {
    use jackdaw_feathers::text_edit::EditorTextEdit;

    let (mut app, panel, node) = editing_outliner_app("Lantern");
    choose_from_row_menu(&mut app, panel, node, "hierarchy.rename");

    assert_menu_closed(&mut app);
    assert!(entry_open(&mut app), "the entry is open");
    let row = app
        .world()
        .resource::<TreeIndex>()
        .get(panel, node)
        .expect("the renamed node has a row");
    let field = descendants(app.world(), row)
        .into_iter()
        .find(|&e| app.world().get::<EditorTextEdit>(e).is_some())
        .expect("the row holds the entry's editable field");
    assert_eq!(
        app.world()
            .resource::<bevy::input_focus::InputFocus>()
            .get(),
        Some(field),
        "and the keyboard is on it",
    );
}

/// Duplicate from a row's context menu closes the menu and copies the node.
#[test]
fn duplicate_from_the_row_menu_copies_the_node() {
    let (mut app, panel, node) = editing_outliner_app("Lantern");
    let lanterns = |app: &mut App| {
        app.world_mut()
            .query::<&Name>()
            .iter(app.world())
            .filter(|name| name.as_str().starts_with("Lantern"))
            .count()
    };
    let before = lanterns(&mut app);

    choose_from_row_menu(&mut app, panel, node, "hierarchy.duplicate");

    assert_menu_closed(&mut app);
    assert_eq!(lanterns(&mut app), before + 1, "the node was copied");
}

//! The outliner driven the way the user drives it: the header holds the filter,
//! the funnel menu and the Add Entity button in one row, the funnel menu shows
//! every entity, the Add button opens the picker, a clicked row is filled with
//! the theme's selection and a bar on the left, the lock shows on hover or once
//! set, and the eye hides the entity.

use crate::util::{self, OperatorResultExt as _};

use bevy::feathers::theme::UiTheme;
use bevy::feathers::tokens as feathers_tokens;
use bevy::math::DVec2;
use bevy::picking::hover::HoverMap;
use bevy::prelude::*;
use bevy::ui::{Checked, ComputedNode, InteractionDisabled, ScrollPosition, UiGlobalTransform};
use bevy::window::{PrimaryWindow, RawCursorMoved, WindowEvent, WindowResolution};
use jackdaw::add_entity_picker::{AddEntityButton, AddEntityPicker};
use jackdaw::hierarchy::{
    HierarchyPanel, HierarchyShowAll, HierarchyShowAllEntry, HierarchyTreeContainer,
    OutlinerFilterMenuButton, OutlinerHeader,
};
use jackdaw::layout::HierarchyFilter;
use jackdaw::test_input::SyntheticInput;
use jackdaw_feathers::icons::Icon;
use jackdaw_feathers::tooltip::Tooltip;
use jackdaw_feathers::tree_view::{TreeRowHovered, tree_row_height};
use jackdaw_widgets::tree_view::{
    TreeIndex, TreeNodeExpanded, TreeRowContent, TreeRowLockToggle, TreeRowVisibilityToggle,
};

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

fn rect(app: &App, entity: Entity) -> Rect {
    let computed = app.world().get::<ComputedNode>(entity).expect("laid out");
    let size = computed.size() * computed.inverse_scale_factor();
    Rect::from_center_size(center_of(app, entity), size)
}

fn window_size(app: &mut App) -> Vec2 {
    let window = app
        .world_mut()
        .query_filtered::<&Window, With<PrimaryWindow>>()
        .single(app.world())
        .expect("a primary window");
    Vec2::new(window.width(), window.height())
}

fn pointer(app: &mut App, at: Vec2, action: &str) {
    run(
        app,
        &format!("input.pointer x={} y={} action={action}", at.x, at.y),
    );
}

fn click(app: &mut App, entity: Entity) {
    let at = center_of(app, entity);
    pointer(app, at, "click");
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
        .unwrap_or_else(|| panic!("a {} under the root", std::any::type_name::<C>()))
}

fn single<C: Component>(app: &mut App) -> Entity {
    app.world_mut()
        .query_filtered::<Entity, With<C>>()
        .single(app.world())
        .unwrap_or_else(|_| panic!("one {}", std::any::type_name::<C>()))
}

/// The editor with its outliner open and one named scene node, "Crate".
/// Returns the app and the node.
fn outliner() -> (App, Entity) {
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
    app.world_mut()
        .resource_mut::<NextState<jackdaw::AppState>>()
        .set(jackdaw::AppState::Editor);
    settle(&mut app);
    let node = app
        .world_mut()
        .spawn((
            Name::new("Crate"),
            Transform::default(),
            Visibility::default(),
        ))
        .id();
    jackdaw::scene_io::register_entity_in_ast(app.world_mut(), node);
    settle(&mut app);
    (app, node)
}

/// The label line of `source`'s row in the outliner.
fn row_content(app: &mut App, source: Entity) -> Entity {
    let panel = single::<HierarchyTreeContainer>(app);
    let row = app
        .world()
        .resource::<TreeIndex>()
        .get(panel, source)
        .expect("the outliner shows a row for the node");
    app.world()
        .get::<Children>(row)
        .and_then(|children| {
            children
                .iter()
                .find(|&child| app.world().get::<TreeRowContent>(child).is_some())
        })
        .expect("the row is built")
}

fn selected(app: &App) -> Vec<Entity> {
    app.world()
        .resource::<jackdaw::selection::Selection>()
        .entities
        .clone()
}

fn fill(app: &App, content: Entity) -> Color {
    app.world()
        .get::<BackgroundColor>(content)
        .expect("a row paints a fill")
        .0
}

fn hovered(app: &App, content: Entity) -> bool {
    app.world().get::<TreeRowHovered>(content).is_some()
}

fn lock_shown(app: &App, content: Entity) -> bool {
    let lock = descendant_with::<TreeRowLockToggle>(app, content);
    app.world().get::<Visibility>(lock) != Some(&Visibility::Hidden)
}

/// A named scene node under `parent`, or at the top when `parent` is `None`.
fn authored(app: &mut App, name: &str, parent: Option<Entity>) -> Entity {
    let mut entity = app.world_mut().spawn((
        Name::new(name.to_string()),
        Transform::default(),
        Visibility::default(),
    ));
    if let Some(parent) = parent {
        entity.insert(ChildOf(parent));
    }
    let entity = entity.id();
    jackdaw::scene_io::register_entity_in_ast(app.world_mut(), entity);
    entity
}

fn row_of(app: &mut App, source: Entity) -> Entity {
    let panel = single::<HierarchyTreeContainer>(app);
    app.world()
        .resource::<TreeIndex>()
        .get(panel, source)
        .expect("the outliner shows a row for the node")
}

/// Open `source`'s row, the state its chevron leaves behind.
fn expand(app: &mut App, source: Entity) {
    let row = row_of(app, source);
    app.world_mut()
        .entity_mut(row)
        .insert(TreeNodeExpanded(true));
    settle(app);
}

/// Move the pointer to `at` one frame at a time until picking finds any of
/// `targets` under it, and return everything it found in that first frame.
fn move_cursor_until_hit(app: &mut App, at: Vec2, targets: &[Entity]) -> Vec<Entity> {
    let window = app
        .world_mut()
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(app.world())
        .expect("a primary window");
    let scale = app
        .world()
        .get::<Window>(window)
        .map_or(1.0, |window| f64::from(window.resolution.scale_factor()));
    app.world_mut()
        .write_message(WindowEvent::CursorMoved(RawCursorMoved {
            window,
            physical_position: DVec2::new(f64::from(at.x), f64::from(at.y)) * scale,
        }));
    for _ in 0..8 {
        app.update();
        let hits: Vec<Entity> = app
            .world()
            .resource::<HoverMap>()
            .values()
            .flat_map(|hits| hits.keys().copied())
            .collect();
        if hits.iter().any(|hit| targets.contains(hit)) {
            return hits;
        }
    }
    panic!("picking never found the row under {at:?}");
}

fn theme_color(app: &App, token: &bevy::feathers::theme::ThemeToken) -> Color {
    app.world().resource::<UiTheme>().color(token)
}

fn glyph(app: &App, button: Entity) -> String {
    let text = descendant_with::<Text>(app, button);
    app.world()
        .get::<Text>(text)
        .expect("the glyph is text")
        .0
        .clone()
}

#[test]
fn the_header_lays_out_the_filter_then_the_funnel_then_the_add_button_in_one_row() {
    let (mut app, _) = outliner();
    let header = single::<OutlinerHeader>(&mut app);
    let filter = single::<HierarchyFilter>(&mut app);
    let funnel = single::<OutlinerFilterMenuButton>(&mut app);
    let add = single::<AddEntityButton>(&mut app);
    for part in [filter, funnel, add] {
        assert!(
            descendants(&app, header).contains(&part),
            "every control sits in the header"
        );
    }

    let (filter, funnel, add) = (rect(&app, filter), rect(&app, funnel), rect(&app, add));
    assert!(
        filter.max.x <= funnel.min.x + 0.5,
        "the funnel follows the filter: {filter:?} then {funnel:?}"
    );
    assert!(
        funnel.max.x <= add.min.x + 0.5,
        "the add button follows the funnel: {funnel:?} then {add:?}"
    );
    for other in [funnel, add] {
        assert!(
            (other.center().y - filter.center().y).abs() < 2.0,
            "one row: {filter:?} and {other:?}"
        );
    }
    assert!(
        filter.width() > funnel.width() + add.width(),
        "the filter takes the room the buttons leave"
    );
}

#[test]
fn the_funnel_menu_opens_inside_the_window_and_its_entry_shows_every_entity() {
    let (mut app, _) = outliner();
    let unnamed = app
        .world_mut()
        .spawn((Transform::default(), Visibility::default()))
        .id();
    jackdaw::scene_io::register_entity_in_ast(app.world_mut(), unnamed);
    settle(&mut app);
    let panel = single::<HierarchyTreeContainer>(&mut app);
    assert!(!app.world().resource::<HierarchyShowAll>().0);
    assert!(
        app.world()
            .resource::<TreeIndex>()
            .get(panel, unnamed)
            .is_none(),
        "an unnamed entity is left out by default"
    );

    let funnel = single::<OutlinerFilterMenuButton>(&mut app);
    let entry = single::<HierarchyShowAllEntry>(&mut app);
    let popup = app
        .world()
        .get::<ChildOf>(entry)
        .map(ChildOf::parent)
        .expect("the entry sits in the popup");
    click(&mut app, funnel);
    assert_eq!(
        app.world().get::<Visibility>(popup),
        Some(&Visibility::Visible),
        "the funnel opens the menu"
    );
    let window = window_size(&mut app);
    let shown_at = rect(&app, popup);
    assert!(
        shown_at.min.x >= 0.0
            && shown_at.min.y >= 0.0
            && shown_at.max.x <= window.x
            && shown_at.max.y <= window.y,
        "the menu opens inside the window: {shown_at:?} in {window:?}"
    );

    click(&mut app, entry);
    assert!(
        app.world().resource::<HierarchyShowAll>().0,
        "the entry shows every entity"
    );
    assert!(app.world().get::<Checked>(entry).is_some());
    let panel = single::<HierarchyTreeContainer>(&mut app);
    assert!(
        app.world()
            .resource::<TreeIndex>()
            .get(panel, unnamed)
            .is_some(),
        "the unnamed entity has a row"
    );

    click(&mut app, funnel);
    click(&mut app, entry);
    assert!(
        !app.world().resource::<HierarchyShowAll>().0,
        "choosing it again shows the named entities alone"
    );
    assert!(app.world().get::<Checked>(entry).is_none());
}

#[test]
fn the_add_button_opens_the_add_entity_picker() {
    let (mut app, _) = outliner();
    let add = single::<AddEntityButton>(&mut app);
    click(&mut app, add);
    let pickers = app
        .world_mut()
        .query_filtered::<(), With<AddEntityPicker>>()
        .iter(app.world())
        .count();
    assert_eq!(pickers, 1, "the button opens the Add Entity picker");
}

#[test]
fn a_clicked_row_is_filled_with_the_theme_selection_and_a_bar_on_the_left() {
    let (mut app, node) = outliner();
    let content = row_content(&mut app, node);
    click(&mut app, content);
    assert_eq!(
        app.world()
            .resource::<jackdaw::selection::Selection>()
            .entities,
        vec![node],
        "the click selects the node"
    );

    let fill = app
        .world()
        .get::<BackgroundColor>(content)
        .expect("a row paints a fill")
        .0;
    assert_eq!(
        fill,
        theme_color(&app, &feathers_tokens::TREE_ROW_BG_SELECTED)
    );
    let border = app
        .world()
        .get::<BorderColor>(content)
        .expect("a row paints a bar");
    assert_eq!(
        border.left,
        theme_color(&app, &feathers_tokens::TREE_GUIDE_SELECTED)
    );
    let bar = app.world().get::<Node>(content).expect("a row is a node");
    assert!(
        matches!(bar.border.left, Val::Px(width) if width > 0.0),
        "the bar has width"
    );
    assert_eq!(bar.border.top, Val::ZERO, "and nothing else is outlined");
    assert_eq!(bar.border.right, Val::ZERO);
}

#[test]
fn the_lock_shows_on_hover_and_once_set_and_clicking_it_locks() {
    let (mut app, node) = outliner();
    let content = row_content(&mut app, node);
    let lock = descendant_with::<TreeRowLockToggle>(&app, content);
    let shown = |app: &App| app.world().get::<Visibility>(lock) != Some(&Visibility::Hidden);
    let away = Vec2::new(800.0, 500.0);
    pointer(&mut app, away, "move");
    assert!(
        !shown(&app),
        "an unlocked row away from the pointer has no lock"
    );

    let at = center_of(&app, lock);
    pointer(&mut app, at, "move");
    assert!(shown(&app), "hovering the row shows the lock");
    pointer(&mut app, away, "move");
    assert!(!shown(&app), "and leaving it hides the lock again");

    pointer(&mut app, at, "move");
    pointer(&mut app, at, "click");
    assert!(
        app.world()
            .get::<jackdaw_scene_types::Locked>(node)
            .is_some(),
        "clicking the lock locks the node"
    );
    assert_eq!(glyph(&app, lock), String::from(Icon::Lock.unicode()));
    assert!(
        selected(&app).is_empty(),
        "the lock does not select the row"
    );
    pointer(&mut app, away, "move");
    assert!(shown(&app), "a locked row keeps its lock shown");
}

#[test]
fn the_eye_hides_and_shows_the_entity() {
    let (mut app, node) = outliner();
    let content = row_content(&mut app, node);
    let eye = descendant_with::<TreeRowVisibilityToggle>(&app, content);
    let lock = descendant_with::<TreeRowLockToggle>(&app, content);
    assert!(
        rect(&app, lock).max.x <= rect(&app, eye).min.x + 0.5,
        "the lock sits left of the eye"
    );

    click(&mut app, eye);
    assert_eq!(
        app.world().get::<Visibility>(node),
        Some(&Visibility::Hidden),
        "the eye hides the entity"
    );
    assert_eq!(glyph(&app, eye), String::from(Icon::EyeOff.unicode()));
    assert!(
        app.world()
            .resource::<jackdaw::selection::Selection>()
            .entities
            .is_empty(),
        "the eye does not select the row"
    );

    click(&mut app, eye);
    assert_ne!(
        app.world().get::<Visibility>(node),
        Some(&Visibility::Hidden),
        "a second click shows it again"
    );
    assert_eq!(glyph(&app, eye), String::from(Icon::Eye.unicode()));
}

#[test]
fn the_funnel_says_what_it_holds() {
    let (mut app, _) = outliner();
    let funnel = single::<OutlinerFilterMenuButton>(&mut app);
    let tooltip = app
        .world()
        .get::<Tooltip>(funnel)
        .expect("the funnel has a tooltip");
    assert_eq!(tooltip.title, "Filter options");
    assert!(!tooltip.description.is_empty());
}

#[test]
fn the_menu_check_mark_follows_show_all_when_the_operator_runs() {
    let (mut app, _) = outliner();
    let entry = single::<HierarchyShowAllEntry>(&mut app);
    assert!(app.world().get::<Checked>(entry).is_none());
    run(&mut app, "hierarchy.toggle_show_all");
    assert!(app.world().resource::<HierarchyShowAll>().0);
    assert!(
        app.world().get::<Checked>(entry).is_some(),
        "the entry is checked once every entity shows"
    );
    run(&mut app, "hierarchy.toggle_show_all");
    assert!(app.world().get::<Checked>(entry).is_none());
}

#[test]
fn a_narrow_outliner_keeps_the_funnel_and_add_button_inside_it() {
    let (mut app, _) = outliner();
    let panel = single::<HierarchyPanel>(&mut app);
    {
        let mut node = app
            .world_mut()
            .get_mut::<Node>(panel)
            .expect("the outliner is a node");
        node.width = px(114);
        node.max_width = px(114);
        node.flex_grow = 0.0;
    }
    settle(&mut app);
    let pane = rect(&app, panel);
    assert!(
        (pane.width() - 114.0).abs() < 0.5,
        "the outliner is at its narrowest: {pane:?}"
    );
    let filter = single::<HierarchyFilter>(&mut app);
    let funnel = single::<OutlinerFilterMenuButton>(&mut app);
    let add = single::<AddEntityButton>(&mut app);
    let (filter, funnel, add) = (rect(&app, filter), rect(&app, funnel), rect(&app, add));
    for button in [funnel, add] {
        assert!(
            button.min.x >= pane.min.x - 0.5 && button.max.x <= pane.max.x + 0.5,
            "{button:?} sits inside {pane:?}"
        );
        assert!(
            button.min.x >= filter.max.x - 0.5,
            "{button:?} does not overlap the filter {filter:?}"
        );
    }
    assert!(funnel.max.x <= add.min.x + 0.5);
}

#[test]
fn the_add_button_stays_available_while_the_filter_has_focus_and_in_edit_mode() {
    let (mut app, _) = outliner();
    let add = single::<AddEntityButton>(&mut app);
    let filter = single::<HierarchyFilter>(&mut app);
    let field = descendants(&app, filter)
        .into_iter()
        .find(|&entity| {
            app.world()
                .get::<bevy::text::EditableText>(entity)
                .is_some()
        })
        .expect("the filter holds a text field");
    app.world_mut()
        .resource_mut::<bevy::input_focus::InputFocus>()
        .set(field, bevy::input_focus::FocusCause::Pressed);
    *app.world_mut().resource_mut::<jackdaw::brush::EditMode>() =
        jackdaw::brush::EditMode::BrushEdit(jackdaw::brush::BrushEditMode::Face);
    settle(&mut app);
    assert!(
        app.world().get::<InteractionDisabled>(add).is_none(),
        "the add button is not grayed out"
    );

    app.world_mut()
        .resource_mut::<bevy::input_focus::InputFocus>()
        .clear();
    *app.world_mut().resource_mut::<jackdaw::brush::EditMode>() = jackdaw::brush::EditMode::Object;
    settle(&mut app);
    click(&mut app, add);
    let pickers = app
        .world_mut()
        .query_filtered::<(), With<AddEntityPicker>>()
        .iter(app.world())
        .count();
    assert_eq!(pickers, 1, "the button opens the Add Entity picker");
}

#[test]
fn operator_buttons_follow_focus_leaving_a_text_field() {
    let (mut app, _) = outliner();
    let button = app
        .world_mut()
        .spawn((
            Node::default(),
            bevy::feathers::controls::FeathersButton,
            jackdaw_feathers::button::ButtonOperatorCall::new("entity.add_picker"),
        ))
        .id();
    let filter = single::<HierarchyFilter>(&mut app);
    let field = descendants(&app, filter)
        .into_iter()
        .find(|&entity| {
            app.world()
                .get::<bevy::text::EditableText>(entity)
                .is_some()
        })
        .expect("the filter holds a text field");
    app.world_mut()
        .resource_mut::<bevy::input_focus::InputFocus>()
        .set(field, bevy::input_focus::FocusCause::Pressed);
    settle(&mut app);
    assert!(
        app.world().get::<InteractionDisabled>(button).is_some(),
        "a chord operator is refused while the filter has focus"
    );
    app.world_mut()
        .resource_mut::<bevy::input_focus::InputFocus>()
        .clear();
    settle(&mut app);
    assert!(
        app.world().get::<InteractionDisabled>(button).is_none(),
        "and is available again once focus leaves"
    );
}

#[test]
fn the_edges_of_the_lock_and_eye_take_the_click() {
    let (mut app, node) = outliner();
    let content = row_content(&mut app, node);
    let eye = descendant_with::<TreeRowVisibilityToggle>(&app, content);
    let lock = descendant_with::<TreeRowLockToggle>(&app, content);

    let at = rect(&app, eye);
    pointer(&mut app, Vec2::new(at.center().x, at.min.y + 1.0), "click");
    assert_eq!(
        app.world().get::<Visibility>(node),
        Some(&Visibility::Hidden),
        "the top edge of the eye hides the entity"
    );
    pointer(&mut app, Vec2::new(at.center().x, at.max.y - 1.0), "click");
    assert_ne!(
        app.world().get::<Visibility>(node),
        Some(&Visibility::Hidden),
        "the bottom edge of the eye shows it again"
    );

    let at = rect(&app, lock);
    pointer(&mut app, Vec2::new(at.center().x, at.min.y + 1.0), "move");
    pointer(&mut app, Vec2::new(at.center().x, at.min.y + 1.0), "click");
    assert!(
        app.world()
            .get::<jackdaw_scene_types::Locked>(node)
            .is_some(),
        "the top edge of the lock locks the node"
    );
    pointer(&mut app, Vec2::new(at.center().x, at.max.y - 1.0), "click");
    assert!(
        app.world()
            .get::<jackdaw_scene_types::Locked>(node)
            .is_none(),
        "the bottom edge of the lock of a locked, hovered row unlocks it"
    );
    assert!(selected(&app).is_empty(), "none of these clicks selects");
}

#[test]
fn a_hidden_lock_takes_no_hit_and_the_pointer_lands_on_the_row() {
    let (mut app, node) = outliner();
    let content = row_content(&mut app, node);
    let lock = descendant_with::<TreeRowLockToggle>(&app, content);
    let at = center_of(&app, lock);
    pointer(&mut app, Vec2::new(800.0, 500.0), "move");
    assert!(!lock_shown(&app, content));

    let row_parts = descendants(&app, content);
    let first_hits = move_cursor_until_hit(&mut app, at, &row_parts);
    assert!(
        !first_hits.contains(&lock)
            && !first_hits
                .iter()
                .any(|hit| descendants(&app, lock).contains(hit)),
        "the hidden lock is not under the pointer: {first_hits:?}"
    );
    assert!(
        first_hits.contains(&content),
        "the row's label line is: {first_hits:?}"
    );
    assert!(
        lock_shown(&app, content),
        "and hovering the row shows the lock"
    );
}

#[test]
fn a_hovered_row_is_filled_with_the_theme_hover() {
    let (mut app, node) = outliner();
    let content = row_content(&mut app, node);
    let label = descendant_with::<jackdaw_widgets::tree_view::TreeRowLabel>(&app, content);
    let at = center_of(&app, label);
    pointer(&mut app, at, "move");
    assert!(hovered(&app, content));
    assert_eq!(
        fill(&app, content),
        theme_color(&app, &feathers_tokens::LISTROW_BG_HOVER)
    );
    pointer(&mut app, Vec2::new(800.0, 500.0), "move");
    assert!(!hovered(&app, content));
    assert_eq!(
        fill(&app, content),
        theme_color(&app, &feathers_tokens::LISTROW_BG)
    );
}

#[test]
fn the_bottom_of_an_open_rows_last_child_hovers_the_child() {
    let (mut app, _) = outliner();
    let shelf = authored(&mut app, "Shelf", None);
    let first = authored(&mut app, "Jar", Some(shelf));
    let last = authored(&mut app, "Tin", Some(shelf));
    settle(&mut app);
    expand(&mut app, shelf);
    let shelf_line = row_content(&mut app, shelf);
    let first_line = row_content(&mut app, first);
    let last_line = row_content(&mut app, last);
    let label = descendant_with::<jackdaw_widgets::tree_view::TreeRowLabel>(&app, last_line);
    let at = Vec2::new(center_of(&app, label).x, rect(&app, last_line).max.y - 2.0);

    pointer(&mut app, at, "move");
    assert!(
        hovered(&app, last_line),
        "the child under the pointer is hovered"
    );
    assert!(!hovered(&app, shelf_line), "its parent is not");
    assert!(!hovered(&app, first_line));
    assert_eq!(
        fill(&app, last_line),
        theme_color(&app, &feathers_tokens::LISTROW_BG_HOVER)
    );
    assert_eq!(
        fill(&app, shelf_line),
        theme_color(&app, &feathers_tokens::LISTROW_BG)
    );
    assert!(lock_shown(&app, last_line));
    assert!(
        !lock_shown(&app, shelf_line),
        "the parent's lock stays hidden"
    );

    pointer(&mut app, Vec2::new(800.0, 900.0), "move");
    assert!(
        !hovered(&app, last_line),
        "leaving the strip unhovers the child"
    );
    assert!(!lock_shown(&app, last_line));
}

#[test]
fn every_row_of_a_multi_selection_is_filled() {
    let (mut app, crate_node) = outliner();
    let barrel = authored(&mut app, "Barrel", None);
    settle(&mut app);
    let crate_line = row_content(&mut app, crate_node);
    let barrel_line = row_content(&mut app, barrel);
    click(&mut app, crate_line);
    let at = center_of(&app, barrel_line);
    pointer(&mut app, at, "click mods=ctrl");
    let mut chosen = selected(&app);
    chosen.sort();
    let mut wanted = vec![crate_node, barrel];
    wanted.sort();
    assert_eq!(chosen, wanted, "ctrl-click adds the second row");
    let selection = theme_color(&app, &feathers_tokens::TREE_ROW_BG_SELECTED);
    assert_eq!(fill(&app, crate_line), selection);
    assert_eq!(fill(&app, barrel_line), selection);
}

#[test]
fn a_selected_row_scrolled_out_and_back_is_still_filled() {
    let (mut app, node) = outliner();
    for index in 0..300 {
        authored(&mut app, &format!("Node {index:04}"), None);
    }
    settle(&mut app);
    let content = row_content(&mut app, node);
    click(&mut app, content);
    assert_eq!(selected(&app), vec![node]);

    let panel = single::<HierarchyTreeContainer>(&mut app);
    for y in [280.0 * tree_row_height(), 0.0] {
        app.world_mut()
            .get_mut::<ScrollPosition>(panel)
            .expect("the outliner scrolls")
            .y = y;
        settle(&mut app);
    }
    let content = row_content(&mut app, node);
    assert_eq!(
        fill(&app, content),
        theme_color(&app, &feathers_tokens::TREE_ROW_BG_SELECTED),
        "the row built again is filled"
    );
}

#[test]
fn a_theme_change_repaints_the_rows() {
    let (mut app, node) = outliner();
    let content = row_content(&mut app, node);
    click(&mut app, content);
    let changed = Color::srgb(0.9, 0.1, 0.2);
    {
        let mut theme = app.world_mut().resource_mut::<UiTheme>();
        let props = &mut theme.0;
        let semantic = props
            .token_assignments
            .get(&feathers_tokens::TREE_ROW_BG_SELECTED)
            .cloned()
            .expect("the theme assigns the selection fill");
        props.semantic_base.insert(semantic, changed);
        props.semantic_overrides.clear();
    }
    settle(&mut app);
    assert_eq!(
        fill(&app, content),
        theme_color(&app, &feathers_tokens::TREE_ROW_BG_SELECTED)
    );
    assert_eq!(fill(&app, content), changed);
}

#[test]
fn a_drag_over_a_selected_row_tints_it_over_hover_and_selection() {
    let (mut app, crate_node) = outliner();
    let barrel = authored(&mut app, "Barrel", None);
    settle(&mut app);
    let crate_line = row_content(&mut app, crate_node);
    let barrel_line = row_content(&mut app, barrel);
    click(&mut app, barrel_line);
    assert_eq!(selected(&app), vec![barrel]);

    let from = center_of(&app, crate_line);
    let barrel_label =
        descendant_with::<jackdaw_widgets::tree_view::TreeRowLabel>(&app, barrel_line);
    let over = center_of(&app, barrel_label);
    pointer(&mut app, from, "move");
    pointer(&mut app, from, "press");
    let line_center = center_of(&app, barrel_line);
    pointer(&mut app, line_center, "move");
    pointer(&mut app, over, "move");
    assert_eq!(
        fill(&app, barrel_line),
        jackdaw_feathers::tokens::DROP_TARGET_BG,
        "the drop tint wins while the drag is over the row"
    );
    run(&mut app, "input.key key=Escape");
    assert_eq!(
        fill(&app, barrel_line),
        theme_color(&app, &feathers_tokens::TREE_ROW_BG_SELECTED),
        "calling the drag off paints the selection back"
    );
    pointer(&mut app, over, "release");
}

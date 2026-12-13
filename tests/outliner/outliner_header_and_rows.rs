//! The outliner driven the way the user drives it: the header holds the filter,
//! the funnel menu and the Add Entity button in one row, the funnel menu shows
//! every entity, the Add button opens the picker, a clicked row is filled with
//! the theme's selection and a bar on the left, the lock shows on hover or once
//! set, and the eye hides the entity.

use crate::util::{self, OperatorResultExt as _};

use bevy::feathers::theme::UiTheme;
use bevy::feathers::tokens as feathers_tokens;
use bevy::prelude::*;
use bevy::ui::{Checked, ComputedNode, UiGlobalTransform};
use bevy::window::{PrimaryWindow, WindowResolution};
use jackdaw::add_entity_picker::{AddEntityButton, AddEntityPicker};
use jackdaw::hierarchy::{
    HierarchyShowAll, HierarchyShowAllEntry, HierarchyTreeContainer, OutlinerFilterMenuButton,
    OutlinerHeader,
};
use jackdaw::layout::HierarchyFilter;
use jackdaw::test_input::SyntheticInput;
use jackdaw_feathers::icons::Icon;
use jackdaw_widgets::tree_view::{
    TreeIndex, TreeRowContent, TreeRowLockToggle, TreeRowVisibilityToggle,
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
    descendant_with::<TreeRowContent>(app, row)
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

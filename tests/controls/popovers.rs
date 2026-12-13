//! Popovers and tooltips.
//!
//! A popover is placed by `bevy_ui_widgets`: it hangs off what it points
//! at and the widget picks the first placement with room. The editor supplies
//! the frame, the header, the dismissal and the order placements are tried in.

use crate::util;
use crate::util::OperatorResultExt as _;

use bevy::prelude::*;
use bevy::ui::{ComputedUiRenderTargetInfo, UiGlobalTransform};
use bevy::ui_widgets::popover::{Popover, PopoverAlign, PopoverAnchor, PopoverSide};

use jackdaw::test_input::SyntheticInput;
use jackdaw_feathers::popover::{PopoverProps, popover};
use jackdaw_feathers::tooltip::{Tooltip, TooltipPopover};

/// A popover carries the widget's placement component and is parented to
/// its anchor, which is the rectangle the widget places it against.
#[test]
fn a_popover_is_placed_by_the_widget_against_its_anchor() {
    let mut app = util::editor_test_app();

    let anchor = app.world_mut().spawn(Node::default()).id();
    let popover_entity = app
        .world_mut()
        .spawn(popover(
            PopoverProps::new(anchor).with_placement(PopoverSide::Right, PopoverAlign::Start),
        ))
        .id();
    app.update();
    app.update();

    let placement = app
        .world()
        .get::<Popover>(popover_entity)
        .expect("the popover is placed by the widget");
    let order: Vec<_> = placement
        .positions
        .iter()
        .map(|position| (position.side, position.align))
        .collect();
    assert_eq!(
        order.first(),
        Some(&(PopoverSide::Right, PopoverAlign::Start)),
        "the placement asked for is offered first",
    );
    assert_eq!(
        order.get(1),
        Some(&(PopoverSide::Left, PopoverAlign::Start)),
        "with the mirror offered next",
    );
    assert!(
        order.contains(&(PopoverSide::Right, PopoverAlign::End)),
        "and the other alignments after that",
    );

    assert_eq!(
        app.world()
            .get::<ChildOf>(popover_entity)
            .map(ChildOf::parent),
        Some(anchor),
        "and it hangs off the anchor it points at",
    );
}

/// A popover asked for at a free position is placed against that point.
#[test]
fn a_popover_asked_for_at_a_position_is_anchored_there() {
    let mut app = util::editor_test_app();

    let anchor = app.world_mut().spawn(Node::default()).id();
    let popover_entity = app
        .world_mut()
        .spawn(popover(
            PopoverProps::new(anchor).with_position(Vec2::new(120.0, 48.0)),
        ))
        .id();
    app.update();
    app.update();

    assert_eq!(
        app.world().get::<PopoverAnchor>(popover_entity),
        Some(&PopoverAnchor::Point(Vec2::new(120.0, 48.0))),
    );
    assert_eq!(
        app.world()
            .get::<ChildOf>(popover_entity)
            .map(ChildOf::parent),
        Some(anchor),
        "and it still hangs off its anchor, which it closes with",
    );
}

/// An editor and the size of the window its UI draws into, in UI logical
/// pixels.
fn sized_app() -> (App, Vec2) {
    let mut app = util::editor_test_app();
    let probe = app.world_mut().spawn(Node::default()).id();
    app.update();
    let window = app
        .world()
        .get::<ComputedUiRenderTargetInfo>(probe)
        .expect("the UI draws into the window")
        .logical_size();
    app.world_mut().entity_mut(probe).despawn();
    (app, window)
}

/// A control of `size` at `at` in the window, measured from its top left.
fn spawn_control(app: &mut App, at: Vec2, size: Vec2) -> Entity {
    app.world_mut()
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                left: px(at.x),
                top: px(at.y),
                width: px(size.x),
                height: px(size.y),
                ..default()
            },
            BackgroundColor(Color::NONE),
        ))
        .id()
}

/// The rectangle `entity` is drawn in, and the window it is drawn into, in
/// UI logical pixels.
fn drawn_rect(app: &App, entity: Entity) -> (Rect, Rect) {
    let world = app.world();
    let computed = world
        .get::<ComputedNode>(entity)
        .expect("the popover is laid out");
    let transform = world
        .get::<UiGlobalTransform>(entity)
        .expect("the popover is placed");
    let target = world
        .get::<ComputedUiRenderTargetInfo>(entity)
        .expect("the popover draws into a window");
    let scale = computed.inverse_scale_factor();
    (
        Rect::from_center_size(transform.translation * scale, computed.size() * scale),
        Rect::from_corners(Vec2::ZERO, target.logical_size()),
    )
}

fn assert_inside_window(app: &App, entity: Entity, what: &str) {
    let (rect, window) = drawn_rect(app, entity);
    assert!(
        rect.width() > 0.0 && rect.height() > 0.0,
        "{what} has a size"
    );
    assert!(
        rect.min.x >= window.min.x - 0.5
            && rect.min.y >= window.min.y - 0.5
            && rect.max.x <= window.max.x + 0.5
            && rect.max.y <= window.max.y + 0.5,
        "{what} at {rect:?} is inside the window {window:?}",
    );
}

/// A popover opened from a control in any corner of the window stays inside
/// it, whichever side and alignment that takes.
#[test]
fn a_popover_anchored_at_each_corner_stays_in_the_window() {
    let (mut app, window) = sized_app();
    let control = Vec2::new(24.0, 24.0);
    let corners = [
        ("top left", Vec2::ZERO),
        ("top right", Vec2::new(window.x - control.x, 0.0)),
        ("bottom left", Vec2::new(0.0, window.y - control.y)),
        ("bottom right", window - control),
    ];
    let mut popovers = Vec::new();
    for (corner, at) in corners {
        let anchor = spawn_control(&mut app, at, control);
        let popover_entity = app
            .world_mut()
            .spawn(popover(PopoverProps::new(anchor).with_node(Node {
                width: px(240.0),
                height: px(160.0),
                ..default()
            })))
            .id();
        popovers.push((corner, popover_entity));
    }
    for _ in 0..4 {
        app.update();
    }

    for (corner, popover_entity) in popovers {
        assert_inside_window(&app, popover_entity, &format!("the {corner} popover"));
    }
}

fn run(app: &mut App, clause: &str) {
    jackdaw::boot_ops::run_op_clause(app.world_mut(), clause)
        .expect("the clause dispatches")
        .assert_finished();
    for _ in 0..600 {
        app.update();
        if app.world().resource::<SyntheticInput>().is_idle() {
            break;
        }
    }
}

/// Rest the pointer on a control at `at` long enough for its tooltip to show
/// its description, and return the tooltip.
fn rest_on_control_with_tooltip(app: &mut App, at: Vec2) -> Entity {
    let size = Vec2::new(32.0, 24.0);
    let control = spawn_control(app, at, size);
    app.world_mut().entity_mut(control).insert((
        bevy::picking::hover::Hovered::default(),
        Tooltip::title("Apply Material").with_description(
            "Assign the material to every face of the selected brushes, replacing what they \
             had. Faces picked on their own keep their own material.",
        ),
    ));
    util::fixed_frame_clock(app);
    for _ in 0..4 {
        app.update();
    }

    let center = (at + size / 2.0) * app.world().resource::<UiScale>().0;
    run(
        app,
        &format!("input.pointer x={} y={} action=move", center.x, center.y),
    );
    for _ in 0..120 {
        app.update();
    }
    let tooltip = app
        .world_mut()
        .query::<(Entity, &TooltipPopover)>()
        .iter(app.world())
        .find_map(|(entity, tooltip)| (tooltip.target == control).then_some(entity))
        .expect("resting on the control shows its tooltip");
    for _ in 0..4 {
        app.update();
    }
    tooltip
}

/// A tooltip on a control against the right edge of the window moves left of
/// the edge rather than running off it.
#[test]
fn a_tooltip_at_the_right_edge_stays_in_the_window() {
    let (mut app, window) = sized_app();
    let tooltip = rest_on_control_with_tooltip(&mut app, Vec2::new(window.x - 36.0, 300.0));
    assert_inside_window(&app, tooltip, "the tooltip");
}

/// A tooltip on a control against the left edge of the window stays in it.
#[test]
fn a_tooltip_at_the_left_edge_stays_in_the_window() {
    let (mut app, _) = sized_app();
    let tooltip = rest_on_control_with_tooltip(&mut app, Vec2::new(0.0, 300.0));
    assert_inside_window(&app, tooltip, "the tooltip");
}

/// A tooltip on a control against the bottom edge of the window opens above it.
#[test]
fn a_tooltip_at_the_bottom_edge_stays_in_the_window() {
    let (mut app, window) = sized_app();
    let tooltip = rest_on_control_with_tooltip(&mut app, Vec2::new(600.0, window.y - 24.0));
    assert_inside_window(&app, tooltip, "the tooltip");
}

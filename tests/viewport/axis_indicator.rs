//! The axis indicator sits in the viewport's top right corner, at a margin
//! that scales with the viewport, in a large viewport and in a small one.

use crate::util;

use bevy::prelude::*;
use bevy::ui::widget::ViewportNode;
use bevy::ui::{ComputedNode, UiGlobalTransform};
use bevy::window::{PrimaryWindow, WindowResolution};
use jackdaw::viewport::{AxisIndicator, SceneViewport};

/// Where the indicator's center sits, as a fraction of the viewport's width
/// from its left edge and of its height from its top edge.
const EXPECTED_AT: Vec2 = Vec2::new(0.925, 0.1);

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

/// The editor in a 1600x1000 window, settled on its default layout, with a
/// second viewport panel 400 px wide and about 300 px tall. Returns the app and
/// the small panel's root.
fn editor_with_a_small_viewport() -> (App, Entity) {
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
    let small = app
        .world_mut()
        .spawn(Node {
            position_type: PositionType::Absolute,
            width: Val::Px(400.0),
            height: Val::Px(330.0),
            ..default()
        })
        .id();
    jackdaw::viewport::build_viewport_panel(app.world_mut(), small);
    settle(&mut app);
    (app, small)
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

/// The laid-out viewports: the editor's own, and the one under `small`.
fn large_and_small(app: &mut App, small: Entity) -> (Entity, Entity) {
    let viewports: Vec<Entity> = app
        .world_mut()
        .query_filtered::<Entity, With<SceneViewport>>()
        .iter(app.world())
        .filter(|&viewport| {
            app.world()
                .get::<ComputedNode>(viewport)
                .is_some_and(|node| node.size().x > 0.0 && node.size().y > 0.0)
        })
        .collect();
    let small_one = viewports
        .iter()
        .copied()
        .find(|&viewport| inside(app, viewport, small))
        .expect("the small panel lays out a viewport");
    let large_one = viewports
        .iter()
        .copied()
        .find(|&viewport| !inside(app, viewport, small))
        .expect("the editor lays out a viewport");
    (large_one, small_one)
}

/// Where the indicator of `viewport` projects, as a fraction of the viewport's
/// width and height from its top left corner.
fn indicator_at(app: &mut App, viewport: Entity) -> Vec2 {
    let camera = app
        .world()
        .get::<ViewportNode>(viewport)
        .and_then(|node| node.camera)
        .expect("the viewport renders a camera");
    let indicator = app
        .world_mut()
        .query::<(&AxisIndicator, &GlobalTransform)>()
        .iter(app.world())
        .find(|(link, _)| link.camera == camera)
        .map(|(_, transform)| transform.translation())
        .expect("the viewport has an axis indicator");
    let (lens, placed) = (
        app.world().get::<Camera>(camera).expect("a camera"),
        app.world()
            .get::<GlobalTransform>(camera)
            .expect("a placed camera"),
    );
    let size = lens.logical_viewport_size().expect("a sized viewport");
    let at = lens
        .world_to_viewport(placed, indicator)
        .expect("the indicator is in front of the camera");
    at / size
}

/// The X, Y and Z labels at the tips of the indicator of `viewport`.
fn labels(app: &App, viewport: Entity) -> Vec<Entity> {
    let labels: Vec<Entity> = app
        .world()
        .get::<Children>(viewport)
        .map(|children| children.iter().collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .filter(|&child| {
            app.world()
                .get::<Text>(child)
                .is_some_and(|text| ["X", "Y", "Z"].contains(&text.0.as_str()))
        })
        .collect();
    assert_eq!(labels.len(), 3, "the indicator labels its three axes");
    labels
}

#[test]
fn the_axis_indicator_sits_in_the_top_right_of_a_large_and_a_small_viewport() {
    let (mut app, small) = editor_with_a_small_viewport();
    let (large_one, small_one) = large_and_small(&mut app, small);

    for viewport in [large_one, small_one] {
        let area = rect(&app, viewport);
        let at = indicator_at(&mut app, viewport);
        assert!(
            (at - EXPECTED_AT).abs().max_element() <= 0.01,
            "the indicator sits {:.1} px from the right and {:.1} px from the top \
             of a {area:?} viewport, at {at:?} of it",
            (1.0 - at.x) * area.width(),
            at.y * area.height(),
        );

        for label in labels(&app, viewport) {
            let visibility = app.world().get::<Visibility>(label).copied();
            assert_ne!(
                visibility,
                Some(Visibility::Hidden),
                "every axis label is drawn"
            );
            let placed = rect(&app, label);
            assert!(
                placed.min.x >= area.center().x && placed.max.x <= area.max.x,
                "a label lies in the right half of the viewport: {placed:?} in {area:?}",
            );
            assert!(
                placed.min.y >= area.min.y && placed.max.y <= area.center().y,
                "a label lies in the top half of the viewport: {placed:?} in {area:?}",
            );
        }
    }
}

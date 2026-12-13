//! The axis indicator sits in the viewport's top right corner, under the
//! viewport toolbar.

use crate::util;

use bevy::prelude::*;
use bevy::ui::{ComputedNode, UiGlobalTransform};
use bevy::window::{PrimaryWindow, WindowResolution};
use jackdaw::layout::Toolbar;
use jackdaw::viewport::SceneViewport;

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

/// The editor in a 1600x1000 window, settled on its default layout.
fn editor() -> App {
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
    app
}

/// The laid-out 3D viewport, and the X, Y and Z labels at the tips of its
/// axis indicator.
fn viewport_and_labels(app: &mut App) -> (Entity, Vec<Entity>) {
    let viewports: Vec<Entity> = app
        .world_mut()
        .query_filtered::<Entity, With<SceneViewport>>()
        .iter(app.world())
        .collect();
    let viewport = viewports
        .into_iter()
        .find(|&viewport| {
            app.world()
                .get::<ComputedNode>(viewport)
                .is_some_and(|node| node.size().x > 0.0 && node.size().y > 0.0)
        })
        .expect("the editor lays out a viewport");
    let children: Vec<Entity> = app
        .world()
        .get::<Children>(viewport)
        .map(|children| children.iter().collect())
        .unwrap_or_default();
    let labels: Vec<Entity> = children
        .into_iter()
        .filter(|&child| {
            app.world()
                .get::<Text>(child)
                .is_some_and(|text| ["X", "Y", "Z"].contains(&text.0.as_str()))
        })
        .collect();
    assert_eq!(labels.len(), 3, "the indicator labels its three axes");
    (viewport, labels)
}

/// The toolbar of the panel `viewport` sits in: the one sharing its nearest
/// ancestor with a toolbar among its children.
fn toolbar_of(app: &mut App, viewport: Entity) -> Entity {
    let toolbars: Vec<Entity> = app
        .world_mut()
        .query_filtered::<Entity, With<Toolbar>>()
        .iter(app.world())
        .collect();
    let mut at = viewport;
    while let Some(parent) = app.world().get::<ChildOf>(at).map(ChildOf::parent) {
        let found = toolbars.iter().copied().find(|&toolbar| {
            app.world().get::<ChildOf>(toolbar).map(ChildOf::parent) == Some(parent)
        });
        if let Some(toolbar) = found {
            return toolbar;
        }
        at = parent;
    }
    panic!("the viewport's panel carries a toolbar");
}

#[test]
fn the_axis_indicator_sits_in_the_viewports_top_right_under_the_toolbar() {
    let mut app = editor();
    let (viewport, labels) = viewport_and_labels(&mut app);
    let area = rect(&app, viewport);
    let toolbar = toolbar_of(&mut app, viewport);
    let toolbar = rect(&app, toolbar);

    for label in labels {
        let visibility = app.world().get::<Visibility>(label).copied();
        assert_ne!(
            visibility,
            Some(Visibility::Hidden),
            "every axis label is drawn"
        );
        let at = rect(&app, label);
        assert!(
            at.min.x >= area.center().x && at.max.x <= area.max.x,
            "a label lies in the right half of the viewport: {at:?} in {area:?}",
        );
        assert!(
            at.min.y >= area.min.y && at.max.y <= area.center().y,
            "a label lies in the top half of the viewport: {at:?} in {area:?}",
        );
        assert!(
            at.min.y >= toolbar.max.y,
            "a label stays under the toolbar: {at:?} against {toolbar:?}",
        );
    }
}

//! The scrollbar beside a scrolling container.

use bevy::feathers::controls::FeathersScrollbar;
use bevy::prelude::*;
use bevy::ui_widgets::ControlOrientation;

const SCROLLBAR_WIDTH: f32 = 6.0;

/// A vertical [`FeathersScrollbar`] for `container`, sized to sit beside it in a row.
///
/// The container needs `Overflow::scroll_y()` and [`bevy::ui_widgets::ScrollArea`].
pub fn scrollbar(container: Entity) -> impl Scene {
    bsn! {
        @FeathersScrollbar {
            @target: {container},
            @orientation: {ControlOrientation::Vertical},
        }
        Node {
            width: px(SCROLLBAR_WIDTH),
            flex_shrink: 0.0,
        }
    }
}

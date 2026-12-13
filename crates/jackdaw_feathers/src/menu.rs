//! Placement shared by the editor's menu popups.

use bevy::prelude::*;
use bevy::ui_widgets::popover::{Popover, PopoverAlign, PopoverSide};

use crate::popover::popover_placement;

/// The stacking order of an open menu, above the dock and its panels.
pub const MENU_Z_INDEX: i32 = 1000;

/// The placement and stacking of a menu popup: below its button aligned to
/// `align`, falling back through [`popover_placement`]. Insert it after the
/// popup scene.
pub fn menu_popover(align: PopoverAlign) -> (Popover, GlobalZIndex) {
    (
        popover_placement(PopoverSide::Bottom, align, 2.0, 10.0),
        GlobalZIndex(MENU_Z_INDEX),
    )
}

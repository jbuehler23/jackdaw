//! Placement shared by the editor's menu popups.

use bevy::prelude::*;
use bevy::ui_widgets::popover::{Popover, PopoverAlign, PopoverPlacement, PopoverSide};

/// The stacking order of an open menu, above the dock and its panels.
pub const MENU_Z_INDEX: i32 = 1000;

/// Where a menu popup opens beside its button: below it aligned to `first`,
/// then above it, then below and above aligned to `then`, kept inside the
/// window.
pub fn menu_placement(first: PopoverAlign, then: PopoverAlign) -> Popover {
    let placement = |side, align| PopoverPlacement {
        side,
        align,
        gap: 2.0,
    };
    Popover {
        positions: vec![
            placement(PopoverSide::Bottom, first),
            placement(PopoverSide::Top, first),
            placement(PopoverSide::Bottom, then),
            placement(PopoverSide::Top, then),
        ],
        window_margin: 10.0,
    }
}

/// The placement and stacking of a menu popup, preferring `first` alignment
/// to its button and falling back to `then`. Insert it after the popup scene.
pub fn menu_popover(first: PopoverAlign, then: PopoverAlign) -> (Popover, GlobalZIndex) {
    (menu_placement(first, then), GlobalZIndex(MENU_Z_INDEX))
}

use bevy::prelude::*;
use bevy::ui_widgets::DockTabId;

use crate::dock::PanelTab;

#[derive(Resource, Clone, Default)]
pub struct IconFontHandle(pub Handle<Font>);

#[derive(Component, Clone, Debug)]
pub struct DockWindow {
    pub descriptor_id: String,
    /// The tab this content belongs to. Two tabs of one window carry
    /// distinct ids.
    pub tab_id: DockTabId,
}

impl DockWindow {
    /// The tab this content belongs to.
    pub fn tab(&self) -> PanelTab {
        PanelTab::from(self.tab_id)
    }
}

#[derive(Component)]
pub struct DockTabContent {
    pub window_id: String,
    pub tab_id: DockTabId,
}

/// A possible default area for a window. Use this to specify where on the screen a window should open by default when the user adds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DefaultArea {
    Left,
    Center,
    BottomDock,
    RightSidebar,
}

/// Trait used to convert a [`DefaultArea`] or [`Option<DefaultArea>`] into a string anchor ID.
pub trait ToAnchorId: Copy {
    fn anchor_id(self) -> String;
}
impl ToAnchorId for Option<DefaultArea> {
    fn anchor_id(self) -> String {
        match self {
            Some(area) => area.anchor_id(),
            None => String::new(),
        }
    }
}

impl ToAnchorId for DefaultArea {
    fn anchor_id(self) -> String {
        match self {
            DefaultArea::Left => "left",
            DefaultArea::Center => "center",
            DefaultArea::BottomDock => "bottom_dock",
            DefaultArea::RightSidebar => "right_sidebar",
        }
        .into()
    }
}

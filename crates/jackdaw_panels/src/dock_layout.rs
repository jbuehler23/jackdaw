//! A dock layout described by its tab groups and the splits that place them,
//! independent of the tree the dock keeps at run time.

use bevy::ui_widgets::{ControlOrientation, DockError};

/// A dock layout: tab groups, and the splits that place them side by side.
#[derive(Clone, Debug, PartialEq)]
pub enum DockLayout {
    /// Layouts side by side along an orientation.
    Split(LayoutSplit),
    /// A group of tabs.
    Group(LayoutGroup),
}

/// Layouts laid out along an orientation, each with its share of the space.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutSplit {
    /// Horizontal lays the children out left to right, vertical top to bottom.
    pub orientation: ControlOrientation,
    /// The children in layout order, each with its share of the split.
    pub children: Vec<(f32, DockLayout)>,
}

/// A group of tabs, one shown at a time.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutGroup {
    /// The area the group is, as windows name it for their default area.
    pub area: String,
    /// The tabs in display order.
    pub tabs: Vec<LayoutTab>,
    /// The index of the tab in front.
    pub front: usize,
    /// Whether the group stays when its last tab closes.
    pub persistent: bool,
}

/// A tab: the window it shows, and the document for a window that opens one
/// tab per document.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutTab {
    pub window_id: String,
    pub payload: Option<String>,
}

impl DockLayout {
    /// Children left to right, each with its share of the width.
    pub fn row(children: impl IntoIterator<Item = (f32, DockLayout)>) -> Self {
        Self::Split(LayoutSplit {
            orientation: ControlOrientation::Horizontal,
            children: children.into_iter().collect(),
        })
    }

    /// Children top to bottom, each with its share of the height.
    pub fn column(children: impl IntoIterator<Item = (f32, DockLayout)>) -> Self {
        Self::Split(LayoutSplit {
            orientation: ControlOrientation::Vertical,
            children: children.into_iter().collect(),
        })
    }

    /// Every group, in layout order.
    pub fn groups(&self) -> Vec<&LayoutGroup> {
        match self {
            Self::Group(group) => vec![group],
            Self::Split(split) => split
                .children
                .iter()
                .flat_map(|(_, child)| child.groups())
                .collect(),
        }
    }

    /// Whether a tab of the layout shows `window_id`.
    pub fn names_window(&self, window_id: &str) -> bool {
        (self.groups().iter()).any(|group| group.tabs.iter().any(|tab| tab.window_id == window_id))
    }

    /// Show `to` in every tab showing `from`. A group left with two tabs
    /// showing `to` alone keeps the first, in front when either was.
    pub fn rename_window(&mut self, from: &str, to: &str) {
        self.for_each_group(&mut |group| group.rename_window(from, to));
    }

    /// Close every tab showing `window_id`.
    pub fn remove_window(&mut self, window_id: &str) {
        self.for_each_group(&mut |group| {
            let len = group.tabs.len();
            let before = (group.tabs[..group.front.min(len)].iter())
                .filter(|tab| tab.window_id == window_id)
                .count();
            group.tabs.retain(|tab| tab.window_id != window_id);
            group.front = (group.front - before).min(group.tabs.len().saturating_sub(1));
        });
    }

    fn for_each_group(&mut self, f: &mut impl FnMut(&mut LayoutGroup)) {
        match self {
            Self::Group(group) => f(group),
            Self::Split(split) => {
                for (_, child) in &mut split.children {
                    child.for_each_group(f);
                }
            }
        }
    }

    pub(crate) fn validate(&self) -> Result<(), LayoutError> {
        match self {
            Self::Group(group) => {
                let in_range =
                    group.front < group.tabs.len() || (group.tabs.is_empty() && group.front == 0);
                if in_range {
                    Ok(())
                } else {
                    Err(LayoutError::FrontOutOfRange {
                        area: group.area.clone(),
                        front: group.front,
                    })
                }
            }
            Self::Split(split) => {
                if split.children.is_empty() {
                    return Err(LayoutError::EmptySplit);
                }
                for (share, child) in &split.children {
                    if !share.is_finite() || *share <= 0.0 {
                        return Err(LayoutError::InvalidShare(*share));
                    }
                    child.validate()?;
                }
                Ok(())
            }
        }
    }
}

/// Why a [`DockLayout`] cannot be built.
#[derive(Clone, Debug, PartialEq)]
pub enum LayoutError {
    /// A split child's share is not finite and positive.
    InvalidShare(f32),
    /// A split has no children.
    EmptySplit,
    /// A group's front tab is not one of its tabs.
    FrontOutOfRange { area: String, front: usize },
    /// A group was asked to front a window it does not hold.
    MissingFrontWindow { area: String, window_id: String },
    /// A window id is empty or holds the panel key separator `?`.
    InvalidWindowId(String),
    /// Two groups name the same area.
    DuplicateArea(String),
    /// The tree has no root.
    EmptyTree,
    /// A split names a node the tree does not hold.
    MissingNode,
    /// A node is reached twice from the root.
    NodeReachedTwice,
    /// Splits nest deeper than [`MAX_DEPTH`](crate::dock_convert::MAX_DEPTH).
    TooDeep,
    /// The tree holds more than [`MAX_NODES`](crate::dock_convert::MAX_NODES) nodes.
    TooManyNodes,
    /// Bevy's dock refused an edit.
    Dock(DockError),
    /// A saved dock was written by a later editor, in a version this one
    /// does not know.
    NewerVersion(u64),
    /// A saved dock is not in the form this editor writes.
    Unreadable(String),
}

impl std::fmt::Display for LayoutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidShare(share) => {
                write!(f, "a split share must be finite and positive, got {share}")
            }
            Self::EmptySplit => write!(f, "a split has no children"),
            Self::FrontOutOfRange { area, front } => {
                write!(f, "group `{area}` has no tab {front} to put in front")
            }
            Self::MissingFrontWindow { area, window_id } => {
                write!(f, "group `{area}` has no `{window_id}` tab to put in front")
            }
            Self::InvalidWindowId(window_id) => {
                write!(f, "window id `{window_id}` is empty or holds a `?`")
            }
            Self::DuplicateArea(area) => write!(f, "two groups name the area `{area}`"),
            Self::EmptyTree => write!(f, "the dock tree has no root"),
            Self::MissingNode => write!(f, "a split names a node the dock tree does not hold"),
            Self::NodeReachedTwice => write!(f, "a dock tree node is reached twice from the root"),
            Self::TooDeep => write!(f, "the dock tree nests splits too deep"),
            Self::TooManyNodes => write!(f, "the dock tree holds too many nodes"),
            Self::Dock(error) => write!(f, "the dock refused an edit: {error}"),
            Self::NewerVersion(version) => {
                write!(
                    f,
                    "the layout was saved by a later editor, as version {version}"
                )
            }
            Self::Unreadable(reason) => write!(f, "the saved layout cannot be read: {reason}"),
        }
    }
}

impl std::error::Error for LayoutError {}

impl From<DockError> for LayoutError {
    fn from(error: DockError) -> Self {
        Self::Dock(error)
    }
}

impl From<LayoutGroup> for DockLayout {
    fn from(group: LayoutGroup) -> Self {
        Self::Group(group)
    }
}

impl LayoutGroup {
    /// A group for `area` with a tab per window, the first in front.
    pub fn new(area: impl Into<String>, windows: impl IntoIterator<Item: Into<String>>) -> Self {
        Self {
            area: area.into(),
            tabs: windows
                .into_iter()
                .map(|window_id| LayoutTab {
                    window_id: window_id.into(),
                    payload: None,
                })
                .collect(),
            front: 0,
            persistent: false,
        }
    }

    /// Keep the group when its last tab closes.
    pub fn persistent(mut self) -> Self {
        self.persistent = true;
        self
    }

    fn rename_window(&mut self, from: &str, to: &str) {
        if !self.tabs.iter().any(|tab| tab.window_id == from) {
            return;
        }
        let front = self.front;
        let mut kept: Vec<LayoutTab> = Vec::with_capacity(self.tabs.len());
        let mut survivor = None;
        for (index, mut tab) in std::mem::take(&mut self.tabs).into_iter().enumerate() {
            if tab.window_id == from {
                tab.window_id = to.to_string();
            }
            let alone = tab.window_id == to && tab.payload.is_none();
            if alone && let Some(first) = survivor {
                if index == front {
                    self.front = first;
                }
                continue;
            }
            if alone {
                survivor = Some(kept.len());
            }
            if index == front {
                self.front = kept.len();
            }
            kept.push(tab);
        }
        self.tabs = kept;
    }

    /// Put the first tab showing `window_id` in front.
    pub fn fronting(mut self, window_id: &str) -> Result<Self, LayoutError> {
        let Some(index) = self.tabs.iter().position(|tab| tab.window_id == window_id) else {
            return Err(LayoutError::MissingFrontWindow {
                area: self.area,
                window_id: window_id.to_string(),
            });
        };
        self.front = index;
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(area: &str, windows: &[&str]) -> DockLayout {
        LayoutGroup::new(area, windows.iter().copied()).into()
    }

    #[test]
    fn a_layout_with_a_bad_share_an_empty_split_or_a_missing_front_is_refused() {
        for share in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            let layout = DockLayout::row([(share, group("left", &["a"]))]);
            assert!(matches!(
                layout.build_bevy(),
                Err(LayoutError::InvalidShare(_))
            ));
        }
        let nested = DockLayout::row([(1.0, DockLayout::column([]))]);
        assert_eq!(nested.build_bevy().err(), Some(LayoutError::EmptySplit));
        let mut past_the_end = LayoutGroup::new("left", ["a"]);
        past_the_end.front = 1;
        assert!(matches!(
            DockLayout::from(past_the_end).build_bevy(),
            Err(LayoutError::FrontOutOfRange { front: 1, .. })
        ));
        assert!(matches!(
            LayoutGroup::new("left", ["a"]).fronting("b"),
            Err(LayoutError::MissingFrontWindow { .. })
        ));
        let empty = DockLayout::from(LayoutGroup::new("left", Vec::<String>::new()));
        assert!(
            empty.build_bevy().is_ok(),
            "an empty group has nothing to front"
        );
    }
}

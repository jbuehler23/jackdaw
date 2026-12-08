//! A dock layout described by its tab groups and the splits that place them,
//! independent of the tree the dock keeps at run time.

use bevy::ui_widgets::ControlOrientation;

use crate::area::DockAreaStyle;
use crate::tree::{DockLeaf, DockNode, DockSplit, DockTree, NodeId, SplitAxis};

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

    /// The dock tree this layout describes, with tab ids given in layout order.
    pub fn build(&self) -> DockTree {
        let mut tree = DockTree::new();
        tree.root = insert(&mut tree, self, None);
        tree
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

    /// Put the first tab showing `window_id` in front.
    pub fn fronting(mut self, window_id: &str) -> Self {
        if let Some(index) = self.tabs.iter().position(|tab| tab.window_id == window_id) {
            self.front = index;
        }
        self
    }
}

fn insert(
    tree: &mut DockTree,
    layout: &DockLayout,
    parent: Option<ControlOrientation>,
) -> Option<NodeId> {
    match layout {
        DockLayout::Group(group) => Some(insert_group(tree, group, parent)),
        DockLayout::Split(split) => insert_children(tree, split.orientation, &split.children),
    }
}

/// Inserts `children` as splits of two, the first child against the rest.
fn insert_children(
    tree: &mut DockTree,
    orientation: ControlOrientation,
    children: &[(f32, DockLayout)],
) -> Option<NodeId> {
    let ((share, first), rest) = children.split_first()?;
    let a = insert(tree, first, Some(orientation));
    let b = insert_children(tree, orientation, rest);
    let Some(a) = a else {
        return b;
    };
    let Some(b) = b else {
        return Some(a);
    };
    let share = f64::from(*share);
    let rest_share: f64 = rest.iter().map(|(size, _)| f64::from(*size)).sum();
    let axis = match orientation {
        ControlOrientation::Horizontal => SplitAxis::Horizontal,
        ControlOrientation::Vertical => SplitAxis::Vertical,
    };
    Some(tree.insert(DockNode::Split(DockSplit {
        axis,
        fraction: (share / (share + rest_share)) as f32,
        a,
        b,
    })))
}

fn insert_group(
    tree: &mut DockTree,
    group: &LayoutGroup,
    parent: Option<ControlOrientation>,
) -> NodeId {
    let mut leaf = DockLeaf::new(group.area.clone(), area_style(group, parent))
        .with_windows(group.tabs.iter().map(|tab| tab.window_id.clone()).collect());
    leaf.persistent = group.persistent;
    let id = tree.insert(DockNode::Leaf(leaf));
    if let Some(leaf) = tree.get_mut(id).and_then(DockNode::as_leaf_mut) {
        for (entry, tab) in leaf.windows.iter_mut().zip(&group.tabs) {
            entry.payload = tab.payload.clone();
            entry.title = tab.payload.as_deref().and_then(crate::dock::document_title);
        }
        if let Some(front) = leaf.windows.get(group.front) {
            leaf.active = Some(front.id);
        }
    }
    id
}

/// The bottom dock stacked under the rest shows as a column of window icons.
fn area_style(group: &LayoutGroup, parent: Option<ControlOrientation>) -> DockAreaStyle {
    if group.area == "bottom_dock" && parent == Some(ControlOrientation::Vertical) {
        DockAreaStyle::IconSidebar
    } else {
        DockAreaStyle::TabBar
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(area: &str, windows: &[&str]) -> DockLayout {
        LayoutGroup::new(area, windows.iter().copied()).into()
    }

    #[test]
    fn a_row_of_three_gives_each_child_its_share() {
        let layout = DockLayout::row([
            (0.2, group("left", &["a"])),
            (0.5, group("center", &["b"])),
            (0.3, group("right", &["c"])),
        ]);
        let tree = layout.build();
        let root = tree.root.and_then(|root| tree.get(root));
        let root = root.and_then(DockNode::as_split).expect("a split");
        assert_eq!(root.axis, SplitAxis::Horizontal);
        assert!((root.fraction - 0.2).abs() < 1e-6);
        let rest = tree
            .get(root.b)
            .and_then(DockNode::as_split)
            .expect("a split");
        assert!((rest.fraction - 0.5 / 0.8).abs() < 1e-6);
    }

    #[test]
    fn tabs_are_numbered_in_layout_order_with_the_chosen_one_in_front() {
        let layout = DockLayout::column([
            (0.5, group("top", &["a", "b"])),
            (
                0.5,
                LayoutGroup::new("bottom", ["c", "d"]).fronting("d").into(),
            ),
        ]);
        let tree = layout.build();
        let order: Vec<(String, u64)> = layout
            .groups()
            .iter()
            .flat_map(|group| {
                let leaf = tree.find_by_area_id(&group.area).expect("the group");
                let leaf = tree.get(leaf).and_then(DockNode::as_leaf).expect("a leaf");
                leaf.tabs()
                    .map(|(window, tab)| (window.to_string(), tab.0))
                    .collect::<Vec<_>>()
            })
            .collect();
        let expected =
            [("a", 1), ("b", 2), ("c", 3), ("d", 4)].map(|(window, tab)| (window.to_string(), tab));
        assert_eq!(order, expected);
        let bottom = tree.find_by_area_id("bottom").expect("the bottom group");
        let bottom = tree
            .get(bottom)
            .and_then(DockNode::as_leaf)
            .expect("a leaf");
        assert_eq!(bottom.active.map(|tab| tab.0), Some(4));
    }

    #[test]
    fn a_document_tab_carries_its_payload_and_is_titled_by_its_file_name() {
        let mut layout = LayoutGroup::new("bottom_dock", ["tileset"]);
        layout.tabs[0].payload = Some("tiles/grass.tileset.ron".to_string());
        let tree = DockLayout::from(layout).build();
        let (_, entry) = tree.tabs().next().expect("a tab");
        assert_eq!(entry.payload.as_deref(), Some("tiles/grass.tileset.ron"));
        assert_eq!(entry.title.as_deref(), Some("grass.tileset.ron"));
    }
}

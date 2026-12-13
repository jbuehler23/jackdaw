//! The binary dock tree layouts were saved as before they carried a version.

use std::collections::HashMap;

use serde::Deserialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
pub(crate) struct NodeId(pub(crate) u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
pub(crate) struct TabId(pub(crate) u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub(crate) enum SplitAxis {
    Horizontal,
    Vertical,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct SavedTab {
    pub(crate) window_id: String,
    pub(crate) id: TabId,
    #[serde(default)]
    pub(crate) payload: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct SavedLeaf {
    pub(crate) area_id: String,
    pub(crate) windows: Vec<SavedTab>,
    pub(crate) active: Option<TabId>,
    #[serde(default)]
    pub(crate) persistent: bool,
}

/// A split giving `fraction` of its space to `a` and the rest to `b`.
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct SavedSplit {
    pub(crate) axis: SplitAxis,
    pub(crate) fraction: f32,
    pub(crate) a: NodeId,
    pub(crate) b: NodeId,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) enum SavedNode {
    Leaf(SavedLeaf),
    Split(SavedSplit),
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(crate) struct SavedTree {
    pub(crate) nodes: HashMap<NodeId, SavedNode>,
    pub(crate) root: Option<NodeId>,
}

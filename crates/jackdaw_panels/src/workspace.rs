use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dock_layout::{DockLayout, LayoutError};
use crate::saved_dock::SavedDock;

/// The accent of a workspace that is given none.
pub const DEFAULT_WORKSPACE_ACCENT: Color = Color::srgba(0.55, 0.7, 1.0, 0.8);

/// A named dock layout the editor switches between.
pub struct WorkspaceDescriptor {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    pub accent_color: Color,
    /// The workspace's dock, or `None` to take the dock on screen when it is
    /// first shown.
    pub dock: Option<SavedDock>,
}

impl WorkspaceDescriptor {
    /// A workspace showing `layout`, with no icon and the default accent.
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        layout: &DockLayout,
    ) -> Result<Self, LayoutError> {
        Ok(Self {
            id: id.into(),
            name: name.into(),
            icon: None,
            accent_color: DEFAULT_WORKSPACE_ACCENT,
            dock: Some(SavedDock::from_layout(layout)?),
        })
    }
}

/// A workspace's saved dock that could not be read, written back as it was.
#[derive(Clone, Debug)]
struct UnreadDock {
    workspace: String,
    dock: Option<Value>,
    tree: Option<Value>,
    /// Written by a later editor, so it is never written over.
    newer: bool,
}

/// A saved workspace that could not be read, written back as it was.
#[derive(Clone, Debug)]
struct UnreadEntry {
    workspace: Option<String>,
    entry: Value,
}

#[derive(Resource, Default)]
pub struct WorkspaceRegistry {
    pub workspaces: Vec<WorkspaceDescriptor>,
    pub active: Option<String>,
    built_in: Vec<(String, SavedDock)>,
    unread: Vec<UnreadDock>,
    unread_entries: Vec<UnreadEntry>,
    unread_field: Option<Value>,
}

impl WorkspaceRegistry {
    /// Add a workspace. A dock it comes with is its built-in layout, shown
    /// when the one saved for it cannot be read.
    pub fn register(&mut self, descriptor: WorkspaceDescriptor) {
        if self.active.is_none() {
            self.active = Some(descriptor.id.clone());
        }
        self.built_in.retain(|(id, _)| *id != descriptor.id);
        if let Some(dock) = &descriptor.dock {
            self.built_in.push((descriptor.id.clone(), dock.clone()));
        }
        self.workspaces.push(descriptor);
    }

    /// The dock workspace `id` was registered with.
    pub fn built_in_dock(&self, id: &str) -> Option<&SavedDock> {
        (self.built_in.iter())
            .find(|(workspace, _)| workspace == id)
            .map(|(_, dock)| dock)
    }

    /// Whether the saved dock of workspace `id` could not be read and is
    /// kept to be written back.
    pub fn keeps_unread(&self, id: &str) -> bool {
        self.unread.iter().any(|unread| unread.workspace == id)
            || (self.unread_entries.iter()).any(|unread| unread.workspace.as_deref() == Some(id))
    }

    /// Give workspace `id` the dock `dock`. A saved dock or workspace of that
    /// id that could not be read is dropped, unless a later editor wrote it,
    /// and so is a saved `layout` field that could not be read.
    pub fn save_dock(&mut self, id: &str, dock: SavedDock) {
        if let Some(workspace) = self.get_mut(id) {
            workspace.dock = Some(dock);
        }
        (self.unread).retain(|unread| unread.workspace != id || unread.newer);
        (self.unread_entries).retain(|unread| unread.workspace.as_deref() != Some(id));
        self.unread_field = None;
    }

    /// Keep saved workspaces that could not be read, to be written back as
    /// they were. A registered workspace one of them names has no dock of its
    /// own until it is given one.
    pub fn keep_unread_workspaces(&mut self, entries: Vec<Value>) {
        for entry in entries {
            let workspace = (entry.get("id"))
                .and_then(Value::as_str)
                .map(str::to_string);
            if let Some(registered) = workspace.as_deref().and_then(|id| self.get_mut(id)) {
                registered.dock = None;
            }
            self.unread_entries.push(UnreadEntry { workspace, entry });
        }
    }

    /// Keep a saved `layout` field that could not be read, to be written back
    /// as it was until a workspace is given a dock.
    pub fn keep_unread_field(&mut self, layout: Value) {
        self.unread_field = Some(layout);
    }

    /// The project's `layout` field for this registry. Saved workspaces and
    /// a saved field that could not be read are written back as they were.
    pub fn saved_layout(&self) -> Result<Value, serde_json::Error> {
        if let Some(layout) = &self.unread_field {
            return Ok(layout.clone());
        }
        let mut layout = serde_json::to_value(WorkspacesPersist::from_registry(self)?)?;
        let Some(workspaces) = layout.get_mut("workspaces").and_then(Value::as_array_mut) else {
            return Ok(layout);
        };
        for unread in &self.unread_entries {
            let slot = (unread.workspace.as_deref()).and_then(|id| {
                (workspaces.iter())
                    .position(|workspace| workspace.get("id").and_then(Value::as_str) == Some(id))
            });
            match slot {
                Some(index) => workspaces[index] = unread.entry.clone(),
                None => workspaces.push(unread.entry.clone()),
            }
        }
        Ok(layout)
    }

    /// Remove a workspace by id. If it was the active workspace, falls
    /// back to the first remaining workspace (or `None` if none remain).
    /// Returns true if a workspace was removed.
    pub fn unregister(&mut self, id: &str) -> bool {
        let Some(idx) = self.workspaces.iter().position(|w| w.id == id) else {
            return false;
        };
        self.workspaces.remove(idx);
        if self.active.as_deref() == Some(id) {
            self.active = self.workspaces.first().map(|w| w.id.clone());
        }
        true
    }

    pub fn get(&self, id: &str) -> Option<&WorkspaceDescriptor> {
        self.workspaces.iter().find(|w| w.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut WorkspaceDescriptor> {
        self.workspaces.iter_mut().find(|w| w.id == id)
    }

    pub fn active_workspace(&self) -> Option<&WorkspaceDescriptor> {
        self.active.as_ref().and_then(|id| self.get(id))
    }

    pub fn set_active(&mut self, id: &str) {
        if self.workspaces.iter().any(|w| w.id == id) {
            self.active = Some(id.to_string());
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &WorkspaceDescriptor> {
        self.workspaces.iter()
    }
}

#[derive(Component)]
pub struct WorkspaceTabStrip;

#[derive(Component)]
pub struct WorkspaceTab {
    pub workspace_id: String,
}

#[derive(Event, Clone, Debug)]
pub struct WorkspaceChanged {
    pub old: Option<String>,
    pub new: String,
}

/// Every workspace of the registry as the project's `layout` field saves it.
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
pub struct WorkspacesPersist {
    pub active: Option<String>,
    pub workspaces: Vec<WorkspacePersist>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct WorkspacePersist {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub icon: Option<String>,
    pub accent_color: [f32; 4],
    /// The workspace's dock, a [`SavedDock`] record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dock: Option<Value>,
    /// The workspace's dock saved without a version, as the editor's own tree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree: Option<Value>,
}

impl WorkspacesPersist {
    /// Read a project's `layout` field holding a workspace list entry by
    /// entry, with each entry that cannot be read, which is logged. `None`
    /// when the field holds no workspace list.
    pub fn read_entries(layout: &Value) -> Option<(Self, Vec<Value>)> {
        let entries = layout.get("workspaces")?.as_array()?;
        let active = (layout.get("active"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let mut workspaces = Vec::with_capacity(entries.len());
        let mut unread = Vec::new();
        for entry in entries {
            match serde_json::from_value::<WorkspacePersist>(entry.clone()) {
                Ok(workspace) => workspaces.push(workspace),
                Err(error) => {
                    match entry.get("id").and_then(Value::as_str) {
                        Some(id) => warn!(
                            "saved workspace {id} cannot be read ({error}); it is kept in the project"
                        ),
                        None => warn!(
                            "a saved workspace cannot be read ({error}); it is kept in the project"
                        ),
                    }
                    unread.push(entry.clone());
                }
            }
        }
        Some((Self { active, workspaces }, unread))
    }

    /// The saved form of `registry`. A dock that could not be read is
    /// written back as it was read.
    pub fn from_registry(registry: &WorkspaceRegistry) -> Result<Self, serde_json::Error> {
        let mut workspaces = Vec::with_capacity(registry.workspaces.len());
        for w in &registry.workspaces {
            let unread = registry
                .unread
                .iter()
                .find(|unread| unread.workspace == w.id);
            let (dock, tree) = match unread {
                Some(unread) => (unread.dock.clone(), unread.tree.clone()),
                None => (w.dock.as_ref().map(serde_json::to_value).transpose()?, None),
            };
            let s = w.accent_color.to_srgba();
            workspaces.push(WorkspacePersist {
                id: w.id.clone(),
                name: w.name.clone(),
                icon: w.icon.clone(),
                accent_color: [s.red, s.green, s.blue, s.alpha],
                dock,
                tree,
            });
        }
        Ok(Self {
            active: registry.active.clone(),
            workspaces,
        })
    }

    /// Merge persisted workspaces into the live registry. Built-in
    /// workspaces registered at startup are preserved, with their dock
    /// (and accent / icon / name overrides) updated from the persist if a
    /// matching id is present. Workspaces only in the persist (e.g.
    /// user-created ones via the `+` tab) are appended. New built-in
    /// workspaces added in editor updates show up alongside the persisted
    /// ones rather than being silently dropped.
    ///
    /// Each saved dock is read and checked, and what was repaired is logged.
    /// A dock that cannot be read is logged and kept to be written back, and
    /// the workspace has no dock of its own.
    pub fn apply_to_registry(&self, registry: &mut WorkspaceRegistry) {
        for persist in &self.workspaces {
            let dock = read_dock(persist, registry);
            let accent_color = Color::srgba(
                persist.accent_color[0],
                persist.accent_color[1],
                persist.accent_color[2],
                persist.accent_color[3],
            );
            match registry.get_mut(&persist.id) {
                Some(existing) => {
                    existing.dock = dock;
                    existing.name = persist.name.clone();
                    existing.icon = persist.icon.clone();
                    existing.accent_color = accent_color;
                }
                None => registry.workspaces.push(WorkspaceDescriptor {
                    id: persist.id.clone(),
                    name: persist.name.clone(),
                    icon: persist.icon.clone(),
                    accent_color,
                    dock,
                }),
            }
        }
        if let Some(active) = &self.active
            && registry.get(active).is_some()
        {
            registry.active = Some(active.clone());
        }
    }
}

fn read_dock(persist: &WorkspacePersist, registry: &mut WorkspaceRegistry) -> Option<SavedDock> {
    let read = if let Some(record) = &persist.dock {
        SavedDock::read(record).map(Some)
    } else if let Some(tree) = &persist.tree {
        SavedDock::read_without_version(tree)
    } else {
        Ok(None)
    };
    registry
        .unread
        .retain(|unread| unread.workspace != persist.id);
    match read {
        Ok(Some((dock, repairs))) => {
            for repair in repairs {
                warn!("the saved layout of workspace {}: {repair}", persist.id);
            }
            Some(dock)
        }
        Ok(None) => None,
        Err(error) => {
            let newer = matches!(error, LayoutError::NewerVersion(_));
            warn!(
                "the saved layout of workspace {} cannot be read ({error}); it is shown with its built-in layout and kept in the project",
                persist.id
            );
            registry.unread.push(UnreadDock {
                workspace: persist.id.clone(),
                dock: persist.dock.clone(),
                tree: persist.tree.clone(),
                newer,
            });
            None
        }
    }
}

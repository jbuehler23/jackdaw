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

#[derive(Resource, Default)]
pub struct WorkspaceRegistry {
    pub workspaces: Vec<WorkspaceDescriptor>,
    pub active: Option<String>,
    built_in: Vec<(String, SavedDock)>,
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

    /// Give workspace `id` the dock `dock`.
    pub fn save_dock(&mut self, id: &str, dock: SavedDock) {
        if let Some(workspace) = self.get_mut(id) {
            workspace.dock = Some(dock);
        }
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

    /// Whether a workspace other than `except` is named `name`, ignoring case
    /// and surrounding spaces.
    pub fn name_taken(&self, name: &str, except: Option<&str>) -> bool {
        let name = name.trim();
        (self.workspaces.iter())
            .any(|w| Some(w.id.as_str()) != except && w.name.trim().eq_ignore_ascii_case(name))
    }

    pub fn iter(&self) -> impl Iterator<Item = &WorkspaceDescriptor> {
        self.workspaces.iter()
    }
}

#[derive(Event, Clone, Debug)]
pub struct WorkspaceChanged {
    pub old: Option<String>,
    pub new: String,
}

/// Append a workspace that starts as a copy of the dock on screen, and switch
/// to it. The switch saves the workspace it leaves. Returns the new id.
pub fn add_workspace(world: &mut World) -> String {
    let dock = crate::dock::saved_dock(world);
    let mut registry = world.resource_mut::<WorkspaceRegistry>();
    let mut next_index = registry.workspaces.len() + 1;
    while registry.get(&format!("workspace_{next_index}")).is_some()
        || registry.name_taken(&format!("Workspace {next_index}"), None)
    {
        next_index += 1;
    }
    let new_id = format!("workspace_{next_index}");
    registry.workspaces.push(WorkspaceDescriptor {
        id: new_id.clone(),
        name: format!("Workspace {next_index}"),
        icon: None,
        accent_color: DEFAULT_WORKSPACE_ACCENT,
        dock: Some(dock),
    });
    let old = registry.active.clone();
    world.trigger(WorkspaceChanged {
        old,
        new: new_id.clone(),
    });
    new_id
}

/// Switch the dock to the incoming workspace's layout, saving the outgoing
/// one's, then make the incoming workspace active.
pub fn on_workspace_changed_swap_tree(trigger: On<WorkspaceChanged>, mut commands: Commands) {
    let event = trigger.event().clone();
    commands
        .queue(move |world: &mut World| switch_workspace(world, event.old.as_deref(), &event.new));
}

/// Moves the dock's tabs into `new`'s layout, so a tab both workspaces
/// show keeps its content. A workspace with no layout of its own takes
/// the one on screen. A workspace whose layout cannot be shown shows its
/// built-in layout, else keeps the one on screen.
fn switch_workspace(world: &mut World, old: Option<&str>, new: &str) -> Result {
    let live = crate::dock::saved_dock(world);
    let mut registry = world.resource_mut::<WorkspaceRegistry>();
    if let Some(old) = old {
        registry.save_dock(old, live.clone());
    }
    let Some(ws) = registry.get_mut(new) else {
        return Ok(());
    };
    let dock = ws.dock.get_or_insert(live).clone();
    if let Err(error) = crate::dock::show_saved_dock(world, &dock) {
        warn!("the layout of workspace {new} cannot be shown ({error})");
        show_built_in_dock(world, new);
    }
    world.resource_mut::<WorkspaceRegistry>().active = Some(new.to_string());
    Ok(())
}

/// Show the layout workspace `id` was registered with, else keep the layout
/// on screen.
fn show_built_in_dock(world: &mut World, id: &str) {
    let built_in = (world.resource::<WorkspaceRegistry>())
        .built_in_dock(id)
        .cloned();
    let Some(dock) = built_in else {
        warn!(
            "workspace {id} has no built-in layout to show in place of its saved one; keeping the layout on screen"
        );
        return;
    };
    if let Err(error) = crate::dock::show_saved_dock(world, &dock) {
        warn!(
            "the built-in layout of workspace {id} cannot be shown ({error}); keeping the layout on screen"
        );
    }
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
    /// The workspace list a project's `layout` field holds, read one entry at
    /// a time, and a description of each entry that cannot be read. `None`
    /// when the field holds no workspace list.
    pub fn read(layout: &Value) -> Option<(Self, Vec<String>)> {
        let entries = layout.get("workspaces")?.as_array()?;
        let active = (layout.get("active"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let mut workspaces = Vec::with_capacity(entries.len());
        let mut skipped = Vec::new();
        for entry in entries {
            match serde_json::from_value::<WorkspacePersist>(entry.clone()) {
                Ok(workspace) => workspaces.push(workspace),
                Err(error) => match entry.get("id").and_then(Value::as_str) {
                    Some(id) => skipped.push(format!("workspace {id} ({error})")),
                    None => skipped.push(format!("a workspace with no id ({error})")),
                },
            }
        }
        Some((Self { active, workspaces }, skipped))
    }

    /// The saved form of `registry`.
    pub fn from_registry(registry: &WorkspaceRegistry) -> Result<Self, serde_json::Error> {
        let mut workspaces = Vec::with_capacity(registry.workspaces.len());
        for w in &registry.workspaces {
            let s = w.accent_color.to_srgba();
            workspaces.push(WorkspacePersist {
                id: w.id.clone(),
                name: w.name.clone(),
                icon: w.icon.clone(),
                accent_color: [s.red, s.green, s.blue, s.alpha],
                dock: w.dock.as_ref().map(serde_json::to_value).transpose()?,
                tree: None,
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
    /// ones added from the workspace menu) are appended. New built-in
    /// workspaces added in editor updates show up alongside the persisted
    /// ones rather than being silently dropped.
    ///
    /// Each saved dock is read and checked, and what was repaired is logged.
    /// A registered workspace whose dock cannot be read keeps the dock it was
    /// registered with, and any other such workspace is left out. Returns a
    /// description of each dock that cannot be read.
    pub fn apply_to_registry(&self, registry: &mut WorkspaceRegistry) -> Vec<String> {
        let mut skipped = Vec::new();
        for persist in &self.workspaces {
            let dock = match read_dock(persist) {
                Ok(dock) => dock,
                Err(error) => {
                    skipped.push(format!("the dock of workspace {} ({error})", persist.id));
                    let registered = registry.get(&persist.id).map(|ws| ws.dock.clone());
                    match registered {
                        Some(dock) => dock,
                        None => continue,
                    }
                }
            };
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
        skipped
    }
}

/// The dock `persist` saves, logging what was repaired to read it.
fn read_dock(persist: &WorkspacePersist) -> Result<Option<SavedDock>, LayoutError> {
    let read = if let Some(record) = &persist.dock {
        SavedDock::read(record).map(Some)?
    } else if let Some(tree) = &persist.tree {
        SavedDock::read_without_version(tree)?
    } else {
        None
    };
    let Some((dock, repairs)) = read else {
        return Ok(None);
    };
    for repair in repairs {
        warn!("the saved layout of workspace {}: {repair}", persist.id);
    }
    Ok(Some(dock))
}

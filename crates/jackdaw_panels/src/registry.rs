use std::{collections::HashMap, sync::Arc};

use bevy::prelude::*;

use crate::dock_convert::is_valid_window_id;

pub type DockWindowBuildFn = Arc<dyn Fn(&mut ChildSpawner) + Send + Sync + 'static>;

pub struct DockWindowDescriptor {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    pub default_area: String,
    pub priority: i32,
    pub build: DockWindowBuildFn,
    /// Left out of window menus and the default layout.
    pub unlisted: bool,
}

#[derive(Resource, Default)]
pub struct WindowRegistry {
    windows: Vec<DockWindowDescriptor>,
    index: HashMap<String, usize>,
}

impl WindowRegistry {
    /// Adds a window. A window id that is empty or holds a `?` is logged and
    /// the window is left out.
    pub fn register(&mut self, descriptor: DockWindowDescriptor) {
        if !is_valid_window_id(&descriptor.id) {
            error!(
                "window id `{}` is empty or holds a `?`, so the window is not registered",
                descriptor.id
            );
            return;
        }
        let idx = self.windows.len();
        self.index.insert(descriptor.id.clone(), idx);
        self.windows.push(descriptor);
    }

    /// Remove a window by id. Returns true if the window was found.
    /// Rebuilds the id -> index mapping after removal.
    pub fn unregister(&mut self, id: &str) -> bool {
        let Some(idx) = self.index.remove(id) else {
            return false;
        };
        self.windows.remove(idx);
        // Re-index remaining entries since positions shifted.
        self.index.clear();
        for (i, w) in self.windows.iter().enumerate() {
            self.index.insert(w.id.clone(), i);
        }
        true
    }

    pub fn get(&self, id: &str) -> Option<&DockWindowDescriptor> {
        self.index.get(id).map(|&i| &self.windows[i])
    }

    pub fn by_area(&self, area: &str) -> Vec<&DockWindowDescriptor> {
        let mut result: Vec<&DockWindowDescriptor> = self
            .windows
            .iter()
            .filter(|w| w.default_area == area)
            .collect();
        result.sort_by_key(|w| w.priority);
        result
    }

    pub fn iter(&self) -> impl Iterator<Item = &DockWindowDescriptor> {
        self.windows.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: &str) -> DockWindowDescriptor {
        DockWindowDescriptor {
            id: id.to_string(),
            name: id.to_string(),
            icon: None,
            default_area: "left".to_string(),
            priority: 0,
            build: Arc::new(|_| {}),
            unlisted: false,
        }
    }

    #[test]
    fn a_window_id_that_is_empty_or_holds_a_question_mark_is_not_registered() {
        let mut registry = WindowRegistry::default();
        for id in ["", "a?b", "jackdaw.outliner"] {
            registry.register(window(id));
        }
        let ids: Vec<&str> = registry.iter().map(|window| window.id.as_str()).collect();
        assert_eq!(ids, ["jackdaw.outliner"]);
        assert!(registry.get("a?b").is_none());
    }
}

//! The editor dock shown with Bevy's dock: the host entity, and the content
//! each tab shows, built once per tab from the window registry.

use std::sync::Arc;

use bevy::feathers::controls::FeathersDock;
use bevy::prelude::*;
use bevy::ui_widgets::{
    DockChange, DockError, DockPanelContent, DockPanelTitle, DockTabId, DockTree,
};

use crate::area::{DockTabContent, DockWindow};
use crate::dock::{LiveDock, UnreadLayout, document_title};
use crate::dock_convert::{DockAreas, parse_panel_key};
use crate::registry::{DockWindowBuildFn, WindowRegistry};

/// The entity the editor dock is shown on. It carries a copy of
/// [`LiveDock`]'s tree, which Bevy's dock builds its UI from; changes the
/// user makes through that UI are applied to [`LiveDock`].
#[derive(Component, Clone, Copy, Debug, Default)]
#[require(Node)]
pub struct EditorDock;

/// The registration a tab's content was built from, so a window registered
/// again is built again from the new one.
#[derive(Component, Clone)]
struct PanelBuild(DockWindowBuildFn);

pub(crate) fn on_add_editor_dock(
    add: On<Add<EditorDock>>,
    live: Res<LiveDock>,
    mut commands: Commands,
) {
    commands
        .entity(add.event_target())
        .insert((live.tree.clone(), live.areas.clone(), FeathersDock))
        .observe(apply_dock_change);
}

/// Applies a change the user made through the dock UI to [`LiveDock`]. A
/// change naming a tab, group or split the dock no longer holds, such as the
/// selection of a tab closed in the same frame, is dropped. A change lets the
/// layout be saved over one that could not be read.
fn apply_dock_change(
    change: On<DockChange>,
    mut live: ResMut<LiveDock>,
    mut commands: Commands,
) -> Result {
    let before = live.tree.clone();
    match change.edit.apply(&mut live.tree) {
        Ok(()) => {
            if live.tree != before {
                commands.remove_resource::<UnreadLayout>();
            }
            Ok(())
        }
        Err(
            error @ (DockError::NodeNotFound(_)
            | DockError::NotALeaf(_)
            | DockError::NotASplit(_)
            | DockError::TabNotFound(_)
            | DockError::TabNotInLeaf { .. }),
        ) => {
            debug!("dropped a dock change the dock no longer applies to: {error}");
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

/// Whether the editor dock's tree or the window registry changed, so tab
/// content may need building.
pub(crate) fn dock_or_registry_changed(
    docks: Query<(), (With<EditorDock>, Changed<DockTree>)>,
    registry: Res<WindowRegistry>,
) -> bool {
    !docks.is_empty() || registry.is_changed()
}

/// Copies [`LiveDock`] onto the dock entity when it changes.
pub(crate) fn show_live_dock(
    live: Res<LiveDock>,
    mut docks: Query<(&mut DockTree, &mut DockAreas), With<EditorDock>>,
) {
    for (mut tree, mut areas) in &mut docks {
        tree.set_if_neq(live.tree.clone());
        areas.set_if_neq(live.areas.clone());
    }
}

/// Builds the content of each new tab of the editor dock, and builds again
/// the content of tabs whose window was registered since.
pub(crate) fn build_dock_panels(
    world: &mut World,
    added: &mut QueryState<(Entity, &DockPanelContent), Added<DockPanelContent>>,
) -> Result {
    let new: Vec<(Entity, DockTabId, String)> = added
        .iter(world)
        .filter(|(_, content)| world.get::<EditorDock>(content.dock).is_some())
        .map(|(entity, content)| (entity, content.tab, content.panel.0.clone()))
        .collect();
    for (content, tab, key) in new {
        build_panel(world, content, tab, &key)?;
    }
    if world.is_resource_changed::<WindowRegistry>() {
        build_registered_again(world)?;
    }
    Ok(())
}

fn build_panel(world: &mut World, content: Entity, tab: DockTabId, key: &str) -> Result {
    let (window_id, payload) = parse_panel_key(key);
    let registered = (world.get_resource::<WindowRegistry>())
        .and_then(|registry| registry.get(window_id))
        .map(|window| (window.name.clone(), window.build.clone()));
    let name = registered.as_ref().map(|(name, _)| name.as_str());
    let title = panel_title(window_id, payload, name);
    let mut entity = world.get_entity_mut(content)?;
    entity.insert((
        DockWindow {
            descriptor_id: window_id.to_string(),
            tab_id: tab,
        },
        DockTabContent {
            window_id: window_id.to_string(),
            tab_id: tab,
        },
        DockPanelTitle::new(title),
        panel_body(),
    ));
    if let Some((_, build)) = registered {
        entity.insert(PanelBuild(build.clone()));
        build(&mut ChildSpawner::new(world, content));
    }
    Ok(())
}

fn build_registered_again(world: &mut World) -> Result {
    let mut contents = world.query::<(Entity, &DockPanelContent, Option<&PanelBuild>)>();
    let stale: Vec<(Entity, String, String, DockWindowBuildFn)> = {
        let Some(registry) = world.get_resource::<WindowRegistry>() else {
            return Ok(());
        };
        contents
            .iter(world)
            .filter(|(_, content, _)| world.get::<EditorDock>(content.dock).is_some())
            .filter_map(|(entity, content, built)| {
                let (window_id, payload) = parse_panel_key(content.panel.as_str());
                let window = registry.get(window_id)?;
                let current = built.is_some_and(|built| Arc::ptr_eq(&built.0, &window.build));
                (!current).then(|| {
                    let title = panel_title(window_id, payload, Some(&window.name));
                    (entity, title, window_id.to_string(), window.build.clone())
                })
            })
            .collect()
    };
    for (content, title, window_id, build) in stale {
        debug!("building the {window_id} panel again from its new registration");
        let mut entity = world.get_entity_mut(content)?;
        entity.despawn_related::<Children>();
        entity.insert((DockPanelTitle::new(title), PanelBuild(build.clone())));
        build(&mut ChildSpawner::new(world, content));
    }
    Ok(())
}

/// A document tab's file name, else its window's name, else its window id.
fn panel_title(window_id: &str, payload: Option<&str>, name: Option<&str>) -> String {
    payload
        .and_then(document_title)
        .or(name)
        .unwrap_or(window_id)
        .to_string()
}

/// The node a tab's content is built into: a column that fills the group
/// and may shrink below its own content.
fn panel_body() -> Node {
    Node {
        flex_direction: FlexDirection::Column,
        min_width: px(0),
        min_height: px(0),
        overflow: Overflow::clip(),
        ..default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_is_titled_by_its_document_then_its_window() {
        assert_eq!(
            panel_title("tileset", Some("tiles/grass.ron"), Some("Tileset")),
            "grass.ron"
        );
        assert_eq!(panel_title("tileset", None, Some("Tileset")), "Tileset");
        assert_eq!(panel_title("tileset", Some(""), None), "tileset");
    }
}

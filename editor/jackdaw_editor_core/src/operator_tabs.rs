//! Feathers tab lists whose tabs run an operator.
//!
//! Each tab carries a [`ButtonOperatorCall`], which `core_extension` dispatches
//! when the tab is chosen, and an [`OperatorTabChoice`] naming the value of the
//! resource that operator sets. The list's selection follows that resource, so a
//! click and a scripted run of the operator land the same way.

use bevy::feathers::controls::{FeathersTab, FeathersTabList};
use bevy::feathers::display::caption;
use bevy::prelude::*;
use bevy::ui_widgets::SelectedTab;
use jackdaw_feathers::button::ButtonOperatorCall;

/// The value of resource `T` a tab shows.
#[derive(Component, Clone, Copy, PartialEq, Eq, Debug)]
pub struct OperatorTabChoice<T: Copy + PartialEq + Send + Sync + 'static>(pub T);

/// One tab: its caption, the value it shows, and the operator parameter that
/// selects that value.
pub struct OperatorTab<T> {
    pub label: &'static str,
    pub choice: T,
    pub param: &'static str,
}

/// Spawn a tab list as the last child of `strip`, with the tab for `shown`
/// selected. Choosing a tab runs `op_id` with `param_key` set to the tab's
/// [`OperatorTab::param`]. Does nothing if `strip` is gone.
pub fn spawn_operator_tabs<T: Copy + PartialEq + Send + Sync + 'static>(
    world: &mut World,
    strip: Entity,
    op_id: &'static str,
    param_key: &'static str,
    tabs: &[OperatorTab<T>],
    shown: T,
) {
    if world.get_entity(strip).is_err() {
        return;
    }
    let list = match world.spawn_scene(bsn! { @FeathersTabList }) {
        Ok(mut list) => list.insert(ChildOf(strip)).id(),
        Err(error) => {
            error!("a tab list did not spawn: {error}");
            return;
        }
    };
    for tab in tabs {
        let label = tab.label;
        let spawned =
            world.spawn_scene(bsn! { @FeathersTab { @caption: bsn! { @caption(label) } } });
        let entity = match spawned {
            Ok(mut entity) => entity
                .insert((
                    OperatorTabChoice(tab.choice),
                    ButtonOperatorCall::new(op_id).with_param(param_key, tab.param),
                    ChildOf(list),
                ))
                .id(),
            Err(error) => {
                error!("the {label} tab did not spawn: {error}");
                continue;
            }
        };
        if tab.choice == shown {
            world.entity_mut(list).insert(SelectedTab(Some(entity)));
        }
    }
}

/// Select, in every list, the tab whose [`OperatorTabChoice`] matches resource
/// `T`. Run it when `T` changes.
pub fn select_shown_operator_tab<T: Resource + Copy + PartialEq>(
    shown: Res<T>,
    tabs: Query<(Entity, &OperatorTabChoice<T>, &ChildOf)>,
    lists: Query<&SelectedTab>,
    mut commands: Commands,
) {
    for (tab, choice, child_of) in &tabs {
        if choice.0 != *shown {
            continue;
        }
        let list = child_of.parent();
        if lists
            .get(list)
            .is_ok_and(|selected| selected.0 != Some(tab))
        {
            commands.entity(list).insert(SelectedTab(Some(tab)));
        }
    }
}

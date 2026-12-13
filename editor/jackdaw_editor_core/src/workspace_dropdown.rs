//! The workspace menu in the window title bar. Its button names the workspace
//! on screen. Its menu lists every workspace with the one on screen checked,
//! then renaming the workspace on screen and adding a new one. Workspaces are
//! views to switch between, so the menu offers no way to delete one.

use bevy::feathers::controls::{
    FeathersMenu, FeathersMenuButton, FeathersMenuDivider, FeathersMenuItem,
    FeathersMenuItemCheckbox, FeathersMenuPopup, FeathersTextInput, FeathersTextInputContainer,
};
use bevy::feathers::theme::ThemedText;
use bevy::input::ButtonState;
use bevy::input::keyboard::KeyboardInput;
use bevy::input_focus::{FocusCause, FocusedInput, InputFocus};
use bevy::prelude::*;
use bevy::text::{EditableText, LineBreak, TextEdit};
use bevy::ui::Checked;
use bevy::ui_widgets::popover::{Popover, PopoverAlign, PopoverPlacement, PopoverSide};
use bevy::ui_widgets::{Activate, MenuAction, MenuEvent, ValueChange};
use jackdaw_api::prelude::*;
use jackdaw_api_internal::operator::warn_caller;
use jackdaw_feathers::icons::icon_scene;
use jackdaw_feathers::tokens;
use jackdaw_localization::Localization;
use jackdaw_panels::workspace::{WorkspaceChanged, WorkspaceRegistry};

const SLOT_MIN_WIDTH: f32 = 120.0;
const SLOT_MAX_WIDTH: f32 = 220.0;
/// The longest workspace name, in characters.
pub const MAX_WORKSPACE_NAME_CHARS: usize = 40;
const MENU_ICON_SIZE: f32 = 16.0;
const MENU_Z_INDEX: i32 = 1000;

pub struct WorkspaceDropdownPlugin;

impl Plugin for WorkspaceDropdownPlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(build_workspace_menu)
            .add_observer(on_workspace_item_chosen)
            .add_observer(on_workspace_action_chosen)
            .add_systems(
                Update,
                (
                    (update_trigger_label, close_workspace_menus)
                        .run_if(resource_changed::<WorkspaceRegistry>),
                    follow_rename_focus.run_if(any_with_component::<WorkspaceRenameInput>),
                ),
            );
    }
}

/// The title bar slot the workspace menu is built in.
#[derive(Component)]
pub struct WorkspaceDropdownSlot;

/// The popup of the workspace menu.
#[derive(Component)]
pub struct WorkspaceMenuPopup;

/// The button that opens the workspace menu.
#[derive(Component)]
pub struct WorkspaceDropdownTrigger;

/// The caption of the button, naming the workspace on screen.
#[derive(Component, Clone, Default)]
pub struct WorkspaceDropdownTriggerLabel;

/// An item of the workspace menu that shows a workspace.
#[derive(Component, Clone, Debug)]
pub struct WorkspaceMenuItem {
    pub workspace_id: String,
}

/// An item of the workspace menu after the workspaces.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceMenuAction {
    /// Opens a field in this slot to rename the workspace on screen.
    Rename(Entity),
    /// Adds a workspace.
    Add,
}

/// The text input renaming a workspace. Enter or a click away commits the
/// name, Escape keeps the old one.
#[derive(Component, Clone, Debug)]
pub struct WorkspaceRenameInput {
    pub workspace_id: String,
    field: Entity,
    menu: Entity,
    focused: bool,
}

/// Title bar slot that holds the workspace menu. Mount it beside the Play
/// controls.
pub fn workspace_dropdown_trigger() -> impl Bundle {
    (
        WorkspaceDropdownSlot,
        Node {
            min_width: px(SLOT_MIN_WIDTH),
            max_width: px(SLOT_MAX_WIDTH),
            align_items: AlignItems::Center,
            ..default()
        },
    )
}

fn build_workspace_menu(
    add: On<Add<WorkspaceDropdownSlot>>,
    registry: Res<WorkspaceRegistry>,
    mut commands: Commands,
) {
    let slot = add.entity;
    let name = active_name(&registry);
    let menu = commands
        .spawn_scene(bsn! { @FeathersMenu Node { flex_grow: 1.0, min_width: px(0) } })
        .insert(ChildOf(slot))
        .id();
    commands
        .spawn_scene(bsn! {
            @FeathersMenuButton {
                @caption: bsn! {
                    Text({name})
                    ThemedText
                    TextLayout { linebreak: LineBreak::NoWrap }
                    Node { min_width: px(0), flex_shrink: 1.0 }
                    WorkspaceDropdownTriggerLabel
                },
            }
            Node { flex_grow: 1.0, min_width: px(0), overflow: Overflow::clip_x() }
        })
        .insert((WorkspaceDropdownTrigger, ChildOf(menu)))
        .observe(fill_workspace_menu);
    commands.spawn_scene(bsn! { @FeathersMenuPopup }).insert((
        WorkspaceMenuPopup,
        end_aligned_popover(),
        GlobalZIndex(MENU_Z_INDEX),
        ChildOf(menu),
    ));
}

/// Closes an open workspace menu when the workspaces change, so no item
/// names a workspace that has moved, gone or been renamed.
fn close_workspace_menus(
    popups: Query<(Entity, &Visibility), With<WorkspaceMenuPopup>>,
    mut commands: Commands,
) {
    for (popup, visibility) in &popups {
        if *visibility == Visibility::Hidden {
            continue;
        }
        commands.trigger(MenuEvent {
            source: popup,
            action: MenuAction::CloseAll,
        });
    }
}

fn active_name(registry: &WorkspaceRegistry) -> String {
    (registry.active_workspace())
        .map(|workspace| workspace.name.clone())
        .unwrap_or_default()
}

fn end_aligned_popover() -> Popover {
    let placement = |side| PopoverPlacement {
        side,
        align: PopoverAlign::End,
        gap: 2.0,
    };
    Popover {
        positions: vec![placement(PopoverSide::Bottom), placement(PopoverSide::Top)],
        window_margin: 10.0,
    }
}

fn update_trigger_label(
    registry: Res<WorkspaceRegistry>,
    mut labels: Query<&mut Text, With<WorkspaceDropdownTriggerLabel>>,
) {
    let name = active_name(&registry);
    for mut text in &mut labels {
        if text.0 != name {
            text.0.clone_from(&name);
        }
    }
}

/// Fills the workspace menu as it opens.
fn fill_workspace_menu(
    opened: On<MenuEvent>,
    parents: Query<&ChildOf>,
    children: Query<&Children>,
    popups: Query<&Visibility, With<FeathersMenuPopup>>,
    registry: Res<WorkspaceRegistry>,
    localization: Option<Res<Localization>>,
    mut commands: Commands,
) -> Result {
    if !matches!(opened.action, MenuAction::Open(_) | MenuAction::Toggle) {
        return Ok(());
    }
    let menu = parents.get(opened.source)?.parent();
    let slot = parents.get(menu)?.parent();
    let popup = (children.get(menu)?.iter()).find(|child| {
        popups
            .get(*child)
            .is_ok_and(|shown| *shown == Visibility::Hidden)
    });
    let Some(popup) = popup else {
        return Ok(());
    };
    commands.entity(popup).despawn_related::<Children>();

    let reserve_icon = registry.iter().any(|workspace| workspace.icon.is_some());
    for workspace in registry.iter() {
        let mut item = commands.spawn_scene(workspace_item(
            workspace.name.clone(),
            workspace.icon.clone(),
            reserve_icon,
        ));
        item.insert((
            WorkspaceMenuItem {
                workspace_id: workspace.id.clone(),
            },
            ChildOf(popup),
        ));
        if registry.active.as_ref() == Some(&workspace.id) {
            item.insert(Checked);
        }
    }
    commands
        .spawn_scene(bsn! { @FeathersMenuDivider })
        .insert(ChildOf(popup));

    let text = |key: &str, fallback: &str| {
        (localization.as_ref())
            .and_then(|localization| localization.content(key))
            .unwrap_or_else(|| fallback.to_string())
    };
    let actions = [
        (
            text("rename-workspace", "Rename Workspace"),
            WorkspaceMenuAction::Rename(slot),
        ),
        (
            text("new-workspace", "New Workspace"),
            WorkspaceMenuAction::Add,
        ),
    ];
    for (label, action) in actions {
        commands
            .spawn_scene(bsn! {
                @FeathersMenuItem {
                    @caption: bsn! { Text({label}) ThemedText },
                }
            })
            .insert((action, ChildOf(popup)));
    }
    Ok(())
}

/// A checkable menu item titled `name`, after a slot showing `icon` that
/// takes space only when `reserve_icon` is set.
fn workspace_item(name: String, icon: Option<String>, reserve_icon: bool) -> impl Scene {
    let display = if reserve_icon {
        Display::Flex
    } else {
        Display::None
    };
    let glyph = icon.unwrap_or_default();
    bsn! {
        @FeathersMenuItemCheckbox {
            @caption: bsn_list! {
                Node {
                    display: {display},
                    width: px(MENU_ICON_SIZE),
                    flex_shrink: 0.0,
                    justify_content: JustifyContent::Center,
                }
                Children [ @icon_scene(glyph, tokens::TEXT_SIZE_SM_PX) ThemedText ]
                --
                Text({name}) ThemedText
            }
        }
    }
}

/// Switches to the workspace a menu item names. The call skips the cancel an
/// operator button makes first, so a running tool survives the switch.
fn on_workspace_item_chosen(
    chosen: On<ValueChange<bool>>,
    items: Query<&WorkspaceMenuItem>,
    mut commands: Commands,
) {
    if let Ok(item) = items.get(chosen.source) {
        commands
            .operator(WorkspaceSwitchOp::ID)
            .param("id", item.workspace_id.clone())
            .call();
    }
}

fn on_workspace_action_chosen(
    chosen: On<Activate>,
    actions: Query<&WorkspaceMenuAction>,
    mut commands: Commands,
) {
    let Ok(action) = actions.get(chosen.entity) else {
        return;
    };
    match *action {
        WorkspaceMenuAction::Add => {
            commands.operator(WorkspaceAddOp::ID).call();
        }
        WorkspaceMenuAction::Rename(slot) => {
            commands.queue(move |world: &mut World| open_rename_field(world, slot));
        }
    }
}

/// Puts a text input holding the name of the workspace on screen in `slot`,
/// in place of the workspace menu, and gives it the keyboard.
fn open_rename_field(world: &mut World, slot: Entity) -> Result {
    let Some(workspace) = world.resource::<WorkspaceRegistry>().active_workspace() else {
        return Ok(());
    };
    let (workspace_id, name) = (workspace.id.clone(), workspace.name.clone());
    let menu = (world.get::<Children>(slot).into_iter().flatten())
        .copied()
        .find(|child| world.get::<FeathersMenu>(*child).is_some())
        .ok_or("the workspace slot holds no menu")?;
    let field = world
        .spawn_scene(rename_field_scene())?
        .insert(ChildOf(slot))
        .id();
    let input = (world.get::<Children>(field).into_iter().flatten())
        .copied()
        .find(|child| world.get::<EditableText>(*child).is_some());
    let Some(input) = input else {
        world.entity_mut(field).despawn();
        return Err("the rename field holds no text input".into());
    };
    if let Some(mut node) = world.get_mut::<Node>(menu) {
        node.display = Display::None;
    }
    if let Some(mut editable) = world.get_mut::<EditableText>(input) {
        editable.queue_edit(TextEdit::SelectAll);
        editable.queue_edit(TextEdit::Insert(name.into()));
        editable.queue_edit(TextEdit::SelectAll);
    }
    world.entity_mut(input).insert(WorkspaceRenameInput {
        workspace_id,
        field,
        menu,
        focused: false,
    });
    world
        .resource_mut::<InputFocus>()
        .set(input, FocusCause::Navigated);
    Ok(())
}

fn rename_field_scene() -> impl Scene {
    bsn! {
        @FeathersTextInputContainer
        Children [
            @FeathersTextInput { @max_characters: {Some(MAX_WORKSPACE_NAME_CHARS)} }
            on(rename_on_key)
        ]
    }
}

/// Enter renames the workspace to what the field holds, Escape leaves it.
/// Either closes the field.
fn rename_on_key(
    key: On<FocusedInput<KeyboardInput>>,
    inputs: Query<(&WorkspaceRenameInput, &EditableText)>,
    mut focus: ResMut<InputFocus>,
    mut commands: Commands,
) {
    if key.input.state != ButtonState::Pressed {
        return;
    }
    let input = key.event_target();
    let Ok((rename, editable)) = inputs.get(input) else {
        return;
    };
    match key.input.key_code {
        KeyCode::Enter | KeyCode::NumpadEnter => {
            commit_rename(&mut commands, rename, editable);
        }
        KeyCode::Escape => {}
        _ => return,
    }
    if focus.get() == Some(input) {
        focus.clear();
    }
    close_rename_field(&mut commands, rename);
}

/// Keeps the keyboard on a rename field until it holds it, and commits the
/// field once the keyboard moves elsewhere.
fn follow_rename_focus(
    mut focus: ResMut<InputFocus>,
    mut inputs: Query<(Entity, &mut WorkspaceRenameInput, &EditableText)>,
    mut commands: Commands,
) {
    for (input, mut rename, editable) in &mut inputs {
        if focus.get() == Some(input) {
            rename.focused = true;
        } else if !rename.focused {
            focus.set(input, FocusCause::Navigated);
        } else {
            commit_rename(&mut commands, &rename, editable);
            close_rename_field(&mut commands, &rename);
        }
    }
}

fn commit_rename(commands: &mut Commands, rename: &WorkspaceRenameInput, editable: &EditableText) {
    commands
        .operator(WorkspaceRenameOp::ID)
        .param("id", rename.workspace_id.clone())
        .param("name", editable.value().to_string())
        .call();
}

fn close_rename_field(commands: &mut Commands, rename: &WorkspaceRenameInput) {
    commands.entity(rename.field).despawn();
    commands
        .entity(rename.menu)
        .entry::<Node>()
        .and_modify(|mut node| node.display = Display::Flex);
}

/// Switch to a workspace.
///
/// `WorkspaceChanged`'s observer is the sole owner of
/// `registry.active`; setting it here would race with auto-save.
#[operator(
    id = "workspace.switch",
    label = "Switch Workspace",
    description = "Show another workspace, named by id or by name.",
    allows_undo = false,
    params(
        id(String, doc = "Workspace id, e.g. \"2d\"."),
        name(String, doc = "Workspace name as the dropdown shows it, e.g. \"2D\"."),
    )
)]
pub(crate) fn workspace_switch(
    params: In<OperatorParameters>,
    world: &mut World,
) -> OperatorResult {
    let wanted = params
        .as_str("id")
        .or_else(|| params.as_str("name"))
        .unwrap_or_default()
        .trim()
        .to_string();
    let Some(new) = find_workspace(world, &wanted, WorkspaceSwitchOp::ID) else {
        return OperatorResult::Cancelled;
    };
    let old = world.resource::<WorkspaceRegistry>().active.clone();
    if old.as_ref() != Some(&new) {
        world.trigger(WorkspaceChanged { old, new });
    }
    OperatorResult::Finished
}

/// The id of the workspace whose id is `wanted`, else whose name is, ignoring
/// case. Tells the caller of `op_id` the workspaces there are when none is.
fn find_workspace(world: &mut World, wanted: &str, op_id: &str) -> Option<String> {
    let registry = world.resource::<WorkspaceRegistry>();
    let found = (registry.iter())
        .find(|w| w.id == wanted)
        .or_else(|| (registry.iter()).find(|w| w.name.eq_ignore_ascii_case(wanted)))
        .map(|w| w.id.clone());
    if found.is_none() {
        let valid: Vec<String> = (registry.iter())
            .map(|w| format!("{} ({})", w.id, w.name))
            .collect();
        let message = format!(
            "{op_id}: no workspace `{wanted}`; the workspaces are {}",
            valid.join(", ")
        );
        warn_caller(world, message);
    }
    found
}

/// Add a workspace that starts as a copy of the layout on screen, and show it.
#[operator(
    id = "workspace.add",
    label = "Add Workspace",
    description = "Add a workspace that starts as a copy of the layout on screen, and show it.",
    allows_undo = false
)]
pub(crate) fn workspace_add(_: In<OperatorParameters>, world: &mut World) -> OperatorResult {
    jackdaw_panels::add_workspace(world);
    OperatorResult::Finished
}

/// Rename a workspace.
#[operator(
    id = "workspace.rename",
    label = "Rename Workspace",
    description = "Give a workspace, named by id, a new name.",
    allows_undo = false,
    params(
        id(String, doc = "Workspace id, e.g. \"2d\"."),
        name(String, doc = "The new name. Surrounding spaces are dropped."),
    )
)]
pub(crate) fn workspace_rename(
    params: In<OperatorParameters>,
    world: &mut World,
) -> OperatorResult {
    let wanted = params.as_str("id").unwrap_or_default().trim().to_string();
    let name = params.as_str("name").unwrap_or_default().trim().to_string();
    if name.is_empty() {
        warn_caller(
            world,
            format!(
                "{}: a workspace name cannot be empty",
                WorkspaceRenameOp::ID
            ),
        );
        return OperatorResult::Cancelled;
    }
    let refusal = if name.chars().count() > MAX_WORKSPACE_NAME_CHARS {
        Some(format!(
            "a workspace name is at most {MAX_WORKSPACE_NAME_CHARS} characters"
        ))
    } else if (world.resource::<WorkspaceRegistry>()).name_taken(&name, Some(&wanted)) {
        Some(format!("another workspace is already named `{name}`"))
    } else {
        None
    };
    if let Some(reason) = refusal {
        warn_caller(world, format!("{}: {reason}", WorkspaceRenameOp::ID));
        return OperatorResult::Cancelled;
    }
    let Some(current) =
        (world.resource::<WorkspaceRegistry>().get(&wanted)).map(|w| w.name.clone())
    else {
        find_workspace(world, &wanted, WorkspaceRenameOp::ID);
        return OperatorResult::Cancelled;
    };
    if current != name
        && let Some(workspace) = world.resource_mut::<WorkspaceRegistry>().get_mut(&wanted)
    {
        workspace.name = name;
    }
    OperatorResult::Finished
}

pub(crate) fn add_to_extension(ctx: &mut ExtensionContext) {
    ctx.register_operator::<WorkspaceSwitchOp>();
    ctx.register_operator::<WorkspaceAddOp>();
    ctx.register_operator::<WorkspaceRenameOp>();
}

//! Scene tabs in the title bar: a feathers tab list with one tab per open
//! scene inside a horizontally scrolling container, and an add button after
//! it. Choosing a tab runs `scene.switch`, its close button and a middle click
//! run `scene.close`, the add button runs `scene.new` and a right click opens
//! the tab's context menu, whose entries run operators on that scene. The list
//! is rebuilt only when the number of tabs changes. Names, icons, unsaved
//! markers and the selection are updated in place, and the selected tab is
//! scrolled into view.

use bevy::app::PropagateOver;
use bevy::feathers::controls::{
    ButtonVariant as FeathersButtonVariant, FeathersTab, FeathersTabList, FeathersToolButton,
};
use bevy::feathers::theme::{ThemeBackgroundColor, ThemedText};
use bevy::feathers::tokens as feathers_tokens;
use bevy::input_focus::{InputFocus, InputFocusVisible};
use bevy::picking::hover::Hovered;
use bevy::picking::pointer::PointerButton;
use bevy::prelude::*;
use bevy::text::{FontSize, FontSourceTemplate};
use bevy::ui::{ComputedNode, UiGlobalTransform, UiSystems};
use bevy::ui_widgets::SelectedTab;
use jackdaw_api::prelude::*;
use jackdaw_feathers::{
    button::{ButtonOperatorCall, spawn_tab_close_button},
    context_menu::spawn_context_menu,
    icons::{Icon, IconFont, font_paths},
    tokens,
    tooltip::Tooltip,
};
use jackdaw_widgets::context_menu::{ContextMenuAction, ContextMenuState};

use crate::EditorEntity;
use crate::scenes::{
    Scenes, TabKind,
    operators::{
        SceneCloseOp, SceneCloseOthersOp, SceneNewOp, SceneSaveTabAsOp, SceneSaveTabOp,
        SceneSwitchOp,
    },
};

const UNSAVED_MARKER_SIZE: f32 = 6.0;
/// The narrowest a scene tab gets: room for its icon, a few characters of its
/// name and its close button.
pub const SCENE_TAB_MIN_WIDTH: f32 = 96.0;
/// The widest a scene tab gets. A longer name is clipped.
pub const SCENE_TAB_MAX_WIDTH: f32 = 200.0;

/// The title bar slot that holds the scene tab list.
#[derive(Component)]
pub struct SceneTabStrip;

/// The feathers tab list of the scene tabs.
#[derive(Component)]
pub struct SceneTabList;

/// Per-tab marker holding its index into `Scenes.tabs`.
#[derive(Component, Clone, Copy)]
pub struct SceneTabIndex(pub usize);

/// The close button of the tab at this index.
#[derive(Component, Clone, Copy)]
pub struct SceneTabCloseButton(pub usize);

/// The unsaved marker in the caption of the tab at this index.
#[derive(Component, Clone, Copy, Default)]
pub struct SceneTabDirtyDot(pub usize);

/// The name in the caption of the tab at this index.
#[derive(Component, Clone, Copy, Default)]
pub struct SceneTabLabel(pub usize);

/// The document icon in the caption of the tab at this index.
#[derive(Component, Clone, Copy, Default)]
pub struct SceneTabIcon(pub usize);

/// The container that scrolls the scene tab list sideways when the tabs do not
/// fit. `reveal` asks for the selected tab to be scrolled into view once it is
/// laid out.
#[derive(Component, Default)]
pub struct SceneTabScroll {
    pub reveal: bool,
}

/// The context menu of a scene tab.
#[derive(Component)]
pub struct SceneTabContextMenu;

/// The add button after the last scene tab.
#[derive(Component)]
pub struct SceneTabAddButton;

/// A chosen tab, already drawn as selected, whose scene comes forward once that
/// has been painted. A large scene takes long enough for the click to look lost.
#[derive(Resource)]
pub struct PendingTabSwitch {
    target: usize,
    tab_id: u64,
}

/// Show `target` as selected and bring its scene forward at the start of the next
/// frame, once this one has painted it. A request made after this frame's strip
/// update comes forward unpainted.
pub fn request_tab_switch(world: &mut World, target: usize) {
    let mut scenes = world.resource_mut::<Scenes>();
    // The strip redraws on a change to the tabs.
    scenes.set_changed();
    let tab_id = (target != scenes.active)
        .then(|| scenes.tabs.get(target).map(|tab| tab.id))
        .flatten();
    match tab_id {
        Some(tab_id) => world.insert_resource(PendingTabSwitch { target, tab_id }),
        None => {
            world.remove_resource::<PendingTabSwitch>();
        }
    }
}

/// Runs in `First`, with no edit of this frame made yet and all of the last one's
/// applied.
pub fn run_pending_tab_switch(world: &mut World) {
    let Some(pending) = world.remove_resource::<PendingTabSwitch>() else {
        return;
    };
    let mut scenes = world.resource_mut::<Scenes>();
    // Tabs closed or opened in between have moved the indices. Redraw what is in
    // front.
    if scenes.tabs.get(pending.target).map(|tab| tab.id) != Some(pending.tab_id) {
        scenes.set_changed();
        return;
    }
    crate::scenes::operators::scene_switch_system(world, pending.target);
}

/// The title bar slot for the scene tabs. It takes the room the bar has left.
pub fn scene_tab_strip() -> impl Bundle {
    (
        SceneTabStrip,
        EditorEntity,
        Pickable::IGNORE,
        Node {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            height: percent(100),
            flex_shrink: 1.0,
            flex_grow: 1.0,
            min_width: px(0),
            overflow: Overflow::clip_x(),
            ..Default::default()
        },
    )
}

/// Put a scrolling feathers tab list and an add button after it into each new
/// scene tab slot. The list keeps its content width and the container shrinks
/// and scrolls once the slot runs out of room, so the add button stays in view.
pub fn spawn_scene_tab_list(strips: Query<Entity, Added<SceneTabStrip>>, mut commands: Commands) {
    for strip in &strips {
        let scroll = commands
            .spawn((
                SceneTabScroll::default(),
                EditorEntity,
                Node {
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    height: percent(100),
                    flex_shrink: 1.0,
                    min_width: px(0),
                    overflow: Overflow::scroll_x(),
                    ..Default::default()
                },
                ScrollPosition::default(),
                ChildOf(strip),
            ))
            .id();
        commands
            .spawn_scene(bsn! {
                @FeathersTabList
                Node {
                    flex_shrink: 0.0,
                }
            })
            .insert((SceneTabList, EditorEntity, ChildOf(scroll)));
        commands.spawn_scene(add_button()).insert((
            SceneTabAddButton,
            ButtonOperatorCall::new(SceneNewOp::ID),
            ChildOf(strip),
        ));
    }
}

fn add_button() -> impl Scene {
    let glyph = String::from(Icon::Plus.unicode());
    bsn! {
        @FeathersToolButton {
            @caption: bsn_list! {
                Text(glyph)
                TextFont {
                    font: FontSourceTemplate::Handle(font_paths::LUCIDE),
                    font_size: FontSize::Px(tokens::TEXT_SIZE_SM_PX),
                }
                ~{PropagateOver::<TextFont>::default()}
                ThemedText
            },
            @variant: {FeathersButtonVariant::Plain},
        }
        Node {
            flex_shrink: 0.0,
        }
    }
}

/// Respawn the tabs of the scene tab list when the number of open scenes
/// changes, or the list is new.
pub fn rebuild_scene_tab_strip(
    mut commands: Commands,
    scenes: Res<Scenes>,
    lists: Query<(Entity, Ref<SceneTabList>, Option<&Children>)>,
    tabs: Query<(), With<SceneTabIndex>>,
    icon_font: Option<Res<IconFont>>,
) {
    let Some(icon_font) = icon_font else {
        return;
    };
    for (list, marker, children) in &lists {
        if !scenes.is_changed() && !marker.is_added() {
            continue;
        }
        let current: Vec<Entity> = children
            .map(|children| children.iter().filter(|e| tabs.contains(*e)).collect())
            .unwrap_or_default();
        if current.len() == scenes.tabs.len() && !marker.is_added() {
            continue;
        }
        for tab in current {
            commands.entity(tab).despawn();
        }
        let front = shown_tab(&scenes, None);
        let mut selected = None;
        for (index, tab) in scenes.tabs.iter().enumerate() {
            let entity = spawn_scene_tab(&mut commands, &icon_font.0, list, index, tab);
            if index == front {
                selected = Some(entity);
            }
        }
        commands.entity(list).insert(SelectedTab(selected));
    }
}

fn spawn_scene_tab(
    commands: &mut Commands,
    icon_font: &Handle<Font>,
    list: Entity,
    index: usize,
    tab: &crate::scenes::SceneTab,
) -> Entity {
    let name = tab.display_name.clone();
    let glyph = String::from(kind_icon(&tab.kind).unicode());
    let marker = unsaved_display(tab.dirty);
    let tab_entity = commands
        .spawn_scene(bsn! {
            @FeathersTab {
                @caption: bsn_list! {
                    Text(glyph)
                    TextFont {
                        font: FontSourceTemplate::Handle(font_paths::LUCIDE),
                        font_size: FontSize::Px(tokens::TEXT_SIZE_SM_PX),
                    }
                    ~{PropagateOver::<TextFont>::default()}
                    ThemedText
                    SceneTabIcon({index})
                    --
                    Text({name})
                    ThemedText
                    SceneTabLabel({index})
                    --
                    Node {
                        display: {marker},
                        width: px(UNSAVED_MARKER_SIZE),
                        height: px(UNSAVED_MARKER_SIZE),
                        flex_shrink: 0.0,
                        border_radius: BorderRadius::all(px(UNSAVED_MARKER_SIZE / 2.0)),
                    }
                    ThemeBackgroundColor(feathers_tokens::TAB_TEXT_SELECTED)
                    SceneTabDirtyDot({index})
                },
            }
            Node {
                min_width: px(SCENE_TAB_MIN_WIDTH),
                max_width: px(SCENE_TAB_MAX_WIDTH),
            }
        })
        .insert((
            SceneTabIndex(index),
            ButtonOperatorCall::new(SceneSwitchOp::ID)
                .with_param("tab", index as i64)
                .with_param("after_paint", true),
            tab_tooltip(tab),
            ChildOf(list),
        ))
        .id();
    let close = ButtonOperatorCall::new(SceneCloseOp::ID).with_param("tab", index as i64);
    spawn_tab_close_button(
        commands,
        icon_font,
        (
            SceneTabCloseButton(index),
            close,
            Visibility::Hidden,
            ChildOf(tab_entity),
        ),
    );
    tab_entity
}

fn kind_icon(kind: &TabKind) -> Icon {
    match kind {
        TabKind::Prefab => Icon::Package,
        TabKind::Scene => Icon::File,
    }
}

fn unsaved_display(dirty: bool) -> Display {
    if dirty { Display::Flex } else { Display::None }
}

fn tab_tooltip(tab: &crate::scenes::SceneTab) -> Tooltip {
    let path = tab
        .path
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Unsaved scene".to_string());
    Tooltip::title(tab.display_name.clone()).with_description(path)
}

/// The index of the tab drawn as selected: the one waiting to come forward,
/// else the one in front.
fn shown_tab(scenes: &Scenes, pending: Option<&PendingTabSwitch>) -> usize {
    pending.map_or(scenes.active, |pending| pending.target)
}

/// Select the tab of the scene in front, or of the scene about to come forward,
/// and refresh each tab's name, icon, tooltip and unsaved marker. The tooltip
/// names the scene and its file in place of the one the tab's operator gives.
pub fn update_scene_tabs(
    scenes: Res<Scenes>,
    pending: Option<Res<PendingTabSwitch>>,
    mut tabs: Query<(Entity, &SceneTabIndex, &ChildOf, &mut Tooltip)>,
    mut lists: Query<&mut SelectedTab, With<SceneTabList>>,
    mut labels: Query<(&SceneTabLabel, &mut Text), Without<SceneTabIcon>>,
    mut icons: Query<(&SceneTabIcon, &mut Text), Without<SceneTabLabel>>,
    mut markers: Query<(&SceneTabDirtyDot, &mut Node)>,
    added: Query<(), Added<SceneTabIndex>>,
) {
    if !scenes.is_changed() && added.is_empty() {
        return;
    }
    let front = shown_tab(&scenes, pending.as_deref());
    for (entity, index, child_of, mut tooltip) in &mut tabs {
        let Some(tab) = scenes.tabs.get(index.0) else {
            continue;
        };
        if index.0 == front
            && let Ok(mut selected) = lists.get_mut(child_of.parent())
        {
            selected.set_if_neq(SelectedTab(Some(entity)));
        }
        *tooltip = tab_tooltip(tab);
    }
    for (label, mut text) in &mut labels {
        if let Some(tab) = scenes.tabs.get(label.0)
            && text.0 != tab.display_name
        {
            text.0.clone_from(&tab.display_name);
        }
    }
    for (icon, mut text) in &mut icons {
        if let Some(tab) = scenes.tabs.get(icon.0) {
            let glyph = String::from(kind_icon(&tab.kind).unicode());
            if text.0 != glyph {
                text.0 = glyph;
            }
        }
    }
    for (marker, mut node) in &mut markers {
        let display = unsaved_display(scenes.tabs.get(marker.0).is_some_and(|tab| tab.dirty));
        if node.display != display {
            node.display = display;
        }
    }
}

/// Ask for the selected tab to be scrolled into view when the selection moves.
pub fn reveal_selected_scene_tab(
    lists: Query<&ChildOf, (With<SceneTabList>, Changed<SelectedTab>)>,
    mut scrolls: Query<&mut SceneTabScroll>,
) {
    for child_of in &lists {
        if let Ok(mut scroll) = scrolls.get_mut(child_of.parent()) {
            scroll.reveal = true;
        }
    }
}

/// Scroll the selected scene tab into view once it is laid out. Runs after
/// layout, so the next frame's layout shows the new position.
pub fn scroll_selected_scene_tab_into_view(
    mut scrolls: Query<(
        &mut SceneTabScroll,
        &mut ScrollPosition,
        &ComputedNode,
        &UiGlobalTransform,
        &Children,
    )>,
    lists: Query<&SelectedTab, With<SceneTabList>>,
    tabs: Query<(&ComputedNode, &UiGlobalTransform)>,
) {
    for (mut scroll, mut position, computed, transform, children) in &mut scrolls {
        if !scroll.reveal {
            continue;
        }
        let Some(selected) = children
            .iter()
            .find_map(|child| lists.get(child).ok())
            .and_then(|selected| selected.0)
        else {
            scroll.reveal = false;
            continue;
        };
        let Ok((tab, tab_transform)) = tabs.get(selected) else {
            scroll.reveal = false;
            continue;
        };
        if tab.size().x <= 0.0 || computed.size().x <= 0.0 {
            continue;
        }
        let half = computed.size().x / 2.0;
        let (view_left, view_right) = (
            transform.translation.x - half,
            transform.translation.x + half,
        );
        let tab_half = tab.size().x / 2.0;
        let (tab_left, tab_right) = (
            tab_transform.translation.x - tab_half,
            tab_transform.translation.x + tab_half,
        );
        let shift = if tab_left < view_left {
            tab_left - view_left
        } else if tab_right > view_right {
            (tab_right - view_right).min(tab_left - view_left)
        } else {
            0.0
        };
        let scale = computed.inverse_scale_factor();
        let max = ((computed.content_size().x - computed.size().x) * scale).max(0.0);
        let x = (position.x + shift * scale).clamp(0.0, max);
        if position.x != x {
            position.x = x;
        }
        scroll.reveal = false;
    }
}

/// Close a scene tab's context menu when the open scenes change.
pub fn close_scene_tab_menu_on_change(
    scenes: Res<Scenes>,
    mut shown: Local<Vec<u64>>,
    menus: Query<Entity, With<SceneTabContextMenu>>,
    mut state: ResMut<ContextMenuState>,
    mut commands: Commands,
) {
    if !scenes.is_changed() {
        return;
    }
    let ids: Vec<u64> = scenes.tabs.iter().map(|tab| tab.id).collect();
    if *shown == ids {
        return;
    }
    *shown = ids;
    for menu in &menus {
        if state.menu_entity == Some(menu) {
            state.menu_entity = None;
        }
        commands.entity(menu).try_despawn();
    }
}

/// Show a tab's close button while the pointer is over the tab.
pub fn show_scene_tab_close_on_hover(
    tabs: Query<(&Hovered, &Children), (With<SceneTabIndex>, Changed<Hovered>)>,
    mut buttons: Query<&mut Visibility, With<SceneTabCloseButton>>,
) {
    for (hovered, children) in &tabs {
        let shown = if hovered.get() {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        for child in children.iter() {
            if let Ok(mut visibility) = buttons.get_mut(child) {
                visibility.set_if_neq(shown);
            }
        }
    }
}

/// Drop the keyboard focus a pointer press gives a scene tab or the add
/// button, so editor shortcuts keep working. Focus reached from the keyboard
/// stays.
pub fn release_scene_tab_focus(
    mut focus: ResMut<InputFocus>,
    visible: Res<InputFocusVisible>,
    tabs: Query<(), Or<(With<SceneTabIndex>, With<SceneTabAddButton>)>>,
) {
    if focus.get().is_some_and(|focused| tabs.contains(focused)) && !visible.0 {
        focus.clear();
    }
}

/// A middle click on a scene tab closes it. A right click opens its context
/// menu.
pub fn on_scene_tab_click(
    click: On<PointerClick>,
    tabs: Query<&SceneTabIndex>,
    scenes: Res<Scenes>,
    mut state: ResMut<ContextMenuState>,
    ui_scale: Res<UiScale>,
    mut commands: Commands,
) -> Result {
    let Ok(&SceneTabIndex(index)) = tabs.get(click.entity) else {
        return Ok(());
    };
    match click.button {
        PointerButton::Primary => {}
        PointerButton::Middle => {
            commands
                .operator(SceneCloseOp::ID)
                .param("tab", index as i64)
                .call();
        }
        PointerButton::Secondary => {
            let Some(id) = scenes.tabs.get(index).map(|tab| tab.id) else {
                return Ok(());
            };
            if let Some(menu) = state.menu_entity.take() {
                commands.entity(menu).try_despawn();
            }
            let items = [
                (format!("{CONTEXT_PREFIX}save.{id}"), "Save"),
                (format!("{CONTEXT_PREFIX}save_as.{id}"), "Save As..."),
                (format!("{CONTEXT_PREFIX}close.{id}"), "Close"),
                (format!("{CONTEXT_PREFIX}close_others.{id}"), "Close Others"),
            ];
            let item_refs: Vec<(&str, &str)> = items
                .iter()
                .map(|(action, label)| (action.as_str(), *label))
                .collect();
            let position = click.pointer.position / ui_scale.0;
            let menu = spawn_context_menu(&mut commands, position, None, &item_refs);
            commands.entity(menu).insert(SceneTabContextMenu);
            state.menu_entity = Some(menu);
        }
    }
    Ok(())
}

/// A press on a scene tab's close button neither selects nor focuses the tab.
pub fn keep_close_press_off_the_scene_tab(
    mut press: On<PointerPress>,
    buttons: Query<(), With<SceneTabCloseButton>>,
) {
    if buttons.contains(press.entity) {
        press.propagate(false);
    }
}

/// A click on a scene tab's close button does not select its tab. A middle
/// click goes on to the tab, which closes it.
pub fn keep_close_click_off_the_scene_tab(
    mut click: On<PointerClick>,
    buttons: Query<(), With<SceneTabCloseButton>>,
) {
    if click.button == PointerButton::Primary && buttons.contains(click.entity) {
        click.propagate(false);
    }
}

/// Register the scene tab systems and observers on `app`.
pub(crate) fn plugin(app: &mut App) {
    app.add_systems(
        Update,
        (
            spawn_scene_tab_list,
            (
                rebuild_scene_tab_strip,
                update_scene_tabs,
                reveal_selected_scene_tab,
            )
                .chain(),
            close_scene_tab_menu_on_change,
            show_scene_tab_close_on_hover,
            release_scene_tab_focus.run_if(resource_changed::<InputFocus>),
        )
            .chain(),
    )
    .add_systems(
        PostUpdate,
        scroll_selected_scene_tab_into_view.in_set(UiSystems::PostLayout),
    )
    .add_systems(
        First,
        run_pending_tab_switch.run_if(resource_exists::<PendingTabSwitch>),
    )
    .add_observer(on_scene_tab_click)
    .add_observer(keep_close_press_off_the_scene_tab)
    .add_observer(keep_close_click_off_the_scene_tab)
    .add_observer(on_scene_tab_context_action);
}

const CONTEXT_PREFIX: &str = "scene.tab.";

/// Run the operator of a scene tab's context menu entry on the scene the menu
/// was opened for, wherever that scene is now. Entries name the scene by its
/// [`crate::scenes::SceneTab::id`]. Actions of other menus are ignored.
pub fn on_scene_tab_context_action(
    event: On<ContextMenuAction>,
    scenes: Res<Scenes>,
    mut commands: Commands,
) {
    let Some(entry) = event.action.strip_prefix(CONTEXT_PREFIX) else {
        return;
    };
    let Some((verb, id)) = entry.rsplit_once('.') else {
        return;
    };
    let Ok(id) = id.parse::<u64>() else {
        return;
    };
    let operator = match verb {
        "save" => SceneSaveTabOp::ID,
        "save_as" => SceneSaveTabAsOp::ID,
        "close" => SceneCloseOp::ID,
        "close_others" => SceneCloseOthersOp::ID,
        _ => return,
    };
    let Some(index) = scenes.tabs.iter().position(|tab| tab.id == id) else {
        return;
    };
    commands
        .operator(operator)
        .param("tab", index as i64)
        .call();
}

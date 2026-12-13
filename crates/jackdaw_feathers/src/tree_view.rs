use bevy::{
    feathers::{
        constants::size,
        controls::FeathersDisclosureToggle,
        theme::{ThemedText, UiTheme},
        tokens as feathers_tokens,
    },
    prelude::*,
    text::{LineBreak, TextLayoutInfo},
    ui::Checked,
    ui_widgets::{ValueChange, observe},
};
use jackdaw_widgets::monitors::{Mutation, NotifyChanged};
use jackdaw_widgets::tree_view::{
    EntityCategory, TreeChildrenPopulated, TreeDragCancelled, TreeDropLine, TreeFocused, TreeNode,
    TreeNodeExpandToggle, TreeNodeExpanded, TreeRoot, TreeRowChildren, TreeRowClicked,
    TreeRowContent, TreeRowDot, TreeRowDropped, TreeRowDroppedOnRoot, TreeRowInlineRename,
    TreeRowInsertZone, TreeRowInserted, TreeRowLabel, TreeRowLockToggle, TreeRowLockToggled,
    TreeRowLocked, TreeRowParked, TreeRowSelected, TreeRowStartRename, TreeRowVisibilityToggle,
    TreeRowVisibilityToggled, TreeSpringLoad, row_is_hidden,
};

use lucide_icons::Icon;

use crate::button::{ButtonSize, ButtonVariant, IconButtonProps, icon_button};
use crate::tokens;

const INDENT_WIDTH: f32 = 16.0;
const TOGGLE_WIDTH: f32 = 18.0;
const DOT_COLUMN_WIDTH: f32 = 14.0;
/// How tall a tree row is: the feathers row height.
const ROW_HEIGHT: f32 = match size::ROW_HEIGHT {
    Val::Px(height) => height,
    _ => 0.0,
};
/// The width of the bar at the left of a selected row.
const SELECTION_BAR_WIDTH: f32 = 2.0;
/// The padding above and below a row's label line.
const ROW_PADDING_Y: f32 = 2.0;

/// How tall the strip standing for the gap between two rows is: a third of a
/// row each side of the boundary.
const INSERT_ZONE_HEIGHT: f32 = ROW_HEIGHT / 3.0;

/// How long the pointer rests on a collapsed row before the drag opens it.
const SPRING_LOAD_DELAY: f32 = 0.4;

/// How close to the top or bottom edge of the list the pointer has to be
/// for a drag to scroll it, and how fast it scrolls there.
const AUTO_SCROLL_MARGIN: f32 = 24.0;
const AUTO_SCROLL_SPEED: f32 = 320.0;

/// Parameters for tree row icon font rendering
#[derive(Clone)]
pub struct TreeRowStyle {
    pub icon_font: Handle<Font>,
}

/// The glyph a category is drawn with when no registered rule names a more
/// particular one.
pub fn category_icon(category: EntityCategory) -> Icon {
    match category {
        EntityCategory::Camera => Icon::Video,
        EntityCategory::Light => Icon::Lightbulb,
        EntityCategory::Prefab => Icon::Package,
        EntityCategory::MissingPrefab => Icon::PackageX,
        EntityCategory::Scene => Icon::Clapperboard,
        EntityCategory::Inherited | EntityCategory::Mesh => Icon::Box,
        EntityCategory::AssetPart => Icon::Component,
        EntityCategory::Group => Icon::Folder,
        EntityCategory::Entity => Icon::Dot,
    }
}

/// Returns the display color for an entity category. When `inherited` is true
/// the muted `CATEGORY_INHERITED` color wins, whatever the category.
pub fn category_color(category: EntityCategory, inherited: bool) -> Color {
    if inherited {
        return tokens::CATEGORY_INHERITED;
    }
    match category {
        EntityCategory::Camera => tokens::CATEGORY_CAMERA,
        EntityCategory::Light => tokens::CATEGORY_LIGHT,
        EntityCategory::Mesh => tokens::CATEGORY_MESH,
        EntityCategory::Scene => tokens::CATEGORY_SCENE,
        EntityCategory::Prefab => tokens::CATEGORY_PREFAB,
        EntityCategory::MissingPrefab => tokens::TEXT_ERROR,
        EntityCategory::Inherited => tokens::CATEGORY_INHERITED,
        EntityCategory::AssetPart => tokens::CATEGORY_ASSET_PART,
        EntityCategory::Group | EntityCategory::Entity => tokens::CATEGORY_ENTITY,
    }
}

/// The fill and the left bar color of a row's label line: the theme's tree
/// selection when `selected`, its list row hover when `hovered`, and none
/// otherwise.
pub fn tree_row_colors(theme: Option<&UiTheme>, selected: bool, hovered: bool) -> (Color, Color) {
    let Some(theme) = theme else {
        return (Color::NONE, Color::NONE);
    };
    let (fill, bar) = if selected {
        (
            feathers_tokens::TREE_ROW_BG_SELECTED,
            feathers_tokens::TREE_GUIDE_SELECTED,
        )
    } else if hovered {
        (
            feathers_tokens::LISTROW_BG_HOVER,
            feathers_tokens::LISTROW_BG,
        )
    } else {
        (feathers_tokens::LISTROW_BG, feathers_tokens::LISTROW_BG)
    };
    (theme.color(&fill), theme.color(&bar))
}

/// Paint a row's label line with [`tree_row_colors`].
pub fn paint_tree_row(
    theme: Option<&UiTheme>,
    selected: bool,
    hovered: bool,
    background: &mut BackgroundColor,
    border: &mut BorderColor,
) {
    let (fill, bar) = tree_row_colors(theme, selected, hovered);
    background.0 = fill;
    *border = BorderColor::all(bar);
}

/// Creates a tree row bundle for displaying an entity in the hierarchy.
/// `inherited` mutes the dot color while the icon still reflects the category.
///
/// The row spawns with an empty expand toggle; call
/// [`set_row_expand_toggle`] to give it a disclosure control.
pub fn tree_row(
    label: &str,
    source: Entity,
    category: EntityCategory,
    inherited: bool,
    icon_override: Option<Icon>,
    style: &TreeRowStyle,
) -> impl Bundle {
    (
        tree_row_frame(source),
        tree_row_parts(label, category, inherited, icon_override, style),
    )
}

/// A row with nothing drawn in it yet, standing in the list for `source` until
/// [`tree_row_parts`] builds what it shows. A long list keeps the rows out of
/// view as frames alone.
pub fn tree_row_frame(source: Entity) -> impl Bundle {
    (
        TreeViewRowPart,
        TreeNode(source),
        TreeNodeExpanded(false),
        TreeChildrenPopulated(false),
        Node {
            flex_direction: FlexDirection::Column,
            width: percent(100),
            ..default()
        },
    )
}

/// What a row shows, inserted into its [`tree_row_frame`]: the label line, the
/// container its children go in, and the gaps a drag can drop into.
pub fn tree_row_parts(
    label: &str,
    category: EntityCategory,
    inherited: bool,
    icon_override: Option<Icon>,
    style: &TreeRowStyle,
) -> impl Bundle {
    children![
        tree_row_content(label, category, inherited, icon_override, style),
        (
            TreeRowChildren,
            Node {
                flex_direction: FlexDirection::Column,
                // Indent via padding, not margin: a left margin on a full-width
                // box is clamped to `parent_width - margin`, so each level would
                // pull the row's right edge inward.
                padding: UiRect::left(px(INDENT_WIDTH + tokens::SPACING_SM)),
                border: UiRect::left(px(1.0)),
                width: percent(100),
                display: Display::None,
                ..default()
            },
            BorderColor::all(tokens::CONNECTION_LINE),
        ),
        // Last, so the gaps sit over the row's own drop target where the two
        // meet.
        insertion_zone(false),
        insertion_zone(true)
    ]
}

/// How tall a built row is, in logical pixels: the feathers row height, or its
/// lock and eye buttons and the padding around them when they are taller.
pub fn tree_row_height() -> f32 {
    let button = match ROW_BUTTON_SIZE.height() {
        Val::Px(height) => height,
        _ => 0.0,
    };
    ROW_HEIGHT.max(button + 2.0 * ROW_PADDING_Y)
}

/// The size of the lock and eye buttons at the end of a row.
const ROW_BUTTON_SIZE: ButtonSize = ButtonSize::IconSM;

/// How much of a row's right end the lock and eye take, with the padding after
/// them.
fn trailing_actions_width() -> f32 {
    let button = match ROW_BUTTON_SIZE.width() {
        Val::Px(width) => width,
        _ => 0.0,
    };
    2.0 * button + tokens::SPACING_SM
}

/// The strip standing for the gap above (`after == false`) or below
/// (`after == true`) a row. Dropping there reorders the dragged entity among
/// the row's siblings instead of making it the row's child. It stops short of
/// the lock and eye so they take a click over their whole height.
fn insertion_zone(after: bool) -> impl Bundle {
    (
        TreeViewRowPart,
        TreeRowInsertZone { after },
        Node {
            position_type: PositionType::Absolute,
            left: px(0.0),
            right: px(trailing_actions_width()),
            top: if after { Val::Auto } else { px(0.0) },
            bottom: if after { px(0.0) } else { Val::Auto },
            height: px(INSERT_ZONE_HEIGHT),
            ..default()
        },
        BackgroundColor(Color::NONE),
    )
}

/// Which row's gap the pointer is in, and at what depth.
///
/// An expanded row's after-gap is drawn on the same pixels as its last
/// descendant's, so the zone the picking backend hands over does not say which
/// drop was meant. The candidates come from the row tree
/// ([`coincident_after_gaps`]) and the pointer's x picks between them against
/// the indent each level is drawn at.
///
/// Returns `(row, depth)`. `None` for a zone that is not under a row.
fn resolve_drop_depth(
    zone: Entity,
    cursor: Vec2,
    zones: &Query<&TreeRowInsertZone>,
    parents: &Query<&ChildOf>,
    children: &Query<&Children>,
    tree_nodes: &Query<&TreeNode>,
    expanded: &Query<&TreeNodeExpanded>,
    row_children: &Query<(), With<TreeRowChildren>>,
    transforms: &Query<(&ComputedNode, &UiGlobalTransform)>,
) -> Option<(Entity, usize)> {
    let Ok(&ChildOf(row)) = parents.get(zone) else {
        return None;
    };
    tree_nodes.get(row).ok()?;
    let depth = row_depth(row, parents, row_children);
    // Only the gap below a row can coincide with anything.
    if !zones.get(zone).is_ok_and(|side| side.after) {
        return Some((row, depth));
    }

    let candidates = coincident_after_gaps(
        row,
        depth,
        parents,
        children,
        tree_nodes,
        expanded,
        row_children,
    );
    Some(level_at_cursor(&candidates, cursor.x, transforms))
}

/// Every row whose after-gap is drawn on the same pixels as `row`'s,
/// shallowest first, `row` included.
fn coincident_after_gaps(
    row: Entity,
    depth: usize,
    parents: &Query<&ChildOf>,
    children: &Query<&Children>,
    tree_nodes: &Query<&TreeNode>,
    expanded: &Query<&TreeNodeExpanded>,
    row_children: &Query<(), With<TreeRowChildren>>,
) -> Vec<(Entity, usize)> {
    let mut above = Vec::new();
    let mut current = row;
    let mut current_depth = depth;
    // The bound guards against a cycle rather than limiting tree depth.
    for _ in 0..64 {
        let Some(parent_row) = enclosing_row_if_last(current, parents, children, row_children)
        else {
            break;
        };
        if tree_nodes.get(parent_row).is_err() || current_depth == 0 {
            break;
        }
        current_depth -= 1;
        above.push((parent_row, current_depth));
        current = parent_row;
    }
    above.reverse();

    let mut candidates = above;
    candidates.push((row, depth));

    let mut current = row;
    let mut current_depth = depth;
    for _ in 0..64 {
        let Some(last) =
            last_visible_child_row(current, children, tree_nodes, expanded, row_children)
        else {
            break;
        };
        current_depth += 1;
        candidates.push((last, current_depth));
        current = last;
    }
    candidates
}

/// The last row drawn under `row`, when `row` is expanded and holds any.
fn last_visible_child_row(
    row: Entity,
    children: &Query<&Children>,
    tree_nodes: &Query<&TreeNode>,
    expanded: &Query<&TreeNodeExpanded>,
    row_children: &Query<(), With<TreeRowChildren>>,
) -> Option<Entity> {
    if !expanded.get(row).is_ok_and(|expanded| expanded.0) {
        return None;
    }
    let container = children
        .get(row)
        .ok()?
        .iter()
        .find(|&child| row_children.get(child).is_ok())?;
    children
        .get(container)
        .ok()?
        .iter()
        .rev()
        .find(|&child| tree_nodes.get(child).is_ok())
}

/// The candidate the pointer is pointing at: the deepest one whose own indent
/// it has reached, and the shallowest when it has reached none.
///
/// Both sides of the comparison are logical pixels: `UiGlobalTransform` and
/// `ComputedNode` are physical, `Pointer::position` is logical.
fn level_at_cursor(
    candidates: &[(Entity, usize)],
    cursor_x: f32,
    transforms: &Query<(&ComputedNode, &UiGlobalTransform)>,
) -> (Entity, usize) {
    let mut chosen = candidates[0];
    for &(row, depth) in candidates {
        let Ok((computed, transform)) = transforms.get(row) else {
            continue;
        };
        let scale = computed.inverse_scale_factor();
        let left = (transform.translation.x - computed.size().x / 2.0) * scale;
        if cursor_x >= left {
            chosen = (row, depth);
        }
    }
    chosen
}

/// How many levels deep `row` sits, counting the child containers crossed
/// on the way to the tree's root.
fn row_depth(
    row: Entity,
    parents: &Query<&ChildOf>,
    row_children: &Query<(), With<TreeRowChildren>>,
) -> usize {
    let mut depth = 0;
    let mut current = row;
    // The bound guards against a cycle rather than limiting tree depth.
    for _ in 0..64 {
        let Ok(&ChildOf(parent)) = parents.get(current) else {
            return depth;
        };
        if row_children.get(parent).is_ok() {
            depth += 1;
        }
        current = parent;
    }
    depth
}

/// The row `row` is nested in, when `row` is the last thing under it, so
/// the two share an after-gap. `None` otherwise.
fn enclosing_row_if_last(
    row: Entity,
    parents: &Query<&ChildOf>,
    children: &Query<&Children>,
    row_children: &Query<(), With<TreeRowChildren>>,
) -> Option<Entity> {
    let &ChildOf(container) = parents.get(row).ok()?;
    row_children.get(container).ok()?;
    let last = children.get(container).ok()?.iter().next_back()?;
    if last != row {
        return None;
    }
    let &ChildOf(parent_row) = parents.get(container).ok()?;
    Some(parent_row)
}

/// The row's expand toggle container, reached as
/// row -> [`TreeRowContent`] -> [`TreeNodeExpandToggle`].
fn expand_toggle_of(world: &World, row: Entity) -> Option<Entity> {
    let content = world
        .get::<Children>(row)?
        .iter()
        .find(|&child| world.get::<TreeRowContent>(child).is_some())?;
    world
        .get::<Children>(content)?
        .iter()
        .find(|&child| world.get::<TreeNodeExpandToggle>(child).is_some())
}

/// Give `row` a [`FeathersDisclosureToggle`] when `has_children`, and take it
/// away when not. [`Checked`] mirrors the row's `TreeNodeExpanded`.
pub fn set_row_expand_toggle(world: &mut World, row: Entity, has_children: bool) {
    let Some(toggle) = expand_toggle_of(world, row) else {
        return;
    };
    let existing: Vec<Entity> = world
        .get::<Children>(toggle)
        .map(|children| children.iter().collect())
        .unwrap_or_default();
    if !has_children {
        for child in existing {
            if let Ok(entity) = world.get_entity_mut(child) {
                entity.despawn();
            }
        }
        return;
    }
    let expanded = world
        .get::<TreeNodeExpanded>(row)
        .map(|expanded| expanded.0)
        .unwrap_or(false);
    if let Some(&disclosure) = existing.first() {
        set_checked(world, disclosure, expanded);
        return;
    }
    let Ok(mut disclosure) = world.spawn_scene(bsn! { @FeathersDisclosureToggle }) else {
        return;
    };
    disclosure.insert(ChildOf(toggle));
    if expanded {
        disclosure.insert(Checked);
    }
}

fn set_checked(world: &mut World, entity: Entity, checked: bool) {
    let Ok(mut entity) = world.get_entity_mut(entity) else {
        return;
    };
    if checked {
        entity.insert(Checked);
    } else {
        entity.remove::<Checked>();
    }
}

fn tree_row_content(
    label: &str,
    category: EntityCategory,
    inherited: bool,
    icon_override: Option<Icon>,
    style: &TreeRowStyle,
) -> impl Bundle {
    (
        TreeViewRowPart,
        TreeRowContent,
        Node {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            min_height: size::ROW_HEIGHT,
            padding: UiRect::axes(px(tokens::SPACING_SM), px(ROW_PADDING_Y)),
            border: UiRect::left(px(SELECTION_BAR_WIDTH)),
            width: percent(100),
            ..default()
        },
        BackgroundColor(Color::NONE),
        BorderColor::all(Color::NONE),
        children![
            expand_toggle(),
            category_dot(category, inherited, icon_override, &style.icon_font),
            (
                TreeRowLabel,
                TreeRowLabelEllipsis,
                Text::new(label),
                TextFont {
                    font_size: tokens::TEXT_SIZE,
                    ..default()
                },
                // One line, and no wider than the room the row has left:
                // without the zero minimum a long name is the row's min-content
                // width, which pushes the trailing controls out of the panel.
                TextLayout {
                    linebreak: LineBreak::NoWrap,
                    ..default()
                },
                Node {
                    flex_grow: 1.0,
                    // A floor rather than nothing: with a zero minimum the
                    // label is the first thing a narrow panel takes room from.
                    min_width: px(LABEL_MIN_WIDTH),
                    overflow: Overflow::clip(),
                    margin: UiRect::left(px(tokens::SPACING_SM)),
                    ..default()
                },
                // The tooltip needs the hover state, and picking only updates
                // a `Hovered` that is already on the entity.
                bevy::picking::hover::Hovered::default(),
                ThemedText,
            ),
            lock_toggle(&style.icon_font),
            visibility_toggle(&style.icon_font)
        ],
    )
}

fn expand_toggle() -> impl Bundle {
    (
        TreeViewRowPart,
        TreeNodeExpandToggle,
        Node {
            width: px(TOGGLE_WIDTH),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            ..default()
        },
    )
}

/// The row's lock control: a tool button whose glyph says whether the canvas
/// will pick this node up. Hidden until the row is hovered or the node is
/// locked ([`TreeRowLocked`]).
///
/// The consumer refreshes the glyph by writing the button's own caption text;
/// see the editor's `refresh_row_lock_glyph`.
fn lock_toggle(icon_font: &Handle<Font>) -> impl Bundle + use<> {
    (
        TreeViewRowPart,
        TreeRowLockToggle,
        icon_button(
            IconButtonProps::new(Icon::LockOpen)
                .variant(ButtonVariant::Ghost)
                .with_size(ROW_BUTTON_SIZE)
                .color(tokens::TEXT_SECONDARY)
                .with_alpha(LOCK_IDLE_ALPHA),
            icon_font,
        ),
        Visibility::Hidden,
        // What the lock does is not obvious from the padlock: it does not grey
        // the node out, it takes it out of the canvas's reach.
        crate::tooltip::Tooltip::title("Lock").with_description(
            "Locked nodes let the pointer through - lock a background to marquee over it.",
        ),
        bevy::picking::hover::Hovered::default(),
    )
}

/// How faint an unlocked row's padlock is, so it stays out of the way until it
/// is hovered or set.
pub const LOCK_IDLE_ALPHA: f32 = 0.4;

/// How faint a hidden entity's eye is.
pub const EYE_HIDDEN_ALPHA: f32 = 0.5;

/// The row's eye: a tool button that hides or shows the entity.
fn visibility_toggle(icon_font: &Handle<Font>) -> impl Bundle + use<> {
    (
        TreeViewRowPart,
        TreeRowVisibilityToggle,
        icon_button(
            IconButtonProps::new(Icon::Eye)
                .variant(ButtonVariant::Ghost)
                .with_size(ROW_BUTTON_SIZE)
                .color(tokens::TEXT_SECONDARY),
            icon_font,
        ),
    )
}

/// Icon indicating entity category. When `inherited` is true the row is drawn
/// in the muted prefab-inherited color while the icon still reflects the
/// underlying category. `icon_override`, when present, replaces the category
/// glyph while keeping the category color.
fn category_dot(
    category: EntityCategory,
    inherited: bool,
    icon_override: Option<Icon>,
    icon_font: &Handle<Font>,
) -> impl Bundle {
    let color = category_color(category, inherited);
    let icon_char = icon_override.unwrap_or_else(|| category_icon(category));
    (
        TreeRowDot,
        Node {
            width: px(DOT_COLUMN_WIDTH),
            height: px(DOT_COLUMN_WIDTH),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            ..default()
        },
        children![(
            Text::new(String::from(icon_char.unicode())),
            TextFont {
                font: icon_font.clone().into(),
                font_size: tokens::TEXT_SIZE,
                ..default()
            },
            TextColor(color),
        )],
    )
}

/// The pointer and value handlers every tree row shares.
///
/// Registered once for the app rather than on each row: an observer is an
/// entity of its own, so a handler per row per event multiplies the entities a
/// large tree carries. Each handler acts only when the event's current target
/// is the part of a row it is written for, which is what an observer on that
/// part saw.
pub(crate) fn plugin(app: &mut App) {
    app.add_systems(Startup, watch_row_expansion)
        .add_observer(show_expanded_children)
        .add_observer(click_gap)
        .add_observer(drag_over_gap)
        .add_observer(drag_leave_gap)
        .add_observer(drop_on_gap)
        .add_observer(toggle_from_disclosure)
        .add_observer(click_row)
        .add_observer(hover_row)
        .add_observer(unhover_row)
        .add_observer(drag_enter_row)
        .add_observer(drag_leave_row)
        .add_observer(drop_on_row)
        .add_observer(click_expand_toggle)
        .add_observer(click_lock_toggle)
        .add_observer(click_visibility_toggle)
        .add_observer(show_lock_of_locked_row)
        .add_observer(hide_lock_of_unlocked_row)
        .add_systems(
            Update,
            repaint_rows_on_theme_change.run_if(resource_exists_and_changed::<UiTheme>),
        );
}

/// On a row's label line while the pointer is over it.
#[derive(Component, Clone, Copy, Default)]
pub struct TreeRowHovered;

/// Marks the parts of a row [`tree_row`] built, which the shared handlers act
/// on; other trees that reuse the row markers keep their own handlers.
#[derive(Component, Clone, Copy, Default)]
pub struct TreeViewRowPart;

/// One watch over every row's open state, rather than one per row: a watch per
/// row costs a count of every watch each time a row goes.
///
/// Spawned in `Startup` because the first watch of a type adds its system to
/// `Update`, which panics when that first spawn happens while `Update` runs.
fn watch_row_expansion(mut commands: Commands) {
    commands.spawn(NotifyChanged::<TreeNodeExpanded>::default());
}

/// The row a part of it sits in, and the scene entity the row stands for.
fn row_source(
    part: Entity,
    parents: &Query<&ChildOf>,
    tree_nodes: &Query<&TreeNode>,
) -> Option<Entity> {
    find_source_entity(part, parents, tree_nodes)
}

/// Show or hide a row's children as it opens or closes, and keep its
/// disclosure in step.
fn show_expanded_children(
    mutation: On<Mutation<TreeNodeExpanded>>,
    expanded_query: Query<(&TreeNodeExpanded, &Children), With<TreeViewRowPart>>,
    children_container: Query<Entity, With<TreeRowChildren>>,
    content_query: Query<&Children, With<TreeRowContent>>,
    toggle_query: Query<&Children, With<TreeNodeExpandToggle>>,
    mut node_query: Query<&mut Node>,
    mut commands: Commands,
) {
    let entity = mutation.mutated;
    let Ok((expanded, children)) = expanded_query.get(entity) else {
        return;
    };

    for child in children.iter() {
        if children_container.contains(child)
            && let Ok(mut node) = node_query.get_mut(child)
        {
            node.display = if expanded.0 {
                Display::Flex
            } else {
                Display::None
            };
        }

        let Ok(content_children) = content_query.get(child) else {
            continue;
        };
        for cc in content_children.iter() {
            let Ok(toggle_children) = toggle_query.get(cc) else {
                continue;
            };
            for disclosure in toggle_children.iter() {
                crate::utils::set_marker_if_alive::<Checked>(&mut commands, disclosure, expanded.0);
            }
        }
    }
}

/// Two thirds of every row is gap, so a click there has to be handled as a
/// click on the row; otherwise it bubbles past the row to the container and
/// selects nothing.
fn click_gap(
    mut click: On<PointerClick>,
    mut commands: Commands,
    gaps: Query<(), (With<TreeRowInsertZone>, With<TreeViewRowPart>)>,
    parents: Query<&ChildOf>,
    children: Query<&Children>,
    tree_nodes: Query<&TreeNode>,
    contents: Query<(), With<TreeRowContent>>,
) {
    if !gaps.contains(click.event_target()) || click.button != PointerButton::Primary {
        return;
    }
    click.propagate(false);
    let Ok(&ChildOf(row)) = parents.get(click.event_target()) else {
        return;
    };
    let Ok(node) = tree_nodes.get(row) else {
        return;
    };
    let Some(content) = children
        .get(row)
        .ok()
        .and_then(|children| children.iter().find(|child| contents.contains(*child)))
    else {
        return;
    };
    commands.trigger(TreeRowClicked {
        entity: content,
        source_entity: node.0,
    });
}

/// Every move, not only the first: the level a release would land at changes
/// with the pointer's x without it leaving the gap.
fn drag_over_gap(
    mut over: On<PointerDragOver>,
    zones: Query<&TreeRowInsertZone>,
    parents: Query<&ChildOf>,
    children: Query<&Children>,
    tree_nodes: Query<&TreeNode>,
    expanded: Query<&TreeNodeExpanded>,
    row_children: Query<(), With<TreeRowChildren>>,
    transforms: Query<(&ComputedNode, &UiGlobalTransform)>,
    parts: Query<(), With<TreeViewRowPart>>,
    mut line: ResMut<TreeDropLine>,
) {
    let zone = over.event_target();
    if !zones.contains(zone) || !parts.contains(zone) {
        return;
    }
    over.propagate(false);
    let cursor = over.pointer.position;
    let depth = resolve_drop_depth(
        zone,
        cursor,
        &zones,
        &parents,
        &children,
        &tree_nodes,
        &expanded,
        &row_children,
        &transforms,
    )
    .map_or(0, |(_, depth)| depth);
    line.zone = Some(zone);
    line.indent = depth as f32 * (INDENT_WIDTH + tokens::SPACING_SM);
}

fn drag_leave_gap(
    mut leave: On<PointerDragLeave>,
    zones: Query<(), (With<TreeRowInsertZone>, With<TreeViewRowPart>)>,
    mut line: ResMut<TreeDropLine>,
) {
    if !zones.contains(leave.event_target()) {
        return;
    }
    leave.propagate(false);
    if line.zone == Some(leave.event_target()) {
        line.zone = None;
    }
}

fn drop_on_gap(
    mut drop: On<PointerDragDrop>,
    mut commands: Commands,
    parents: Query<&ChildOf>,
    children: Query<&Children>,
    tree_nodes: Query<&TreeNode>,
    expanded: Query<&TreeNodeExpanded>,
    zones: Query<&TreeRowInsertZone>,
    row_children: Query<(), With<TreeRowChildren>>,
    transforms: Query<(&ComputedNode, &UiGlobalTransform)>,
    parts: Query<(), With<TreeViewRowPart>>,
    mut line: ResMut<TreeDropLine>,
) {
    let zone = drop.event_target();
    let Ok(side) = zones.get(zone) else {
        return;
    };
    if !parts.contains(zone) {
        return;
    }
    drop.propagate(false);
    line.zone = None;
    let cursor = drop.pointer.position;
    let Some((row, _)) = resolve_drop_depth(
        zone,
        cursor,
        &zones,
        &parents,
        &children,
        &tree_nodes,
        &expanded,
        &row_children,
        &transforms,
    ) else {
        return;
    };
    let Ok(target) = tree_nodes.get(row) else {
        return;
    };
    let Some(dragged_source) = find_source_entity(drop.dropped, &parents, &tree_nodes) else {
        return;
    };
    commands.trigger(TreeRowInserted {
        entity: zone,
        dragged_source,
        target: target.0,
        index: usize::from(side.after),
    });
}

/// A row's disclosure opens or closes the row it sits in.
fn toggle_from_disclosure(
    change: On<ValueChange<bool>>,
    mut commands: Commands,
    parent_query: Query<&ChildOf>,
    toggles: Query<(), (With<TreeNodeExpandToggle>, With<TreeViewRowPart>)>,
    tree_node_query: Query<(), With<TreeNodeExpanded>>,
) {
    let disclosure = change.event_target();
    let Ok(&ChildOf(toggle)) = parent_query.get(disclosure) else {
        return;
    };
    if !toggles.contains(toggle) {
        return;
    }
    let mut current = disclosure;
    for _ in 0..4 {
        if tree_node_query.contains(current) {
            commands
                .entity(current)
                .insert(TreeNodeExpanded(change.event().value));
            return;
        }
        let Ok(&ChildOf(parent)) = parent_query.get(current) else {
            return;
        };
        current = parent;
    }
}

fn click_row(
    mut click: On<PointerClick>,
    contents: Query<(), (With<TreeRowContent>, With<TreeViewRowPart>)>,
    parents: Query<&ChildOf>,
    tree_nodes: Query<&TreeNode>,
    mut commands: Commands,
) {
    let content = click.event_target();
    if !contents.contains(content) || click.button != PointerButton::Primary {
        return;
    }
    click.propagate(false);
    let Some(source) = row_source(content, &parents, &tree_nodes) else {
        return;
    };
    commands.trigger(TreeRowClicked {
        entity: content,
        source_entity: source,
    });
}

type RowPaint<'w, 's> = Query<
    'w,
    's,
    (
        &'static mut BackgroundColor,
        &'static mut BorderColor,
        &'static Children,
        Has<TreeRowSelected>,
        Has<TreeDropPainted>,
    ),
    (With<TreeRowContent>, With<TreeViewRowPart>),
>;

type RowRepaint<'w, 's> = Query<
    'w,
    's,
    (
        &'static mut BackgroundColor,
        &'static mut BorderColor,
        Has<TreeRowSelected>,
        Has<TreeRowHovered>,
        Has<TreeDropPainted>,
    ),
    (With<TreeRowContent>, With<TreeViewRowPart>),
>;

type RowLocks<'w, 's> =
    Query<'w, 's, (&'static mut Visibility, Has<TreeRowLocked>), With<TreeRowLockToggle>>;

/// Show or hide the lock among `children` of a row's label line: shown while
/// the row is hovered or the node is locked.
fn show_row_lock(children: &Children, hovered: bool, locks: &mut RowLocks) {
    for child in children.iter() {
        if let Ok((mut visibility, locked)) = locks.get_mut(child) {
            let wanted = if hovered || locked {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            };
            visibility.set_if_neq(wanted);
        }
    }
}

/// On a gap strip while the pointer is over it: the label line the strip
/// hovers, which is the line under the pointer when the strip came under it.
#[derive(Component, Clone, Copy)]
struct TreeGapHover(Entity);

/// What finding the label line under a gap strip reads.
#[derive(bevy::ecs::system::SystemParam)]
struct GapLines<'w, 's> {
    gaps: Query<'w, 's, (&'static ChildOf, &'static TreeRowInsertZone), With<TreeViewRowPart>>,
    hovers: Query<'w, 's, &'static TreeGapHover>,
    children: Query<'w, 's, &'static Children>,
    tree_nodes: Query<'w, 's, &'static TreeNode>,
    expanded: Query<'w, 's, &'static TreeNodeExpanded>,
    row_children: Query<'w, 's, (), With<TreeRowChildren>>,
    contents: Query<'w, 's, (), (With<TreeRowContent>, With<TreeViewRowPart>)>,
    transforms: Query<'w, 's, (&'static ComputedNode, &'static UiGlobalTransform)>,
}

impl GapLines<'_, '_> {
    fn line_of(&self, row: Entity) -> Option<Entity> {
        self.children
            .get(row)
            .ok()?
            .iter()
            .find(|child| self.contents.contains(*child))
    }

    /// Whether `line` is drawn across `cursor_y`, in logical pixels.
    fn spans(&self, line: Entity, cursor_y: f32) -> bool {
        let Ok((computed, transform)) = self.transforms.get(line) else {
            return false;
        };
        let scale = computed.inverse_scale_factor();
        let half = computed.size().y / 2.0;
        let top = (transform.translation.y - half) * scale;
        let bottom = (transform.translation.y + half) * scale;
        (top..bottom).contains(&cursor_y)
    }

    /// The label line under the pointer at `cursor` while it is over `gap`.
    ///
    /// The strip above a row lies over that row's line. The strip below an
    /// expanded row lies over the line of its last descendant drawn, so the
    /// line is found by where the pointer is among the row and those
    /// descendants.
    fn under(&self, gap: Entity, cursor: Vec2) -> Option<Entity> {
        let (&ChildOf(row), side) = self.gaps.get(gap).ok()?;
        let own = self.line_of(row);
        if !side.after {
            return own;
        }
        let mut candidates = vec![row];
        let mut current = row;
        // The bound guards against a cycle rather than limiting tree depth.
        for _ in 0..64 {
            let Some(last) = last_visible_child_row(
                current,
                &self.children,
                &self.tree_nodes,
                &self.expanded,
                &self.row_children,
            ) else {
                break;
            };
            candidates.push(last);
            current = last;
        }
        candidates
            .iter()
            .rev()
            .filter_map(|&candidate| self.line_of(candidate))
            .find(|&line| self.spans(line, cursor.y))
            .or(own)
    }
}

fn hover_row(
    hover: On<PointerOver>,
    lines: GapLines,
    mut rows: RowPaint,
    mut locks: RowLocks,
    theme: Option<Res<UiTheme>>,
    mut commands: Commands,
) {
    let target = hover.event_target();
    let content = if lines.gaps.contains(target) {
        let Some(line) = lines.under(target, hover.pointer.position) else {
            return;
        };
        commands.entity(target).insert(TreeGapHover(line));
        line
    } else {
        target
    };
    let Ok((mut bg, mut border, line, selected, drop_painted)) = rows.get_mut(content) else {
        return;
    };
    if !drop_painted {
        paint_tree_row(theme.as_deref(), selected, true, &mut bg, &mut border);
    }
    show_row_lock(line, true, &mut locks);
    commands.entity(content).insert(TreeRowHovered);
}

fn unhover_row(
    out: On<PointerOut>,
    lines: GapLines,
    mut rows: RowPaint,
    mut locks: RowLocks,
    theme: Option<Res<UiTheme>>,
    mut commands: Commands,
) {
    let target = out.event_target();
    let content = if lines.gaps.contains(target) {
        let Ok(&TreeGapHover(line)) = lines.hovers.get(target) else {
            return;
        };
        commands.entity(target).remove::<TreeGapHover>();
        line
    } else {
        target
    };
    let Ok((mut bg, mut border, line, selected, drop_painted)) = rows.get_mut(content) else {
        return;
    };
    if !drop_painted {
        paint_tree_row(theme.as_deref(), selected, false, &mut bg, &mut border);
    }
    show_row_lock(line, false, &mut locks);
    commands.entity(content).remove::<TreeRowHovered>();
}

/// Paint every row's label line again when the theme changes, keeping the
/// lines a drag is over tinted.
fn repaint_rows_on_theme_change(theme: Res<UiTheme>, mut rows: RowRepaint) {
    for (mut bg, mut border, selected, hovered, drop_painted) in &mut rows {
        if !drop_painted {
            paint_tree_row(Some(&theme), selected, hovered, &mut bg, &mut border);
        }
    }
}

/// A lock set on a row stays shown.
fn show_lock_of_locked_row(add: On<Add<TreeRowLocked>>, mut locks: Query<&mut Visibility>) {
    if let Ok(mut visibility) = locks.get_mut(add.entity) {
        visibility.set_if_neq(Visibility::Inherited);
    }
}

/// A lock taken off a row hides again unless the pointer is over the row.
fn hide_lock_of_unlocked_row(
    remove: On<Remove<TreeRowLocked>>,
    parents: Query<&ChildOf>,
    hovered: Query<(), With<TreeRowHovered>>,
    mut locks: Query<&mut Visibility>,
) {
    let row_hovered = parents
        .get(remove.entity)
        .is_ok_and(|child_of| hovered.contains(child_of.parent()));
    if row_hovered {
        return;
    }
    if let Ok(mut visibility) = locks.get_mut(remove.entity) {
        visibility.set_if_neq(Visibility::Hidden);
    }
}

/// Highlight the row a drag is over, and start the clock that opens a closed
/// row rested on.
fn drag_enter_row(
    mut drag_enter: On<PointerDragEnter>,
    mut query: Query<&mut BackgroundColor, (With<TreeRowContent>, With<TreeViewRowPart>)>,
    parents: Query<&ChildOf>,
    mut spring: ResMut<TreeSpringLoad>,
    mut commands: Commands,
) {
    let content = drag_enter.event_target();
    let Ok(mut bg) = query.get_mut(content) else {
        return;
    };
    drag_enter.propagate(false);
    bg.0 = tokens::DROP_TARGET_BG;
    commands.entity(content).insert(TreeDropPainted);
    if let Ok(&ChildOf(row)) = parents.get(content) {
        spring.row = Some(row);
        spring.waited = 0.0;
    }
}

fn drag_leave_row(
    mut drag_leave: On<PointerDragLeave>,
    mut query: RowRepaint,
    theme: Option<Res<UiTheme>>,
    parents: Query<&ChildOf>,
    mut spring: ResMut<TreeSpringLoad>,
    mut commands: Commands,
) {
    let content = drag_leave.event_target();
    let Ok((mut bg, mut border, selected, hovered, _)) = query.get_mut(content) else {
        return;
    };
    drag_leave.propagate(false);
    paint_tree_row(theme.as_deref(), selected, hovered, &mut bg, &mut border);
    commands.entity(content).remove::<TreeDropPainted>();
    if let Ok(&ChildOf(row)) = parents.get(content)
        && spring.row == Some(row)
    {
        spring.row = None;
    }
}

fn drop_on_row(
    mut drag_drop: On<PointerDragDrop>,
    mut commands: Commands,
    parent_query: Query<&ChildOf>,
    tree_nodes: Query<&TreeNode>,
    mut query: RowRepaint,
    theme: Option<Res<UiTheme>>,
    mut cancelled: ResMut<TreeDragCancelled>,
) {
    let target_content = drag_drop.event_target();
    let Ok((mut bg, mut border, selected, hovered, _)) = query.get_mut(target_content) else {
        return;
    };
    drag_drop.propagate(false);
    paint_tree_row(theme.as_deref(), selected, hovered, &mut bg, &mut border);
    commands.entity(target_content).remove::<TreeDropPainted>();
    if std::mem::take(&mut cancelled.0) {
        return;
    }

    let Ok(&ChildOf(target_tree_row)) = parent_query.get(target_content) else {
        return;
    };
    let Ok(target_node) = tree_nodes.get(target_tree_row) else {
        return;
    };
    let Some(dragged_source) = find_source_entity(drag_drop.dropped, &parent_query, &tree_nodes)
    else {
        return;
    };

    commands.trigger(TreeRowDropped {
        entity: target_content,
        dragged_source,
        target_source: target_node.0,
    });
}

fn click_expand_toggle(
    mut click: On<PointerClick>,
    mut commands: Commands,
    toggles: Query<(), (With<TreeNodeExpandToggle>, With<TreeViewRowPart>)>,
    parent_query: Query<&ChildOf>,
    tree_node_query: Query<(Entity, &TreeNodeExpanded)>,
) {
    if !toggles.contains(click.event_target()) || click.button != PointerButton::Primary {
        return;
    }
    click.propagate(false);
    let mut current = click.event_target();
    for _ in 0..4 {
        if let Ok((entity, expanded)) = tree_node_query.get(current) {
            commands
                .entity(entity)
                .insert(TreeNodeExpanded(!expanded.0));
            return;
        }
        let Ok(&ChildOf(parent)) = parent_query.get(current) else {
            return;
        };
        current = parent;
    }
}

fn click_lock_toggle(
    click: On<crate::button::ButtonClickEvent>,
    locks: Query<(), (With<TreeRowLockToggle>, With<TreeViewRowPart>)>,
    parents: Query<&ChildOf>,
    tree_nodes: Query<&TreeNode>,
    mut commands: Commands,
) {
    if !locks.contains(click.entity) {
        return;
    }
    let Some(source) = row_source(click.entity, &parents, &tree_nodes) else {
        return;
    };
    commands.trigger(TreeRowLockToggled {
        entity: click.entity,
        source_entity: source,
    });
}

fn click_visibility_toggle(
    click: On<crate::button::ButtonClickEvent>,
    toggles: Query<(), (With<TreeRowVisibilityToggle>, With<TreeViewRowPart>)>,
    parents: Query<&ChildOf>,
    tree_nodes: Query<&TreeNode>,
    mut commands: Commands,
) {
    if !toggles.contains(click.entity) {
        return;
    }
    let Some(source) = row_source(click.entity, &parents, &tree_nodes) else {
        return;
    };
    commands.trigger(TreeRowVisibilityToggled {
        entity: click.entity,
        source_entity: source,
    });
}

/// Walk up the [`ChildOf`] chain from any deeply-nested UI entity until we find
/// a [`TreeNode`] ancestor, then return its source entity.
fn find_source_entity(
    entity: Entity,
    parents: &Query<&ChildOf>,
    tree_nodes: &Query<&TreeNode>,
) -> Option<Entity> {
    let mut current = entity;
    for _ in 0..8 {
        if let Ok(node) = tree_nodes.get(current) {
            return Some(node.0);
        }
        let Ok(&ChildOf(parent)) = parents.get(current) else {
            break;
        };
        current = parent;
    }
    None
}

/// The line drawn where a release would put what is being dragged.
///
/// One per tree, reconciled from [`TreeDropLine`] rather than spawned by
/// whichever zone was entered, so it follows the pointer between gaps.
#[derive(Component)]
pub struct TreeDropIndicator;

/// What a row's label really says, beside what it has room to show.
///
/// A name too long for the panel is cut down to fit, so the full one is kept
/// here. `shown` is the last text this crate wrote, which is how a name changed
/// from outside is told apart from the cut this made.
#[derive(Component, Debug, Clone, Default)]
pub struct TreeRowLabelFit {
    /// The name in full.
    pub full: String,
    /// The text last written into the label.
    pub shown: String,
    /// How wide the whole name was drawn, in logical pixels, from the last
    /// frame it was the text on screen. Zero until it has been.
    ///
    /// A cut label only measures the cut text, so the full width has to be
    /// remembered rather than re-measured.
    pub full_width: f32,
}

/// Marks a row label laid out to fill the row, and so one that may be cut down
/// to what the row has room for.
///
/// A label laid out to its own text narrows with every cut, so only a
/// row-filling label's width says anything about how much of the name fits.
#[derive(Component, Debug, Clone, Copy, Default)]
pub struct TreeRowLabelEllipsis;

/// The narrowest a row's label is ever laid out, in logical pixels: enough that
/// a cut name still says which node it is.
pub const LABEL_MIN_WIDTH: f32 = 64.0;

/// What the ellipsis is written with. Three ASCII dots rather than the
/// single character, which the icon font has no glyph for.
const ELLIPSIS: &str = "...";

/// How wide one character is taken to be, as a fraction of the font size, for a
/// label that has not been laid out yet. Deliberately under the average of the
/// editor's body face: an estimate that is wide cuts a name that fits.
const CHAR_WIDTH_RATIO: f32 = 0.5;

/// Cut a row's label down to the room the row gave it, and hang the full name
/// off it as a tooltip.
///
/// Bevy has no ellipsis mode, so the cut is made here. A name that fits is left
/// exactly as it was written and carries no tooltip. A label being renamed is
/// left alone: it is laid out to nothing while the entry stands in its place,
/// so the room it measures says nothing about the name.
pub fn ellipsize_tree_row_labels(
    mut labels: Query<
        (
            Entity,
            &mut Text,
            &ComputedNode,
            &TextLayoutInfo,
            Option<&mut TreeRowLabelFit>,
            Option<&crate::tooltip::Tooltip>,
        ),
        (With<TreeRowLabelEllipsis>, Without<TreeRowInlineRename>),
    >,
    mut commands: Commands,
) {
    for (entity, mut text, computed, layout, fit, tooltip) in &mut labels {
        let scale = computed.inverse_scale_factor();
        let available = computed.size().x * scale;
        if available <= 0.0 {
            continue;
        }
        let full = match fit.as_deref() {
            // The text is the one this wrote, so the name is whatever it was
            // cut from; anything else is a fresh write from outside.
            Some(fit) if fit.shown == text.0 => fit.full.clone(),
            _ => text.0.clone(),
        };
        let drawn = layout.size.x * scale;
        let full_width = if text.0 == full && drawn > 0.0 {
            drawn
        } else {
            match fit.as_deref() {
                Some(fit) if fit.full == full => fit.full_width,
                _ => 0.0,
            }
        };
        let per_char = if full_width > 0.0 {
            full_width / full.chars().count().max(1) as f32
        } else {
            tokens::TEXT_SIZE_PX * CHAR_WIDTH_RATIO
        };
        let wanted = if full_width > 0.0 && full_width <= available {
            full.clone()
        } else {
            let budget = (available / per_char).floor();
            let budget = if budget.is_finite() && budget > 0.0 {
                budget as usize
            } else {
                0
            };
            cut_to_fit(&full, budget)
        };
        if text.0 != wanted {
            text.0.clone_from(&wanted);
        }
        match fit {
            Some(mut fit) => {
                fit.full.clone_from(&full);
                fit.shown.clone_from(&wanted);
                fit.full_width = full_width;
            }
            None => {
                commands.entity(entity).insert(TreeRowLabelFit {
                    full: full.clone(),
                    shown: wanted.clone(),
                    full_width,
                });
            }
        }
        // Only on a change: written every frame, the insert and the remove were
        // two commands per row per frame.
        let shown = tooltip.map(|tooltip| tooltip.title.as_str());
        if wanted == full {
            if shown.is_some() {
                commands.entity(entity).remove::<crate::tooltip::Tooltip>();
            }
        } else if shown != Some(full.as_str()) {
            commands
                .entity(entity)
                .insert(crate::tooltip::Tooltip::title(full));
        }
    }
}

/// `name` shortened to `budget` characters, ending in `ELLIPSIS` when anything
/// was taken off. A budget with no room for the ellipsis yields as many
/// characters of the name as fit.
/// should still say something.
fn cut_to_fit(name: &str, budget: usize) -> String {
    if name.chars().count() <= budget {
        return name.to_string();
    }
    if budget <= ELLIPSIS.len() {
        return name.chars().take(budget).collect();
    }
    let kept: String = name.chars().take(budget - ELLIPSIS.len()).collect();
    format!("{kept}{ELLIPSIS}")
}

/// Marks a row or a list currently painted for a drag hanging over it.
///
/// A drag called off part way through raises neither `DragLeave` nor a drop, so
/// this is the record of what has to be painted back.
#[derive(Component, Debug, Clone, Copy, Default)]
pub struct TreeDropPainted;

/// Call off a drag on Escape: paint every tinted row and list back, drop the
/// line and the rest, and mark the lists so the release that follows moves
/// nothing.
///
/// Escape is read here rather than through the keymap: it abandons a gesture in
/// a list rather than being a command of its own.
pub fn cancel_tree_drag_on_escape(
    keys: Res<ButtonInput<KeyCode>>,
    painted: Query<Entity, With<TreeDropPainted>>,
    mut rows: Query<
        (
            &mut BackgroundColor,
            &mut BorderColor,
            Has<TreeRowSelected>,
            Has<TreeRowHovered>,
        ),
        With<TreeRowContent>,
    >,
    mut lists: Query<&mut BackgroundColor, Without<TreeRowContent>>,
    theme: Option<Res<UiTheme>>,
    mut line: ResMut<TreeDropLine>,
    mut spring: ResMut<TreeSpringLoad>,
    mut cancelled: ResMut<TreeDragCancelled>,
    mut commands: Commands,
) {
    if !keys.just_pressed(KeyCode::Escape) || painted.is_empty() {
        return;
    }
    for entity in &painted {
        if let Ok((mut bg, mut border, selected, hovered)) = rows.get_mut(entity) {
            paint_tree_row(theme.as_deref(), selected, hovered, &mut bg, &mut border);
        } else if let Ok(mut color) = lists.get_mut(entity) {
            color.0 = Color::NONE;
        }
        commands.entity(entity).remove::<TreeDropPainted>();
    }
    line.zone = None;
    spring.row = None;
    cancelled.0 = true;
}

/// Keep the drop line where [`TreeDropLine`] says, and nowhere when it
/// says nothing.
pub fn sync_tree_drop_line(
    mut commands: Commands,
    line: Res<TreeDropLine>,
    zones: Query<&TreeRowInsertZone>,
    parents: Query<&ChildOf>,
    transforms: Query<(&ComputedNode, &UiGlobalTransform)>,
    roots: Query<Entity, With<TreeRoot>>,
    indicators: Query<Entity, With<TreeDropIndicator>>,
    mut nodes: Query<&mut Node, With<TreeDropIndicator>>,
) {
    let wanted = line.zone.filter(|zone| zones.contains(*zone));
    let Some(zone) = wanted else {
        for indicator in &indicators {
            if let Ok(mut entity) = commands.get_entity(indicator) {
                entity.despawn();
            }
        }
        return;
    };
    let Some(root) = ancestor_tree_root(zone, &parents, &roots) else {
        return;
    };
    let (Ok((zone_computed, zone_transform)), Ok((root_computed, root_transform))) =
        (transforms.get(zone), transforms.get(root))
    else {
        return;
    };
    let side = zones.get(zone).is_ok_and(|side| side.after);
    // The gap the zone stands for is its own outer edge. Converted to logical
    // pixels, because that is what a `Node` offset is measured in while
    // `UiGlobalTransform` and `ComputedNode` are physical.
    let scale = root_computed.inverse_scale_factor();
    let centre =
        zone_transform.translation.y + if side { 1.0 } else { -1.0 } * zone_computed.size().y / 2.0;
    let top = (centre - (root_transform.translation.y - root_computed.size().y / 2.0)) * scale;
    let left = line.indent;

    match indicators.iter().next() {
        Some(indicator) => {
            if let Ok(mut node) = nodes.get_mut(indicator) {
                node.left = px(left);
                node.top = px(top - 1.0);
            }
        }
        None => {
            commands.spawn((
                TreeDropIndicator,
                Node {
                    position_type: PositionType::Absolute,
                    left: px(left),
                    right: px(0.0),
                    top: px(top - 1.0),
                    height: px(2.0),
                    ..default()
                },
                BackgroundColor(tokens::SELECTED_BORDER),
                ZIndex(10),
                Pickable::IGNORE,
                ChildOf(root),
            ));
        }
    }
}

/// Open a collapsed row the pointer has rested on during a drag, which is how a
/// nested drop is reached without letting go.
pub fn spring_load_tree_rows(
    time: Res<Time>,
    mut spring: ResMut<TreeSpringLoad>,
    expanded: Query<&TreeNodeExpanded>,
    mut commands: Commands,
) {
    let Some(row) = spring.row else { return };
    let Ok(state) = expanded.get(row) else {
        spring.row = None;
        return;
    };
    if state.0 {
        spring.row = None;
        return;
    }
    spring.waited += time.delta_secs();
    if spring.waited < SPRING_LOAD_DELAY {
        return;
    }
    spring.row = None;
    spring.waited = 0.0;
    if let Ok(mut entity) = commands.get_entity(row) {
        entity.insert(TreeNodeExpanded(true));
    }
}

/// Scroll the list while a drag rests near its top or bottom edge, so a
/// drop below the fold is reachable without letting go.
pub fn auto_scroll_tree_on_drag(
    time: Res<Time>,
    line: Res<TreeDropLine>,
    spring: Res<TreeSpringLoad>,
    pointers: Query<&bevy::picking::pointer::PointerLocation>,
    parents: Query<&ChildOf>,
    roots: Query<Entity, With<TreeRoot>>,
    transforms: Query<(&ComputedNode, &UiGlobalTransform)>,
    mut scrolls: Query<&mut ScrollPosition>,
) {
    let over = line.zone.or(spring.row);
    let Some(over) = over else { return };
    let Some(root) = ancestor_tree_root(over, &parents, &roots) else {
        return;
    };
    let Some(cursor) = pointers
        .iter()
        .find_map(|location| location.location().map(|it| it.position))
    else {
        return;
    };
    let Ok((computed, transform)) = transforms.get(root) else {
        return;
    };
    let half = computed.size().y / 2.0;
    let top = transform.translation.y - half;
    let bottom = transform.translation.y + half;
    let delta = if cursor.y < top + AUTO_SCROLL_MARGIN {
        -AUTO_SCROLL_SPEED
    } else if cursor.y > bottom - AUTO_SCROLL_MARGIN {
        AUTO_SCROLL_SPEED
    } else {
        return;
    };
    if let Ok(mut scroll) = scrolls.get_mut(root) {
        let content = computed.content_size().y * computed.inverse_scale_factor();
        let view = computed.size().y * computed.inverse_scale_factor();
        let max = (content - view).max(0.0);
        scroll.y = (scroll.y + delta * time.delta_secs()).clamp(0.0, max);
    }
}

/// The [`TreeRoot`] container `entity` sits under.
fn ancestor_tree_root(
    entity: Entity,
    parents: &Query<&ChildOf>,
    roots: &Query<Entity, With<TreeRoot>>,
) -> Option<Entity> {
    let mut current = entity;
    for _ in 0..64 {
        if roots.contains(current) {
            return Some(current);
        }
        let &ChildOf(parent) = parents.get(current).ok()?;
        current = parent;
    }
    None
}

/// Returns observers for the root tree container to handle deparenting
/// (drop-to-root).
///
/// The wash means "release here and the entity leaves its parent", so it
/// belongs to the container's own empty space: the gap strips over every row
/// stop their `DragLeave` and `DragDrop` but let `DragEnter` bubble, and a drag
/// starting from empty space carries nothing.
pub fn tree_container_drop_observers() -> impl Bundle {
    (
        observe(
            |mut drag_enter: On<PointerDragEnter>,
             parents: Query<&ChildOf>,
             tree_nodes: Query<&TreeNode>,
             mut bg_query: Query<&mut BackgroundColor>,
             mut commands: Commands| {
                drag_enter.propagate(false);
                if drag_enter.event_target() != drag_enter.original_event_target() {
                    return;
                }
                if find_source_entity(drag_enter.dragged, &parents, &tree_nodes).is_none() {
                    return;
                }
                if let Ok(mut bg) = bg_query.get_mut(drag_enter.event_target()) {
                    bg.0 = tokens::CONTAINER_DROP_TARGET_BG;
                    commands
                        .entity(drag_enter.event_target())
                        .insert(TreeDropPainted);
                }
            },
        ),
        observe(
            |mut drag_leave: On<PointerDragLeave>,
             mut bg_query: Query<&mut BackgroundColor>,
             mut line: ResMut<TreeDropLine>,
             mut spring: ResMut<TreeSpringLoad>,
             mut commands: Commands| {
                drag_leave.propagate(false);
                if let Ok(mut bg) = bg_query.get_mut(drag_leave.event_target()) {
                    bg.0 = Color::NONE;
                    commands
                        .entity(drag_leave.event_target())
                        .remove::<TreeDropPainted>();
                }
                line.zone = None;
                spring.row = None;
            },
        ),
        observe(
            |mut drag_drop: On<PointerDragDrop>,
             mut commands: Commands,
             parent_query: Query<&ChildOf>,
             tree_nodes: Query<&TreeNode>,
             mut bg_query: Query<&mut BackgroundColor>,
             mut cancelled: ResMut<TreeDragCancelled>| {
                drag_drop.propagate(false);
                let container = drag_drop.event_target();

                if let Ok(mut bg) = bg_query.get_mut(container) {
                    bg.0 = Color::NONE;
                    commands.entity(container).remove::<TreeDropPainted>();
                }
                if std::mem::take(&mut cancelled.0) {
                    return;
                }

                let Some(dragged_source) =
                    find_source_entity(drag_drop.dropped, &parent_query, &tree_nodes)
                else {
                    return;
                };

                commands.trigger(TreeRowDroppedOnRoot {
                    entity: container,
                    dragged_source,
                });
            },
        ),
    )
}

/// Keyboard navigation for tree views: arrow keys, Enter, F2, Delete.
///
/// These keys are read here rather than through the keymap, so nothing else
/// stands them down and the keybind dialog's recorder has to be checked here.
pub fn tree_keyboard_navigation(
    keyboard: Res<ButtonInput<KeyCode>>,
    capture: Option<Res<jackdaw_commands::KeymapCapture>>,
    mut focused: ResMut<TreeFocused>,
    tree_roots: Query<&Children, With<TreeRoot>>,
    tree_nodes: Query<(Entity, &TreeNodeExpanded, Option<&Children>), With<TreeNode>>,
    tree_row_children: Query<&Children, With<TreeRowChildren>>,
    tree_row_contents: Query<Entity, With<TreeRowContent>>,
    node_query: Query<(Option<&Node>, Option<&TreeRowParked>)>,
    mut commands: Commands,
    tree_node_query: Query<&TreeNode>,
    parents: Query<&ChildOf>,
    row_children: Query<(), With<TreeRowChildren>>,
    text_inputs: Query<(), With<crate::text_edit::EditorTextEdit>>,
    input_focus: Res<bevy::input_focus::InputFocus>,
    mut was_typing: Local<bool>,
) {
    if jackdaw_commands::KeymapCapture::is_recording(capture.as_deref()) {
        return;
    }
    // A field being typed into takes the keys; anything else holding focus does
    // not. Standing down for any focus at all left the arrow keys dead. A field
    // that let go of focus since the last pass did so on this frame's keys, as
    // Enter commits and unfocuses it, so those keys are the field's too.
    let typing = input_focus
        .get()
        .is_some_and(|entity| text_inputs.contains(entity));
    if std::mem::replace(&mut *was_typing, typing) || typing {
        return;
    }
    let visible_rows =
        collect_visible_rows(&tree_roots, &tree_nodes, &tree_row_children, &node_query);

    if visible_rows.is_empty() {
        return;
    }

    let current_idx = focused
        .0
        .and_then(|f| visible_rows.iter().position(|&e| e == f));

    if keyboard.just_pressed(KeyCode::ArrowDown) {
        let next = match current_idx {
            Some(i) if i + 1 < visible_rows.len() => Some(visible_rows[i + 1]),
            None if !visible_rows.is_empty() => Some(visible_rows[0]),
            _ => focused.0,
        };
        focused.0 = next;
    }

    if keyboard.just_pressed(KeyCode::ArrowUp) {
        let prev = match current_idx {
            Some(i) if i > 0 => Some(visible_rows[i - 1]),
            None if !visible_rows.is_empty() => Some(*visible_rows.last().unwrap()),
            _ => focused.0,
        };
        focused.0 = prev;
    }

    // Left closes the branch the walk is standing on, and on a row that is
    // already closed steps out to the row holding it.
    if keyboard.just_pressed(KeyCode::ArrowLeft)
        && let Some(focused_entity) = focused.0
        && let Ok((entity, expanded, _)) = tree_nodes.get(focused_entity)
    {
        if expanded.0 {
            commands.entity(entity).insert(TreeNodeExpanded(false));
        } else if let Some(parent_row) = enclosing_row(entity, &parents, &row_children) {
            focused.0 = Some(parent_row);
        }
    }

    if keyboard.just_pressed(KeyCode::ArrowRight)
        && let Some(focused_entity) = focused.0
        && let Ok((entity, expanded, children)) = tree_nodes.get(focused_entity)
    {
        // The marker, not its children: a branch that has not been opened
        // yet holds an empty container, which a `&Children` query does not
        // match.
        let has_children = children
            .into_iter()
            .flatten()
            .any(|c| row_children.contains(*c));
        if has_children && !expanded.0 {
            commands.entity(entity).insert(TreeNodeExpanded(true));
        }
    }

    if (keyboard.just_pressed(KeyCode::Enter) || keyboard.just_pressed(KeyCode::Space))
        && let Some(focused_entity) = focused.0
        && let Ok(tree_node) = tree_node_query.get(focused_entity)
        && let Ok((_, _, children)) = tree_nodes.get(focused_entity)
    {
        for child in children.into_iter().flatten().copied() {
            if tree_row_contents.contains(child) {
                commands.trigger(TreeRowClicked {
                    entity: child,
                    source_entity: tree_node.0,
                });
                break;
            }
        }
    }

    if keyboard.just_pressed(KeyCode::F2)
        && let Some(focused_entity) = focused.0
        && let Ok(tree_node) = tree_node_query.get(focused_entity)
    {
        commands.trigger(TreeRowStartRename {
            entity: focused_entity,
            source_entity: tree_node.0,
        });
    }
}

/// The row whose branch `row` sits inside: up through the
/// `TreeRowChildren` container that holds it. `None` at the top level.
fn enclosing_row(
    row: Entity,
    parents: &Query<&ChildOf>,
    row_children: &Query<(), With<TreeRowChildren>>,
) -> Option<Entity> {
    let container = parents.get(row).ok()?.parent();
    row_children.contains(container).then_some(())?;
    Some(parents.get(container).ok()?.parent())
}

/// Collect all visible tree row entities in depth-first order
fn collect_visible_rows(
    tree_roots: &Query<&Children, With<TreeRoot>>,
    tree_nodes: &Query<(Entity, &TreeNodeExpanded, Option<&Children>), With<TreeNode>>,
    tree_row_children: &Query<&Children, With<TreeRowChildren>>,
    node_query: &Query<(Option<&Node>, Option<&TreeRowParked>)>,
) -> Vec<Entity> {
    let mut result = Vec::new();

    for view_children in tree_roots.iter() {
        for child in view_children.iter() {
            collect_visible_rows_recursive(
                child,
                tree_nodes,
                tree_row_children,
                node_query,
                &mut result,
            );
        }
    }

    result
}

fn collect_visible_rows_recursive(
    entity: Entity,
    tree_nodes: &Query<(Entity, &TreeNodeExpanded, Option<&Children>), With<TreeNode>>,
    tree_row_children: &Query<&Children, With<TreeRowChildren>>,
    node_query: &Query<(Option<&Node>, Option<&TreeRowParked>)>,
    result: &mut Vec<Entity>,
) {
    let Ok((_, expanded, children)) = tree_nodes.get(entity) else {
        return;
    };

    if let Ok((node, parked)) = node_query.get(entity)
        && row_is_hidden(node, parked)
    {
        return;
    }

    result.push(entity);

    if expanded.0 {
        for child in children.into_iter().flatten().copied() {
            if let Ok(row_children) = tree_row_children.get(child) {
                for grandchild in row_children.iter() {
                    collect_visible_rows_recursive(
                        grandchild,
                        tree_nodes,
                        tree_row_children,
                        node_query,
                        result,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::input_focus::InputFocus;

    #[derive(Resource, Default)]
    struct Clicks(usize);

    /// A tree with one row the keyboard walk is standing on, and a text field
    /// beside it.
    fn walk_app() -> (App, Entity) {
        let mut app = App::new();
        app.init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<TreeFocused>()
            .init_resource::<InputFocus>()
            .init_resource::<Clicks>()
            .add_systems(Update, tree_keyboard_navigation)
            .add_observer(|_: On<TreeRowClicked>, mut clicks: ResMut<Clicks>| {
                clicks.0 += 1;
            });
        let source = app.world_mut().spawn_empty().id();
        let root = app.world_mut().spawn(TreeRoot).id();
        let row = app
            .world_mut()
            .spawn((TreeNode(source), TreeNodeExpanded(false), ChildOf(root)))
            .id();
        app.world_mut().spawn((TreeRowContent, ChildOf(row)));
        app.world_mut().resource_mut::<TreeFocused>().0 = Some(row);
        let field = app.world_mut().spawn(crate::text_edit::EditorTextEdit).id();
        (app, field)
    }

    fn press_enter(app: &mut App) {
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.release(KeyCode::Enter);
        keys.clear();
        keys.press(KeyCode::Enter);
    }

    #[test]
    fn enter_on_the_focused_row_clicks_it() {
        let (mut app, _field) = walk_app();
        press_enter(&mut app);
        app.update();
        assert_eq!(app.world().resource::<Clicks>().0, 1);
    }

    #[test]
    fn enter_that_commits_a_field_does_not_click_the_focused_row() {
        let (mut app, field) = walk_app();
        *app.world_mut().resource_mut::<InputFocus>() = InputFocus::from_entity(field);
        app.update();

        app.world_mut().resource_mut::<InputFocus>().clear();
        press_enter(&mut app);
        app.update();
        assert_eq!(
            app.world().resource::<Clicks>().0,
            0,
            "the press that took focus off the field belongs to the field",
        );

        press_enter(&mut app);
        app.update();
        assert_eq!(
            app.world().resource::<Clicks>().0,
            1,
            "the next press is the row's again",
        );
    }
}

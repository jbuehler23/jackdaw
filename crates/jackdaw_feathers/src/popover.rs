use bevy::picking::hover::Hovered;
use bevy::prelude::*;
use bevy::ui::clipping::update_clipping_system;
use bevy::ui::{
    ComputedUiRenderTargetInfo, ComputedUiTargetCamera, OverrideClip, UiGlobalTransform, UiSystems,
    UiTransform, Val2,
};
use bevy::ui_widgets::popover::{
    Popover, PopoverAlign, PopoverAnchor, PopoverPlacement, PopoverSide,
};
use jackdaw_commands::KeymapCapture;
use lucide_icons::Icon;

use crate::button::{ButtonClickEvent, ButtonVariant, IconButtonProps, icon_button};
use crate::tokens::{
    BACKGROUND_COLOR, BORDER_COLOR, CORNER_RADIUS_LG, TEXT_DISPLAY_COLOR, TEXT_SIZE,
};
use crate::utils::is_descendant_of;

const POPOVER_GAP: f32 = 4.0;

/// How close to the window edge the widget lets a popover go.
const WINDOW_MARGIN: f32 = 4.0;

pub fn plugin(app: &mut App) {
    app.add_observer(handle_popover_close_click)
        .add_observer(hang_popover_off_owner)
        .add_systems(Update, (handle_popover_dismiss, cleanup_tracked_popovers))
        .add_systems(
            PostUpdate,
            keep_popovers_in_window
                .in_set(UiSystems::Clipping)
                .before(update_clipping_system),
        );
}

/// Slides a placed popover along its cross axis until it lies inside the
/// window margin, when it fits in the window but none of its placements did.
#[derive(Component, Clone, Copy, Default, Debug)]
pub struct KeepInWindow;

/// Placement beside an anchor that keeps a popover inside the window: `side`
/// with `align` first, then the opposite side, then the other alignments on
/// both, then sliding along the window edge.
pub fn popover_placement(
    side: PopoverSide,
    align: PopoverAlign,
    gap: f32,
    window_margin: f32,
) -> (Popover, KeepInWindow) {
    let others = match align {
        PopoverAlign::Start => [PopoverAlign::End, PopoverAlign::Center],
        PopoverAlign::Center => [PopoverAlign::Start, PopoverAlign::End],
        PopoverAlign::End => [PopoverAlign::Start, PopoverAlign::Center],
    };
    let positions = [align]
        .into_iter()
        .chain(others)
        .flat_map(|align| [side, side.mirror()].map(|side| PopoverPlacement { side, align, gap }))
        .collect();
    (
        Popover {
            positions,
            window_margin,
        },
        KeepInWindow,
    )
}

fn keep_popovers_in_window(
    mut popovers: Query<
        (
            Entity,
            &Popover,
            &ComputedNode,
            &ComputedUiRenderTargetInfo,
            &mut UiTransform,
            &mut UiGlobalTransform,
        ),
        With<KeepInWindow>,
    >,
    children: Query<&Children>,
    mut descendants: Query<&mut UiGlobalTransform, Without<KeepInWindow>>,
) {
    for (entity, popover, node, target, mut transform, mut global) in &mut popovers {
        let Some(placement) = popover.positions.first() else {
            continue;
        };
        let scale = node.inverse_scale_factor();
        if scale <= 0.0 {
            continue;
        }
        let size = node.size() * scale;
        let center = global.translation * scale;
        let window =
            Rect::from_corners(Vec2::ZERO, target.logical_size()).inflate(-popover.window_margin);
        let shift = match placement.side {
            PopoverSide::Top | PopoverSide::Bottom => Vec2::new(
                slide_into(center.x, size.x, window.min.x, window.max.x),
                0.0,
            ),
            PopoverSide::Left | PopoverSide::Right => Vec2::new(
                0.0,
                slide_into(center.y, size.y, window.min.y, window.max.y),
            ),
        };
        if shift == Vec2::ZERO {
            continue;
        }
        let Val::Px(x) = transform.translation.x else {
            continue;
        };
        let Val::Px(y) = transform.translation.y else {
            continue;
        };
        transform.translation = Val2::px(x + shift.x, y + shift.y);
        let physical = shift / scale;
        let mut affine = global.affine();
        affine.translation += physical;
        *global = affine.into();
        let mut stack: Vec<Entity> = children.get(entity).map(|c| c.to_vec()).unwrap_or_default();
        while let Some(child) = stack.pop() {
            let Ok(mut child_global) = descendants.get_mut(child) else {
                continue;
            };
            let mut affine = child_global.affine();
            affine.translation += physical;
            *child_global = affine.into();
            if let Ok(grandchildren) = children.get(child) {
                stack.extend(grandchildren.iter());
            }
        }
    }
}

/// How far a span of `size` centered on `center` must move to lie within
/// `min..max`, or zero when it already does or cannot.
fn slide_into(center: f32, size: f32, min: f32, max: f32) -> f32 {
    if size > max - min {
        return 0.0;
    }
    let low = center - size / 2.0;
    let high = center + size / 2.0;
    if low < min {
        min - low
    } else if high > max {
        max - high
    } else {
        0.0
    }
}

/// What a popover belongs to: a press on its owner leaves it to the owner, and a
/// popover without a point position hangs off its owner.
#[derive(Component, Clone, Copy, Debug)]
pub struct PopoverOwner(pub Entity);

fn hang_popover_off_owner(
    add: On<Add<PopoverOwner>>,
    popovers: Query<(&PopoverOwner, &PopoverAnchor)>,
    cameras: Query<&ComputedUiTargetCamera>,
    mut commands: Commands,
) {
    let Ok((owner, anchor)) = popovers.get(add.entity) else {
        return;
    };
    if *anchor == PopoverAnchor::Parent {
        commands.entity(add.entity).insert(ChildOf(owner.0));
    } else if let Some(camera) = cameras
        .get(owner.0)
        .ok()
        .and_then(ComputedUiTargetCamera::get)
    {
        commands.entity(add.entity).insert(UiTargetCamera(camera));
    }
}

#[derive(Component)]
pub struct EditorPopover;

/// A popover closed by Escape or a press outside it, sent just before it is
/// despawned.
#[derive(EntityEvent, Clone, Copy, Debug)]
pub struct PopoverDismissed {
    pub entity: Entity,
}

#[derive(Component, Default)]
pub struct PopoverTracker {
    pub popover: Option<Entity>,
    pub trigger: Option<Entity>,
}

impl PopoverTracker {
    pub fn open(&mut self, popover: Entity, trigger: Entity) {
        self.popover = Some(popover);
        self.trigger = Some(trigger);
    }
}

pub fn activate_trigger(trigger: Entity, button_styles: &mut Query<&mut ButtonVariant>) {
    if let Ok(mut variant) = button_styles.get_mut(trigger) {
        *variant = ButtonVariant::ActiveAlt;
    }
}

pub fn deactivate_trigger(trigger: Entity, button_styles: &mut Query<&mut ButtonVariant>) {
    if let Ok(mut variant) = button_styles.get_mut(trigger) {
        *variant = ButtonVariant::Default;
    }
}

pub struct PopoverProps {
    pub side: PopoverSide,
    pub align: PopoverAlign,
    pub anchor: Entity,
    pub node: Option<Node>,
    pub padding: f32,
    pub gap: f32,
    pub z_index: i32,
    pub position: Option<Vec2>,
}

impl PopoverProps {
    pub fn new(anchor: Entity) -> Self {
        Self {
            side: PopoverSide::Bottom,
            align: PopoverAlign::Start,
            anchor,
            node: None,
            padding: 6.0,
            gap: 0.0,
            z_index: 100,
            position: None,
        }
    }

    /// Place the popover against this point, in UI logical pixels, rather than
    /// against the anchor's rectangle.
    pub fn with_position(mut self, position: impl Into<Option<Vec2>>) -> Self {
        self.position = position.into();
        self
    }

    /// The side and alignment tried first; [`popover_placement`] supplies the rest.
    pub fn with_placement(mut self, side: PopoverSide, align: PopoverAlign) -> Self {
        self.side = side;
        self.align = align;
        self
    }

    pub fn with_node(mut self, node: Node) -> Self {
        self.node = Some(node);
        self
    }

    pub fn with_padding(mut self, padding: f32) -> Self {
        self.padding = padding;
        self
    }

    pub fn with_gap(mut self, gap: f32) -> Self {
        self.gap = gap;
        self
    }

    pub fn with_z_index(mut self, z_index: i32) -> Self {
        self.z_index = z_index;
        self
    }
}

/// The behavior a popover needs and none of its looks: it hangs off its
/// anchor, or stands at the UI root when given a point, is placed by
/// [`Popover`], is dismissed by Escape or an outside press, and draws above
/// clipping and other UI. [`popover`] is this plus the editor's own frame.
pub fn popover_shell(props: &PopoverProps) -> impl Bundle + use<> {
    (
        EditorPopover,
        PopoverOwner(props.anchor),
        props
            .position
            .map_or(PopoverAnchor::Parent, PopoverAnchor::Point),
        popover_placement(props.side, props.align, POPOVER_GAP, WINDOW_MARGIN),
        OverrideClip,
        Hovered::default(),
        Visibility::Visible,
        GlobalZIndex(props.z_index),
    )
}

pub fn popover(props: PopoverProps) -> impl Bundle {
    let shell = popover_shell(&props);
    let PopoverProps {
        node, padding, gap, ..
    } = props;

    let base_node = node.unwrap_or_default();

    (
        shell,
        Node {
            position_type: PositionType::Absolute,
            padding: UiRect::all(px(padding)),
            row_gap: px(gap),
            border: UiRect::all(px(1.0)),
            border_radius: BorderRadius::all(CORNER_RADIUS_LG),
            flex_direction: FlexDirection::Column,
            ..base_node
        },
        BackgroundColor(BACKGROUND_COLOR.into()),
        BorderColor::all(BORDER_COLOR),
    )
}

fn handle_popover_dismiss(
    mut commands: Commands,
    popovers: Query<(Entity, &PopoverOwner, &Hovered), With<EditorPopover>>,
    parents: Query<&ChildOf>,
    keyboard: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    capture: Option<Res<KeymapCapture>>,
    anchor_hovered: Query<&Hovered, Without<EditorPopover>>,
) {
    if KeymapCapture::is_recording(capture.as_deref()) {
        return;
    }
    let esc_pressed = keyboard.just_pressed(KeyCode::Escape);
    let clicked = mouse.get_just_pressed().next().is_some();

    if !esc_pressed && !clicked {
        return;
    }

    let any_hovered = popovers.iter().any(|(_, _, hovered)| hovered.get());

    for (entity, anchor, hovered) in &popovers {
        // Don't dismiss on click if the anchor (trigger) is hovered,
        // let the anchor's click handler manage open/close toggling.
        if clicked && !esc_pressed {
            let anchor_is_hovered = anchor_hovered.get(anchor.0).is_ok_and(Hovered::get);
            if anchor_is_hovered {
                continue;
            }
        }

        if esc_pressed || !any_hovered {
            commands.trigger(PopoverDismissed { entity });
            commands.entity(entity).try_despawn();
            continue;
        }

        if hovered.get() {
            continue;
        }

        let has_hovered_nested_popover = popovers.iter().any(|(other_entity, _, other_hovered)| {
            other_entity != entity
                && other_hovered.get()
                && is_nested_in_popover(other_entity, entity, &popovers, &parents)
        });

        if !has_hovered_nested_popover {
            commands.trigger(PopoverDismissed { entity });
            commands.entity(entity).try_despawn();
        }
    }
}

fn is_nested_in_popover(
    popover_entity: Entity,
    target: Entity,
    popovers: &Query<(Entity, &PopoverOwner, &Hovered), With<EditorPopover>>,
    parents: &Query<&ChildOf>,
) -> bool {
    let Ok((_, anchor, _)) = popovers.get(popover_entity) else {
        return false;
    };
    if is_descendant_of(anchor.0, target, parents) {
        return true;
    }
    for (intermediate, _, _) in popovers.iter() {
        if intermediate == target || intermediate == popover_entity {
            continue;
        }
        if is_descendant_of(anchor.0, intermediate, parents)
            && is_nested_in_popover(intermediate, target, popovers, parents)
        {
            return true;
        }
    }
    false
}

#[derive(Component)]
pub struct PopoverCloseButton(Entity);

pub struct PopoverHeaderProps {
    pub title: String,
    pub popover: Entity,
}

impl PopoverHeaderProps {
    pub fn new(title: impl Into<String>, popover: Entity) -> Self {
        Self {
            title: title.into(),
            popover,
        }
    }
}

pub fn popover_header(
    props: PopoverHeaderProps,
    editor_font: &Handle<Font>,
    icon_font: &Handle<Font>,
) -> impl Bundle {
    let PopoverHeaderProps { title, popover } = props;

    (
        Node {
            width: percent(100),
            padding: UiRect::new(px(12.0), px(6.0), px(6.0), px(6.0)),
            border: UiRect::bottom(px(1.0)),
            justify_content: JustifyContent::SpaceBetween,
            align_items: AlignItems::Center,
            ..default()
        },
        BorderColor::all(BORDER_COLOR),
        children![
            (
                Text::new(title),
                TextFont {
                    font: editor_font.clone().into(),
                    font_size: TEXT_SIZE,
                    weight: FontWeight::SEMIBOLD,
                    ..default()
                },
                TextColor(TEXT_DISPLAY_COLOR.into()),
            ),
            (
                PopoverCloseButton(popover),
                icon_button(
                    IconButtonProps::new(Icon::X).variant(ButtonVariant::Ghost),
                    icon_font,
                ),
            ),
        ],
    )
}

pub fn popover_content() -> impl Bundle {
    Node {
        width: percent(100),
        flex_direction: FlexDirection::Column,
        row_gap: px(12.0),
        padding: UiRect::all(px(12.0)),
        ..default()
    }
}

fn cleanup_tracked_popovers(
    mut trackers: Query<&mut PopoverTracker>,
    popovers: Query<Entity, With<EditorPopover>>,
    mut button_styles: Query<&mut ButtonVariant>,
) {
    for mut tracker in &mut trackers {
        let Some(popover_entity) = tracker.popover else {
            continue;
        };

        if popovers.get(popover_entity).is_ok() {
            continue;
        }

        tracker.popover = None;

        if let Some(trigger_entity) = tracker.trigger {
            deactivate_trigger(trigger_entity, &mut button_styles);
        }
    }
}

fn handle_popover_close_click(
    trigger: On<ButtonClickEvent>,
    mut commands: Commands,
    close_buttons: Query<&PopoverCloseButton>,
) {
    let Ok(close_button) = close_buttons.get(trigger.entity) else {
        return;
    };
    commands.entity(close_button.0).try_despawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A popover hangs off its anchor, and one opened at a free position
    /// stands at the root, placed against that point.
    #[test]
    fn a_popover_hangs_off_its_anchor() {
        let mut world = World::new();
        world.add_observer(hang_popover_off_owner);
        let anchor = world.spawn(Node::default()).id();

        let anchored = world.spawn(popover(PopoverProps::new(anchor))).id();
        let free = world
            .spawn(popover(
                PopoverProps::new(anchor).with_position(Vec2::new(40.0, 60.0)),
            ))
            .id();
        world.flush();

        assert_eq!(
            world.get::<ChildOf>(anchored).map(ChildOf::parent),
            Some(anchor)
        );
        assert_eq!(world.get::<ChildOf>(free), None, "a point needs no parent");
        for entity in [anchored, free] {
            assert_eq!(
                world.get::<PopoverOwner>(entity).map(|owner| owner.0),
                Some(anchor)
            );
        }
        assert_eq!(
            world.get::<PopoverAnchor>(anchored),
            Some(&PopoverAnchor::Parent)
        );
        assert_eq!(
            world.get::<PopoverAnchor>(free),
            Some(&PopoverAnchor::Point(Vec2::new(40.0, 60.0)))
        );
    }

    /// The placement asked for comes first, then its mirror, then the other
    /// alignments on both sides.
    #[test]
    fn placement_tries_the_other_side_then_the_other_alignments() {
        let (popover, _) = popover_placement(PopoverSide::Right, PopoverAlign::Start, 2.0, 4.0);
        let order: Vec<_> = popover
            .positions
            .iter()
            .map(|placement| (placement.side, placement.align))
            .collect();
        assert_eq!(
            order,
            [
                (PopoverSide::Right, PopoverAlign::Start),
                (PopoverSide::Left, PopoverAlign::Start),
                (PopoverSide::Right, PopoverAlign::End),
                (PopoverSide::Left, PopoverAlign::End),
                (PopoverSide::Right, PopoverAlign::Center),
                (PopoverSide::Left, PopoverAlign::Center),
            ]
        );
        assert!(
            popover
                .positions
                .iter()
                .all(|placement| placement.gap == 2.0)
        );
        assert_eq!(popover.window_margin, 4.0);
    }

    /// A span sticking out of either end moves back in, and one larger than
    /// the room is left where it is.
    #[test]
    fn sliding_brings_an_overhanging_span_inside() {
        assert_eq!(slide_into(100.0, 40.0, 0.0, 200.0), 0.0);
        assert_eq!(slide_into(190.0, 40.0, 0.0, 200.0), -10.0);
        assert_eq!(slide_into(5.0, 40.0, 0.0, 200.0), 15.0);
        assert_eq!(slide_into(5.0, 400.0, 0.0, 200.0), 0.0);
    }

    /// A centered popover can still move to either end of its anchor.
    #[test]
    fn a_centered_placement_falls_back_to_both_ends() {
        let (popover, _) = popover_placement(PopoverSide::Bottom, PopoverAlign::Center, 0.0, 0.0);
        let aligns: Vec<_> = popover
            .positions
            .iter()
            .map(|placement| placement.align)
            .collect();
        assert_eq!(
            aligns,
            [
                PopoverAlign::Center,
                PopoverAlign::Center,
                PopoverAlign::Start,
                PopoverAlign::Start,
                PopoverAlign::End,
                PopoverAlign::End,
            ]
        );
    }

    /// Escape dismisses an open popover, and Escape is also a chord somebody
    /// may be recording. The popover a recorder has open is often the thing
    /// holding the recorder.
    #[test]
    fn a_recorded_escape_leaves_an_open_popover_open() {
        let mut app = App::new();
        app.init_resource::<ButtonInput<KeyCode>>();
        app.init_resource::<ButtonInput<MouseButton>>();
        app.insert_resource(KeymapCapture { recording: true });
        let anchor = app.world_mut().spawn(Hovered::default()).id();
        let popover = app
            .world_mut()
            .spawn((EditorPopover, PopoverOwner(anchor), Hovered::default()))
            .id();
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Escape);

        app.world_mut()
            .run_system_cached(handle_popover_dismiss)
            .expect("the system runs");
        assert!(
            app.world().get_entity(popover).is_ok(),
            "the popover survived the press that was naming a chord",
        );

        app.world_mut().resource_mut::<KeymapCapture>().recording = false;
        app.world_mut()
            .run_system_cached(handle_popover_dismiss)
            .expect("the system runs");
        assert!(
            app.world().get_entity(popover).is_err(),
            "and with nobody recording the same press dismisses it",
        );
    }
}

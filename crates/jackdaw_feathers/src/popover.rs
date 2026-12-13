use bevy::picking::hover::Hovered;
use bevy::prelude::*;
use bevy::ui::OverrideClip;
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
        .add_systems(Update, (handle_popover_dismiss, cleanup_tracked_popovers));
}

/// Placement beside an anchor that keeps a popover inside the window: `side`
/// with `align` first, then the opposite side, then the other alignments on both.
pub fn popover_placement(
    side: PopoverSide,
    align: PopoverAlign,
    gap: f32,
    window_margin: f32,
) -> Popover {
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
    Popover {
        positions,
        window_margin,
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
/// anchor, is placed by [`Popover`], is dismissed by Escape or an outside
/// press, and draws above clipping and other UI. [`popover`] is this plus
/// the editor's own frame.
pub fn popover_shell(props: &PopoverProps) -> impl Bundle + use<> {
    (
        EditorPopover,
        ChildOf(props.anchor),
        props
            .position
            .map_or(PopoverAnchor::Parent, PopoverAnchor::Point),
        popover_placement(props.side, props.align, POPOVER_GAP, WINDOW_MARGIN),
        OverrideClip,
        Hovered::default(),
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
    popovers: Query<(Entity, &ChildOf, &Hovered), With<EditorPopover>>,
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
            let anchor_is_hovered = anchor_hovered.get(anchor.parent()).is_ok_and(Hovered::get);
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
    popovers: &Query<(Entity, &ChildOf, &Hovered), With<EditorPopover>>,
    parents: &Query<&ChildOf>,
) -> bool {
    let Ok((_, anchor, _)) = popovers.get(popover_entity) else {
        return false;
    };
    if is_descendant_of(anchor.parent(), target, parents) {
        return true;
    }
    for (intermediate, _, _) in popovers.iter() {
        if intermediate == target || intermediate == popover_entity {
            continue;
        }
        if is_descendant_of(anchor.parent(), intermediate, parents)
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

    /// A popover hangs off its anchor, and one opened at a free position is
    /// placed against that point.
    #[test]
    fn a_popover_hangs_off_its_anchor() {
        let mut world = World::new();
        let anchor = world.spawn(Node::default()).id();

        let anchored = world.spawn(popover(PopoverProps::new(anchor))).id();
        let free = world
            .spawn(popover(
                PopoverProps::new(anchor).with_position(Vec2::new(40.0, 60.0)),
            ))
            .id();

        for entity in [anchored, free] {
            assert_eq!(
                world.get::<ChildOf>(entity).map(ChildOf::parent),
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
        let popover = popover_placement(PopoverSide::Right, PopoverAlign::Start, 2.0, 4.0);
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

    /// A centered popover can still move to either end of its anchor.
    #[test]
    fn a_centered_placement_falls_back_to_both_ends() {
        let popover = popover_placement(PopoverSide::Bottom, PopoverAlign::Center, 0.0, 0.0);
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
            .spawn((EditorPopover, ChildOf(anchor), Hovered::default()))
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

use bevy::feathers::controls::{FeathersTextInput, FeathersTextInputContainer};
use bevy::input_focus::{FocusCause, InputFocus};
use bevy::picking::hover::Hovered;
use bevy::prelude::*;
use bevy::text::{
    EditableText, FontCx, FontFeatureTag, FontFeatures, LayoutCx, LineBreak, LineHeight, TextEdit,
};
use bevy::ui::{
    AvailableSpace, ContentSize, InteractionDisabled, Measure, MeasureArgs, NodeMeasure, UiSystems,
};

use crate::icons::EditorFont;
use crate::tokens::{
    self, BORDER_COLOR, ELEVATED_BG, SHADOW_COLOR_LIGHT, TEXT_BODY_COLOR, TEXT_MUTED_COLOR,
    TEXT_SIZE, TEXT_SIZE_PX, TEXT_SIZE_SM,
};

pub fn plugin(app: &mut App) {
    app.add_systems(Update, setup_text_edit_input)
        .add_systems(
            PostUpdate,
            setup_text_edit_input
                .in_set(crate::WidgetSetupSystems)
                .before(apply_default_value),
        )
        .add_systems(
            Update,
            (
                (handle_unfocus, commit_on_unfocus).chain(),
                sync_text_edit_values,
            ),
        )
        .add_systems(
            PostUpdate,
            (apply_default_value, sync_placeholder_visibility).chain(),
        )
        .add_systems(
            PostUpdate,
            sync_multiline_content_size
                .in_set(UiSystems::Content)
                .after(bevy::ui::widget::update_editable_text_content_size)
                .after(apply_default_value),
        );
}

pub fn set_text_input_value(editable: &mut EditableText, text: String) {
    editable.editor_mut().set_text(&text);
    editable.queue_edit(TextEdit::TextEnd(false));
}

fn editable_text_string(editable: &EditableText) -> String {
    editable.value().into_owned()
}

#[derive(Event)]
pub struct TextEditCommitEvent {
    pub entity: Entity,
    pub text: String,
}

/// Synced from the inner `EditableText` every frame. Attach to the outer wrapper entity
/// so consumers can poll the current text value without reaching into child entities.
#[derive(Component, Default, Clone)]
pub struct TextEditValue(pub String);

const INPUT_HEIGHT: f32 = 28.0;
const WRAPPER_PADDING: f32 = 8.0;

#[derive(Component)]
pub struct EditorTextEdit;

#[derive(Component)]
struct MultilineTextEdit;

#[derive(Component)]
pub struct TextEditWrapper(pub Entity);

#[derive(Component)]
struct TextEditPlaceholderNode(Entity);

#[derive(Component)]
struct TextEditDefaultValue(String);

/// Select the value the field opens on, the moment that value arrives.
///
/// Queued here rather than by whoever spawned the field, because the default
/// value is written a frame later: a selection made before it arrives selects an
/// empty buffer.
#[derive(Component)]
struct TextEditSelectAllOnOpen;

#[derive(Component)]
pub struct TextEditConfig {
    label: Option<String>,
    placeholder: String,
    default_value: Option<String>,
    auto_focus: bool,
    disabled: bool,
    select_all_on_open: bool,
    multiline: bool,
    pub initialized: bool,
}

#[derive(Default)]
pub struct TextEditProps {
    pub label: Option<String>,
    pub placeholder: String,
    pub default_value: Option<String>,
    pub disabled: bool,
    pub auto_focus: bool,
    pub allow_empty: bool,
    pub grow: bool,
    /// Whether the value the field opens on is selected, so the first
    /// thing typed replaces it rather than being added to it.
    pub select_all_on_open: bool,
    pub multiline: bool,
}

impl TextEditProps {
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }
    pub fn with_placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = placeholder.into();
        self
    }
    pub fn with_default_value(mut self, value: impl Into<String>) -> Self {
        self.default_value = Some(value.into());
        self
    }
    pub fn allow_empty(mut self) -> Self {
        self.allow_empty = true;
        self
    }
    /// Open with the default value selected, so typing replaces it. For a field
    /// that stands in for something already written: a rename is nearly always a
    /// new name, and the old one is still there for an Escape.
    pub fn select_all_on_open(mut self) -> Self {
        self.select_all_on_open = true;
        self
    }
    pub fn grow(mut self) -> Self {
        self.grow = true;
        self
    }
    pub fn multiline(mut self) -> Self {
        self.multiline = true;
        self
    }
    pub fn auto_focus(mut self) -> Self {
        self.auto_focus = true;
        self
    }
    pub fn disabled(self) -> Self {
        self.with_disabled(true)
    }
    pub fn with_disabled(mut self, value: bool) -> Self {
        self.disabled = value;
        self
    }
}

pub fn text_edit(props: TextEditProps) -> impl Bundle {
    let TextEditProps {
        label,
        placeholder,
        default_value,
        auto_focus,
        allow_empty: _,
        disabled,
        select_all_on_open,
        grow: _,
        multiline,
    } = props;

    (
        Node {
            flex_direction: FlexDirection::Column,
            row_gap: px(3),
            flex_grow: 1.0,
            flex_shrink: 1.0,
            min_width: px(0),
            ..default()
        },
        TextEditConfig {
            label,
            placeholder,
            default_value,
            auto_focus,
            disabled,
            select_all_on_open,
            multiline,
            initialized: false,
        },
        TextEditValue::default(),
    )
}

fn setup_text_edit_input(
    mut commands: Commands,
    editor_font: Res<EditorFont>,
    mut configs: Query<(Entity, &mut TextEditConfig)>,
    mut focus: ResMut<InputFocus>,
) {
    let font = editor_font.0.clone();
    let tabular_figures: FontFeatures = [FontFeatureTag::TABULAR_FIGURES].into();

    for (entity, mut config) in &mut configs {
        if config.initialized {
            continue;
        }
        config.initialized = true;

        if let Some(ref label) = config.label {
            let label_entity = commands
                .spawn((
                    Text::new(label),
                    TextFont {
                        font: font.clone().into(),
                        font_size: TEXT_SIZE_SM,
                        weight: FontWeight::MEDIUM,
                        ..default()
                    },
                    TextColor(TEXT_MUTED_COLOR.into()),
                ))
                .id();
            crate::utils::attach_or_despawn(&mut commands, entity, label_entity);
        }

        let multiline = config.multiline;
        let wrapper_entity = commands
            .spawn((
                Node {
                    width: percent(100),
                    height: if multiline {
                        Val::Auto
                    } else {
                        px(INPUT_HEIGHT)
                    },
                    min_height: if multiline {
                        px(INPUT_HEIGHT)
                    } else {
                        Val::Auto
                    },
                    padding: UiRect::axes(px(tokens::SPACING_MD), px(tokens::SPACING_SM)),
                    border_radius: BorderRadius::all(px(tokens::BORDER_RADIUS_MD)),
                    align_items: if multiline {
                        AlignItems::Start
                    } else {
                        AlignItems::Center
                    },
                    column_gap: px(tokens::SPACING_MD),
                    border: UiRect::all(px(1)),
                    ..default()
                },
                BackgroundColor(ELEVATED_BG),
                BorderColor::all(Color::Srgba(BORDER_COLOR)),
                BoxShadow(vec![ShadowStyle {
                    x_offset: Val::ZERO,
                    y_offset: Val::ZERO,
                    blur_radius: Val::Px(1.0),
                    spread_radius: Val::Px(1.0),
                    color: SHADOW_COLOR_LIGHT,
                }]),
                Hovered::default(),
            ))
            .observe(|mut ev: On<bevy::picking::events::PointerDragStart>| {
                ev.propagate(false);
            })
            .observe(|mut ev: On<bevy::picking::events::PointerDrag>| {
                ev.propagate(false);
            })
            .observe(|mut ev: On<bevy::picking::events::PointerDragEnd>| {
                ev.propagate(false);
            })
            .observe(|mut ev: On<bevy::picking::events::PointerClick>| {
                ev.propagate(false);
            })
            .observe(|mut ev: On<bevy::picking::events::PointerPress>| {
                ev.propagate(false);
            })
            .id();

        // `entity` can be cascade-despawned by an inspector rebuild
        // between the `commands.spawn` of `wrapper_entity` above and
        // this `add_child` flushing; `attach_or_despawn` either
        // attaches cleanly or despawns the orphaned wrapper so no
        // stray UI node ends up at the window root.
        crate::utils::attach_or_despawn(&mut commands, entity, wrapper_entity);

        let line_height_px = (TEXT_SIZE_PX * 1.4).round();

        let mut text_input = commands.spawn((
            EditorTextEdit,
            TextFont {
                font: font.clone().into(),
                font_size: TEXT_SIZE,
                font_features: tabular_figures.clone(),
                ..default()
            },
            LineHeight::Px(line_height_px),
            TextColor(TEXT_BODY_COLOR.into()),
            Node {
                flex_grow: 1.0,
                min_width: if multiline { px(0) } else { Val::Auto },
                height: if multiline {
                    Val::Auto
                } else {
                    px(line_height_px)
                },
                justify_content: if multiline {
                    JustifyContent::Start
                } else {
                    JustifyContent::Center
                },
                overflow: Overflow::clip(),
                ..default()
            },
        ));

        if multiline {
            text_input.insert((
                MultilineTextEdit,
                TextLayout {
                    linebreak: LineBreak::WordBoundary,
                    ..default()
                },
            ));
        }

        if config.auto_focus && !config.disabled {
            focus.set(text_input.id(), FocusCause::Navigated);
        }

        if config.disabled {
            // The feathers input takes focus from its own press observer;
            // ignoring the pointer is what keeps a disabled field unfocusable.
            text_input.insert((InteractionDisabled, Pickable::IGNORE));
        }

        if let Some(ref default_value) = config.default_value {
            text_input.insert(TextEditDefaultValue(default_value.clone()));
            if config.select_all_on_open {
                text_input.insert(TextEditSelectAllOnOpen);
            }
        }

        let text_input_entity = text_input.id();

        crate::utils::attach_or_despawn(&mut commands, wrapper_entity, text_input_entity);

        if !config.placeholder.is_empty() {
            let placeholder_entity = commands
                .spawn((
                    TextEditPlaceholderNode(text_input_entity),
                    Text::new(config.placeholder.clone()),
                    TextFont {
                        font: font.clone().into(),
                        font_size: TEXT_SIZE,
                        font_features: tabular_figures.clone(),
                        ..default()
                    },
                    TextColor(TEXT_BODY_COLOR.with_alpha(0.2).into()),
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(WRAPPER_PADDING),
                        top: px(5.5),
                        display: Display::None,
                        ..default()
                    },
                    Pickable::IGNORE,
                ))
                .id();
            crate::utils::attach_or_despawn(&mut commands, wrapper_entity, placeholder_entity);
        }
        // `attach_or_despawn(entity, wrapper_entity)` above may have
        // already despawned `wrapper_entity` (if its parent field row
        // was cascade-despawned by a concurrent inspector rebuild).
        // Use the liveness-checked insert so we don't spam
        // `Entity despawned` errors when the wrapper is gone.
        crate::utils::insert_if_alive(
            &mut commands,
            wrapper_entity,
            TextEditWrapper(text_input_entity),
        );

        commands.queue(move |world: &mut World| {
            apply_feathers_text_input(world, wrapper_entity, text_input_entity);
        });
    }
}

/// Put the field's two entities on the feathers text input. The frame and the
/// input each carry their own layout and text style, and both scenes write theirs
/// over the entity, so the editor's are read off first and put back afterwards.
fn apply_feathers_text_input(world: &mut World, frame: Entity, input: Entity) {
    let frame_node = world.get::<Node>(frame).cloned();
    let applied = match world.get_entity_mut(frame) {
        Ok(mut frame) => frame.apply_scene(bsn! { @FeathersTextInputContainer }),
        Err(_) => return,
    };
    if let Err(error) = applied {
        error!("a text field frame did not spawn: {error}");
        return;
    }
    if let (Some(node), Ok(mut frame)) = (frame_node, world.get_entity_mut(frame)) {
        frame.insert((
            node,
            BackgroundColor(ELEVATED_BG),
            BorderColor::all(Color::Srgba(BORDER_COLOR)),
            BoxShadow(vec![ShadowStyle {
                x_offset: Val::ZERO,
                y_offset: Val::ZERO,
                blur_radius: Val::Px(1.0),
                spread_radius: Val::Px(1.0),
                color: SHADOW_COLOR_LIGHT,
            }]),
        ));
    }

    let input_node = world.get::<Node>(input).cloned();
    let font = world.get::<TextFont>(input).cloned();
    let color = world.get::<TextColor>(input).copied();
    let line_height = world.get::<LineHeight>(input).copied();
    let applied = match world.get_entity_mut(input) {
        Ok(mut input) => input.apply_scene(bsn! { @FeathersTextInput }),
        Err(_) => return,
    };
    if let Err(error) = applied {
        error!("a text field did not spawn: {error}");
        return;
    }
    let Ok(mut input) = world.get_entity_mut(input) else {
        return;
    };
    if let Some(node) = input_node {
        input.insert(node);
    }
    if let Some(font) = font {
        input.insert(font);
    }
    if let Some(color) = color {
        input.insert(color);
    }
    if let Some(line_height) = line_height {
        input.insert(line_height);
    }
    if input.get::<MultilineTextEdit>().is_some()
        && let Some(mut editable) = input.get_mut::<EditableText>()
    {
        editable.allow_newlines = true;
        editable.visible_lines = None;
    }
}

fn apply_default_value(
    mut commands: Commands,
    mut text_edits: Query<(
        Entity,
        &TextEditDefaultValue,
        &mut EditableText,
        Option<&TextEditSelectAllOnOpen>,
    )>,
) {
    for (entity, default_value, mut editable, select_all) in &mut text_edits {
        if editable_text_string(&editable).is_empty() {
            set_text_input_value(&mut editable, default_value.0.clone());
            // After the value, so the selection is over the value rather
            // than over the empty buffer it replaced.
            if select_all.is_some() {
                editable.queue_edit(TextEdit::SelectAll);
            }
        }
        commands
            .entity(entity)
            .remove::<TextEditDefaultValue>()
            .remove::<TextEditSelectAllOnOpen>();
    }
}

fn sync_placeholder_visibility(
    mut placeholder_nodes: Query<(&TextEditPlaceholderNode, &mut Node), Without<TextEditWrapper>>,
    text_edits: Query<&EditableText>,
) {
    for (link, mut node) in &mut placeholder_nodes {
        let Ok(editable) = text_edits.get(link.0) else {
            continue;
        };

        let show = editable_text_string(editable).is_empty();
        let display = if show { Display::Flex } else { Display::None };
        if node.display != display {
            node.display = display;
        }
    }
}

fn handle_unfocus(
    mut focus: ResMut<InputFocus>,
    keyboard: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    capture: Option<Res<jackdaw_commands::KeymapCapture>>,
    text_edits: Query<(&ChildOf, Has<MultilineTextEdit>), With<EditorTextEdit>>,
    wrappers: Query<&Hovered, With<TextEditWrapper>>,
) {
    if jackdaw_commands::KeymapCapture::is_recording(capture.as_deref()) {
        return;
    }
    let Some(focused_entity) = focus.get() else {
        return;
    };
    let Ok((child_of, multiline)) = text_edits.get(focused_entity) else {
        return;
    };
    let Ok(hovered) = wrappers.get(child_of.parent()) else {
        return;
    };

    let clicked_outside = mouse.get_just_pressed().next().is_some() && !hovered.get();
    let enter_dismiss = !multiline
        && (keyboard.just_pressed(KeyCode::Enter) || keyboard.just_pressed(KeyCode::NumpadEnter));
    let key_dismiss = keyboard.just_pressed(KeyCode::Escape) || enter_dismiss;

    if clicked_outside || key_dismiss {
        focus.clear();
    }
}

fn commit_on_unfocus(
    mut commands: Commands,
    focus: Res<InputFocus>,
    mut prev_focus: Local<Option<Entity>>,
    text_edits: Query<&EditableText, With<EditorTextEdit>>,
) {
    let prev = *prev_focus;
    *prev_focus = focus.get();

    let Some(was_focused) = prev else { return };
    if focus.get() == Some(was_focused) {
        return;
    }

    let Ok(editable) = text_edits.get(was_focused) else {
        return;
    };

    commands.trigger(TextEditCommitEvent {
        entity: was_focused,
        text: editable_text_string(editable),
    });
}

fn sync_text_edit_values(
    mut configs: Query<(&TextEditConfig, &Children, &mut TextEditValue)>,
    wrappers: Query<&TextEditWrapper>,
    editables: Query<&EditableText, With<EditorTextEdit>>,
) {
    for (config, children, mut value) in &mut configs {
        if !config.initialized {
            continue;
        }
        for child in children.iter() {
            let Ok(wrapper) = wrappers.get(child) else {
                continue;
            };
            let Ok(editable) = editables.get(wrapper.0) else {
                continue;
            };
            let text = editable_text_string(editable);
            if value.0 != text {
                value.0 = text;
            }
            break;
        }
    }
}

struct MultilineHeightMeasure {
    height: f32,
}

impl Measure for MultilineHeightMeasure {
    fn measure(&self, measure_args: MeasureArgs<'_>) -> Vec2 {
        let width = measure_args.resolve_width();
        let x = width
            .effective
            .unwrap_or(match measure_args.available_width {
                AvailableSpace::Definite(x) => x,
                AvailableSpace::MinContent | AvailableSpace::MaxContent => 0.0,
            });
        Vec2::new(x, self.height.max(INPUT_HEIGHT))
    }
}

fn wrap_width(
    entity: Entity,
    computed: &Query<&ComputedNode>,
    parents: &Query<&ChildOf>,
) -> Option<f32> {
    let mut current = entity;
    for _ in 0..16 {
        if let Ok(node) = computed.get(current) {
            let width = node.content_box().width();
            if width > 1.0 {
                return Some(width);
            }
        }
        current = parents.get(current).ok()?.parent();
    }
    None
}

fn sync_multiline_content_size(
    mut inputs: Query<(Entity, &mut EditableText, &mut ContentSize), With<MultilineTextEdit>>,
    computed: Query<&ComputedNode>,
    parents: Query<&ChildOf>,
    mut font_cx: ResMut<FontCx>,
    mut layout_cx: ResMut<LayoutCx>,
) {
    for (entity, mut editable, mut content_size) in &mut inputs {
        let Some(width) = wrap_width(entity, &computed, &parents) else {
            continue;
        };
        editable.editor.set_width(Some(width));
        let height = {
            let mut driver = editable.editor.driver(&mut font_cx, &mut layout_cx);
            driver.refresh_layout();
            driver.layout().height()
        };
        content_size.set(NodeMeasure::Custom(Box::new(MultilineHeightMeasure {
            height,
        })));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A placeholder whose visibility already matches its input is left
    /// untouched, so an idle text field does not relayout the UI every frame.
    #[test]
    fn a_settled_placeholder_is_not_rewritten() {
        let mut world = World::new();
        let input = world.spawn(EditableText::default()).id();
        let placeholder = world
            .spawn((TextEditPlaceholderNode(input), Node::default()))
            .id();
        let mut schedule = Schedule::default();
        schedule.add_systems(sync_placeholder_visibility);
        schedule.run(&mut world);

        world.increment_change_tick();
        let before = world.change_tick();
        schedule.run(&mut world);
        let node = world.entity(placeholder).get_ref::<Node>().expect("a node");
        assert!(
            !node
                .last_changed()
                .is_newer_than(before, world.change_tick()),
            "an unchanged placeholder must not be marked changed"
        );
    }
}

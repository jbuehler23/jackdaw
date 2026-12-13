//! The one row shape for a labeled control: the label above in small subdued
//! text, the control under it filling the row's width.
//!
//! A checkbox row is the exception: [`FieldRowProps::inline`] keeps its label
//! in a fixed column at the left of the box. Sub-values indent under their
//! feature via [`FieldRowProps::indented`].

use bevy::prelude::*;

use crate::tokens;

/// What a spawned field row hands back.
pub struct FieldRow {
    /// The row itself: where a marker, tooltip or observer goes.
    pub row: Entity,
    /// The slot under the label the caller fills with its widget.
    pub control: Entity,
}

#[derive(Clone, Default)]
pub struct FieldRowProps {
    pub label: String,
    /// Nesting depth; each level insets by [`tokens::FIELD_INDENT`].
    pub indent: u8,
    /// Label in a column at the left of the control rather than above it.
    pub inline: bool,
}

impl FieldRowProps {
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            indent: 0,
            inline: false,
        }
    }

    pub fn indented(mut self, levels: u8) -> Self {
        self.indent = levels;
        self
    }

    /// Put the label at the left of the control, for a checkbox.
    pub fn inline(mut self) -> Self {
        self.inline = true;
        self
    }

    fn inset(&self) -> f32 {
        f32::from(self.indent) * tokens::FIELD_INDENT
    }
}

/// Marker on a row [`spawn_field_row`] built, so the gutter pass can find it.
#[derive(Component)]
pub struct FieldRowNode;

/// Marker on a mark hung off a field row: the prefab override dot, the keyframe
/// diamond. Goes on the mark's own absolutely-positioned
/// wrapper, a direct child of the row.
///
/// A mark anchors to the top right of the row, on the label line of a stacked
/// row. The label gives up that strip while a mark is present, and the control
/// under it keeps the full width. An inline row gives up the strip on its one
/// line.
#[derive(Component)]
pub struct FieldRowDecoration;

/// Take [`tokens::FIELD_DECORATION_GUTTER`] out of the line a mark sits on and
/// give it back when the mark goes: the label of a stacked row, the whole of an
/// inline row.
pub fn reserve_decoration_gutters(
    marks: Query<&ChildOf, With<FieldRowDecoration>>,
    mut rows: Query<(Entity, &Children, &mut Node), With<FieldRowNode>>,
    mut labels: Query<&mut Node, Without<FieldRowNode>>,
) {
    let decorated: bevy::platform::collections::HashSet<Entity> =
        marks.iter().map(ChildOf::parent).collect();
    for (entity, children, mut node) in &mut rows {
        let gutter = if decorated.contains(&entity) {
            Val::Px(tokens::FIELD_DECORATION_GUTTER)
        } else {
            Val::Px(0.0)
        };
        let stacked = node.flex_direction == FlexDirection::Column;
        let (row_side, label_side) = if stacked {
            (Val::Px(0.0), gutter)
        } else {
            (gutter, Val::Px(0.0))
        };
        if node.padding.right != row_side {
            node.padding.right = row_side;
        }
        let Some(&label) = children.first() else {
            continue;
        };
        if let Ok(mut label) = labels.get_mut(label)
            && label.margin.right != label_side
        {
            label.margin.right = label_side;
        }
    }
}

/// Spawn a labeled row under `parent`. The label is the row's first child and
/// the control slot its second.
pub fn spawn_field_row(commands: &mut Commands, parent: Entity, props: FieldRowProps) -> FieldRow {
    if props.inline {
        spawn_inline_row(commands, parent, props)
    } else {
        spawn_stacked_row(commands, parent, props)
    }
}

fn label_text(label: String) -> impl Bundle {
    (
        Text::new(label),
        TextFont {
            font_size: tokens::TEXT_SIZE_SM,
            ..Default::default()
        },
        TextColor(tokens::TEXT_TERTIARY),
    )
}

fn spawn_stacked_row(commands: &mut Commands, parent: Entity, props: FieldRowProps) -> FieldRow {
    let inset = props.inset();
    let row = commands
        .spawn((
            FieldRowNode,
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(tokens::SPACING_XS),
                width: Val::Percent(100.0),
                min_width: Val::Px(0.0),
                min_height: Val::Px(tokens::FIELD_ROW_HEIGHT),
                padding: UiRect::left(Val::Px(inset)),
                ..Default::default()
            },
            ChildOf(parent),
        ))
        .id();

    commands.spawn((
        label_text(props.label),
        TextLayout {
            linebreak: bevy::text::LineBreak::NoWrap,
            ..Default::default()
        },
        Node {
            min_width: Val::Px(0.0),
            overflow: Overflow::clip(),
            ..Default::default()
        },
        ChildOf(row),
    ));

    let control = commands
        .spawn((
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(tokens::SPACING_XS),
                width: Val::Percent(100.0),
                min_width: Val::Px(0.0),
                ..Default::default()
            },
            ChildOf(row),
        ))
        .id();

    FieldRow { row, control }
}

fn spawn_inline_row(commands: &mut Commands, parent: Entity, props: FieldRowProps) -> FieldRow {
    let inset = props.inset();
    let row = commands
        .spawn((
            FieldRowNode,
            Node {
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                align_items: AlignItems::Center,
                column_gap: Val::Px(tokens::SPACING_SM),
                row_gap: Val::Px(tokens::SPACING_XS),
                width: Val::Percent(100.0),
                min_height: Val::Px(tokens::FIELD_ROW_HEIGHT),
                padding: UiRect::left(Val::Px(inset)),
                ..Default::default()
            },
            ChildOf(parent),
        ))
        .id();

    commands.spawn((
        label_text(props.label),
        Node {
            width: Val::Px((tokens::FIELD_LABEL_WIDTH - inset).max(0.0)),
            min_width: Val::Px(tokens::FIELD_LABEL_MIN_WIDTH),
            flex_shrink: 1.0,
            overflow: Overflow::clip(),
            ..Default::default()
        },
        ChildOf(row),
    ));

    let control = commands
        .spawn((
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(tokens::SPACING_XS),
                flex_grow: 1.0,
                flex_shrink: 1.0,
                flex_basis: Val::Px(tokens::FIELD_CONTROL_MIN_WIDTH),
                min_width: Val::Px(0.0),
                ..Default::default()
            },
            ChildOf(row),
        ))
        .id();

    FieldRow { row, control }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Resource, Default)]
    struct Spawned(Option<(Entity, Entity)>);

    fn spawn(props: FieldRowProps) -> App {
        let mut app = App::new();
        app.init_resource::<Spawned>();
        let id = app.world_mut().register_system(
            move |mut commands: Commands, mut out: ResMut<Spawned>| {
                let parent = commands.spawn(Node::default()).id();
                let row = spawn_field_row(&mut commands, parent, props.clone());
                out.0 = Some((row.row, row.control));
            },
        );
        app.world_mut().run_system(id).unwrap();
        app.world_mut().flush();
        app
    }

    fn label_of(app: &App, row: Entity) -> Entity {
        app.world().get::<Children>(row).unwrap()[0]
    }

    #[test]
    fn a_row_stacks_its_label_above_a_full_width_control() {
        let app = spawn(FieldRowProps::new("Metallic"));
        let (row, control) = app.world().resource::<Spawned>().0.unwrap();

        let row_node = app.world().get::<Node>(row).unwrap();
        assert_eq!(row_node.flex_direction, FlexDirection::Column);
        assert_eq!(app.world().get::<Children>(row).unwrap()[1], control);
        assert_eq!(
            app.world().get::<Node>(control).unwrap().width,
            Val::Percent(100.0)
        );

        let label = label_of(&app, row);
        assert_eq!(
            app.world().get::<TextColor>(label).unwrap().0,
            tokens::TEXT_TERTIARY
        );
        assert_eq!(
            app.world().get::<TextFont>(label).unwrap().font_size,
            tokens::TEXT_SIZE_SM
        );
    }

    #[test]
    fn indenting_a_stacked_row_insets_label_and_control_together() {
        for indent in [0u8, 1, 2] {
            let app = spawn(FieldRowProps::new("Metallic").indented(indent));
            let (row, _) = app.world().resource::<Spawned>().0.unwrap();
            let inset = f32::from(indent) * tokens::FIELD_INDENT;
            assert_eq!(
                app.world().get::<Node>(row).unwrap().padding.left,
                Val::Px(inset)
            );
        }
    }

    /// An inline row's label column is the alignment contract: an indented
    /// row takes its inset out of the label, so every checkbox still starts
    /// at the same x as its unindented neighbors.
    #[test]
    fn indenting_an_inline_row_narrows_the_label_instead_of_moving_the_control() {
        for indent in [0u8, 1, 2] {
            let app = spawn(FieldRowProps::new("Enabled").inline().indented(indent));
            let (row, _) = app.world().resource::<Spawned>().0.unwrap();
            let label = label_of(&app, row);
            let inset = f32::from(indent) * tokens::FIELD_INDENT;

            let row_node = app.world().get::<Node>(row).unwrap();
            assert_eq!(row_node.flex_direction, FlexDirection::Row);
            assert_eq!(row_node.padding.left, Val::Px(inset));
            let label_node = app.world().get::<Node>(label).unwrap();
            assert_eq!(
                label_node.width,
                Val::Px(tokens::FIELD_LABEL_WIDTH - inset),
                "indent must come out of the label column"
            );
        }
    }

    fn run_gutters(app: &mut App) {
        let id = app.world_mut().register_system(reserve_decoration_gutters);
        app.world_mut().run_system(id).unwrap();
    }

    /// The strip comes out of a stacked row's label line, so the control under
    /// it keeps the full width, and comes back when the mark goes. That the
    /// control keeps its width is measured against a layout pass in the
    /// editor's `inspector_val` suite.
    #[test]
    fn a_stacked_row_takes_the_gutter_from_its_label_while_marked() {
        let mut app = spawn(FieldRowProps::new("Metallic"));
        let (row, _) = app.world().resource::<Spawned>().0.unwrap();
        let label = label_of(&app, row);
        let gutter = Val::Px(tokens::FIELD_DECORATION_GUTTER);
        let sides = |app: &App| {
            (
                app.world().get::<Node>(row).unwrap().padding.right,
                app.world().get::<Node>(label).unwrap().margin.right,
            )
        };

        run_gutters(&mut app);
        assert_eq!(sides(&app), (Val::Px(0.0), Val::Px(0.0)));

        let mark = app
            .world_mut()
            .spawn((FieldRowDecoration, ChildOf(row)))
            .id();
        run_gutters(&mut app);
        assert_eq!(
            sides(&app),
            (Val::Px(0.0), gutter),
            "the label clears the strip the mark lands in, the row does not",
        );

        app.world_mut().entity_mut(mark).despawn();
        run_gutters(&mut app);
        assert_eq!(
            sides(&app),
            (Val::Px(0.0), Val::Px(0.0)),
            "the strip comes back when the mark goes",
        );
    }

    #[test]
    fn an_inline_row_takes_the_gutter_from_its_one_line_while_marked() {
        let mut app = spawn(FieldRowProps::new("Enabled").inline());
        let (row, _) = app.world().resource::<Spawned>().0.unwrap();
        app.world_mut().spawn((FieldRowDecoration, ChildOf(row)));
        run_gutters(&mut app);
        assert_eq!(
            app.world().get::<Node>(row).unwrap().padding.right,
            Val::Px(tokens::FIELD_DECORATION_GUTTER),
        );
    }

    #[test]
    fn every_row_is_at_least_one_row_high() {
        for props in [
            FieldRowProps::new("Metallic"),
            FieldRowProps::new("Enabled").inline(),
        ] {
            let app = spawn(props);
            let (row, _) = app.world().resource::<Spawned>().0.unwrap();
            assert_eq!(
                app.world().get::<Node>(row).unwrap().min_height,
                Val::Px(tokens::FIELD_ROW_HEIGHT)
            );
        }
    }
}

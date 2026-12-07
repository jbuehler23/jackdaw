//! A collapsible titled card: native feathers pane, a disclosure toggle
//! that owns the collapsed state, an icon and a title.
//!
//! This is the one grouping grammar for stacked fields. A surface that
//! needs its own markers on the card inserts them on the returned
//! entities rather than building a second card of its own.

use std::borrow::Cow;
use std::collections::HashMap;

use bevy::feathers::containers::{pane, pane_body, pane_header};
use bevy::feathers::controls::{ButtonVariant, FeathersDisclosureToggle, FeathersToolButton};
use bevy::prelude::*;
use bevy::ui::Checked;
use bevy::ui_widgets::{ToggleChecked, ValueChange};
use jackdaw_widgets::collapsible::{CollapsibleBody, CollapsibleHeader, CollapsibleSection};
use lucide_icons::Icon;

use crate::icons::icon_scene;
use crate::tokens;

pub fn plugin(app: &mut App) {
    app.init_resource::<PanelCardCollapseState>()
        .add_observer(on_disclosure_change);
}

/// Which keyed cards the user has closed, so a panel that rebuilds does
/// not reopen what was shut.
///
/// Keyed by a caller-supplied string rather than by entity, because the
/// entity is exactly what a rebuild destroys. A card with no key is not
/// recorded and always opens at its default.
///
/// The inspector keeps its own equivalent, `InspectorCollapseState`, keyed
/// by card title and scoped to the inspector's rebuild pass.
#[derive(Resource, Default)]
pub struct PanelCardCollapseState(pub HashMap<String, bool>);

impl PanelCardCollapseState {
    /// What `key` was last left at, or `default` if it has never been
    /// toggled.
    pub fn collapsed(&self, key: &str, default: bool) -> bool {
        self.0.get(key).copied().unwrap_or(default)
    }

    pub fn set(&mut self, key: &str, collapsed: bool) {
        self.0.insert(key.to_string(), collapsed);
    }
}

/// The key a card records its collapsed state under. Absent on cards that
/// do not want to be remembered.
#[derive(Component)]
pub struct PanelCardKey(pub Cow<'static, str>);

/// Links a disclosure toggle to the section it expands. Spawned on the
/// toggle by [`spawn_panel_card`] and by any other card that wants the
/// same collapse behaviour.
#[derive(Component)]
pub struct DisclosureSection(pub Entity);

/// Entities a spawned card exposes.
pub struct PanelCard {
    pub section: Entity,
    pub header: Entity,
    /// Where the caller stacks its rows.
    pub body: Entity,
    /// Absent on a card built with `collapsible(false)`.
    pub disclosure: Option<Entity>,
}

#[derive(Clone)]
pub struct PanelCardProps {
    pub title: String,
    pub icon: Option<Icon>,
    /// How this card opens the first time. A keyed card that has been
    /// toggled since uses what the user left it at instead.
    pub default_collapsed: bool,
    /// Key to remember the collapsed state under, across rebuilds.
    pub key: Option<Cow<'static, str>>,
    /// Whether the header carries a disclosure toggle.
    pub collapsible: bool,
}

impl PanelCardProps {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            icon: None,
            default_collapsed: false,
            key: None,
            collapsible: true,
        }
    }

    pub fn with_icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// State how this card opens. Set per call site rather than per title,
    /// since two surfaces may open the same section differently.
    pub fn default_collapsed(mut self, collapsed: bool) -> Self {
        self.default_collapsed = collapsed;
        self
    }

    pub fn collapsible(mut self, collapsible: bool) -> Self {
        self.collapsible = collapsible;
        self
    }

    pub fn remembered_as(mut self, key: impl Into<Cow<'static, str>>) -> Self {
        self.key = Some(key.into());
        self
    }
}

pub fn spawn_panel_card(
    commands: &mut Commands,
    parent: Entity,
    props: PanelCardProps,
    icon_font: &Handle<Font>,
    collapse: &PanelCardCollapseState,
) -> PanelCard {
    let collapsed = match &props.key {
        Some(key) => collapse.collapsed(key, props.default_collapsed),
        None => props.default_collapsed,
    };
    let body_display = if collapsed {
        Display::None
    } else {
        Display::Flex
    };

    let section = commands
        .spawn_scene((pane(), bsn! { Node { width: percent(100) } }))
        .insert((CollapsibleSection { collapsed }, ChildOf(parent)))
        .id();

    let header = commands
        .spawn_scene((
            pane_header(),
            bsn! {
                Node {
                    justify_content: JustifyContent::Start,
                    column_gap: {Val::Px(tokens::SPACING_SM)},
                    width: percent(100),
                }
            },
        ))
        .insert((CollapsibleHeader, ChildOf(section)))
        .id();

    if let Some(key) = props.key {
        commands.entity(section).insert(PanelCardKey(key));
    }

    let title_row = commands
        .spawn((
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(tokens::SPACING_SM),
                flex_grow: 1.0,
                ..Default::default()
            },
            ChildOf(header),
        ))
        .id();

    let disclosure = props.collapsible.then(|| {
        let mut disclosure = commands.spawn_scene(bsn! { @FeathersDisclosureToggle });
        disclosure.insert((ChildOf(title_row), DisclosureSection(section)));
        if !collapsed {
            disclosure.insert(Checked);
        }
        disclosure.id()
    });

    if let Some(icon) = props.icon {
        commands.spawn((
            Text::new(String::from(icon.unicode())),
            TextFont {
                font: icon_font.clone().into(),
                font_size: tokens::TEXT_SIZE,
                ..Default::default()
            },
            TextColor(tokens::TEXT_SECONDARY),
            ChildOf(title_row),
        ));
    }
    commands.spawn((
        Text::new(props.title),
        TextFont {
            font_size: tokens::TEXT_SIZE_SM,
            ..Default::default()
        },
        TextColor(tokens::TEXT_DISPLAY_COLOR.into()),
        ChildOf(title_row),
    ));

    if let Some(disclosure) = disclosure {
        commands
            .entity(header)
            .observe(move |click: On<PointerClick>, mut commands: Commands| {
                if click.button == PointerButton::Primary {
                    commands.trigger(ToggleChecked { entity: disclosure });
                }
            });
    }

    let body = commands
        .spawn_scene((
            pane_body(),
            bsn! {
                Node {
                    width: percent(100),
                    display: {body_display},
                }
            },
        ))
        .insert((CollapsibleBody, ChildOf(section)))
        .id();

    PanelCard {
        section,
        header,
        body,
        disclosure,
    }
}

/// Drive the section's collapsed flag and body visibility from the
/// disclosure toggle's checked state. `value` is the expanded state, so
/// `collapsed = !value`. The toggle does not self-manage `Checked`; set it
/// here so the chevron rotates.
pub fn on_disclosure_change(
    change: On<ValueChange<bool>>,
    toggles: Query<&DisclosureSection>,
    mut sections: Query<(&mut CollapsibleSection, &Children, Option<&PanelCardKey>)>,
    mut bodies: Query<&mut Node, With<CollapsibleBody>>,
    collapse: Option<ResMut<PanelCardCollapseState>>,
    mut commands: Commands,
) {
    let toggle = change.source;
    let Ok(link) = toggles.get(toggle) else {
        return;
    };
    let expanded = change.value;

    crate::utils::set_marker_if_alive::<Checked>(&mut commands, toggle, expanded);

    let Ok((mut section, children, key)) = sections.get_mut(link.0) else {
        return;
    };
    section.collapsed = !expanded;
    if let (Some(key), Some(mut collapse)) = (key, collapse) {
        collapse.set(&key.0, !expanded);
    }

    for child in children.iter() {
        if let Ok(mut node) = bodies.get_mut(child) {
            node.display = if expanded {
                Display::Flex
            } else {
                Display::None
            };
        }
    }
}

/// Options for [`spawn_inspector_card`].
#[derive(Clone, Default)]
pub struct InspectorCardOpts {
    pub icon: Option<Icon>,
    /// Show a remove (X) button in the header, marked [`InspectorCardRemoveButton`].
    pub removable: bool,
    pub collapsible: bool,
    pub collapsed: bool,
}

/// Entities a spawned inspector card exposes to the caller.
pub struct InspectorCardEntities {
    pub section: Entity,
    pub header: Entity,
    pub body: Entity,
    /// Present when `opts.removable`; the caller wires the remove action.
    pub remove_button: Option<Entity>,
    /// Present when `opts.collapsible`; the control that owns the open state.
    pub disclosure: Option<Entity>,
}

/// Marker on the remove (X) button so a consumer can observe its clicks.
#[derive(Component)]
pub struct InspectorCardRemoveButton;

/// A [`spawn_panel_card`] with an optional remove button at the end of its
/// header. The caller fills `body`.
pub fn spawn_inspector_card(
    commands: &mut Commands,
    parent: Entity,
    title: &str,
    icon_font: &Handle<Font>,
    opts: InspectorCardOpts,
) -> InspectorCardEntities {
    let mut props = PanelCardProps::new(title)
        .default_collapsed(opts.collapsed)
        .collapsible(opts.collapsible);
    if let Some(icon) = opts.icon {
        props = props.with_icon(icon);
    }
    let card = spawn_panel_card(
        commands,
        parent,
        props,
        icon_font,
        &PanelCardCollapseState::default(),
    );

    let remove_button = opts.removable.then(|| {
        commands
            .spawn_scene(bsn! {
                @FeathersToolButton {
                    @caption: bsn! { @icon_scene(Icon::X.unicode(), tokens::TEXT_SIZE_SM_PX) },
                    @variant: {ButtonVariant::Plain}
                }
            })
            .insert((InspectorCardRemoveButton, ChildOf(card.header)))
            .id()
    });

    InspectorCardEntities {
        section: card.section,
        header: card.header,
        body: card.body,
        remove_button,
        disclosure: card.disclosure,
    }
}

/// Spawn a labeled field row under `body`. Returns the slot entity for the
/// caller's input widget.
pub fn spawn_inspector_field_row(commands: &mut Commands, body: Entity, label: &str) -> Entity {
    let row = commands
        .spawn((
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(tokens::SPACING_XS),
                ..Default::default()
            },
            ChildOf(body),
        ))
        .id();

    commands.spawn((
        Text::new(label.to_string()),
        TextFont {
            font_size: tokens::TEXT_SIZE_SM,
            ..Default::default()
        },
        TextColor(tokens::TEXT_SECONDARY),
        Node {
            min_width: Val::Px(64.0),
            flex_shrink: 0.0,
            ..Default::default()
        },
        ChildOf(row),
    ));

    commands
        .spawn((
            Node {
                flex_grow: 1.0,
                ..Default::default()
            },
            ChildOf(row),
        ))
        .id()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Resource, Default)]
    struct CardStore(Option<InspectorCardEntities>);

    fn card_app() -> App {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
        ))
        .init_asset::<Image>()
        .init_asset::<Font>()
        .add_observer(on_disclosure_change)
        .init_resource::<CardStore>();
        app
    }

    fn spawn_card(app: &mut App, opts: InspectorCardOpts) -> InspectorCardEntities {
        let system_id = app.world_mut().register_system(
            move |mut commands: Commands, mut store: ResMut<CardStore>| {
                let parent = commands.spawn(Node::default()).id();
                store.0 = Some(spawn_inspector_card(
                    &mut commands,
                    parent,
                    "Test",
                    &Handle::default(),
                    opts.clone(),
                ));
            },
        );
        app.world_mut().run_system(system_id).unwrap();
        app.world_mut().flush();
        app.world_mut()
            .resource_mut::<CardStore>()
            .0
            .take()
            .unwrap()
    }

    #[test]
    fn a_removable_inspector_card_puts_a_tool_button_in_its_header() {
        let mut app = card_app();
        let card = spawn_card(
            &mut app,
            InspectorCardOpts {
                removable: true,
                collapsible: true,
                icon: Some(Icon::Move3d),
                collapsed: false,
            },
        );

        assert!(
            app.world()
                .get::<CollapsibleSection>(card.section)
                .is_some()
        );
        assert!(app.world().get::<CollapsibleBody>(card.body).is_some());
        assert!(app.world().get::<CollapsibleHeader>(card.header).is_some());
        let remove = card
            .remove_button
            .expect("a removable card has a remove button");
        assert!(
            app.world()
                .get::<InspectorCardRemoveButton>(remove)
                .is_some()
        );
        assert!(app.world().get::<FeathersToolButton>(remove).is_some());
        assert_eq!(
            app.world().get::<ChildOf>(remove).map(ChildOf::parent),
            Some(card.header),
            "the remove button sits in the header, outside the title row"
        );
    }

    #[test]
    fn a_panel_card_keeps_the_pane_frame_under_its_own_layout() {
        let mut app = card_app();
        let card = spawn_card(
            &mut app,
            InspectorCardOpts {
                collapsible: true,
                collapsed: true,
                ..Default::default()
            },
        );
        let node = |entity: Entity| app.world().get::<Node>(entity).cloned().unwrap();

        let section = node(card.section);
        assert_eq!(section.width, Val::Percent(100.0));
        assert_eq!(section.flex_direction, FlexDirection::Column);

        let header = node(card.header);
        assert_eq!(header.width, Val::Percent(100.0));
        assert_eq!(header.justify_content, JustifyContent::Start);
        assert_ne!(header.padding, UiRect::ZERO, "the pane header's padding");
        assert_ne!(header.border, UiRect::ZERO, "the pane header's border");
        assert_ne!(header.min_height, Val::Auto, "the pane header's height");

        let body = node(card.body);
        assert_eq!(body.width, Val::Percent(100.0));
        assert_eq!(body.display, Display::None, "the card starts collapsed");
        assert_ne!(body.padding, UiRect::ZERO, "the pane body's padding");
        assert_ne!(body.row_gap, Val::ZERO, "the pane body's row gap");
    }

    #[test]
    fn a_fixed_inspector_card_has_no_disclosure_toggle() {
        let mut app = card_app();
        let card = spawn_card(&mut app, InspectorCardOpts::default());
        assert!(card.disclosure.is_none());
        let mut toggles = app
            .world_mut()
            .query_filtered::<(), With<FeathersDisclosureToggle>>();
        assert_eq!(toggles.iter(app.world()).count(), 0);
        assert_eq!(
            app.world().get::<Node>(card.body).map(|node| node.display),
            Some(Display::Flex)
        );
    }

    /// The card's open state is its feathers disclosure toggle's `Checked`.
    #[test]
    fn the_card_opens_on_a_feathers_disclosure_toggle() {
        let mut app = card_app();
        let card = spawn_card(
            &mut app,
            InspectorCardOpts {
                collapsible: true,
                ..Default::default()
            },
        );
        let disclosure = card.disclosure.expect("a collapsible card has a toggle");

        assert!(
            app.world()
                .get::<FeathersDisclosureToggle>(disclosure)
                .is_some()
        );
        assert!(
            app.world().get::<Checked>(disclosure).is_some(),
            "a card that opens expanded starts checked"
        );

        app.world_mut().trigger(ValueChange {
            source: disclosure,
            value: false,
            is_final: true,
        });
        app.world_mut().flush();

        assert!(app.world().get::<Checked>(disclosure).is_none());
        assert!(
            app.world()
                .get::<CollapsibleSection>(card.section)
                .is_some_and(|section| section.collapsed),
            "collapsing marks the section collapsed"
        );
        assert_eq!(
            app.world().get::<Node>(card.body).map(|node| node.display),
            Some(Display::None),
            "collapsing hides the body"
        );
    }

    /// A card the user has never touched opens the way its surface asked
    /// for; one they have closed stays closed through the next rebuild,
    /// which is why the state is keyed by string and not by entity.
    #[test]
    fn a_toggled_card_outlives_the_entity_it_was_toggled_on() {
        let mut state = PanelCardCollapseState::default();
        assert!(!state.collapsed("materials.window.surface", false));
        assert!(state.collapsed("materials.window.textures", true));

        state.set("materials.window.textures", false);
        assert!(
            !state.collapsed("materials.window.textures", true),
            "a card opened by hand must not snap shut on the next rebuild",
        );

        state.set("materials.window.surface", true);
        assert!(state.collapsed("materials.window.surface", false));
    }

    /// Two surfaces may show the same section and want it to open
    /// differently, so nothing keyed off the title decides this.
    #[test]
    fn surfaces_keep_their_own_default_for_the_same_section_name() {
        let state = PanelCardCollapseState::default();
        assert!(!state.collapsed("materials.window.textures", false));
        assert!(state.collapsed("terrain.textures.textures", true));
    }
}

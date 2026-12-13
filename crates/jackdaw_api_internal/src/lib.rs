//! Public API for Jackdaw editor extensions.
//!
//! Extensions are entities. An extension entity holds an [`lifecycle::Extension`]
//! component, and every registration (operators, windows, input bindings,
//! panel extensions) spawns child entities under it. Unloading an
//! extension is `world.entity_mut(ext).despawn()`; Bevy cascades through
//! the children and a few observers handle the non-ECS cleanup.
//!
//! Minimal extension:
//!
//! ```ignore
//! use bevy::prelude::*;
//! use jackdaw_extension::prelude::*;
//!
//! #[operator(id = "sample.place_cube")]
//! fn place_cube(_: In<OperatorParameters>, mut commands: Commands) -> OperatorResult {
//!     commands.spawn((Name::new("Cube"), Transform::default()));
//!     OperatorResult::Finished
//! }
//!
//! #[derive(Default)]
//! struct MyCoolExtension;
//!
//! impl JackdawExtension for MyCoolExtension {
//!     fn id(&self) -> String { "sample.cool".into() }
//!     fn register(&self, ctx: &mut ExtensionRegistrar<'_>) {
//!         ctx.register_operator::<PlaceCubeOp>();
//!         ctx.bind_operator_host::<PlaceCubeOp>([PresetInput::key("KeyC")]);
//!     }
//! }
//! ```

pub mod asset_kinds;
pub mod brush;
pub mod document;
pub mod entity_icons;
pub mod extensions_config;
pub mod inspector;
pub mod keymap;
pub mod lifecycle;
pub mod operator;
pub mod pie;
mod registries;
pub mod runtime;
pub mod selection;
pub mod snapshot;
pub mod terrain;
pub mod tools;
pub mod viewport;
pub mod widgets;

use std::borrow::Cow;
use std::sync::Arc;

use bevy::ecs::{system::IntoObserverSystem, world::EntityWorldMut};
use bevy::prelude::*;
use jackdaw_input::{ActionOf, ActionSettings, Fire, InputActionPlugin, InputContext};
use jackdaw_panels::{
    DockWindowDescriptor, WindowRegistry, WorkspaceDescriptor, WorkspaceRegistry,
};

use operator::{CallOperatorSettings, Operator};
use registries::WindowExtensionRegistry;
use snapshot::{ActiveSnapshotter, SceneSnapshot};

pub use asset_kinds::{AssetKind, AssetKindSource, AssetKinds};

/// The name an asset kind went by before every kind shared one registry.
pub type DefinitionAssetType = AssetKind;
/// The name the kind registry went by before every kind shared one.
pub type DefinitionAssetTypes = AssetKinds;
pub use entity_icons::EntityIconRegistry;
pub use jackdaw_api_macros as macros;
pub use jackdaw_api_macros::operator;
pub use lucide_icons;

use crate::lifecycle::{ExtensionResourceOf, OperatorAction, ResourceId};
use crate::operator::OperatorCommandsExt as _;
use crate::{
    lifecycle::{
        ExtensionKind, OperatorEntity, RegisteredMenuEntry, RegisteredWindow,
        RegisteredWindowExtension, RegisteredWorkspace,
    },
    operator::ExecutionContext,
};

pub use jackdaw_panels::area::{DefaultArea, ToAnchorId};
pub use keymap::{
    ActiveKeymapPreset, BuiltinActions, DefaultKeymap, KeymapApplyReport, KeymapPreset,
    PresetBinding, PresetContext, PresetInput, PresetPhase, PresetSpawnedBinding,
    apply_keymap_preset, load_active_keymap_preset, mouse_button_from_name, mouse_button_name,
    save_active_keymap_preset,
};
pub use lifecycle::{ActiveModalOperator, Extension, ExtensionCatalog};
pub use operator::{CallOperatorError, OperatorResult, OperatorWorldExt};
pub use pie::PlayState;
pub use snapshot::SceneSnapshotter;
pub use widgets::{WidgetDefinition, WidgetInstantiateContext, WidgetRegistry};

/// Re-exports plugin authors will want in one import.
pub mod prelude {
    pub use crate::{
        ExtensionContext, ExtensionPoint, ExtensionRegistrar, JackdawExtension,
        MenuEntryDescriptor, PanelContext, WindowDescriptor,
        asset_kinds::{AssetKind, AssetKindSource, AssetKinds},
        lifecycle::{
            ActiveModalQuery, Extension, ExtensionAppExt as _, ExtensionCatalog, ExtensionKind,
            RegisteredMenuEntry, RegisteredWindow,
        },
        macros::operator,
        operator::{
            CallOperatorSettings, ExecutionContext, IntoOperatorResult, Operator,
            OperatorCommandsExt as _, OperatorParameters, OperatorResult, OperatorSignature,
            OperatorSystemId, OperatorWorldExt as _, ParamSpec,
        },
        pie::PlayState,
        runtime::{GameApp, GamePlugin, GameRegistered, GameRegistry, GameSystems},
        snapshot::{ActiveSnapshotter, SceneSnapshot, SceneSnapshotter},
        widgets::{WidgetDefinition, WidgetInstantiateContext, WidgetRegistry},
    };
    // Re-export Bevy's SystemId here so Operator impls don't need to import it.
    pub use bevy::ecs::system::SystemId;
}

/// Whether the editor shows its project launcher or an open project.
///
/// Scene tooling runs only in [`AppState::Editor`]; gate an extension's
/// systems with `run_if(in_state(AppState::Editor))`.
#[derive(States, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AppState {
    #[default]
    ProjectSelect,
    Editor,
}

/// Marks an entity the editor spawns for itself, such as a material preview,
/// a gizmo mesh or a panel's camera, rather than one of the scene's.
///
/// Tools that pick or gather scene geometry skip these.
#[derive(Component, Copy, Clone, Default, Debug)]
pub struct EditorEntity;

/// Work the editor is still doing off the main thread, such as a bake.
///
/// An extension spawns an entity carrying it when the work starts and
/// despawns it when the work lands. While any exists the editor is not idle,
/// so a remote `wait` for idle keeps waiting.
#[derive(Component, Clone, Debug)]
pub struct BackgroundTask {
    /// What the work is, as a person would name it.
    pub label: Cow<'static, str>,
}

/// Trait implemented by every extension. Declares the extension's name
/// and registration logic; the framework handles everything else.
pub trait JackdawExtension: Send + Sync + 'static {
    /// A unique identifier for this extension. This will be used to refer to the extension internally.
    /// The prefix `"jackdaw."` as well as the name `jackdaw` itself are reserved for built-in extensions.
    fn id(&self) -> String;

    /// A human-readable name for this extension. This will be displayed in UIs.
    fn label(&self) -> String {
        self.id()
    }

    /// A human-readable description for this extension. This will be displayed in UIs.
    fn description(&self) -> String {
        "".to_string()
    }

    /// Classify this extension. Defaults to [`ExtensionKind::Regular`].
    ///
    /// The Extensions dialog reads this to split the list into Built-in
    /// and Custom sections. Reserved as a future hook for marketplace
    /// categories.
    fn kind(&self) -> ExtensionKind {
        ExtensionKind::Regular
    }

    /// Main registration logic. Called each time the extension is
    /// enabled. Spawn operators, windows, input action entities, and any
    /// other owned state here.
    fn register(&self, registrar: &mut ExtensionRegistrar<'_>);

    /// A Bevy [`Plugin`] added to the editor `App` before it runs.
    ///
    /// Use it for what [`ExtensionRegistrar`] cannot do on a running
    /// world: plugin groups, schedules, system sets, and systems that must
    /// run whether or not a window is open. The editor adds it only for
    /// extensions enabled at launch, before [`Self::register`] runs.
    /// Plugins cannot be removed, so enabling such an extension later, or
    /// loading a build whose plugin has a different [`Plugin::name`], asks
    /// for a restart instead of activating it. A reload whose plugin keeps
    /// its name activates live and keeps the plugin added at launch.
    ///
    /// A closure `|app: &mut App| { ... }` is a plugin too.
    fn app_plugin(&self) -> Option<Box<dyn Plugin>> {
        None
    }

    /// Optional hook called before the extension entity despawns.
    ///
    /// Child-entity cleanup handles registered windows, operators, input
    /// contexts, and observers automatically. Override only for non-ECS
    /// state (file handles, network sessions, and the like).
    #[expect(unused_variables, reason = "The default implementation does nothing")]
    fn unregister(&self, world: &mut World, extension_entity: Entity) {}
}

/// Passed to [`JackdawExtension::register`]. Holds the extension entity
/// and provides helpers that spawn child entities under it.
///
/// Wraps `&mut World` rather than `&mut App` because extensions may be
/// loaded from world-only contexts such as the Extensions dialog's
/// enable/disable observer.
pub struct ExtensionContext<'a> {
    world: &'a mut World,
    extension_entity: Entity,
}

/// Host-owned registration interface presented to extension authors.
///
/// The registrar records ownership for everything installed through it so
/// disabling or replacing an extension can remove those registrations live.
pub type ExtensionRegistrar<'a> = ExtensionContext<'a>;

/// Host-owned input context for dynamically installed extensions.
///
/// Marketplace authors bind operators through
/// [`ExtensionContext::bind_operator_host`] so activation never needs startup
/// `App` access and disabling removes the action entities immediately.
#[derive(Component, Default)]
#[require(InputContext)]
pub struct ExtensionInputContext;

impl<'a> ExtensionContext<'a> {
    pub fn new(world: &'a mut World, extension_entity: Entity) -> Self {
        Self {
            world,
            extension_entity,
        }
    }

    /// Calls [`World::init_resource`] to initialize a resource, ensuring that it is removed on unload.
    pub fn init_resource<T: Resource + Default>(&mut self) -> &mut Self {
        let id = self.world.init_resource::<T>();
        self.world.spawn(ExtensionResourceOf {
            entity: self.id(),
            resource_id: ResourceId(id),
        });
        self
    }

    /// Calls [`World::insert_resource`] to initialize a resource, ensuring that it is removed on unload.
    pub fn insert_resource<T: Resource>(&mut self, resource: T) -> &mut Self {
        self.world.insert_resource(resource);
        let id = self
            .world
            .component_id::<T>()
            .expect("resource_id should be Some since resource was just inserted");
        self.world.spawn(ExtensionResourceOf {
            entity: self.id(),
            resource_id: ResourceId(id),
        });
        self
    }

    /// Calls [`World::add_observer`] to initialize an observer, ensuring that it is removed on unload.
    pub fn add_observer<E: EventPattern, M>(
        &mut self,
        system: impl IntoObserverSystem<E, M>,
    ) -> &mut Self {
        self.entity_mut().with_child(Observer::new(system));
        self
    }

    /// The root [`lifecycle::Extension`] entity.
    ///
    /// See also: [`ExtensionContext::entity`] and [`ExtensionContext::entity_mut`].
    pub fn id(&self) -> Entity {
        self.extension_entity
    }

    /// Register a dock window. Spawns a [`RegisteredWindow`] marker
    /// entity as a child of the extension entity; a cleanup observer
    /// calls `WindowRegistry::unregister` when the marker despawns.
    ///
    /// A window id that is empty or holds a `?` is logged and the window is
    /// left out.
    pub fn register_window(&mut self, descriptor: WindowDescriptor) -> &mut Self {
        if !jackdaw_panels::is_valid_window_id(&descriptor.id) {
            error!(
                "window id `{}` is empty or holds a `?`, so the window is not registered",
                descriptor.id
            );
            return self;
        }
        let ext = self.extension_entity;
        let dock_descriptor = DockWindowDescriptor {
            id: descriptor.id.clone(),
            name: descriptor.name,
            icon: descriptor.icon,
            default_area: descriptor.default_area.anchor_id().to_string(),
            priority: descriptor.priority.unwrap_or(100),
            build: descriptor.build,
            unlisted: descriptor.unlisted,
        };
        self.world
            .resource_mut::<WindowRegistry>()
            .register(dock_descriptor);
        self.world
            .spawn((RegisteredWindow { id: descriptor.id }, ChildOf(ext)));
        self
    }

    /// Register a UI widget the editor can create from its Add menu.
    ///
    /// The registration is owned by this extension entity and is removed
    /// automatically when the extension unloads.
    pub fn register_widget(&mut self, definition: WidgetDefinition) -> &mut Self {
        let id = definition.id.to_string();
        let registration = self
            .world
            .resource_mut::<WidgetRegistry>()
            .register_scoped(definition);
        self.world.spawn((
            lifecycle::RegisteredWidgetDefinition { id, registration },
            ChildOf(self.extension_entity),
        ));
        self
    }

    /// Register an asset kind, a reflected type the project keeps one value
    /// per file. The registration goes when the extension unloads.
    pub fn register_asset_kind(&mut self, asset_kind: AssetKind) -> &mut Self {
        let ext = self.extension_entity;
        let kind = asset_kind.kind.clone();
        self.world.resource_mut::<AssetKinds>().register(asset_kind);
        self.world.spawn((
            crate::asset_kinds::RegisteredAssetKind { kind },
            ChildOf(ext),
        ));
        self
    }

    /// Register a workspace, usually made with [`WorkspaceDescriptor::new`]
    /// from a [`DockLayout`](jackdaw_panels::DockLayout). Its dock is checked
    /// as a saved one is: repairs are logged, and a workspace whose dock
    /// cannot be shown is logged and left out.
    pub fn register_workspace(&mut self, mut descriptor: WorkspaceDescriptor) -> &mut Self {
        if let Some(dock) = descriptor.dock.take() {
            match dock.validated() {
                Ok((dock, repairs)) => {
                    for repair in repairs {
                        warn!("the layout of workspace `{}`: {repair}", descriptor.id);
                    }
                    descriptor.dock = Some(dock);
                }
                Err(error) => {
                    error!(
                        "the layout of workspace `{}` cannot be shown, so it is not registered: {error}",
                        descriptor.id
                    );
                    return self;
                }
            }
        }
        let ext = self.extension_entity;
        let id = descriptor.id.clone();
        self.world
            .resource_mut::<WorkspaceRegistry>()
            .register(descriptor);
        self.world.spawn((RegisteredWorkspace { id }, ChildOf(ext)));
        self
    }

    /// Spawn an entity as a child of the extension entity. Typically
    /// used for input context entities with action bindings:
    /// `ctx.spawn((MyContext, actions![...]))`.
    ///
    /// The returned [`EntityWorldMut`] lets the caller keep adding
    /// components or children. Anything spawned this way is torn down
    /// when the extension unloads.
    pub fn spawn<'w>(&'w mut self, bundle: impl Bundle) -> EntityWorldMut<'w> {
        let ext = self.extension_entity;
        let mut ec = self.world.spawn(bundle);
        ec.insert(ChildOf(ext));
        ec
    }

    /// Get the extension's root entity. Useful for inserting components that you want to
    /// be torn down on unload.
    pub fn entity<'w>(&'w self) -> EntityRef<'w> {
        self.world.entity(self.extension_entity)
    }

    /// Get the extension's root entity mutably. Useful for inserting components that you want to
    /// be torn down on unload.
    pub fn entity_mut<'w>(&'w mut self) -> EntityWorldMut<'w> {
        self.world.entity_mut(self.extension_entity)
    }

    /// Register an operator. Spawns an `OperatorEntity` as a child of the
    /// extension entity. Any action tagged with the operator's id
    /// dispatches it when it fires; the binding's condition shapes the
    /// timing (press, release, double click).
    pub fn register_operator<O: Operator>(&mut self) -> &mut Self {
        let ext = self.extension_entity;

        let (execute, invoke, availability_check, cancel) = {
            let mut queue = bevy::ecs::world::CommandQueue::default();
            let mut commands = Commands::new(&mut queue, self.world);
            let execute = O::register_execute(&mut commands);
            let invoke = O::register_invoke(&mut commands);
            let availability_check = O::register_availability_check(&mut commands);
            let cancel = O::register_cancel(&mut commands);
            queue.apply(self.world);
            (execute, invoke, availability_check, cancel)
        };

        self.world.spawn((
            OperatorEntity {
                id: O::ID,
                label: O::LABEL,
                description: O::DESCRIPTION,
                parameters: O::PARAMETERS,
                execute,
                invoke,
                availability_check,
                cancel,
                modal: O::MODAL,
                allows_undo: O::ALLOWS_UNDO,
                writes_disk: O::WRITES_DISK,
                leaves_history: O::LEAVES_HISTORY,
                remote_hidden: O::REMOTE_HIDDEN,
                unavailable_reason: O::UNAVAILABLE_REASON,
            },
            ChildOf(ext),
        ));
        self
    }

    /// Record an operator's default key bindings into [`DefaultKeymap`] and
    /// spawn its action entity WITHOUT bindings. Bindings are attached
    /// later by the keymap applier from the active preset, so presets are
    /// the single source of binding truth. The action belongs to the
    /// extension's input context `C`.
    ///
    /// Duplicate-input rows are silently skipped so that re-enabling an
    /// extension after `apply_active_keymap` re-runs does not accumulate
    /// duplicate entries in the defaults list.
    ///
    /// The context component `C` must live on the extension's root entity; that is where [`ActionOf`] points.
    pub fn bind_operator<C: bevy::prelude::Component, O: crate::Operator>(
        &mut self,
        defaults: impl IntoIterator<Item = crate::keymap::PresetInput>,
    ) -> &mut Self {
        self.action_for::<C, O>();
        self.record_defaults::<O>(defaults)
    }

    /// Like [`Self::bind_operator`], but the action belongs to `context`, an
    /// entity of this extension carrying its own input context, so the chords
    /// fire only while that context is active, and then hide their keys from
    /// the contexts below it.
    pub fn bind_operator_in<O: crate::Operator>(
        &mut self,
        context: Entity,
        defaults: impl IntoIterator<Item = crate::keymap::PresetInput>,
    ) -> &mut Self {
        self.world.spawn((
            ActionOf(context),
            OperatorAction(O::ID),
            ActionSettings {
                require_reset: true,
                consume_input: true,
            },
        ));
        self.record_defaults::<O>(defaults)
    }

    fn record_defaults<O: crate::Operator>(
        &mut self,
        defaults: impl IntoIterator<Item = crate::keymap::PresetInput>,
    ) -> &mut Self {
        let mut keymap = self
            .world
            .get_resource_or_init::<crate::keymap::DefaultKeymap>();
        for input in defaults {
            if keymap
                .bindings
                .iter()
                .any(|b| b.operator == O::ID && b.input == input)
            {
                warn!(
                    "duplicate default binding for operator '{}'; skipping (idempotent re-registration)",
                    O::ID
                );
                continue;
            }
            keymap.bindings.push(crate::keymap::PresetBinding {
                operator: O::ID.to_string(),
                input,
                phase: crate::keymap::PresetPhase::Press,
                context: crate::keymap::PresetContext::Operators,
            });
        }
        self
    }

    /// Bind an operator through Jackdaw's host-owned extension input context.
    /// This is the runtime-safe marketplace equivalent of
    /// [`Self::bind_operator`].
    pub fn bind_operator_host<O: crate::Operator>(
        &mut self,
        defaults: impl IntoIterator<Item = crate::keymap::PresetInput>,
    ) -> &mut Self {
        self.bind_operator::<ExtensionInputContext, O>(defaults)
    }

    /// Spawn an operator's action entity with no default binding. The
    /// operator stays reachable through menus and the command palette
    /// and can be bound by presets or user rebinds.
    ///
    /// The context component `C` must live on the extension's root
    /// entity; that is where `ActionOf` points. An action pointed at an
    /// entity with no such context is in no context instance at all:
    /// the keymap attaches the chord, the dialog lists it, and nothing
    /// ever evaluates it. That is a chord bound and dead, and silent, so
    /// it is said out loud here.
    ///
    /// `require_reset` guards against operators firing from already-held keys when bindings or
    /// contexts are (re)applied.
    pub fn action_for<C: bevy::prelude::Component, O: crate::Operator>(&mut self) -> &mut Self {
        let ext = self.extension_entity;
        if self.world.get::<C>(ext).is_none() {
            warn!(
                "operator '{}' binds into a context its extension does not carry: the chord can never fire",
                O::ID
            );
        }
        self.spawn((
            ActionOf(ext),
            OperatorAction(O::ID),
            ActionSettings {
                require_reset: true,
                ..Default::default()
            },
        ));
        self
    }

    /// Inject a section into an existing window (e.g. add a sub-section to
    /// the Inspector window). Section runs with `In<PanelContext>` each time
    /// the window re-renders.
    pub fn extend_window(
        &mut self,
        id: impl Into<Cow<'static, str>>,
        build: impl Fn(&mut ChildSpawner) + Send + Sync + 'static,
    ) -> &mut Self {
        let ext = self.extension_entity;
        let id = id.into();
        let mut registry = self.world.resource_mut::<WindowExtensionRegistry>();
        let section_index = registry.get(&id).count();
        registry.add(id.clone(), build);
        self.world.spawn((
            RegisteredWindowExtension {
                window_id: id,
                section_index,
            },
            ChildOf(ext),
        ));
        self
    }

    /// Contribute an entry to one of the editor's top-level menus
    /// (`"Add"`, `"Tools"`, etc.). Clicking the entry dispatches the
    /// referenced operator.
    pub fn register_menu_entry_manual(&mut self, descriptor: MenuEntryDescriptor) -> &mut Self {
        let ext = self.extension_entity;
        self.world.spawn((
            RegisteredMenuEntry {
                menu: descriptor.menu,
                label: descriptor.label,
                operator_id: descriptor.operator_id,
            },
            ChildOf(ext),
        ));
        self
    }

    /// Convenience that registers a menu entry using `O::LABEL` and
    /// `O::ID` from the operator type, so callers only need to supply the
    /// menu name. Equivalent to calling
    /// [`Self::register_menu_entry_manual`] with a full [`MenuEntryDescriptor`].
    pub fn register_menu_entry<O: Operator>(&mut self, menu: TopLevelMenu) -> &mut Self {
        self.register_menu_entry_manual(MenuEntryDescriptor {
            menu,
            label: O::LABEL.to_string(),
            operator_id: O::ID,
        })
    }

    /// Register the Lucide icon shown in the outliner for entities carrying
    /// the given component type path. First registered match wins.
    pub fn register_entity_icon(
        &mut self,
        type_path: impl Into<String>,
        icon: lucide_icons::Icon,
    ) -> &mut Self {
        // Insert on demand so a seeding extension that registers before the
        // outliner plugin inits the resource still lands its entries, rather
        // than silently dropping them.
        self.world
            .get_resource_or_insert_with(EntityIconRegistry::default)
            .register(type_path, icon);
        self
    }

    /// Register a rule that picks the outliner icon from an entity's
    /// component values, for kinds no single component separates. Runs
    /// in registration order alongside the component rules, so register
    /// it after every component that would make the same entity
    /// something more specific.
    pub fn register_entity_icon_predicate(
        &mut self,
        predicate: crate::entity_icons::IconPredicate,
    ) -> &mut Self {
        self.world
            .get_resource_or_insert_with(EntityIconRegistry::default)
            .register_predicate(predicate);
        self
    }

    /// Register a rule asked only once every rule that names a kind has
    /// declined, for a rule that answers for a whole shape rather than a
    /// kind: every `Node` is a container of some sort, and a rule saying
    /// so must not answer ahead of an extension that has a name for this
    /// particular one.
    pub fn register_entity_icon_last_resort_predicate(
        &mut self,
        predicate: crate::entity_icons::IconPredicate,
    ) -> &mut Self {
        self.world
            .get_resource_or_insert_with(EntityIconRegistry::default)
            .register_last_resort_predicate(predicate);
        self
    }

    /// The widget definition registered under `id`, so a registration can
    /// read what the widget vocabulary already says about a kind rather
    /// than restating it.
    pub fn widget_definition(&self, id: &str) -> Option<std::sync::Arc<WidgetDefinition>> {
        self.world.get_resource::<WidgetRegistry>()?.get(id)
    }

    /// Add an inspector category tab. The six built-in categories are
    /// pre-registered; this appends or replaces by id.
    pub fn register_inspector_category(
        &mut self,
        category: crate::inspector::InspectorCategory,
    ) -> &mut Self {
        self.world
            .get_resource_or_insert_with(|| {
                let mut r = crate::inspector::InspectorRegistry::default();
                crate::inspector::seed_default_categories(&mut r);
                r
            })
            .register_category(category);
        self
    }

    /// Route a component type into an inspector category by id. The default
    /// category for unmapped components is "components".
    pub fn register_component_category<T: bevy::reflect::TypePath>(
        &mut self,
        category_id: impl Into<std::borrow::Cow<'static, str>>,
    ) -> &mut Self {
        let type_path = T::type_path().to_string();
        self.world
            .get_resource_or_insert_with(|| {
                let mut r = crate::inspector::InspectorRegistry::default();
                crate::inspector::seed_default_categories(&mut r);
                r
            })
            .set_component_category(type_path, category_id);
        self
    }

    /// Add a button for operator `O` to the viewport toolbar, after the
    /// editor's own tools. The button shows `O::LABEL` as its tooltip and is
    /// highlighted while `O` runs as a modal.
    pub fn register_toolbar_button<O: Operator>(&mut self, icon: lucide_icons::Icon) -> &mut Self {
        self.spawn(crate::tools::ToolbarButton {
            operator_id: O::ID,
            icon,
        });
        self
    }

    /// Add a toggle to the header of an inspector category that adds or
    /// removes one component on the selected entity, through the
    /// `component.add` and `component.remove` operators. The toggle reads as
    /// on while the selected entity has the component.
    pub fn register_inspector_chip(
        &mut self,
        category_id: impl Into<Cow<'static, str>>,
        label: impl Into<Cow<'static, str>>,
        type_path: impl Into<Cow<'static, str>>,
    ) -> &mut Self {
        self.spawn(crate::inspector::InspectorChip {
            category: category_id.into(),
            label: label.into(),
            type_path: type_path.into(),
        });
        self
    }

    /// Add a row for operator `O` to the overlays the viewport settings
    /// menu shows and hides. Clicking the row calls `O`, which flips the
    /// overlay and writes the new state to the row's
    /// [`ViewportOverlay::shown`](crate::viewport::ViewportOverlay::shown).
    pub fn register_viewport_overlay<O: Operator>(
        &mut self,
        label: impl Into<Cow<'static, str>>,
        shown: bool,
    ) -> &mut Self {
        self.spawn(crate::viewport::ViewportOverlay {
            label: label.into(),
            operator_id: O::ID,
            shown,
        });
        self
    }

    /// Start every brush the editor creates from now on with `component`,
    /// written to the scene document as if the person had added it.
    pub fn register_brush_default(&mut self, component: impl Reflect) -> &mut Self {
        self.spawn(crate::brush::BrushDefault(Box::new(component)));
        self
    }

    /// Add a button for operator `O` to the terrain tool palette. `O` picks
    /// the tool by setting [`crate::terrain::TerrainEditMode::Extension`] to its own
    /// id.
    pub fn register_terrain_tool<O: Operator>(&mut self, icon: lucide_icons::Icon) -> &mut Self {
        self.spawn(crate::terrain::TerrainTool {
            operator_id: O::ID,
            icon,
        });
        self
    }

    /// Initialize resource `R` as one each scene tab keeps its own of; see
    /// [`crate::document::SceneResource`].
    pub fn register_scene_resource<
        R: Resource<Mutability = bevy::ecs::component::Mutable> + Default,
    >(
        &mut self,
    ) -> &mut Self {
        self.init_resource::<R>();
        self.spawn(crate::document::SceneResource::of::<R>());
        self
    }
}

/// Dispatch the operator an action is tagged with when the action fires.
///
/// While the keybind dialog is recording, the press naming a chord must not
/// also mean what that chord currently means.
fn dispatch_operator_actions(
    fire: On<Fire>,
    actions: Query<&OperatorAction>,
    operators: Option<Res<lifecycle::OperatorIndex>>,
    capture: Option<Res<crate::keymap::KeymapCapture>>,
    mut commands: Commands,
) {
    let Ok(&OperatorAction(id)) = actions.get(fire.action) else {
        return;
    };
    if capture.is_some_and(|c| c.recording) {
        return;
    }
    if !operators.is_some_and(|operators| operators.by_id.contains_key(id)) {
        return;
    }
    commands
        .operator(id)
        .settings(CallOperatorSettings {
            execution_context: ExecutionContext::Invoke,
            creates_history_entry: true,
        })
        .call();
}

/// Top level menus available for menu bar entries.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TopLevelMenu {
    File,
    Edit,
    View,
    Add,
    Tools,
    Window,
    Custom(String),
}

impl TopLevelMenu {
    /// Returns the unique ID of the menu, used internally by the UI.
    pub fn id(&self) -> String {
        match self {
            TopLevelMenu::File => "File".to_string(),
            TopLevelMenu::Edit => "Edit".to_string(),
            TopLevelMenu::Add => "Add".to_string(),
            TopLevelMenu::View => "View".to_string(),
            TopLevelMenu::Tools => "Tools".to_string(),
            TopLevelMenu::Window => "Window".to_string(),
            TopLevelMenu::Custom(id) => id.clone(),
        }
    }

    /// Returns the order of the menu, used to sort menu items in the UI.
    pub fn order(&self) -> u8 {
        match self {
            TopLevelMenu::File => 0,
            TopLevelMenu::Edit => 1,
            TopLevelMenu::Add => 2,
            TopLevelMenu::View => 3,
            TopLevelMenu::Tools => 4,
            TopLevelMenu::Window => 5,
            TopLevelMenu::Custom(_) => 6,
        }
    }
}

/// Extension-facing descriptor for a menu bar entry. See
/// [`ExtensionContext::register_menu_entry_manual`].
pub struct MenuEntryDescriptor {
    /// Top-level menu.
    pub menu: TopLevelMenu,
    /// Text shown on the menu item.
    pub label: String,
    /// ID of an operator registered on the same extension, or any other
    /// loaded extension. Operator IDs are global. Clicking the menu
    /// entry dispatches this operator.
    pub operator_id: &'static str,
}

/// Extension-facing descriptor for a dock window. Mirrors
/// [`jackdaw_panels::DockWindowDescriptor`] but with `default_area`
/// optional: third-party extensions leave it `None` so their windows are
/// not auto-placed, while built-in Jackdaw extensions set it to preserve
/// the default layout.
pub struct WindowDescriptor {
    /// Unique id. It may not be empty or hold a `?`.
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    pub default_area: Option<DefaultArea>,
    pub priority: Option<i32>,
    pub build: Arc<dyn Fn(&mut ChildSpawner) + Send + Sync + 'static>,
    /// Opened only for a document, by an operator; the Window menus and the
    /// default layout leave it out.
    pub unlisted: bool,
}

impl WindowDescriptor {
    /// Creates a new `WindowDescriptor` with the given unique `id`.
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        let id = id.into();
        Self {
            id: id.clone(),
            name: id,
            ..default()
        }
    }

    /// Sets the name of the window shown in the UI.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Sets the icon of the window.
    #[must_use]
    pub fn with_icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Sets the default area of the window used when adding the window.
    #[must_use]
    pub fn with_default_area(mut self, area: impl Into<Option<DefaultArea>>) -> Self {
        self.default_area = area.into();
        self
    }

    /// Sets the priority of the window.
    #[must_use]
    pub fn with_priority(mut self, priority: i32) -> Self {
        self.priority = Some(priority);
        self
    }

    /// Keeps the window out of the Window menus and the default layout, for a
    /// window that only makes sense opened on a document.
    #[must_use]
    pub fn unlisted(mut self) -> Self {
        self.unlisted = true;
        self
    }

    /// Sets the build function for the window, which is used for building the window's UI.
    #[must_use]
    pub fn with_build(mut self, build: impl Fn(&mut ChildSpawner) + Send + Sync + 'static) -> Self {
        self.build = Arc::new(build);
        self
    }
}

impl Default for WindowDescriptor {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            icon: None,
            default_area: None,
            priority: None,
            build: Arc::new(|_| {}),
            unlisted: false,
        }
    }
}

/// Marker trait for panels that accept extension sections.
pub trait ExtensionPoint: 'static {
    const ID: &'static str;
}

pub struct InspectorWindow;
impl ExtensionPoint for InspectorWindow {
    const ID: &'static str = "jackdaw.inspector.components";
}

pub struct HierarchyWindow;
impl ExtensionPoint for HierarchyWindow {
    const ID: &'static str = "jackdaw.hierarchy";
}

/// Context passed to a panel-extension section when it's rendered.
pub struct PanelContext {
    pub window_id: String,
    pub panel_entity: Entity,
}

/// Plugin that wires up the extension framework into the editor.
///
/// Adds input actions, sets up the required resources (`OperatorIndex`,
/// `PanelExtensionRegistry`, `ExtensionCatalog`, `ActiveModalOperator`),
/// and registers the cleanup observers that keep non-ECS state in sync
/// when extension entities are despawned.
///
/// Also runs `tick_modal_operator` each frame in Update so modal
/// operators (keyboard-driven grab/rotate/scale) re-run their invoke
/// system until they return `Finished` or `Cancelled`.
pub struct ExtensionLoaderPlugin;

impl Plugin for ExtensionLoaderPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<InputActionPlugin>() {
            app.add_plugins(InputActionPlugin);
        }
        app.add_plugins((lifecycle::plugin, operator::plugin, registries::plugin))
            .add_observer(dispatch_operator_actions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::{DefaultKeymap, PresetInput, PresetPhase};
    use crate::operator::{Operator, OperatorParameters, OperatorResult, OperatorSystemId};

    // Minimal input context used only in these tests.
    #[derive(Component, Default)]
    struct TestCtx;

    // Minimal operator: no-op execute, manually implements Operator so the
    // test stays self-contained without spawning SystemIds or running schedules.
    #[derive(Default)]
    struct TestOp;

    impl Operator for TestOp {
        const ID: &'static str = "test.op";
        const LABEL: &'static str = "Test Op";

        fn register_execute(commands: &mut Commands) -> OperatorSystemId {
            commands.register_system(|_: In<OperatorParameters>| -> OperatorResult {
                OperatorResult::Finished
            })
        }
    }

    fn make_ctx(world: &mut World) -> (Entity, ExtensionContext<'_>) {
        let ext = world.spawn_empty().id();
        let ctx = ExtensionContext::new(world, ext);
        (ext, ctx)
    }

    #[test]
    fn bind_operator_records_defaults_and_spawns_action() {
        let mut world = World::default();
        let (ext, mut ctx) = make_ctx(&mut world);

        ctx.bind_operator::<TestCtx, TestOp>([
            PresetInput::key("KeyQ"),
            PresetInput::key("KeyT").ctrl(),
        ]);

        // DefaultKeymap has exactly 2 entries with the right operator id and inputs.
        let keymap = world
            .get_resource::<DefaultKeymap>()
            .expect("DefaultKeymap must exist after bind_operator");
        assert_eq!(keymap.bindings.len(), 2);
        assert_eq!(keymap.bindings[0].operator, "test.op");
        assert_eq!(keymap.bindings[0].input, PresetInput::key("KeyQ"));
        assert_eq!(keymap.bindings[0].phase, PresetPhase::Press);
        assert_eq!(keymap.bindings[1].operator, "test.op");
        assert_eq!(keymap.bindings[1].input, PresetInput::key("KeyT").ctrl());
        assert_eq!(keymap.bindings[1].phase, PresetPhase::Press);

        // Exactly one action entity exists for the operator.
        let action_count = world.query::<&OperatorAction>().iter(&world).count();
        assert_eq!(action_count, 1);

        // No Binding components exist on any entity (action spawned without bindings).
        let binding_count = world
            .query::<&jackdaw_input::Binding>()
            .iter(&world)
            .count();
        assert_eq!(binding_count, 0);

        // The spawned action entity is a child of the extension root entity.
        let (_, child_of) = world
            .query_filtered::<(Entity, &ChildOf), With<OperatorAction>>()
            .single(&world)
            .expect("exactly one operator action must exist");
        assert_eq!(child_of.parent(), ext);
    }

    #[test]
    fn action_for_spawns_action_with_no_keymap_entry() {
        let mut world = World::default();
        let (_, mut ctx) = make_ctx(&mut world);

        ctx.action_for::<TestCtx, TestOp>();

        // No DefaultKeymap entry recorded.
        let entry_count = world
            .get_resource::<DefaultKeymap>()
            .map_or(0, |km| km.bindings.len());
        assert_eq!(entry_count, 0);

        // Exactly one action entity exists for the operator.
        let action_count = world.query::<&OperatorAction>().iter(&world).count();
        assert_eq!(action_count, 1);
    }

    #[test]
    fn a_window_whose_id_holds_a_question_mark_is_not_registered() {
        let mut world = World::new();
        world.init_resource::<WindowRegistry>();
        let extension = world.spawn_empty().id();
        ExtensionContext::new(&mut world, extension)
            .register_window(WindowDescriptor::new("tileset?grass"))
            .register_window(WindowDescriptor::new("tileset"));
        let registry = world.resource::<WindowRegistry>();
        let ids: Vec<&str> = registry.iter().map(|window| window.id.as_str()).collect();
        assert_eq!(ids, ["tileset"]);
        let markers = world.query::<&RegisteredWindow>().iter(&world).count();
        assert_eq!(markers, 1);
    }
}

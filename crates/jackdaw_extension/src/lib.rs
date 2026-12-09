//! Focused authoring surface for native Jackdaw editor extensions.
//!
//! Game runtime and editor-host plumbing are intentionally excluded.

pub use jackdaw_api::{
    AppState, DefinitionAssetType, DefinitionAssetTypes, DockAreas, DockLayout, EditorEntity,
    ExtensionInputContext, ExtensionKind, ExtensionPoint, ExtensionRegistrar, JackdawExtension,
    LayoutError, LayoutGroup, LayoutRepair, LayoutSplit, LayoutTab, MenuEntryDescriptor,
    PanelContext, SavedDock, TopLevelMenu, WidgetDefinition, WidgetInstantiateContext,
    WidgetRegistry, WindowDescriptor, WorkspaceDescriptor, brush, document, input, inspector,
    keymap, op, scene, selection, tools, ui, viewport,
};
pub use jackdaw_api_macros::extension_operator as operator;

pub mod prelude {
    pub use jackdaw_api::keymap::{PresetInput, PresetPhase};
    pub use jackdaw_api::op::{OperatorCommandsExt as _, OperatorWorldExt as _};
    pub use jackdaw_api::prelude::{
        ButtonProps, CallOperatorError, CallOperatorSettings, DefinitionAssetType,
        DefinitionAssetTypes, ExecutionContext, ExtensionInputContext, ExtensionKind,
        ExtensionPoint, ExtensionRegistrar, Icon, IntoOperatorResult, JackdawExtension,
        MenuEntryDescriptor, Operator, OperatorParameters, OperatorResult, OperatorSignature,
        OperatorSystemId, PanelContext, ParamSpec, RefreshOperatorButtons, TopLevelMenu,
        UnavailableReason, WidgetDefinition, WidgetInstantiateContext, WidgetRegistry,
        WindowDescriptor, button,
    };
    pub use jackdaw_api::ui::ButtonPropsOpExt as _;
    pub use jackdaw_api::{DockLayout, LayoutGroup, WorkspaceDescriptor};
    pub use jackdaw_api_macros::extension_operator as operator;
}

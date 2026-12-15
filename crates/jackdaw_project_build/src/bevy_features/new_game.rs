//! What a game from the editor's templates gets from Bevy, for the New
//! Project page, where no project exists yet to ask. The scaffold's tests
//! check it against the workspace.

use std::collections::BTreeMap;

use super::BevyCatalog;
use crate::modules::ModuleSet;

pub(super) fn catalog(modules: &ModuleSet) -> BevyCatalog {
    let table = |entries: &[(&str, &[&str])]| -> BTreeMap<String, Vec<String>> {
        entries
            .iter()
            .map(|(name, includes)| {
                (
                    name.to_string(),
                    includes.iter().map(ToString::to_string).collect(),
                )
            })
            .collect()
    };
    let forced = BASE_FORCED
        .iter()
        .chain(
            MODULE_FORCED
                .iter()
                .filter(|(module, _)| modules.contains(*module))
                .flat_map(|(_, features)| features.iter()),
        )
        .map(ToString::to_string);
    BevyCatalog::new(table(FACADE_TABLE), table(INTERNAL_TABLE), forced)
        .with_project_features(project_features(std::env::consts::OS))
}

/// The Bevy features a new game's own `dev` feature turns on when created
/// on `os`, each with the name of that feature.
pub(super) fn project_features(os: &str) -> BTreeMap<String, String> {
    let mut features = BTreeMap::new();
    if crate::runtime_wiring::dev_links_bevy_dynamically(os) {
        features.insert(
            crate::runtime_wiring::DYNAMIC_LINKING_FEATURE.to_string(),
            crate::runtime_wiring::DEV_FEATURE.to_string(),
        );
    }
    features
}

/// The Bevy features the crates every new game depends on turn on.
const BASE_FORCED: &[&str] = &[
    "basis-universal",
    "bevy_anti_alias",
    "bevy_asset",
    "bevy_audio",
    "bevy_camera",
    "bevy_color",
    "bevy_core_pipeline",
    "bevy_feathers",
    "bevy_gltf",
    "bevy_image",
    "bevy_log",
    "bevy_pbr",
    "bevy_picking",
    "bevy_post_process",
    "bevy_render",
    "bevy_scene",
    "bevy_sprite",
    "bevy_sprite_render",
    "bevy_ui",
    "bevy_ui_widgets",
    "bevy_world_serialization",
    "compressed_image_saver_universal",
    "experimental_pbr_pcss",
    "gltf_animation",
    "jpeg",
    "reflect_auto_register",
    "reflect_documentation",
    "reflect_functions",
    "serialize",
    "std",
];

/// What each module adds to them.
const MODULE_FORCED: &[(&str, &[&str])] = &[(
    "multiplayer",
    &[
        "bevy_dev_tools",
        "bevy_remote",
        "debug",
        "default",
        "file_watcher",
    ],
)];

/// The part of Bevy's feature table a new game's rows reach.
const FACADE_TABLE: &[(&str, &[&str])] = &[
    (
        "2d",
        &[
            "default_app",
            "default_platform",
            "2d_bevy_render",
            "scene",
            "picking",
        ],
    ),
    ("2d_api", &["common_api", "bevy_sprite"]),
    (
        "2d_bevy_render",
        &[
            "2d_api",
            "bevy_render",
            "bevy_core_pipeline",
            "bevy_post_process",
            "bevy_sprite_render",
            "bevy_gizmos_render",
        ],
    ),
    (
        "3d",
        &[
            "default_app",
            "default_platform",
            "3d_bevy_render",
            "scene",
            "picking",
        ],
    ),
    (
        "3d_api",
        &[
            "common_api",
            "bevy_light",
            "bevy_mikktspace",
            "ktx2",
            "morph_animation",
            "morph",
            "smaa_luts",
            "tonemapping_luts",
            "zstd_rust",
        ],
    ),
    (
        "3d_bevy_render",
        &[
            "3d_api",
            "bevy_render",
            "bevy_core_pipeline",
            "bevy_gizmos_render",
            "bevy_anti_alias",
            "bevy_gltf",
            "bevy_pbr",
            "bevy_post_process",
            "gltf_animation",
        ],
    ),
    ("aac", &["bevy_internal/aac"]),
    ("async_executor", &["std", "bevy_internal/async_executor"]),
    ("audio", &["bevy_audio", "vorbis"]),
    (
        "audio-all-formats",
        &["bevy_audio", "aac", "flac", "mp3", "mp4", "vorbis", "wav"],
    ),
    ("basis-universal", &["bevy_internal/basis-universal"]),
    ("bevy_animation", &["bevy_internal/bevy_animation"]),
    ("bevy_anti_alias", &["bevy_internal/bevy_anti_alias"]),
    ("bevy_asset", &["bevy_internal/bevy_asset"]),
    ("bevy_audio", &["bevy_internal/bevy_audio"]),
    ("bevy_camera", &["bevy_internal/bevy_camera"]),
    ("bevy_clipboard", &["bevy_internal/bevy_clipboard"]),
    ("bevy_color", &["bevy_internal/bevy_color"]),
    ("bevy_core_pipeline", &["bevy_internal/bevy_core_pipeline"]),
    ("bevy_curve", &["bevy_internal/bevy_curve"]),
    ("bevy_dev_tools", &["bevy_internal/bevy_dev_tools"]),
    ("bevy_extract", &["bevy_internal/bevy_extract"]),
    (
        "bevy_feathers",
        &["bevy_internal/bevy_feathers", "bevy_ui_widgets"],
    ),
    ("bevy_gilrs", &["gamepad", "bevy_internal/bevy_gilrs"]),
    ("bevy_gizmos", &["bevy_internal/bevy_gizmos"]),
    ("bevy_gizmos_render", &["bevy_internal/bevy_gizmos_render"]),
    ("bevy_gltf", &["bevy_internal/bevy_gltf"]),
    ("bevy_image", &["bevy_internal/bevy_image"]),
    ("bevy_input_focus", &["bevy_internal/bevy_input_focus"]),
    ("bevy_light", &["bevy_internal/bevy_light"]),
    ("bevy_log", &["bevy_internal/bevy_log"]),
    ("bevy_material", &["bevy_internal/bevy_material"]),
    ("bevy_mesh", &["bevy_internal/bevy_mesh"]),
    ("bevy_mikktspace", &["bevy_internal/bevy_mikktspace"]),
    ("bevy_pbr", &["bevy_internal/bevy_pbr"]),
    ("bevy_picking", &["bevy_internal/bevy_picking"]),
    ("bevy_post_process", &["bevy_internal/bevy_post_process"]),
    ("bevy_remote", &["bevy_internal/bevy_remote"]),
    ("bevy_render", &["bevy_internal/bevy_render"]),
    ("bevy_scene", &["bevy_internal/bevy_scene"]),
    ("bevy_shader", &["bevy_internal/bevy_shader"]),
    ("bevy_sprite", &["bevy_internal/bevy_sprite"]),
    ("bevy_sprite_render", &["bevy_internal/bevy_sprite_render"]),
    ("bevy_state", &["bevy_internal/bevy_state"]),
    ("bevy_text", &["bevy_internal/bevy_text"]),
    ("bevy_ui", &["bevy_internal/bevy_ui"]),
    ("bevy_ui_render", &["bevy_internal/bevy_ui_render"]),
    (
        "bevy_ui_widgets",
        &[
            "bevy_internal/bevy_ui_widgets",
            "bevy_input_focus",
            "bevy_ui",
        ],
    ),
    ("bevy_window", &["bevy_internal/bevy_window"]),
    ("bevy_winit", &["bevy_internal/bevy_winit"]),
    (
        "bevy_world_serialization",
        &["bevy_internal/bevy_world_serialization"],
    ),
    (
        "common_api",
        &[
            "bevy_animation",
            "bevy_camera",
            "bevy_color",
            "bevy_curve",
            "bevy_gizmos",
            "bevy_image",
            "bevy_mesh",
            "bevy_shader",
            "bevy_material",
            "bevy_text",
            "bevy_window",
            "hdr",
            "png",
        ],
    ),
    (
        "compressed_image_saver_universal",
        &["bevy_internal/compressed_image_saver_universal"],
    ),
    ("custom_cursor", &["bevy_internal/custom_cursor"]),
    ("debug", &["bevy_internal/debug"]),
    ("default", &["2d", "3d", "ui", "audio"]),
    (
        "default_app",
        &[
            "async_executor",
            "bevy_asset",
            "bevy_log",
            "bevy_state",
            "reflect_auto_register",
        ],
    ),
    ("default_font", &["bevy_internal/default_font"]),
    (
        "default_platform",
        &[
            "std",
            "bevy_gilrs",
            "bevy_winit",
            "bevy_clipboard",
            "default_font",
            "multi_threaded",
            "webgl2",
            "x11",
            "wayland",
            "custom_cursor",
            "sysinfo_plugin",
        ],
    ),
    (
        "dynamic_linking",
        &["dep:bevy_dylib", "bevy_internal/dynamic_linking"],
    ),
    (
        "experimental_pbr_pcss",
        &["bevy_internal/experimental_pbr_pcss"],
    ),
    ("file_watcher", &["bevy_internal/file_watcher"]),
    ("flac", &["bevy_internal/flac"]),
    ("gamepad", &["bevy_internal/gamepad"]),
    ("gltf_animation", &["bevy_internal/gltf_animation"]),
    ("hdr", &["bevy_internal/hdr"]),
    ("jpeg", &["bevy_internal/jpeg"]),
    ("ktx2", &["bevy_internal/ktx2"]),
    ("mesh_picking", &["bevy_internal/mesh_picking"]),
    ("morph", &["bevy_internal/morph"]),
    ("morph_animation", &["bevy_internal/morph_animation"]),
    ("mp3", &["bevy_internal/mp3"]),
    ("mp4", &["bevy_internal/mp4"]),
    ("multi_threaded", &["bevy_internal/multi_threaded"]),
    (
        "picking",
        &[
            "bevy_picking",
            "mesh_picking",
            "sprite_picking",
            "ui_picking",
        ],
    ),
    ("png", &["bevy_internal/png"]),
    (
        "reflect_auto_register",
        &["bevy_internal/reflect_auto_register"],
    ),
    (
        "reflect_documentation",
        &["bevy_internal/reflect_documentation"],
    ),
    ("reflect_functions", &["bevy_internal/reflect_functions"]),
    ("scene", &["bevy_world_serialization", "bevy_scene"]),
    ("serialize", &["bevy_internal/serialize"]),
    ("smaa_luts", &["bevy_internal/smaa_luts"]),
    ("sprite_picking", &["bevy_internal/sprite_picking"]),
    ("std", &["bevy_internal/std"]),
    ("svg", &["bevy_internal/svg"]),
    ("sysinfo_plugin", &["bevy_internal/sysinfo_plugin"]),
    ("tonemapping_luts", &["bevy_internal/tonemapping_luts"]),
    (
        "ui",
        &[
            "default_app",
            "default_platform",
            "ui_api",
            "ui_bevy_render",
            "scene",
            "picking",
            "bevy_ui_widgets",
        ],
    ),
    (
        "ui_api",
        &["default_app", "common_api", "bevy_input_focus", "bevy_ui"],
    ),
    (
        "ui_bevy_render",
        &[
            "ui_api",
            "bevy_render",
            "bevy_core_pipeline",
            "bevy_ui_render",
        ],
    ),
    ("ui_picking", &["bevy_internal/ui_picking"]),
    ("vorbis", &["bevy_internal/vorbis"]),
    ("wav", &["bevy_internal/wav"]),
    ("wayland", &["bevy_internal/wayland"]),
    ("webgl2", &["bevy_internal/webgl"]),
    ("x11", &["bevy_internal/x11"]),
    ("zstd_rust", &["bevy_internal/zstd_rust"]),
];

/// The part of `bevy_internal`'s feature table those features reach.
const INTERNAL_TABLE: &[(&str, &[&str])] = &[
    ("aac", &["bevy_audio/aac"]),
    (
        "async_executor",
        &[
            "std",
            "bevy_tasks/async_executor",
            "bevy_ecs/async_executor",
            "bevy_transform/async_executor",
        ],
    ),
    ("basis-universal", &["bevy_image/basis-universal"]),
    ("bevy_animation", &["dep:bevy_animation", "bevy_mesh"]),
    (
        "bevy_anti_alias",
        &["dep:bevy_anti_alias", "bevy_core_pipeline"],
    ),
    ("bevy_asset", &["dep:bevy_asset"]),
    (
        "bevy_audio",
        &["dep:bevy_audio", "bevy_dev_tools?/bevy_audio"],
    ),
    (
        "bevy_camera",
        &["dep:bevy_camera", "bevy_mesh", "bevy_window"],
    ),
    ("bevy_clipboard", &["dep:bevy_clipboard"]),
    ("bevy_color", &["dep:bevy_color"]),
    (
        "bevy_core_pipeline",
        &["dep:bevy_core_pipeline", "bevy_render"],
    ),
    ("bevy_curve", &["dep:bevy_curve"]),
    ("bevy_dev_tools", &["dep:bevy_dev_tools"]),
    ("bevy_extract", &["dep:bevy_extract"]),
    ("bevy_feathers", &["dep:bevy_feathers", "png", "svg"]),
    ("bevy_gilrs", &["dep:bevy_gilrs"]),
    (
        "bevy_gizmos",
        &["dep:bevy_gizmos", "bevy_camera", "bevy_light?/bevy_gizmos"],
    ),
    (
        "bevy_gizmos_render",
        &["dep:bevy_gizmos_render", "bevy_gizmos"],
    ),
    (
        "bevy_gltf",
        &[
            "dep:bevy_gltf",
            "bevy_world_serialization",
            "bevy_pbr?/bevy_gltf",
        ],
    ),
    (
        "bevy_image",
        &["dep:bevy_image", "bevy_color", "bevy_asset"],
    ),
    ("bevy_input_focus", &["dep:bevy_input_focus"]),
    ("bevy_light", &["dep:bevy_light", "bevy_camera"]),
    ("bevy_log", &["dep:bevy_log"]),
    (
        "bevy_material",
        &["dep:bevy_material", "bevy_image", "bevy_shader"],
    ),
    (
        "bevy_mesh",
        &["dep:bevy_mesh", "bevy_image", "bevy_gizmos?/bevy_mesh"],
    ),
    ("bevy_mikktspace", &["bevy_mesh?/bevy_mikktspace"]),
    (
        "bevy_pbr",
        &[
            "dep:bevy_pbr",
            "bevy_light",
            "bevy_material",
            "bevy_core_pipeline",
            "bevy_gizmos_render?/bevy_pbr",
        ],
    ),
    ("bevy_picking", &["dep:bevy_picking"]),
    (
        "bevy_post_process",
        &["dep:bevy_post_process", "bevy_core_pipeline"],
    ),
    ("bevy_remote", &["dep:bevy_remote", "serialize"]),
    (
        "bevy_render",
        &[
            "dep:bevy_render",
            "bevy_camera",
            "bevy_extract",
            "bevy_shader",
            "bevy_color/wgpu-types",
            "bevy_color/encase",
        ],
    ),
    ("bevy_scene", &["dep:bevy_scene"]),
    ("bevy_shader", &["dep:bevy_shader"]),
    ("bevy_sprite", &["dep:bevy_sprite", "bevy_camera"]),
    (
        "bevy_sprite_render",
        &[
            "dep:bevy_sprite_render",
            "bevy_sprite",
            "bevy_material",
            "bevy_core_pipeline",
            "bevy_gizmos_render?/bevy_sprite_render",
        ],
    ),
    ("bevy_state", &["dep:bevy_state"]),
    (
        "bevy_text",
        &[
            "dep:bevy_text",
            "bevy_image",
            "bevy_sprite?/bevy_text",
            "bevy_sprite_render?/bevy_text",
        ],
    ),
    ("bevy_ui", &["dep:bevy_ui", "bevy_text", "bevy_sprite"]),
    (
        "bevy_ui_render",
        &["dep:bevy_ui_render", "bevy_sprite_render", "bevy_ui"],
    ),
    ("bevy_ui_widgets", &["dep:bevy_ui_widgets"]),
    (
        "bevy_window",
        &["dep:bevy_window", "dep:bevy_a11y", "bevy_image"],
    ),
    ("bevy_winit", &["dep:bevy_winit", "bevy_window"]),
    (
        "bevy_world_serialization",
        &["dep:bevy_world_serialization", "bevy_asset"],
    ),
    (
        "compressed_image_saver_universal",
        &["bevy_image/compressed_image_saver_universal"],
    ),
    (
        "custom_cursor",
        &[
            "bevy_window/custom_cursor",
            "bevy_winit/custom_cursor",
            "bevy_picking/custom_cursor",
        ],
    ),
    (
        "debug",
        &["bevy_utils/debug", "bevy_ecs/debug", "bevy_render?/debug"],
    ),
    ("default_font", &["bevy_text?/default_font"]),
    ("dynamic_linking", &["bevy_diagnostic/dynamic_linking"]),
    (
        "experimental_pbr_pcss",
        &["bevy_pbr?/experimental_pbr_pcss"],
    ),
    ("file_watcher", &["bevy_asset?/file_watcher"]),
    ("flac", &["bevy_audio/flac"]),
    (
        "gamepad",
        &["bevy_input/gamepad", "bevy_input_focus?/gamepad"],
    ),
    (
        "gltf_animation",
        &["bevy_animation", "bevy_gltf?/bevy_animation"],
    ),
    ("hdr", &["bevy_image/hdr"]),
    ("jpeg", &["bevy_image/jpeg"]),
    ("ktx2", &["bevy_image/ktx2"]),
    (
        "mesh_picking",
        &["bevy_picking", "bevy_picking/mesh_picking"],
    ),
    ("morph", &["bevy_mesh?/morph", "bevy_render?/morph"]),
    ("morph_animation", &["morph", "bevy_animation?/bevy_mesh"]),
    ("mp3", &["bevy_audio/mp3"]),
    ("mp4", &["bevy_audio/mp4"]),
    (
        "multi_threaded",
        &[
            "std",
            "bevy_asset?/multi_threaded",
            "bevy_ecs/multi_threaded",
            "bevy_render?/multi_threaded",
            "bevy_tasks/multi_threaded",
            "bevy_transform/multi_threaded",
        ],
    ),
    ("png", &["bevy_image/png"]),
    (
        "reflect_auto_register",
        &[
            "bevy_reflect/auto_register_inventory",
            "bevy_app/reflect_auto_register",
            "bevy_ecs/reflect_auto_register",
            "bevy_render?/reflect_auto_register",
        ],
    ),
    (
        "reflect_documentation",
        &["bevy_reflect/reflect_documentation"],
    ),
    (
        "reflect_functions",
        &[
            "bevy_reflect/functions",
            "bevy_app/reflect_functions",
            "bevy_ecs/reflect_functions",
            "bevy_render?/reflect_functions",
        ],
    ),
    (
        "serialize",
        &[
            "bevy_a11y?/serialize",
            "bevy_color?/serialize",
            "bevy_dev_tools?/serialize",
            "bevy_ecs/serialize",
            "bevy_image?/serialize",
            "bevy_input/serialize",
            "bevy_math/serialize",
            "bevy_shape/serialize",
            "bevy_curve?/serialize",
            "bevy_world_serialization?/serialize",
            "bevy_time/serialize",
            "bevy_transform/serialize",
            "bevy_ui?/serialize",
            "bevy_ui_widgets?/serialize",
            "bevy_utils/serialize",
            "bevy_window?/serialize",
            "bevy_winit?/serialize",
            "bevy_platform/serialize",
            "bevy_render?/serialize",
        ],
    ),
    (
        "smaa_luts",
        &["bevy_anti_alias?/smaa_luts", "ktx2", "bevy_image/zstd"],
    ),
    (
        "sprite_picking",
        &["bevy_picking", "bevy_sprite?/bevy_picking"],
    ),
    (
        "std",
        &[
            "bevy_a11y?/std",
            "bevy_app/std",
            "bevy_color?/std",
            "bevy_diagnostic/std",
            "bevy_ecs/std",
            "bevy_input/std",
            "bevy_input_focus?/std",
            "bevy_math/std",
            "bevy_shape/std",
            "bevy_curve?/std",
            "bevy_platform/std",
            "bevy_reflect/std",
            "bevy_state?/std",
            "bevy_time/std",
            "bevy_transform/std",
            "bevy_window?/std",
        ],
    ),
    ("svg", &["bevy_image/svg"]),
    ("sysinfo_plugin", &["bevy_diagnostic/sysinfo_plugin"]),
    (
        "tonemapping_luts",
        &[
            "bevy_core_pipeline?/tonemapping_luts",
            "ktx2",
            "bevy_image/zstd",
        ],
    ),
    (
        "ui_picking",
        &[
            "bevy_picking",
            "bevy_ui?/bevy_picking",
            "bevy_input_focus?/bevy_picking",
        ],
    ),
    ("vorbis", &["bevy_audio/vorbis"]),
    ("wav", &["bevy_audio/wav"]),
    (
        "wayland",
        &["bevy_winit/wayland", "bevy_clipboard?/wayland"],
    ),
    (
        "webgl",
        &[
            "bevy_core_pipeline?/webgl",
            "bevy_anti_alias?/webgl",
            "bevy_pbr?/webgl",
            "bevy_render?/webgl",
            "bevy_gizmos_render?/webgl",
            "bevy_sprite_render?/webgl",
            "bevy_dev_tools?/webgl",
            "bevy_post_process?/webgl",
            "bevy_feathers?/webgl",
        ],
    ),
    ("x11", &["bevy_winit/x11"]),
    ("zstd_rust", &["bevy_image/zstd_rust"]),
];

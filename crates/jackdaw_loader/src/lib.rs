//! Runtime loading of signed, installed Jackdaw extensions.
//!
//! # Overview
//!
//! Add [`DylibLoaderPlugin`] to the editor `App`. During `build` it
//! reads the versioned `.jdext` installation index, opens each verified
//! dynamic library with `libloading`, and looks up `jackdaw_extension_ctor`
//! symbol (see [`EXTENSION_CTOR_SYMBOL`]), hands the library's reflect
//! types to the editor's `AppTypeRegistry` through its
//! `jackdaw_register_types` symbol (see [`register_library_types`]), and
//! registers the extension through
//! [`jackdaw_api_internal::lifecycle::register_dylib_extension`].
//!
//! Loaded libraries live in [`LoadedDylibs`] and are intentionally kept
//! mapped until process exit. Unloading a library while the `World` or
//! `App` is still tearing down (for example during `World::clear_entities`,
//! which can drop `LoadedDylibs` before components or resources registered
//! by that extension) would call into unmapped drop glue and segfault.
//!
//! # Compatibility
//!
//! Host and extension share one Rust ABI because both link the same
//! SDK dylib (`libjackdaw_sdk.so`). Callers verify that identity with
//! linkage verification (`jackdaw::project_build::linkage`) BEFORE
//! handing a path to this crate; the check needs rustc, which lives
//! on the editor side, so this crate performs no version checks of
//! its own. A panic in the extension constructor is caught via
//! `catch_unwind`, but a segfault in extension code takes the
//! process down.

pub use jackdaw_package as package;
pub mod quarantine;

use std::mem::ManuallyDrop;
use std::panic::AssertUnwindSafe;
use std::path::Path;

use bevy::prelude::*;
use bevy::reflect::TypeRegistry;
use jackdaw_api_internal::JackdawExtension;

/// Symbol every extension dylib exports: a plain-Rust
/// `fn() -> Box<dyn JackdawExtension>`. Editor-generated shims emit
/// it with `#[unsafe(no_mangle)]`. Includes the trailing NUL so it
/// can be passed directly to `libloading::Library::get`.
pub const EXTENSION_CTOR_SYMBOL: &[u8] = b"jackdaw_extension_ctor\0";

/// Signature of [`EXTENSION_CTOR_SYMBOL`]. A plain Rust fn is sound
/// because host and dylib share one compilation of
/// `JackdawExtension` through the SDK dylib.
type ExtensionCtor = fn() -> Box<dyn JackdawExtension>;

/// Symbol every extension dylib exports to register its derived reflect
/// types: a plain-Rust `fn(&mut TypeRegistry)`, emitted by the generated
/// shim. Includes the trailing NUL, like [`EXTENSION_CTOR_SYMBOL`].
pub const REGISTER_TYPES_SYMBOL: &[u8] = b"jackdaw_register_types\0";

/// Signature of [`REGISTER_TYPES_SYMBOL`]. Sound for the same reason as
/// [`ExtensionCtor`]: both sides share one compilation of `TypeRegistry`.
type RegisterTypes = fn(&mut TypeRegistry);

/// How a loaded library's reflect types reached the registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeHandoff {
    /// The library's own `jackdaw_register_types` entry registered them.
    Entry,
    /// The library predates the entry; the process-wide auto-registration
    /// list was drained instead.
    ProcessList,
}

/// Register the reflect types `lib` derived into `registry`.
///
/// The library walks its own view of the auto-registration list, so its
/// types arrive even where the platform's linker gives a loaded library a
/// separate copy of that list. A library without the entry was built by an
/// older jackdaw; it gets a warning and the old process-wide drain, which
/// only sees its types where the list is shared.
pub fn register_library_types(
    lib: &libloading::Library,
    path: &Path,
    registry: &mut TypeRegistry,
) -> TypeHandoff {
    // SAFETY: the symbol's signature is fixed by the shim contract, and
    // both sides compile it against the one `TypeRegistry` inside the
    // shared SDK dylib.
    match unsafe { lib.get::<RegisterTypes>(REGISTER_TYPES_SYMBOL) } {
        Ok(entry) => {
            entry(registry);
            TypeHandoff::Entry
        }
        Err(_) => {
            warn!(
                "{} exports no `jackdaw_register_types`; it was built by an older \
                 jackdaw. Rebuild it so its reflected types reach the editor on \
                 every platform.",
                path.display()
            );
            registry.register_derived_types();
            TypeHandoff::ProcessList
        }
    }
}

/// Keeps `libloading::Library` handles mapped until process exit.
///
/// The resource is inserted by [`DylibLoaderPlugin::build`] and never
/// drained. Each handle is wrapped in [`ManuallyDrop`] so dropping the
/// resource during `World::clear_entities` cannot `dlclose` an extension
/// before components, resources, or type-registry entries referencing its
/// code and drop glue have been dropped. The OS reclaims the mappings when
/// the process exits.
#[derive(Resource, Default)]
pub struct LoadedDylibs {
    libs: Vec<ManuallyDrop<libloading::Library>>,
}

#[derive(Resource, Default)]
struct PendingActivationGuards(Vec<quarantine::QuarantineGuard>);

impl LoadedDylibs {
    pub fn len(&self) -> usize {
        self.libs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.libs.is_empty()
    }
}

/// Load active extensions from the signed, versioned installation index.
///
/// Dynamic-library extensions require the host binary and every
/// extension to have been built against one compilation of Bevy,
/// which is what the SDK's prebuilt rlibs and the wrapper's extern
/// redirect arrange. Without that, trait-object calls across the
/// dylib boundary are unsound.
///
/// Where a retired extension version is kept while the one replacing it
/// proves itself.
///
/// Through `jackdaw_env` rather than `dirs` directly, and in one place rather
/// than at each of the two openings: a session pointed at a scratch config
/// directory has to find the same quarantine both times, and two spellings of
/// the same path are two quarantines.
fn quarantine_dir() -> Option<std::path::PathBuf> {
    jackdaw_env::paths::state_dir().map(|path| path.join("extension-quarantine"))
}

#[derive(Default)]
pub struct DylibLoaderPlugin;

impl Plugin for DylibLoaderPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<LoadedDylibs>()
            .init_resource::<PendingActivationGuards>()
            .add_systems(Last, disarm_survived_activations);
        let quarantine = quarantine_dir().and_then(|path| quarantine::Quarantine::open(path).ok());

        // A sentinel left by a dead process identifies the active version that
        // crashed during its first frame. Restore the retired version before
        // garbage collection can delete it.
        let mut recovery_failed = false;
        if let Some(quarantine) = &quarantine
            && let Ok(installed) = package::list_installed()
        {
            for extension in installed {
                if !quarantine.is_quarantined(&extension.library_path) {
                    continue;
                }
                let id = &extension.manifest.id;
                match package::rollback(id) {
                    Ok(Some(previous)) => {
                        warn!(
                            "Extension `{id}` crashed during activation; restored {}",
                            previous.manifest.version
                        );
                        quarantine.clear(&extension.library_path);
                    }
                    Ok(None) => match package::uninstall(id) {
                        Ok(_) => {
                            warn!(
                                "Extension `{id}` crashed during first activation and was disabled"
                            );
                            jackdaw_api_internal::extensions_config::set_extension_enabled(
                                id, false,
                            );
                            quarantine.clear(&extension.library_path);
                        }
                        Err(error) => {
                            warn!("Could not disable crashed extension `{id}`: {error}");
                            recovery_failed = true;
                        }
                    },
                    Err(error) => {
                        warn!("Could not roll back crashed extension `{id}`: {error}");
                        recovery_failed = true;
                    }
                }
            }
        }
        if !recovery_failed && let Err(error) = package::garbage_collect() {
            warn!("Extension garbage collection failed: {error}");
        }

        let mut loaded = 0u32;
        let mut failed = 0u32;
        let installed = match package::list_installed() {
            Ok(installed) => installed,
            Err(error) => {
                warn!("Could not read installed extensions: {error}");
                Vec::new()
            }
        };
        for extension in installed {
            let file = extension.library_path;
            if quarantine
                .as_ref()
                .is_some_and(|quarantine| quarantine.is_quarantined(&file))
            {
                warn!(
                    "Skipped quarantined extension `{}` at {}",
                    extension.manifest.id,
                    file.display()
                );
                failed += 1;
                continue;
            }
            let guard = quarantine
                .as_ref()
                .and_then(|quarantine| quarantine.arm(&file).ok());
            match try_load(app, &file) {
                Ok(id) => {
                    info!("Loaded extension `{id}` from {}", file.display());
                    if let Some(guard) = guard {
                        app.world_mut()
                            .resource_mut::<PendingActivationGuards>()
                            .0
                            .push(guard);
                    }
                    loaded += 1;
                }
                Err(err) => {
                    warn!("Failed to load {}: {err}", file.display());
                    failed += 1;
                }
            }
        }

        let bundled = match package::list_bundled() {
            Ok(bundled) => bundled,
            Err(error) => {
                warn!("Could not read the extensions shipped with this editor: {error}");
                Vec::new()
            }
        };
        for extension in bundled {
            let id = &extension.manifest.id;
            let installed = app
                .world()
                .get_resource::<jackdaw_api_internal::lifecycle::ExtensionCatalog>()
                .is_some_and(|catalog| catalog.contains(id));
            if installed {
                info!(
                    "Extension `{id}` is installed; the copy shipped with the editor is not loaded"
                );
                continue;
            }
            match try_load(app, &extension.library_path) {
                Ok(id) => {
                    info!(
                        "Loaded extension `{id}` shipped with the editor from {}",
                        extension.library_path.display()
                    );
                    loaded += 1;
                }
                Err(err) => {
                    warn!("Failed to load {}: {err}", extension.library_path.display());
                    failed += 1;
                }
            }
        }

        match (loaded, failed) {
            (0, 0) => info!("Dylib loader: no installed extensions"),
            _ => info!("Dylib loader: {loaded} loaded, {failed} failed"),
        }
    }
}

fn disarm_survived_activations(mut pending: ResMut<PendingActivationGuards>) {
    for guard in pending.0.drain(..) {
        guard.disarm();
    }
}

/// Everything that can go wrong loading one extension dylib. Each
/// failure is reported per-file and does not stop the loader from
/// trying the rest.
#[derive(Debug)]
pub enum LoadError {
    Libloading(libloading::Error),
    /// The file dlopened cleanly but exports no
    /// `jackdaw_extension_ctor` symbol, so it is not a Jackdaw
    /// extension.
    NoExtensionEntry,
    EntryPanicked,
    /// The extension adds an App plugin this session did not add at launch,
    /// so it activates after a restart. Holds the extension id.
    RestartRequired(String),
    /// Non-dlopen failure, e.g., the install step's filesystem
    /// rename failed. Doesn't reach the library-loader itself but
    /// is surfaced through the same Result so call sites have a
    /// single error type to match on.
    InstallIo(String),
    /// The library was not built against this editor's SDK, so it is never
    /// opened.
    SdkMismatch(package::sdk_identity::Mismatch),
    /// This editor could not tell which SDK it runs on, so it opens no
    /// extension library.
    UnknownSdk(String),
    Other(BevyError),
}

impl LoadError {
    /// `true` when the underlying `libloading` failure is the tell-
    /// tale signature of a stale cache: the dylib resolved
    /// successfully but its reference to a jackdaw SDK symbol
    /// couldn't be found, because the SDK was rebuilt after the
    /// dylib was last compiled.
    ///
    /// Callers (`project_select`, `extension_build`) use this to trigger
    /// an auto-`cargo clean -p <crate>` + rebuild recovery path
    /// transparently, so the user never has to manually nuke their
    /// project target dir after an editor rebuild.
    ///
    /// Heuristic: looks for `undefined symbol` plus any jackdaw
    /// identifier in the formatted error string. Both pieces need
    /// to match to avoid classifying unrelated libloading failures
    /// (missing .so, malformed binary, etc.) as cache staleness.
    pub fn is_symbol_mismatch(&self) -> bool {
        let Self::Libloading(e) = self else {
            return false;
        };
        let msg = format!("{e}");
        msg.contains("undefined symbol")
            && (msg.contains("jackdaw")
                || msg.contains("teardown_tracked")
                || msg.contains("GameApp"))
    }
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Libloading(e) => write!(f, "libloading: {e}"),
            Self::NoExtensionEntry => write!(
                f,
                "the dylib exposes no extension entry \
                 (`jackdaw_extension_ctor` symbol not found)"
            ),
            Self::EntryPanicked => write!(f, "extension constructor panicked"),
            Self::RestartRequired(id) => write!(
                f,
                "`{id}` adds an App plugin, so it activates after the editor restarts"
            ),
            Self::InstallIo(msg) => write!(f, "install io: {msg}"),
            Self::SdkMismatch(mismatch) => write!(f, "not loaded: {mismatch}"),
            Self::UnknownSdk(why) => write!(
                f,
                "not loaded: this editor cannot tell which SDK it runs on ({why})"
            ),
            Self::Other(e) => write!(f, "other: {e}"),
        }
    }
}

impl std::error::Error for LoadError {}

impl From<libloading::Error> for LoadError {
    fn from(value: libloading::Error) -> Self {
        Self::Libloading(value)
    }
}

impl From<BevyError> for LoadError {
    fn from(value: BevyError) -> Self {
        Self::Other(value)
    }
}

/// dlopen `path`, keep the handle alive in [`LoadedDylibs`], resolve the
/// extension ctor symbol, and construct one instance.
///
/// The library handle is moved into `LoadedDylibs` on every path
/// past a successful dlopen, including error paths. Superseded mappings
/// remain inert until process exit; unloading native Rust code is unsafe.
fn open_and_construct(
    world: &mut World,
    path: &Path,
) -> Result<(ExtensionCtor, Box<dyn JackdawExtension>), LoadError> {
    check_sdk(path)?;

    // SAFETY: libloading's standard contract. Extensions are trusted
    // native code; the caller verified linkage identity against the
    // running SDK before handing us the path.
    let lib = unsafe { libloading::Library::new(path)? };

    // SAFETY: the symbol's signature is fixed by the shim contract,
    // and both sides compile it against the one `JackdawExtension`
    // definition inside the shared SDK dylib.
    let ctor: ExtensionCtor = match unsafe { lib.get::<ExtensionCtor>(EXTENSION_CTOR_SYMBOL) } {
        Ok(sym) => *sym,
        Err(_) => {
            world
                .resource_mut::<LoadedDylibs>()
                .libs
                .push(ManuallyDrop::new(lib));
            return Err(LoadError::NoExtensionEntry);
        }
    };

    if let Some(registry) = world.get_resource::<AppTypeRegistry>().cloned() {
        register_library_types(&lib, path, &mut registry.write());
    }
    world
        .resource_mut::<LoadedDylibs>()
        .libs
        .push(ManuallyDrop::new(lib));

    #[expect(
        clippy::disallowed_methods,
        reason = "the ctor runs third-party code; catch_unwind is \
                  best-effort isolation under panic=unwind"
    )]
    let ext =
        std::panic::catch_unwind(AssertUnwindSafe(ctor)).map_err(|_| LoadError::EntryPanicked)?;
    Ok((ctor, ext))
}

/// The crate hash of the SDK this editor runs on, which every extension
/// library must have been built against, or why it is not known.
static RUNNING_SDK: std::sync::OnceLock<Result<String, String>> = std::sync::OnceLock::new();

/// Record the crate hash of the SDK this editor runs on, or why it could not
/// be read. Once set, a library is opened only when it was built against
/// that SDK. A binary that never sets it opens libraries unchecked, as one
/// that loads no SDK-built extensions does. Set once, before the first load.
pub fn set_running_sdk(svh: Result<String, String>) {
    let _ = RUNNING_SDK.set(svh);
}

/// Refuse a library built against another SDK before it is opened, so none
/// of its initializers run.
fn check_sdk(path: &Path) -> Result<(), LoadError> {
    check_sdk_against(path, RUNNING_SDK.get())
}

fn check_sdk_against(
    path: &Path,
    running: Option<&Result<String, String>>,
) -> Result<(), LoadError> {
    let Some(running) = running else {
        return Ok(());
    };
    let running = running
        .as_ref()
        .map_err(|why| LoadError::UnknownSdk(why.clone()))?;
    let library = std::fs::read(path)
        .map_err(|error| LoadError::InstallIo(format!("{}: {error}", path.display())))?;
    package::sdk_identity::check(&library, running).map_err(LoadError::SdkMismatch)
}

/// Open the extension library at `path` and construct it once, without
/// registering it anywhere, and return its id. For checking that a library
/// loads into this editor.
pub fn probe(path: &Path) -> Result<String, LoadError> {
    let mut world = World::new();
    world.init_resource::<LoadedDylibs>();
    world.init_resource::<AppTypeRegistry>();
    let (_, extension) = open_and_construct(&mut world, path)?;
    let id = extension.id();
    drop(extension);
    // `LoadedDylibs` wraps each handle in `ManuallyDrop`, so dropping `world`
    // frees the container while keeping the library mapped until process exit.
    Ok(id)
}

/// Startup load: construct once to harvest the extension id and add its App
/// plugin, then store the constructor in the catalog.
fn try_load(app: &mut App, path: &Path) -> Result<String, LoadError> {
    let (ctor, ext) = open_and_construct(app.world_mut(), path)?;
    let id = ext.id();
    jackdaw_api_internal::lifecycle::add_app_plugin(app, ext.as_ref());
    drop(ext);

    jackdaw_api_internal::lifecycle::register_dylib_extension(app.world_mut(), ctor);
    Ok(id)
}

/// Load an extension dylib at runtime from a `&mut World` context.
///
/// Requires the host binary to have been built with `jackdaw`'s
/// `dylib` feature (which pulls in `jackdaw_api/dynamic_linking`)
/// so both sides share one compiled copy of the jackdaw types.
/// Without that, `ExtensionContext::register_window` and similar
/// calls panic because the host keyed resources under different
/// `TypeId`s than the dylib sees.
///
/// The constructor is inserted into [`jackdaw_api_internal::ExtensionCatalog`]
/// so the Extensions dialog's enable/disable toggle can reuse it, and
/// the `Library` handle is moved into [`LoadedDylibs`] so the entry
/// point stays valid for the rest of the app's life.
///
/// An extension whose App plugin differs from the one added at launch is not
/// activated: a copy already running stays as it is, a new one is listed in
/// the catalog, and [`LoadError::RestartRequired`] is returned.
///
/// Returns the extension id on success.
pub fn load_from_path(world: &mut World, path: &Path) -> Result<String, LoadError> {
    let (ctor, ext) = open_and_construct(world, path)?;
    let id = ext.id();

    let mut app_plugins =
        world.get_resource_or_init::<jackdaw_api_internal::lifecycle::ExtensionAppPlugins>();
    if !app_plugins.can_activate(ext.as_ref()) {
        app_plugins.require_restart(id.clone(), true);
        if !world
            .resource::<jackdaw_api_internal::ExtensionCatalog>()
            .contains(&id)
        {
            jackdaw_api_internal::lifecycle::register_dylib_extension(world, ctor);
        }
        return Err(LoadError::RestartRequired(id));
    }

    // Logical unload is immediate. Every host-owned registration is removed,
    // while LoadedDylibs deliberately retains the superseded mapping. The
    // unload closes the extension's dock tabs; the layout is put back once the
    // new copy has registered its windows again.
    let layout = jackdaw_api_internal::lifecycle::DockLayoutSnapshot::capture(world);
    if world
        .resource::<jackdaw_api_internal::ExtensionCatalog>()
        .contains(&id)
    {
        jackdaw_api_internal::lifecycle::disable_extension(world, &id);
    }

    jackdaw_api_internal::lifecycle::register_dylib_extension(world, ctor);
    #[expect(
        clippy::disallowed_methods,
        reason = "extension registration is third-party native code; unwind is \
                  converted into an activation failure so the caller can roll back"
    )]
    let activated = std::panic::catch_unwind(AssertUnwindSafe(|| {
        jackdaw_api_internal::lifecycle::load_static_extension(world, ext);
    }));
    if activated.is_err() {
        jackdaw_api_internal::lifecycle::disable_extension(world, &id);
        jackdaw_api_internal::lifecycle::unregister_dylib_extension(world, &id);
        return Err(LoadError::EntryPanicked);
    }
    layout.restore(world);

    Ok(id)
}

/// Load an installed bundle's library with a crash sentinel held through the
/// end of the current frame. A hard process crash leaves the sentinel for
/// startup rollback; ordinary errors clear it immediately.
pub fn load_installed_from_path(world: &mut World, path: &Path) -> Result<String, LoadError> {
    let quarantine = quarantine_dir().and_then(|dir| quarantine::Quarantine::open(dir).ok());
    let guard = quarantine
        .as_ref()
        .and_then(|quarantine| quarantine.arm(path).ok());
    let result = load_from_path(world, path);
    match result {
        Ok(id) => {
            if let Some(guard) = guard {
                world
                    .get_resource_or_init::<PendingActivationGuards>()
                    .0
                    .push(guard);
            }
            Ok(id)
        }
        Err(error) => {
            if let Some(quarantine) = quarantine {
                quarantine.clear(path);
            }
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn this_process() -> libloading::Library {
        #[cfg(unix)]
        let lib = libloading::os::unix::Library::this().into();
        #[cfg(windows)]
        let lib = libloading::os::windows::Library::this()
            .expect("open the running process")
            .into();
        lib
    }

    #[derive(Reflect)]
    struct LocalProbe;

    #[test]
    fn a_library_built_against_another_sdk_is_refused_before_it_is_opened() {
        let dir = std::env::temp_dir().join(format!("jackdaw-sdk-check-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let built = dir.join("built.so");
        let mut bytes = b"not a real library ".to_vec();
        bytes.extend_from_slice(package::sdk_identity::MARKER);
        bytes.extend_from_slice(b"aaaa1111\0");
        std::fs::write(&built, &bytes).unwrap();
        let old = dir.join("old.so");
        std::fs::write(&old, b"an extension from before the hash").unwrap();

        let running = Ok("aaaa1111".to_string());
        assert!(check_sdk_against(&built, Some(&running)).is_ok());
        let other = Ok("bbbb2222".to_string());
        let refused = check_sdk_against(&built, Some(&other)).unwrap_err();
        assert!(
            refused.to_string().contains("another jackdaw SDK"),
            "{refused}"
        );
        let refused = check_sdk_against(&old, Some(&running)).unwrap_err();
        assert!(refused.to_string().contains("rebuild"), "{refused}");
        let unknown = Err("no SDK beside the editor".to_string());
        assert!(matches!(
            check_sdk_against(&built, Some(&unknown)),
            Err(LoadError::UnknownSdk(_))
        ));
        assert!(check_sdk_against(&old, None).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_library_without_the_entry_falls_back_to_the_process_list() {
        let mut registry = TypeRegistry::empty();
        let handoff = register_library_types(&this_process(), Path::new("old"), &mut registry);
        assert_eq!(handoff, TypeHandoff::ProcessList);
        assert!(registry.contains(std::any::TypeId::of::<LocalProbe>()));
    }

    #[test]
    fn loaded_dylibs_clears_without_dropping_library_handles() {
        let mut world = World::new();
        world.init_resource::<LoadedDylibs>();
        world
            .resource_mut::<LoadedDylibs>()
            .libs
            .push(ManuallyDrop::new(this_process()));
        assert_eq!(world.resource::<LoadedDylibs>().len(), 1);
        assert!(!world.resource::<LoadedDylibs>().is_empty());

        world.clear_all();
        assert!(world.get_resource::<LoadedDylibs>().is_none());
    }
}

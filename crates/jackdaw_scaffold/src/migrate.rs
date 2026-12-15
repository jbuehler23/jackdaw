//! Migrate a bin-only project's `main.rs` into a `GamePlugin` library.
//!
//! When import finds a project with no
//! library target, the editor still can't see the user's components, because
//! reflected types only register from the linked library, not the binary. This
//! module lifts the user's game code out of `main.rs` into the library's
//! `GamePlugin` so the editor picks it up, matching the shape the new-project
//! template ships with:
//!
//! - component / resource / system definitions move into `src/lib.rs`,
//! - their `App` builder calls (`add_systems`, `insert_resource`, ...) move into
//!   `GamePlugin::build`, with gameplay `Update`-family systems gated behind
//!   `play_gate::is_playing` so they don't run while editing,
//! - `main.rs` keeps `DefaultPlugins`, ambient plugins, and `run()`, and gains
//!   one `add_plugins(<crate>::GamePlugin)`,
//! - with the runtime available, `GamePlugin` adds `JackdawPlugin` and
//!   `DefaultPlugins` pass through `maybe_windowless`.
//!
//! It is a best-effort transform over the common Bevy `main` shapes (a single
//! `App::new()....run()` chain, or `let mut app = App::new(); ...; app.run();`).
//! Anything it can't follow confidently is reported as
//! [`MigrationError::Unsupported`] and nothing is written; the caller falls back
//! to the manual "move your code yourself" guidance. The generated files are
//! re-parsed before the plan is returned, so a malformed result is an error
//! rather than corrupt source on disk.

use std::path::Path;

use jackdaw_env::user_toolchain_command;
use proc_macro2::LineColumn;
use syn::spanned::Spanned;

/// A proposed migration: the new file contents plus a human-readable summary.
/// Nothing is written until [`apply_migration`] runs.
#[derive(Debug)]
pub struct MigrationPlan {
    /// Proposed full contents of `src/lib.rs` (replaces the stub).
    pub lib_rs: String,
    /// Proposed full contents of `src/main.rs`.
    pub main_rs: String,
    /// Item names moved into the library (`Player`, `move_player`, ...).
    pub moved_items: Vec<String>,
    /// `App` builder calls relocated into the generated plugin's `build`.
    pub moved_calls: Vec<String>,
    /// The plugin type the generated library declares. Usually
    /// `GamePlugin`; renamed when `main.rs` already declares that name.
    pub plugin: String,
    /// Things left in `main.rs` on purpose, or caveats worth surfacing.
    pub notes: Vec<String>,
}

/// Why a migration could not be produced. On any of these the caller writes
/// nothing and keeps the manual guidance.
#[derive(Debug)]
pub enum MigrationError {
    NoMainRs,
    Io(String),
    Parse(String),
    /// The `main.rs` shape isn't one we can rewrite safely; the string explains
    /// what tripped it up so the user can migrate by hand.
    Unsupported(String),
}

impl std::fmt::Display for MigrationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MigrationError::NoMainRs => write!(f, "no src/main.rs to migrate"),
            MigrationError::Parse(e) => write!(f, "could not parse src/main.rs: {e}"),
            MigrationError::Io(e) | MigrationError::Unsupported(e) => write!(f, "{e}"),
        }
    }
}

/// The code that wires the runtime into a game by hand, for when import
/// cannot find a plugin `build` it can safely edit.
pub fn runtime_wiring_note() -> String {
    "so the editor can read your components and run Play, add the runtime \
     plugin in your GamePlugin's build():\n\
     \x20   app.add_plugins(jackdaw_runtime::JackdawPlugin);\n\
     and load an authored scene from a startup system:\n\
     \x20   commands.spawn(jackdaw_runtime::prelude::JackdawSceneRoot(\n\
     \x20       asset_server.load(\"scene.bsn\"),\n\
     \x20   ));"
        .to_string()
}

/// The `main.rs` change embedded Play needs, for when import cannot make it.
pub fn windowless_note() -> String {
    "so Play can show the game inside the editor, pass DefaultPlugins through \
     the runtime in main.rs:\n\
     \x20   let default_plugins = jackdaw_runtime::maybe_windowless(DefaultPlugins);\n\
     \x20   App::new().add_plugins(default_plugins)"
        .to_string()
}

/// The dependency line a project without `jackdaw_runtime` needs.
fn runtime_dependency_note() -> String {
    format!(
        "add the runtime: cargo add {} --features physics, {}",
        crate::project_jackdaw_source().cargo_add("jackdaw_runtime"),
        crate::dev_feature_instructions(std::env::consts::OS)
    )
}

/// The moved items that derive `Component` (or `Resource`) but not
/// `Reflect`, and so will not appear in the editor.
fn unreflected_components(items: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        let derives_data = item.contains("Component") || item.contains("Resource");
        if !derives_data || item.contains("Reflect") {
            continue;
        }
        let name = item
            .lines()
            .find_map(|line| {
                let trimmed = line.trim_start();
                ["pub struct ", "struct ", "pub enum ", "enum "]
                    .iter()
                    .find_map(|prefix| trimmed.strip_prefix(prefix))
            })
            .map(|rest| {
                rest.chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect::<String>()
            })
            .filter(|name| !name.is_empty());
        if let Some(name) = name {
            out.push(name);
        }
    }
    out
}

/// Format `source` with rustfmt, returning it unchanged if rustfmt is
/// absent or rejects it. Best effort: formatting is presentation, and a
/// migration that is correct but plainly formatted still beats none.
fn rustfmt(source: String) -> String {
    use std::io::Write as _;
    use std::process::Stdio;

    let Ok(mut child) = user_toolchain_command("rustfmt")
        .args(["--emit", "stdout", "--edition", "2024", "--quiet"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return source;
    };
    if let Some(stdin) = child.stdin.as_mut()
        && stdin.write_all(source.as_bytes()).is_err()
    {
        return source;
    }
    drop(child.stdin.take());
    let Ok(output) = child.wait_with_output() else {
        return source;
    };
    if !output.status.success() {
        return source;
    }
    String::from_utf8(output.stdout)
        .ok()
        .filter(|formatted| !formatted.trim().is_empty())
        .unwrap_or(source)
}

/// Read the library crate name (`snake_case`) from the project's Cargo.toml.
pub fn crate_name_of(root: &Path) -> Result<String, MigrationError> {
    let text = std::fs::read_to_string(root.join("Cargo.toml"))
        .map_err(|_| MigrationError::Io("no Cargo.toml in the current directory".into()))?;
    let doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e| MigrationError::Parse(format!("Cargo.toml: {e}")))?;
    let name = doc
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(|n| n.as_str())
        .ok_or_else(|| MigrationError::Unsupported("Cargo.toml has no [package] name".into()))?;
    Ok(name.replace('-', "_"))
}

/// Build a migration plan for the project at `root` without touching any files.
/// `crate_name` is the library crate name (`snake_case`) the editor links, and
/// `has_runtime_dep` says whether the generated code may name `jackdaw_runtime`
/// with its `pie` feature.
pub fn plan_migration(
    root: &Path,
    crate_name: &str,
    has_runtime_dep: bool,
) -> Result<MigrationPlan, MigrationError> {
    let main_path = root.join("src/main.rs");
    if !main_path.is_file() {
        return Err(MigrationError::NoMainRs);
    }
    let source =
        std::fs::read_to_string(&main_path).map_err(|e| MigrationError::Io(format!("{e}")))?;
    let file = syn::parse_file(&source).map_err(|e| MigrationError::Parse(format!("{e}")))?;

    let offsets = LineOffsets::new(&source);

    // Locate `fn main`.
    let main_fn = file
        .items
        .iter()
        .enumerate()
        .find_map(|(i, item)| match item {
            syn::Item::Fn(f) if f.sig.ident == "main" => Some((i, f)),
            _ => None,
        })
        .ok_or_else(|| MigrationError::Unsupported("src/main.rs has no `fn main`".into()))?;
    let (_main_idx, main_fn) = main_fn;

    let (builder, anchor) = find_builder(&main_fn.block)?;
    let classified = classify_builder(&builder, anchor, &offsets)?;

    // Items to move: everything top-level except `fn main`, `use`s, and
    // `extern crate`. `use`s are duplicated into the library instead. Moved
    // items are deleted from `main.rs` (recorded as line ranges).
    let mut moved_items = Vec::new();
    let mut moved_item_text = Vec::new();
    let mut use_text = Vec::new();
    let mut item_deletes: Vec<(usize, usize)> = Vec::new();
    for item in &file.items {
        match item {
            syn::Item::Fn(f) if f.sig.ident == "main" => {}
            syn::Item::Use(_) => {
                use_text.push(slice_item(&source, &offsets, item, false)?.0);
            }
            syn::Item::ExternCrate(_) => {}
            _ => {
                let (text, name) = slice_item(&source, &offsets, item, true)?;
                if let Some(name) = name {
                    moved_items.push(name);
                }
                moved_item_text.push(text);

                let s = offsets.to_byte(item.span().start());
                let e = offsets.to_byte(item.span().end());
                let del_start = line_start_of(&source, s);
                let del_end = consume_trailing_blank(&source, end_of_line(&source, e));
                item_deletes.push((del_start, del_end));
            }
        }
    }

    // A crate that already declares `GamePlugin` is the common case, not
    // an exotic one: it is the name this project's own docs teach. Adding
    // a second definition of it produces a library that cannot compile
    // (E0428, and E0119 on the second `impl Plugin`), so the generated
    // wrapper steps aside. The user's plugin then composes into it
    // through the `add_plugins` call migrated out of `main`.
    let plugin_name = free_plugin_name(&file);
    let lib_rs = render_lib(
        crate_name,
        &plugin_name,
        &use_text,
        &classified.moved,
        &moved_item_text,
        has_runtime_dep,
    );
    let main_rs = render_main(
        &source,
        &offsets,
        crate_name,
        &plugin_name,
        &classified,
        &item_deletes,
        has_runtime_dep,
    )?;

    // Rewriting source by byte-range edits leaves the result correct but
    // not always tidy (a one-line `fn main` in particular). Hand it to
    // rustfmt when there is one, so the diff a user reviews looks like
    // code they would have written.
    let lib_rs = rustfmt(lib_rs);
    let main_rs = rustfmt(main_rs);

    // Never hand back source we can't even parse.
    syn::parse_file(&lib_rs)
        .map_err(|e| MigrationError::Unsupported(format!("generated lib.rs didn't parse: {e}")))?;
    syn::parse_file(&main_rs)
        .map_err(|e| MigrationError::Unsupported(format!("generated main.rs didn't parse: {e}")))?;

    let mut notes = Vec::new();
    // Moving a component into the library is necessary but not
    // sufficient: the editor discovers types through
    // `reflect_auto_register`, which only sees `Reflect` derives. The
    // copy elsewhere says "the editor only sees components in a
    // library", which reads as if the move alone were enough.
    if plugin_name != "GamePlugin" {
        notes.push(format!(
            "your crate already declares `GamePlugin`, so the generated plugin is called \
             `{plugin_name}` and adds yours"
        ));
    }
    let needs_reflect = unreflected_components(&moved_item_text);
    if !needs_reflect.is_empty() {
        notes.push(format!(
            "add `#[derive(Reflect)]` and `#[reflect(Component)]` to {} so the editor lists \
             them in Add Component",
            needs_reflect.join(", ")
        ));
    }
    if !classified.kept_plugins.is_empty() {
        notes.push(format!(
            "left in main.rs (ambient plugins): {}",
            classified.kept_plugins.join(", ")
        ));
    }
    if classified.moved.is_empty() {
        notes.push("no game systems/resources found to move; only definitions relocated".into());
    }
    if !has_runtime_dep {
        notes.push(runtime_dependency_note());
        notes.push(runtime_wiring_note());
    } else if classified.default_plugins.is_some() {
        notes.push("wrapped DefaultPlugins with maybe_windowless so embedded Play works".into());
    } else {
        notes.push(windowless_note());
    }

    Ok(MigrationPlan {
        lib_rs,
        main_rs,
        moved_items,
        moved_calls: classified.moved.iter().map(|c| c.label.clone()).collect(),
        plugin: plugin_name,
        notes,
    })
}

/// A plugin type name the crate does not already use.
///
/// Only the names `main.rs` declares matter: everything else it can see
/// is imported, and a local definition shadows an import without error.
fn free_plugin_name(file: &syn::File) -> String {
    let taken: Vec<String> = file.items.iter().filter_map(declared_type_name).collect();
    std::iter::once("GamePlugin".to_string())
        .chain(std::iter::once("JackdawGamePlugin".to_string()))
        .chain((2..).map(|n| format!("JackdawGamePlugin{n}")))
        .find(|candidate| !taken.contains(candidate))
        .unwrap_or_else(|| "JackdawGamePlugin".to_string())
}

/// The type name an item introduces, for collision checking. Only the
/// item kinds that can collide with a unit struct are considered.
fn declared_type_name(item: &syn::Item) -> Option<String> {
    match item {
        syn::Item::Struct(s) => Some(s.ident.to_string()),
        syn::Item::Enum(e) => Some(e.ident.to_string()),
        syn::Item::Type(t) => Some(t.ident.to_string()),
        syn::Item::Union(u) => Some(u.ident.to_string()),
        syn::Item::Const(c) => Some(c.ident.to_string()),
        syn::Item::Static(s) => Some(s.ident.to_string()),
        _ => None,
    }
}

/// Write a plan to disk: `src/lib.rs` (replaces the stub) and `src/main.rs`
/// (original saved as `src/main.rs.bak`).
pub fn apply_migration(root: &Path, plan: &MigrationPlan) -> Result<(), MigrationError> {
    let main_path = root.join("src/main.rs");
    let bak_path = root.join("src/main.rs.bak");
    let original =
        std::fs::read_to_string(&main_path).map_err(|e| MigrationError::Io(format!("{e}")))?;
    std::fs::write(&bak_path, original).map_err(|e| MigrationError::Io(format!("{e}")))?;
    std::fs::write(&main_path, &plan.main_rs).map_err(|e| MigrationError::Io(format!("{e}")))?;
    std::fs::write(root.join("src/lib.rs"), &plan.lib_rs)
        .map_err(|e| MigrationError::Io(format!("{e}")))?;
    Ok(())
}

/// The `let` lines that bind a `DefaultPlugins` expression and pass it
/// through `maybe_windowless`, as the new-project template does.
fn windowless_binding(indent: &str, plugins: &str) -> String {
    format!(
        "{indent}let default_plugins = {plugins};\n\
         {indent}let default_plugins = jackdaw_runtime::maybe_windowless(default_plugins);\n\n",
    )
}

/// `main.rs` source with its `DefaultPlugins` passed through
/// `jackdaw_runtime::maybe_windowless`. `None` when `fn main` has no
/// `App::new()...run()` builder adding `DefaultPlugins` on its own.
pub(crate) fn wrap_default_plugins(source: &str) -> Option<String> {
    let file = syn::parse_file(source).ok()?;
    let main_fn = file.items.iter().find_map(|item| match item {
        syn::Item::Fn(f) if f.sig.ident == "main" => Some(f),
        _ => None,
    })?;
    let offsets = LineOffsets::new(source);
    let (builder, anchor) = find_builder(&main_fn.block).ok()?;
    let classified = classify_builder(&builder, anchor, &offsets).ok()?;
    let (start, end, plugins) = classified.default_plugins.as_ref()?;
    let insert_at = classified.windowless_at;
    if insert_at > *start {
        return None;
    }
    let mut out = source.to_string();
    out.replace_range(*start..*end, "default_plugins");
    out.insert_str(
        insert_at,
        &windowless_binding(&indent_at(source, insert_at), plugins),
    );
    syn::parse_file(&out).ok()?;
    Some(out)
}

/// How many `impl Plugin for <plugin>` blocks `source` declares, inline
/// modules included.
pub(crate) fn plugin_impl_count(source: &str, plugin: &str) -> usize {
    syn::parse_file(source).map_or(0, |file| {
        let mut found = Vec::new();
        collect_plugin_impls(&file.items, plugin, &mut found);
        found.len()
    })
}

fn collect_plugin_impls<'a>(
    items: &'a [syn::Item],
    plugin: &str,
    out: &mut Vec<&'a syn::ItemImpl>,
) {
    for item in items {
        match item {
            syn::Item::Impl(imp) => {
                let is_plugin_trait = imp
                    .trait_
                    .as_ref()
                    .and_then(|(_, path, _)| path.segments.last())
                    .is_some_and(|segment| segment.ident == "Plugin");
                let is_target = matches!(&*imp.self_ty, syn::Type::Path(ty)
                    if ty.path.segments.last().is_some_and(|segment| segment.ident == plugin));
                if is_plugin_trait && is_target {
                    out.push(imp);
                }
            }
            syn::Item::Mod(module) => {
                if let Some((_, items)) = &module.content {
                    collect_plugin_impls(items, plugin, out);
                }
            }
            _ => {}
        }
    }
}

/// `source` with `app.add_plugins(jackdaw_runtime::JackdawPlugin);` as the
/// first statement of the one `impl Plugin for <plugin>` block's `build`.
///
/// An unused `_app` (or `_`) parameter is renamed to `app`. `None` when the
/// file has no such impl or more than one, when `build` is missing, or when
/// the parameter cannot be renamed without changing what the body refers to.
pub(crate) fn add_runtime_plugin(source: &str, plugin: &str) -> Option<String> {
    use jackdaw_project_build::runtime_wiring::mentions_ident;

    let file = syn::parse_file(source).ok()?;
    let mut impls = Vec::new();
    collect_plugin_impls(&file.items, plugin, &mut impls);
    let [imp] = impls.as_slice() else {
        return None;
    };
    let build = imp.items.iter().find_map(|item| match item {
        syn::ImplItem::Fn(f) if f.sig.ident == "build" => Some(f),
        _ => None,
    })?;
    let syn::FnArg::Typed(arg) = build.sig.inputs.iter().nth(1)? else {
        return None;
    };
    let offsets = LineOffsets::new(source);
    let body = offsets.slice_span(build.block.span());
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let (param, param_span) = match &*arg.pat {
        syn::Pat::Ident(pat) if pat.by_ref.is_none() && pat.subpat.is_none() => {
            (pat.ident.to_string(), pat.ident.span())
        }
        syn::Pat::Wild(wild) => ("_".to_string(), wild.underscore_token.span),
        _ => return None,
    };
    let app = match param.strip_prefix('_') {
        Some(_) => {
            if mentions_ident(body, "app") || (param != "_" && mentions_ident(body, &param)) {
                return None;
            }
            edits.push((
                offsets.to_byte(param_span.start()),
                offsets.to_byte(param_span.end()),
                "app".to_string(),
            ));
            "app".to_string()
        }
        None => param,
    };

    let fn_indent = indent_at(source, offsets.to_byte(build.sig.fn_token.span.start()));
    let step = if fn_indent.contains('\t') {
        "\t"
    } else {
        "    "
    };
    let statement = format!("{fn_indent}{step}{app}.add_plugins(jackdaw_runtime::JackdawPlugin);");
    let open = offsets.to_byte(build.block.brace_token.span.open().end());
    let close = offsets.to_byte(build.block.brace_token.span.close().start());
    if source.get(open..close)?.trim().is_empty() {
        edits.push((open, close, format!("\n{statement}\n{fn_indent}")));
    } else {
        edits.push((open, open, format!("\n{statement}")));
    }

    edits.sort_by_key(|edit| std::cmp::Reverse(edit.0));
    let mut out = source.to_string();
    for (start, end, text) in edits {
        out.replace_range(start..end, &text);
    }
    syn::parse_file(&out).ok()?;
    Some(out)
}

/// One relocated `App` builder call, e.g. `add_systems(Update, move_player)`.
struct MovedCall {
    /// The `app.<...>;` line emitted into `GamePlugin::build`.
    rendered: String,
    /// Short form for the summary (the method name + first arg).
    label: String,
}

struct Classified {
    /// Calls to relocate into `GamePlugin::build`, in source order.
    moved: Vec<MovedCall>,
    /// `[dot_start, end)` byte ranges in `main.rs` to delete (the moved calls).
    delete_ranges: Vec<(usize, usize)>,
    /// Byte offset of the `.run(` dot (chained) or `app.run(` statement start
    /// (let form), where `add_plugins(GamePlugin)` is injected.
    inject_at: usize,
    /// Whether the builder is the `let mut app` statement form.
    let_form: bool,
    /// `add_plugins(..)` left in main (`DefaultPlugins` / ambient), for the notes.
    kept_plugins: Vec<String>,
    /// Where the `let default_plugins = ...` bindings are inserted: the line
    /// start of the builder statement (`App::new()...`), or for the let form
    /// of the `app.add_plugins(DefaultPlugins..)` statement itself, so locals
    /// declared between `App::new()` and that call stay in scope.
    windowless_at: usize,
    /// The kept `add_plugins(DefaultPlugins...)` argument: its `[start, end)`
    /// byte range and verbatim text, used to wrap it with `maybe_windowless` so
    /// embedded Play works without hand-editing. `None` if no `DefaultPlugins`
    /// `add_plugins` call was found.
    default_plugins: Option<(usize, usize, String)>,
}

/// The builder expression we found in `fn main`, plus enough context to rewrite.
enum Builder {
    /// A `App::new().a().b().run()` method-call chain. Holds the `run()` call.
    Chain(syn::ExprMethodCall),
    /// `let mut app = App::new(); app.a(); ...; app.run();`. Holds each
    /// `app.method(..)` statement call and the `app.run()` call.
    Let {
        calls: Vec<syn::ExprMethodCall>,
        run: syn::ExprMethodCall,
    },
}

/// Find the `App` builder in `fn main`'s body. Returns it plus the span of the
/// builder's anchor (`App::new()` for a chain, the `let mut app` statement for
/// the let form), whose line is where the pie-wrap `let`s are inserted.
fn find_builder(block: &syn::Block) -> Result<(Builder, proc_macro2::Span), MigrationError> {
    // Chained form: a trailing expr or expr-statement that is a method-call
    // chain bottoming out at `App::new()`.
    for stmt in &block.stmts {
        let syn::Stmt::Expr(expr, _) = stmt else {
            continue;
        };
        if let syn::Expr::MethodCall(mc) = expr
            && chain_roots_at_app_new(expr)
        {
            if mc.method != "run" {
                return Err(MigrationError::Unsupported(
                    "the App builder chain doesn't end in `.run()`; migrate by hand".into(),
                ));
            }
            let anchor = find_app_new_span(expr).unwrap_or_else(|| expr.span());
            return Ok((Builder::Chain(mc.clone()), anchor));
        }
    }

    // Let form: `let mut app = App::new();` then `app.method(..);` then
    // `app.run();`.
    let app = block.stmts.iter().find_map(|stmt| {
        let syn::Stmt::Local(local) = stmt else {
            return None;
        };
        let init = local.init.as_ref()?;
        if expr_is_app_new(&init.expr)
            && let syn::Pat::Ident(p) = &local.pat
        {
            return Some((p.ident.clone(), local.span()));
        }
        None
    });
    if let Some((app_ident, anchor)) = app {
        let mut calls = Vec::new();
        let mut run = None;
        for stmt in &block.stmts {
            let syn::Stmt::Expr(expr, _) = stmt else {
                continue;
            };
            if let syn::Expr::MethodCall(mc) = expr
                && expr_is_ident(&mc.receiver, &app_ident)
            {
                if mc.method == "run" {
                    run = Some(mc.clone());
                } else {
                    calls.push(mc.clone());
                }
            }
        }
        let run = run.ok_or_else(|| {
            MigrationError::Unsupported(
                "found `App::new()` but no `app.run()`; migrate by hand".into(),
            )
        })?;
        return Ok((Builder::Let { calls, run }, anchor));
    }

    Err(MigrationError::Unsupported(
        "couldn't find an `App::new()...run()` builder in main; migrate by hand".into(),
    ))
}

/// True if `expr` is a method-call chain whose innermost receiver is
/// `App::new()`.
fn chain_roots_at_app_new(expr: &syn::Expr) -> bool {
    match expr {
        syn::Expr::MethodCall(mc) => chain_roots_at_app_new(&mc.receiver),
        other => expr_is_app_new(other),
    }
}

/// Span of the `App::new()` call at the root of a builder chain.
fn find_app_new_span(expr: &syn::Expr) -> Option<proc_macro2::Span> {
    match expr {
        syn::Expr::MethodCall(mc) => find_app_new_span(&mc.receiver),
        e if expr_is_app_new(e) => Some(e.span()),
        _ => None,
    }
}

fn expr_is_app_new(expr: &syn::Expr) -> bool {
    let syn::Expr::Call(call) = expr else {
        return false;
    };
    let syn::Expr::Path(p) = &*call.func else {
        return false;
    };
    let segs: Vec<String> = p
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    matches!(segs.as_slice(), [.., a, b] if a == "App" && b == "new")
}

fn expr_is_ident(expr: &syn::Expr, ident: &syn::Ident) -> bool {
    matches!(expr, syn::Expr::Path(p) if p.path.is_ident(ident))
}

/// Classify each builder call into keep-in-main vs move-to-GamePlugin and record
/// the byte edits needed to rewrite `main.rs`.
fn classify_builder(
    builder: &Builder,
    anchor: proc_macro2::Span,
    offsets: &LineOffsets<'_>,
) -> Result<Classified, MigrationError> {
    let mut moved = Vec::new();
    let mut delete_ranges = Vec::new();
    let mut kept_plugins = Vec::new();
    let mut default_plugins = None;
    let mut default_call_start = 0;

    let mut handle = |mc: &syn::ExprMethodCall| -> Result<(), MigrationError> {
        let method = mc.method.to_string();
        if keep_in_main(&method, mc, offsets) {
            if method == "add_plugins" {
                let arg = first_arg_text(mc, offsets);
                // Capture the DefaultPlugins argument so it can be wrapped with
                // `maybe_windowless` for embedded Play. First one wins.
                if default_plugins.is_none()
                    && let Some(found) = mc.args.first().and_then(default_plugins_expr)
                {
                    let start = offsets.to_byte(found.span().start());
                    let end = offsets.to_byte(found.span().end());
                    let text = offsets.slice_span(found.span()).to_string();
                    default_plugins = Some((start, end, text));
                    default_call_start = offsets.to_byte(mc.span().start());
                }
                kept_plugins.push(arg);
            }
            return Ok(());
        }
        // Move it. Record the delete range (`.method(..)` for chains, whole
        // statement handled by caller for the let form via the same range +
        // trailing `;`).
        let dot = offsets.to_byte(mc.dot_token.span().start());
        let end = offsets.to_byte(mc.span().end());
        delete_ranges.push((dot, end));
        moved.push(render_moved_call(mc, offsets));
        Ok(())
    };

    let (inject_at, let_form) = match builder {
        Builder::Chain(run) => {
            // Walk inner calls (everything between App::new() and run()).
            let mut chain = Vec::new();
            collect_chain(&run.receiver, &mut chain);
            for mc in &chain {
                handle(mc)?;
            }
            // Inject `.add_plugins(GamePlugin)` just before `.run()`.
            (offsets.to_byte(run.dot_token.span().start()), false)
        }
        Builder::Let { calls, run } => {
            for mc in calls {
                handle(mc)?;
            }
            // Inject `app.add_plugins(GamePlugin);` before the `app.run()`
            // statement. Delete-ranges for moved statements get widened to the
            // full statement (incl. the trailing `;`) below.
            (offsets.to_byte(run.span().start()), true)
        }
    };

    // Where the `let default_plugins = ...` bindings get inserted. Using
    // the line start keeps them aligned with the builder statement in the
    // usual formatting. When something else shares that line (`fn main()
    // { App::new()...` all on one line, the shape a quickstart leaves
    // behind), the line start is outside the function body, so anchor to
    // the statement itself instead: the bindings must land inside the
    // block or the file no longer parses.
    let statement_start = if let_form && default_plugins.is_some() {
        default_call_start
    } else {
        offsets.to_byte(anchor.start())
    };
    let windowless_at = if starts_its_line(offsets.src, statement_start) {
        line_start_of(offsets.src, statement_start)
    } else {
        statement_start
    };

    Ok(Classified {
        moved,
        delete_ranges,
        inject_at,
        let_form,
        kept_plugins,
        windowless_at,
        default_plugins,
    })
}

/// Collect a method-call chain's calls (excluding the terminal one already held)
/// from innermost to outermost, skipping the `App::new()` root.
fn collect_chain(expr: &syn::Expr, out: &mut Vec<syn::ExprMethodCall>) {
    if let syn::Expr::MethodCall(mc) = expr {
        collect_chain(&mc.receiver, out);
        out.push(mc.clone());
    }
}

/// Calls that stay in `main.rs`: app/window infrastructure and the
/// `DefaultPlugins`/`MinimalPlugins` set (ambient plugins).
fn keep_in_main(method: &str, mc: &syn::ExprMethodCall, offsets: &LineOffsets<'_>) -> bool {
    match method {
        "set_error_handler" | "set_runner" | "run" => true,
        "add_plugins" => {
            let arg = first_arg_text(mc, offsets);
            arg.contains("DefaultPlugins")
                || arg.contains("MinimalPlugins")
                || arg.contains("WindowPlugin")
        }
        _ => false,
    }
}

/// Render a moved builder call as a `app.<method>(<args>);` line, gating
/// gameplay-schedule systems behind `play_gate::is_playing`. Argument text is
/// sliced verbatim from the source so the user's formatting is preserved.
fn render_moved_call(mc: &syn::ExprMethodCall, offsets: &LineOffsets<'_>) -> MovedCall {
    let method = mc.method.to_string();
    let args: Vec<&syn::Expr> = mc.args.iter().collect();
    // The type parameter is the whole meaning of the call for the App
    // builder's generic methods, and most of them take no arguments to
    // infer from: dropping it turns `.init_resource::<Score>()` into
    // `app.init_resource();`, which cannot compile. Preserve it
    // verbatim.
    let turbofish = mc
        .turbofish
        .as_ref()
        .map(|t| offsets.slice_span(t.span()))
        .unwrap_or_default();

    let rendered = if method == "add_systems" && args.len() == 2 && is_gated_schedule(args[0]) {
        let schedule = offsets.slice_span(args[0].span());
        let systems = offsets.slice_span(args[1].span());
        format!(
            "app.add_systems{turbofish}({schedule}, ({systems}).run_if(play_gate::is_playing));"
        )
    } else {
        let arg_text = offsets.slice_args(mc);
        format!("app.{method}{turbofish}({arg_text});")
    };

    let label = format!("{method}({})", first_arg_text(mc, offsets));
    MovedCall { rendered, label }
}

/// Gameplay schedules whose systems should only run during Play.
fn is_gated_schedule(expr: &syn::Expr) -> bool {
    const GATED: &[&str] = &[
        "Update",
        "FixedUpdate",
        "PreUpdate",
        "PostUpdate",
        "FixedPreUpdate",
        "FixedPostUpdate",
        "FixedFirst",
        "FixedLast",
    ];
    let syn::Expr::Path(path) = expr else {
        return false;
    };
    path.path
        .segments
        .last()
        .is_some_and(|segment| GATED.iter().any(|name| segment.ident == name))
}

/// Verbatim source text of a call's first argument, for summaries and the
/// ambient-plugin check.
/// The `DefaultPlugins` expression an `add_plugins` argument adds, with any
/// `.set(..)`/`.disable::<..>()` calls on it: the argument itself, or one
/// element of a plugin tuple. The path may be qualified, as in
/// `bevy::DefaultPlugins`.
fn default_plugins_expr(arg: &syn::Expr) -> Option<&syn::Expr> {
    fn rooted_at_default_plugins(expr: &syn::Expr) -> bool {
        match expr {
            syn::Expr::MethodCall(mc) => rooted_at_default_plugins(&mc.receiver),
            syn::Expr::Path(path) => path
                .path
                .segments
                .last()
                .is_some_and(|segment| segment.ident == "DefaultPlugins"),
            _ => false,
        }
    }
    match arg {
        syn::Expr::Tuple(tuple) => tuple.elems.iter().find_map(default_plugins_expr),
        syn::Expr::Paren(paren) => default_plugins_expr(&paren.expr),
        expr => rooted_at_default_plugins(expr).then_some(expr),
    }
}

fn first_arg_text(mc: &syn::ExprMethodCall, offsets: &LineOffsets<'_>) -> String {
    mc.args
        .first()
        .map(|a| offsets.slice_span(a.span()).to_string())
        .unwrap_or_default()
}

/// Render the new `src/lib.rs`: header, imports, `play_gate`, the filled
/// `GamePlugin`, then the verbatim moved item definitions.
fn render_lib(
    crate_name: &str,
    plugin_name: &str,
    use_text: &[String],
    moved_calls: &[MovedCall],
    moved_items: &[String],
    has_runtime_dep: bool,
) -> String {
    let mut out = String::new();
    out.push_str(
        "//! Gameplay shared between the standalone binary (`cargo run`) and the\n\
         //! editor's Play button. Migrated from `main.rs` by jackdaw.\n\
         //!\n\
         //! Component, resource, and system definitions live here so the editor\n\
         //! can discover their reflected types; `main.rs` keeps only the window\n\
         //! and ambient-plugin setup.\n\n",
    );

    // Imports: bevy's prelude, then whatever main imported. The runtime
    // prelude is only emitted when the project depends on
    // `jackdaw_runtime`; referencing an undeclared crate here would leave
    // the project uncompilable.
    out.push_str("use bevy::prelude::*;\n");
    if has_runtime_dep {
        out.push_str("use jackdaw_runtime::prelude::*;\n");
    }
    for u in use_text {
        let trimmed = u.trim();
        // Skip the ones already emitted, to avoid duplicate imports.
        if trimmed == "use bevy::prelude::*;"
            || (has_runtime_dep && trimmed == "use jackdaw_runtime::prelude::*;")
        {
            continue;
        }
        out.push_str(u);
        if !u.ends_with('\n') {
            out.push('\n');
        }
    }
    out.push('\n');

    // GamePlugin. With nothing to relocate the parameter goes unused, so
    // name it `_app`: a freshly imported project must not greet the user
    // with a compiler warning.
    let add_runtime_plugin = has_runtime_dep
        && !moved_calls.iter().any(|call| {
            jackdaw_project_build::runtime_wiring::mentions_ident(
                &call.rendered,
                jackdaw_project_build::runtime_wiring::RUNTIME_PLUGIN,
            )
        });
    let app_param = if moved_calls.is_empty() && !add_runtime_plugin {
        "_app"
    } else {
        "app"
    };
    let gated = moved_calls
        .iter()
        .any(|call| call.rendered.contains("play_gate::is_playing"));
    let gate_note = if gated {
        " Gameplay\n/// systems gated by [`play_gate::is_playing`] run only while the game is playing."
    } else {
        ""
    };
    out.push_str(&format!(
        "/// Your game's Bevy plugin. The editor links this so your components\n\
         /// show up in the inspector; the standalone binary adds it too.{gate_note}\n\
         #[derive(Default)]\n\
         pub struct {plugin_name};\n\n\
         impl Plugin for {plugin_name} {{\n\
         \x20   fn build(&self, {app_param}: &mut App) {{\n"
    ));
    if add_runtime_plugin {
        out.push_str("        app.add_plugins(JackdawPlugin);\n");
    }
    if moved_calls.is_empty() {
        out.push_str("        // Add your systems and resources here.\n");
    } else {
        for call in moved_calls {
            out.push_str("        ");
            out.push_str(&call.rendered);
            out.push('\n');
        }
    }
    out.push_str("    }\n}\n\n");

    // play_gate, matching the template so `.run_if(play_gate::is_playing)`
    // resolves in both editor and standalone builds.
    // Only when something references it. The module is gated on an
    // `editor` feature the project does not declare, so emitting it
    // unconditionally would add an unexpected-cfg warning to a project
    // that never calls it.
    if gated {
        out.push_str(PLAY_GATE_MODULE);
        out.push('\n');
    }

    // Moved item definitions, verbatim.
    for (i, item) in moved_items.iter().enumerate() {
        out.push_str(item.trim_end());
        out.push('\n');
        if i + 1 < moved_items.len() {
            out.push('\n');
        }
    }
    let _ = crate_name;
    out
}

const PLAY_GATE_MODULE: &str = "\
/// Keeps gameplay systems from running while the editor is authoring, without\n\
/// forcing a `jackdaw` dep in standalone builds. Always `true` without the `editor`\n\
/// feature; gates on `PlayState::Playing` when the editor is compiled in.\n\
pub mod play_gate {\n\
\x20   #[cfg(feature = \"editor\")]\n\
\x20   pub fn is_playing(\n\
\x20       state: bevy::prelude::Res<bevy::state::state::State<jackdaw::prelude::PlayState>>,\n\
\x20   ) -> bool {\n\
\x20       matches!(*state.get(), jackdaw::prelude::PlayState::Playing)\n\
\x20   }\n\
\n\
\x20   #[cfg(not(feature = \"editor\"))]\n\
\x20   pub fn is_playing() -> bool {\n\
\x20       true\n\
\x20   }\n\
}\n";

/// Rewrite `main.rs` in place by byte surgery: delete the moved builder calls,
/// inject `add_plugins(<crate>::GamePlugin)`, preserving everything else
/// (comments, ambient plugins, let-bindings) verbatim.
fn render_main(
    source: &str,
    offsets: &LineOffsets<'_>,
    crate_name: &str,
    plugin_name: &str,
    c: &Classified,
    item_deletes: &[(usize, usize)],
    has_runtime_dep: bool,
) -> Result<String, MigrationError> {
    let mut edits: Vec<(usize, usize, String)> = Vec::new();

    // Remove the top-level item definitions that moved into the library.
    for &(start, end) in item_deletes {
        edits.push((start, end, String::new()));
    }

    for &(start, end) in &c.delete_ranges {
        if c.let_form {
            // A whole statement (`    app.add_systems(..);`): drop the line.
            let stmt_start = line_start_of(source, start);
            let stmt_end = swallow_to_eol(source, end);
            edits.push((stmt_start, stmt_end, String::new()));
        } else if alone_on_line(source, start, end) {
            // A `.add_systems(..)` segment alone on its line: drop the line so
            // no blank/trailing-whitespace residue is left in the chain.
            let line_start = line_start_of(source, start);
            let line_end = end_of_line(source, end);
            edits.push((line_start, line_end, String::new()));
        } else {
            edits.push((start, end, String::new()));
        }
    }

    // Inject `add_plugins(GamePlugin)` with the same indentation as the `.run()`
    // (chain) or `app.run()` (let) line it sits next to.
    let indent = indent_at(source, c.inject_at);
    let (inject_at, inject) = if c.let_form {
        (
            line_start_of(source, c.inject_at),
            format!("{indent}app.add_plugins({crate_name}::{plugin_name});\n"),
        )
    } else {
        (
            c.inject_at,
            format!(".add_plugins({crate_name}::{plugin_name})\n{indent}"),
        )
    };
    edits.push((inject_at, inject_at, inject));

    // Wrap DefaultPlugins with `maybe_windowless` (from the runtime's `pie` feature) so
    // the game runs inside the editor's Game panel during Play. Replace the
    // add_plugins argument with `default_plugins` and bind it just before the
    // builder, mirroring the new-project template.
    if let Some((arg_start, arg_end, arg_text)) =
        c.default_plugins.as_ref().filter(|_| has_runtime_dep)
    {
        edits.push((*arg_start, *arg_end, "default_plugins".to_string()));
        let wrap = windowless_binding(&indent_at(source, c.windowless_at), arg_text);
        edits.push((c.windowless_at, c.windowless_at, wrap));
    }

    // Apply edits right-to-left so earlier offsets stay valid.
    edits.sort_by_key(|e| std::cmp::Reverse(e.0));
    let mut out = source.to_string();
    for (start, end, text) in edits {
        if start > out.len() || end > out.len() || start > end {
            return Err(MigrationError::Unsupported(
                "internal: computed an out-of-range edit; migrate by hand".into(),
            ));
        }
        out.replace_range(start..end, &text);
    }
    let _ = offsets;
    Ok(out)
}

/// True if only whitespace precedes `start` on its line.
fn starts_its_line(s: &str, start: usize) -> bool {
    s[line_start_of(s, start)..start]
        .chars()
        .all(char::is_whitespace)
}

/// True if `[start, end)` is the only non-whitespace content on its line.
fn alone_on_line(s: &str, start: usize, end: usize) -> bool {
    let line_start = line_start_of(s, start);
    let before = &s[line_start..start];
    let eol = end_of_line(s, end);
    let after = &s[end..eol];
    before.chars().all(char::is_whitespace)
        && after
            .trim_end_matches('\n')
            .chars()
            .all(char::is_whitespace)
}

/// Byte offset just past the newline ending the line that contains `byte`.
fn end_of_line(s: &str, byte: usize) -> usize {
    s[byte..]
        .find('\n')
        .map(|i| byte + i + 1)
        .unwrap_or(s.len())
}

/// If the line starting at `pos` is blank, consume it (so removing an item
/// doesn't leave a stack of empty lines behind). Consumes at most one.
fn consume_trailing_blank(s: &str, pos: usize) -> usize {
    if pos >= s.len() {
        return pos;
    }
    let eol = end_of_line(s, pos);
    if s[pos..eol].trim().is_empty() {
        eol
    } else {
        pos
    }
}

/// Byte offset of the start of the line containing `byte`.
fn line_start_of(s: &str, byte: usize) -> usize {
    s[..byte].rfind('\n').map(|i| i + 1).unwrap_or(0)
}

/// From `byte`, consume up to and including the next `;` and trailing newline.
fn swallow_to_eol(s: &str, byte: usize) -> usize {
    let bytes = s.as_bytes();
    let mut i = byte;
    while i < bytes.len() && bytes[i] != b';' {
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b';' {
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'\n' {
        i += 1;
    }
    i
}

/// Leading-whitespace string of the line containing `byte`.
fn indent_at(s: &str, byte: usize) -> String {
    let start = line_start_of(s, byte);
    s[start..]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect()
}

/// Slice an item's verbatim source text (comments + formatting preserved). When
/// `make_pub`, prepends `pub ` to a private item by inserting before its
/// keyword. Returns the text and the item's name (for the summary).
fn slice_item(
    source: &str,
    offsets: &LineOffsets<'_>,
    item: &syn::Item,
    make_pub: bool,
) -> Result<(String, Option<String>), MigrationError> {
    let start = offsets.to_byte(item.span().start());
    let end = offsets.to_byte(item.span().end());
    if start > end || end > source.len() {
        return Err(MigrationError::Unsupported(
            "internal: item span out of range; migrate by hand".into(),
        ));
    }
    let mut text = source[start..end].to_string();

    let (name, keyword_span, is_private) = item_vis_info(item);
    if make_pub
        && is_private
        && let Some(kw) = keyword_span
    {
        let kw_byte = offsets.to_byte(kw);
        if kw_byte >= start && kw_byte <= end {
            let rel = kw_byte - start;
            text.insert_str(rel, "pub ");
        }
    }
    Ok((text, name))
}

/// Item name, the span of its visibility keyword anchor (where `pub` goes), and
/// whether it is currently private. Items without visibility (impl blocks,
/// macro invocations) report `is_private = false`.
fn item_vis_info(item: &syn::Item) -> (Option<String>, Option<LineColumn>, bool) {
    macro_rules! vis {
        ($v:expr) => {
            matches!($v, syn::Visibility::Inherited)
        };
    }
    match item {
        syn::Item::Struct(i) => (
            Some(i.ident.to_string()),
            Some(i.struct_token.span().start()),
            vis!(i.vis),
        ),
        syn::Item::Enum(i) => (
            Some(i.ident.to_string()),
            Some(i.enum_token.span().start()),
            vis!(i.vis),
        ),
        syn::Item::Fn(i) => (
            Some(i.sig.ident.to_string()),
            Some(i.sig.fn_token.span().start()),
            vis!(i.vis),
        ),
        syn::Item::Const(i) => (
            Some(i.ident.to_string()),
            Some(i.const_token.span().start()),
            vis!(i.vis),
        ),
        syn::Item::Static(i) => (
            Some(i.ident.to_string()),
            Some(i.static_token.span().start()),
            vis!(i.vis),
        ),
        syn::Item::Type(i) => (
            Some(i.ident.to_string()),
            Some(i.type_token.span().start()),
            vis!(i.vis),
        ),
        syn::Item::Trait(i) => (
            Some(i.ident.to_string()),
            Some(i.trait_token.span().start()),
            vis!(i.vis),
        ),
        syn::Item::Mod(i) => (
            Some(i.ident.to_string()),
            Some(i.mod_token.span().start()),
            vis!(i.vis),
        ),
        syn::Item::Union(i) => (
            Some(i.ident.to_string()),
            Some(i.union_token.span().start()),
            vis!(i.vis),
        ),
        syn::Item::Impl(i) => (
            i.trait_
                .as_ref()
                .and_then(|(_, p, _)| p.segments.last())
                .map(|s| format!("impl {}", s.ident)),
            None,
            false,
        ),
        _ => (None, None, false),
    }
}

/// Maps `proc_macro2` 1-based line / 0-based-char-column locations to byte
/// offsets in the source, so spans can slice the original text. Column counts
/// characters (not bytes), so the conversion is char-aware to stay correct (and
/// panic-free) on source containing non-ASCII comments or string literals.
struct LineOffsets<'a> {
    src: &'a str,
    /// Byte offset where each line starts (line N at index N-1).
    line_starts: Vec<usize>,
}

impl<'a> LineOffsets<'a> {
    fn new(source: &'a str) -> Self {
        let mut line_starts = vec![0];
        for (i, b) in source.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(i + 1);
            }
        }
        LineOffsets {
            src: source,
            line_starts,
        }
    }

    fn to_byte(&self, lc: LineColumn) -> usize {
        if lc.line == 0 || lc.line > self.line_starts.len() {
            return self.src.len();
        }
        let line_start = self.line_starts[lc.line - 1];
        let rest = &self.src[line_start..];
        // Advance `column` characters from the line start, landing on a char
        // boundary; past the end clamps to the source length.
        rest.char_indices()
            .nth(lc.column)
            .map(|(i, _)| line_start + i)
            .unwrap_or(self.src.len())
    }

    /// Verbatim source text covered by `span`.
    fn slice_span(&self, span: proc_macro2::Span) -> &'a str {
        let start = self.to_byte(span.start());
        let end = self.to_byte(span.end());
        self.src.get(start..end).unwrap_or("")
    }

    /// Verbatim source text inside a method call's parentheses (all arguments
    /// as written), trimmed of surrounding whitespace.
    fn slice_args(&self, mc: &syn::ExprMethodCall) -> &'a str {
        let open = self.to_byte(mc.paren_token.span.open().end());
        let close = self.to_byte(mc.paren_token.span.close().start());
        self.src.get(open..close).unwrap_or("").trim()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn depends_on_runtime(root: &Path) -> bool {
        std::fs::read_to_string(root.join("Cargo.toml"))
            .is_ok_and(|text| text.contains("jackdaw_runtime"))
    }

    /// A bin-only Bevy project whose only dependency is bevy: what a
    /// user importing an existing game usually has.
    fn project(main_rs: &str) -> std::path::PathBuf {
        project_with_deps(main_rs, "bevy = \"0.19\"\n")
    }

    /// The same, already depending on `jackdaw_runtime`, so the
    /// migration may reference it.
    fn project_with_runtime(main_rs: &str) -> std::path::PathBuf {
        project_with_deps(main_rs, "bevy = \"0.19\"\njackdaw_runtime = \"0.19\"\n")
    }

    fn project_with_deps(main_rs: &str, deps: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        // A per-call counter guarantees each parallel test gets its own dir
        // (content length collided for same-length fixtures).
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "jackdaw_migrate_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            format!(
                "[package]\nname = \"my-game\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
                 [dependencies]\n{deps}"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("src/main.rs"), main_rs).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub struct GamePlugin;\n").unwrap();
        dir
    }

    const CHAINED: &str = r#"use bevy::prelude::*;

#[derive(Component, Reflect)]
#[reflect(Component)]
struct Player {
    // movement speed in m/s
    speed: f32,
}

fn move_player(time: Res<Time>, mut q: Query<(&Player, &mut Transform)>) {
    for (p, mut t) in &mut q {
        t.translation.x += p.speed * time.delta_secs();
    }
}

fn setup(mut commands: Commands) {
    commands.spawn(Camera3d::default());
}

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .add_systems(Startup, setup)
        .add_systems(Update, move_player)
        .insert_resource(ClearColor(Color::BLACK))
        .run();
}
"#;

    /// `GamePlugin` is the name this project's own docs tell people to
    /// use, so a crate arriving with one is the common case. Emitting a
    /// second definition produced a library that could not compile
    /// (E0428, plus E0119 on the second `impl Plugin`) and a `build`
    /// that added itself.
    #[test]
    fn an_existing_game_plugin_is_not_redefined() {
        const OWN_PLUGIN: &str = r#"
use bevy::prelude::*;

#[derive(Component)]
pub struct Player;

pub struct GamePlugin;

impl Plugin for GamePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, setup);
    }
}

fn setup(mut commands: Commands) {
    commands.spawn(Camera3d::default());
}

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .add_plugins(GamePlugin)
        .run();
}
"#;
        let dir = project_with_runtime(OWN_PLUGIN);
        let plan = plan_migration(&dir, "my_game", depends_on_runtime(&dir)).expect("plan");

        assert_eq!(plan.plugin, "JackdawGamePlugin");
        assert_eq!(
            plan.lib_rs.matches("pub struct GamePlugin").count(),
            1,
            "the user's type is moved once and never redefined:\n{}",
            plan.lib_rs
        );
        assert!(plan.lib_rs.contains("pub struct JackdawGamePlugin;"));
        // Composition, not recursion: the generated plugin adds theirs.
        assert!(plan.lib_rs.contains("impl Plugin for JackdawGamePlugin"));
        assert!(plan.lib_rs.contains("app.add_plugins(GamePlugin)"));
        assert!(
            !plan.lib_rs.contains("app.add_plugins(JackdawGamePlugin)"),
            "a plugin must not add itself:\n{}",
            plan.lib_rs
        );
        // main.rs installs the generated one, qualified.
        assert!(
            plan.main_rs.contains("my_game::JackdawGamePlugin"),
            "{}",
            plan.main_rs
        );
        assert!(
            plan.notes
                .iter()
                .any(|n| n.contains("already declares `GamePlugin`")),
            "the rename is explained: {:?}",
            plan.notes
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrates_chained_builder() {
        let dir = project_with_runtime(CHAINED);
        let plan = plan_migration(&dir, "my_game", depends_on_runtime(&dir)).expect("plan");

        // Definitions moved and made public.
        assert!(plan.lib_rs.contains("pub struct Player"));
        assert!(plan.lib_rs.contains("pub fn move_player"));
        assert!(plan.lib_rs.contains("pub fn setup"));
        // Comment inside the struct is preserved verbatim.
        assert!(plan.lib_rs.contains("movement speed in m/s"));

        // Builder calls relocated into GamePlugin::build.
        assert!(plan.lib_rs.contains("app.add_systems(Startup, setup)"));
        assert!(plan.lib_rs.contains("app.insert_resource(ClearColor"));
        // Update systems gated behind play_gate.
        assert!(
            plan.lib_rs
                .contains("app.add_systems(Update, (move_player).run_if(play_gate::is_playing));")
        );
        // Startup systems are NOT gated.
        assert!(!plan.lib_rs.contains("Startup, (setup).run_if"));

        // main keeps DefaultPlugins + run, gains add_plugins(GamePlugin), and
        // dropped the moved calls.
        assert!(plan.main_rs.contains("add_plugins(my_game::GamePlugin)"));
        assert!(plan.main_rs.contains(".run();"));
        assert!(!plan.main_rs.contains("add_systems"));
        assert!(!plan.main_rs.contains("insert_resource"));
        // The moved definitions are gone from main (now only in the library).
        assert!(
            !plan.main_rs.contains("struct Player"),
            "Player moved out of main"
        );
        assert!(
            !plan.main_rs.contains("fn move_player"),
            "move_player moved out of main"
        );
        assert!(
            !plan.main_rs.contains("fn setup"),
            "setup moved out of main"
        );

        // Embedded Play is wired without hand-editing: DefaultPlugins is bound,
        // wrapped with maybe_windowless, and added.
        assert!(
            plan.main_rs
                .contains("let default_plugins = DefaultPlugins;")
        );
        assert!(!plan.main_rs.contains("cfg(feature"));
        assert!(
            plan.main_rs
                .contains("jackdaw_runtime::maybe_windowless(default_plugins)")
        );
        assert!(plan.main_rs.contains("add_plugins(default_plugins)"));
        assert!(syn::parse_file(&plan.main_rs).is_ok());

        // Both outputs are valid Rust.
        assert!(syn::parse_file(&plan.lib_rs).is_ok());
        assert!(syn::parse_file(&plan.main_rs).is_ok());

        let _ = std::fs::remove_dir_all(&dir);
    }

    const LET_FORM: &str = r#"use bevy::prelude::*;

#[derive(Resource)]
struct Score(u32);

fn tick(mut s: ResMut<Score>) {
    s.0 += 1;
}

fn main() {
    let mut app = App::new();
    app.add_plugins(DefaultPlugins);
    app.insert_resource(Score(0));
    app.add_systems(Update, tick);
    app.run();
}
"#;

    #[test]
    fn migrates_let_form_builder() {
        let dir = project_with_runtime(LET_FORM);
        let plan = plan_migration(&dir, "scorer", depends_on_runtime(&dir)).expect("plan");

        assert!(plan.lib_rs.contains("pub struct Score"));
        assert!(plan.lib_rs.contains("pub fn tick"));
        assert!(
            plan.lib_rs
                .contains("app.add_systems(Update, (tick).run_if(play_gate::is_playing));")
        );
        assert!(plan.lib_rs.contains("app.insert_resource(Score(0))"));

        // main keeps the let binding + DefaultPlugins + run, injects GamePlugin,
        // and drops the moved statements.
        assert!(plan.main_rs.contains("let mut app = App::new();"));
        assert!(plan.main_rs.contains("app.add_plugins(default_plugins);"));
        assert!(
            plan.main_rs
                .contains("app.add_plugins(scorer::GamePlugin);")
        );
        assert!(plan.main_rs.contains("app.run();"));
        assert!(!plan.main_rs.contains("add_systems"));
        assert!(!plan.main_rs.contains("insert_resource"));
        assert!(
            !plan.main_rs.contains("struct Score"),
            "Score moved out of main"
        );
        assert!(!plan.main_rs.contains("fn tick"), "tick moved out of main");
        // Embedded Play wiring for the let-form too.
        assert!(
            plan.main_rs
                .contains("let default_plugins = DefaultPlugins;")
        );
        assert!(
            plan.main_rs
                .contains("jackdaw_runtime::maybe_windowless(default_plugins)")
        );

        assert!(syn::parse_file(&plan.main_rs).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_writes_files_and_backup() {
        let dir = project(CHAINED);
        let plan = plan_migration(&dir, "my_game", depends_on_runtime(&dir)).expect("plan");
        apply_migration(&dir, &plan).expect("apply");

        let main_rs = std::fs::read_to_string(dir.join("src/main.rs")).unwrap();
        assert!(main_rs.contains("add_plugins(my_game::GamePlugin)"));
        let lib_rs = std::fs::read_to_string(dir.join("src/lib.rs")).unwrap();
        assert!(lib_rs.contains("pub struct Player"));
        // Original preserved.
        let bak = std::fs::read_to_string(dir.join("src/main.rs.bak")).unwrap();
        assert_eq!(bak, CHAINED);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The shape `cargo new` plus a Bevy quickstart leaves behind: the
    /// whole builder on one line. Import hits this constantly, so it
    /// must produce a real migration rather than falling back to the
    /// manual stub.
    #[test]
    fn migrates_a_single_line_main() {
        let dir = project(
            "use bevy::prelude::*;\nfn main() { App::new().add_plugins(DefaultPlugins).run(); }\n",
        );
        let plan = plan_migration(&dir, "my_game", depends_on_runtime(&dir))
            .expect("single-line main should migrate");
        assert!(plan.main_rs.contains("add_plugins(my_game::GamePlugin)"));
        assert!(plan.main_rs.contains(".run()"));
        syn::parse_file(&plan.main_rs)
            .unwrap_or_else(|e| panic!("main.rs must parse ({e}):\n{}", plan.main_rs));
        syn::parse_file(&plan.lib_rs)
            .unwrap_or_else(|e| panic!("lib.rs must parse ({e}):\n{}", plan.lib_rs));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Without the runtime dependency a migration must not emit
    /// code naming a crate the project does not depend on: that would
    /// leave a project that was building before import unable to
    /// compile after it.
    /// The App builder's generic methods carry their meaning in the
    /// type parameter, and most take no argument to infer it from.
    /// Dropping it rewrites a working game into one that cannot
    /// compile, on essentially every real Bevy `main`.
    #[test]
    fn generic_builder_calls_keep_their_turbofish() {
        let dir = project_with_runtime(
            "use bevy::prelude::*;\n\
             #[derive(Resource, Default)]\npub struct Score(u32);\n\
             #[derive(Event)]\npub struct Hit;\n\
             fn main() {\n\
             \x20   App::new()\n\
             \x20       .add_plugins(DefaultPlugins)\n\
             \x20       .init_resource::<Score>()\n\
             \x20       .add_event::<Hit>()\n\
             \x20       .register_type::<Score>()\n\
             \x20       .run();\n\
             }\n",
        );
        let plan = plan_migration(&dir, "my_game", depends_on_runtime(&dir)).expect("plan");
        for expected in [
            "app.init_resource::<Score>();",
            "app.add_event::<Hit>();",
            "app.register_type::<Score>();",
        ] {
            assert!(
                plan.lib_rs.contains(expected),
                "expected `{expected}` in:\n{}",
                plan.lib_rs
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The gated `add_systems` branch renders separately, so it needs
    /// the same treatment.
    #[test]
    fn a_gated_add_systems_keeps_its_turbofish() {
        let dir = project_with_runtime(
            "use bevy::prelude::*;\n\
             fn tick() {}\n\
             fn main() {\n\
             \x20   App::new()\n\
             \x20       .add_plugins(DefaultPlugins)\n\
             \x20       .add_systems::<_, ()>(Update, tick)\n\
             \x20       .run();\n\
             }\n",
        );
        let plan = plan_migration(&dir, "my_game", depends_on_runtime(&dir)).expect("plan");
        assert!(
            plan.lib_rs.contains("app.add_systems::<_, ()>(Update,"),
            "got:\n{}",
            plan.lib_rs
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migration_names_no_undeclared_crates() {
        let dir = project(CHAINED);
        let plan = plan_migration(&dir, "my_game", depends_on_runtime(&dir)).expect("plan");
        // `project()` writes a manifest with bevy only.
        assert!(
            !plan.lib_rs.contains("use jackdaw_runtime"),
            "lib.rs must not import an undeclared crate:\n{}",
            plan.lib_rs
        );
        assert!(
            !plan.main_rs.contains("jackdaw_runtime::"),
            "main.rs must not name an undeclared crate:\n{}",
            plan.main_rs
        );
        assert!(
            plan.notes
                .iter()
                .any(|note| note.contains("jackdaw_runtime")),
            "the plan should say how to enable scene loading: {:?}",
            plan.notes
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With the dependency present the embedded-Play wrapper is wired up
    /// for the user rather than left as a manual step.
    #[test]
    fn migration_uses_the_runtime_when_it_is_a_dependency() {
        let dir = project_with_runtime(CHAINED);
        let plan = plan_migration(&dir, "my_game", depends_on_runtime(&dir)).expect("plan");
        assert!(plan.lib_rs.contains("use jackdaw_runtime::prelude::*;"));
        assert!(plan.lib_rs.contains("app.add_plugins(JackdawPlugin);"));
        assert!(
            plan.main_rs
                .contains("jackdaw_runtime::maybe_windowless(default_plugins)")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A migration with nothing to relocate must not leave an unused
    /// parameter behind; a fresh import should compile warning-free.
    #[test]
    fn an_empty_plugin_body_has_no_unused_parameter() {
        let dir = project(
            "use bevy::prelude::*;\nfn main() { App::new().add_plugins(DefaultPlugins).run(); }\n",
        );
        let plan = plan_migration(&dir, "my_game", depends_on_runtime(&dir)).expect("plan");
        assert!(
            plan.lib_rs.contains("fn build(&self, _app: &mut App)"),
            "got:\n{}",
            plan.lib_rs
        );
        // Nothing gated on it, so the play_gate bridge is not emitted.
        assert!(!plan.lib_rs.contains("pub mod play_gate"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    const LET_FORM_WITH_LOCAL: &str = "use bevy::prelude::*;

fn main() {
    let mut app = App::new();
    let dir = std::env::var(\"A\").unwrap();
    app.add_plugins(DefaultPlugins.set(AssetPlugin {
        file_path: dir,
        ..default()
    }));
    app.run();
}
";

    fn binding_follows_local(main_rs: &str) {
        let local = main_rs.find("let dir").expect("local kept");
        let binding = main_rs
            .find("let default_plugins = DefaultPlugins")
            .unwrap_or_else(|| panic!("binding added:\n{main_rs}"));
        assert!(local < binding, "binding must follow the local:\n{main_rs}");
        assert!(main_rs.contains("app.add_plugins(default_plugins);"));
        assert!(syn::parse_file(main_rs).is_ok());
    }

    #[test]
    fn the_windowless_binding_follows_locals_the_plugins_use() {
        binding_follows_local(&wrap_default_plugins(LET_FORM_WITH_LOCAL).expect("wrapped"));

        let dir = project_with_runtime(LET_FORM_WITH_LOCAL);
        let plan = plan_migration(&dir, "my_game", true).expect("plan");
        binding_follows_local(&plan.main_rs);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn declines_unsupported_shape() {
        // No App::new() at all.
        let dir = project("fn main() {\n    println!(\"hi\");\n}\n");
        let err = plan_migration(&dir, "weird", depends_on_runtime(&dir)).unwrap_err();
        assert!(matches!(err, MigrationError::Unsupported(_)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn declines_when_no_main() {
        let dir =
            std::env::temp_dir().join(format!("jackdaw_migrate_nomain_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(matches!(
            plan_migration(&dir, "x", depends_on_runtime(&dir)),
            Err(MigrationError::NoMainRs)
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

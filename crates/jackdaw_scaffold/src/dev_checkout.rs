//! Scaffolding from a jackdaw source checkout: projects created by a
//! binary running out of the checkout depend on its crates by path.

use std::path::PathBuf;

/// Resolve the path to the jackdaw source checkout the running binary
/// was built from, if it is genuinely running out of that checkout.
///
/// The compile-time manifest path alone is not enough evidence. After
/// `cargo install --git`, the sources cargo built from still exist
/// under `~/.cargo/git/checkouts/...`, so a bare existence test says
/// "dev checkout" for an ordinary user install, and every project they
/// scaffold gets path dependencies pointing into that cache: a manifest
/// that is not portable, breaks for their collaborators, and breaks for
/// them the first time cargo prunes it. Requiring the running
/// executable to live inside the same tree restricts this to what it is
/// for, a developer running from their own checkout.
///
/// `JACKDAW_DEV_CHECKOUT` overrides both tests, for unusual setups.
pub fn jackdaw_dev_checkout() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("JACKDAW_DEV_CHECKOUT") {
        let path = PathBuf::from(p);
        if path.is_dir() {
            return Some(path);
        }
    }
    let checkout = source_checkout()?;
    let exe = dunce::canonicalize(std::env::current_exe().ok()?).ok()?;
    let canonical = dunce::canonicalize(&checkout).unwrap_or_else(|_| checkout.clone());
    exe.starts_with(&canonical).then_some(checkout)
}

/// The workspace root the binary was compiled from, whether or not it
/// is the tree the binary is running out of. Tests use this to skip
/// when there is no checkout at all.
fn source_checkout() -> Option<PathBuf> {
    let compile_time = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut candidate = compile_time.as_path();
    loop {
        if candidate
            .join("crates/jackdaw_runtime/Cargo.toml")
            .is_file()
            && candidate.join("Cargo.toml").is_file()
        {
            return Some(candidate.to_path_buf());
        }
        candidate = candidate.parent()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A binary installed from git still has its build sources on disk,
    /// so "the compile-time path exists" cannot be the test: it would
    /// rewrite every scaffolded manifest to point into the cargo cache.
    #[test]
    fn a_binary_running_outside_the_checkout_is_not_a_dev_build() {
        let Some(checkout) = source_checkout() else {
            return; // no checkout at all; nothing to distinguish
        };
        let exe = dunce::canonicalize(std::env::current_exe().unwrap()).unwrap();
        let canonical = dunce::canonicalize(&checkout).unwrap_or(checkout);
        // The test binary does run from inside the checkout, so this
        // pins the rule the detection applies rather than its outcome.
        assert_eq!(
            exe.starts_with(&canonical),
            jackdaw_dev_checkout().is_some(),
            "dev-checkout detection must follow where the binary runs from"
        );
    }
}

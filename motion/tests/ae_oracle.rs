//! Locates the reference motion graphics app 22.6 reference frames the `tests_ae_*` modules compare against.
//!
//! The frames are not in this repository (clean-room: The reference motion graphics app output is never committed here). They
//! live in the private `appa-ae-oracle` checkout, which mirrors this repo's paths
//! (`crates/<crate>/tests/fixtures/ae-*`). The root is `APPA_AE_ORACLE_DIR` when set, otherwise
//! `appa-ae-oracle` next to this checkout (`../appa-ae-oracle`; in the Assembly Pro layout that is
//! `apps/editor/vendor/appa-ae-oracle`, which `setup.mjs` clones). Included by each crate that has
//! The reference motion graphics app tests (`#[path]` module), so `CARGO_MANIFEST_DIR` is that crate's directory.

use std::io::Write;
use std::path::PathBuf;

/// The fixture folder `name` (e.g. `"ae-fx"`) of the including crate, or `None` after printing a
/// one-line skip notice when the oracle checkout is missing. The notice goes straight to the
/// process stderr so `cargo test` shows it without `--nocapture`.
pub fn dir(name: &str) -> Option<String> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = std::env::var_os("APPA_AE_ORACLE_DIR").map_or_else(|| manifest.join("../../../appa-ae-oracle"), PathBuf::from);
    let krate = manifest.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let dir = root.join("crates").join(krate).join("tests/fixtures").join(name);
    if dir.is_dir() {
        return Some(dir.to_string_lossy().into_owned());
    }
    let _ = writeln!(std::io::stderr(), "SKIP AE oracle test ({krate}/{name}): {} not found; clone appa-ae-oracle or set APPA_AE_ORACLE_DIR", dir.display());
    None
}

/// The fixture file `name` (e.g. `"ae-kfops.json"`) of the including crate, or `None` after the
/// same skip notice as [`dir`] when the oracle checkout is missing.
#[allow(dead_code)]
pub fn file(name: &str) -> Option<String> {
    let fixtures = dir(".")?;
    let path = PathBuf::from(fixtures).join(name);
    if path.is_file() {
        return Some(path.to_string_lossy().into_owned());
    }
    let _ = writeln!(std::io::stderr(), "SKIP AE oracle test: {} not found in the appa-ae-oracle checkout", path.display());
    None
}

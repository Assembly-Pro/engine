//! Sandboxed asset access. Every file a scene reads (`fetch`, `api.assets.read`, images,
//! HDRIs, fonts, glTF buffers) comes through [`read`], which only serves files inside the
//! declared assets root, or else the script's own folder (where browser code keeps its files).
//! Network URLs, `blob:` and `data:` are handled in `js/assets.js`; this side sees relative paths
//! and `file:` URLs (`new URL('x.png', import.meta.url)`), which must point inside one of the roots.

use std::path::{Component, Path, PathBuf};

/// Resolve `rel` to a file inside `root`. Rejects absolute paths, `..`, backslashes and any
/// symlink that leads outside the root.
pub(crate) fn resolve(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let denied = |why: &str| format!("asset access denied: {rel:?} ({why})");
    if rel.is_empty() || rel.contains(['\\', '\0']) {
        return Err(denied("not a valid relative path inside the project assets folder"));
    }
    let p = Path::new(rel);
    if !p.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)) {
        return Err(denied("paths must stay inside the project assets folder"));
    }
    let root = root.canonicalize().map_err(|e| format!("assets folder unavailable: {e}"))?;
    let full = root.join(p).canonicalize().map_err(|_| format!("asset not found: {rel:?} (in the project assets folder)"))?;
    if !full.starts_with(&root) {
        return Err(denied("it links outside the project assets folder"));
    }
    if !full.is_file() {
        return Err(format!("asset not found: {rel:?} is not a file"));
    }
    Ok(full)
}

/// Largest file a scene may read into memory (HDRIs, big glTF buffers fit; a stray disk image does not).
const MAX_ASSET_BYTES: u64 = 2 << 30;

pub(crate) fn read(root: &Path, rel: &str) -> Result<Vec<u8>, String> {
    let path = resolve(root, rel)?;
    let len = path.metadata().map(|m| m.len()).unwrap_or(0);
    if len > MAX_ASSET_BYTES {
        return Err(format!("asset {rel:?} is too large ({} MB; the limit is {} MB)", len >> 20, MAX_ASSET_BYTES >> 20));
    }
    std::fs::read(&path).map_err(|e| format!("asset {rel:?}: {e}"))
}

/// Read `name` from the first root that has it: the assets folder, then the script's folder.
/// A `file:` URL is read from the root it points into; anywhere else is denied.
pub(crate) fn read_from(roots: &[&Path], name: &str) -> Result<Vec<u8>, String> {
    if name.starts_with("file:") {
        let denied = || format!("asset access denied: {name:?} (file URLs must point inside the project assets folder)");
        let path = deno_core::url::Url::parse(name).ok().and_then(|u| u.to_file_path().ok()).ok_or_else(denied)?;
        // Outside the roots, a missing file is denied like an existing one (no existence oracle).
        let Ok(real) = path.canonicalize() else {
            let inside = roots.iter().any(|r| path.starts_with(r) || r.canonicalize().is_ok_and(|r| path.starts_with(r)));
            return Err(if inside { format!("asset not found: {name:?}") } else { denied() });
        };
        let path = real;
        for root in roots {
            let Ok(root) = root.canonicalize() else { continue };
            if let Some(rel) = path.strip_prefix(&root).ok().and_then(Path::to_str) {
                return read(&root, rel);
            }
        }
        return Err(denied());
    }
    let mut missing = None;
    for root in roots {
        match read(root, name) {
            Err(e) if e.starts_with("asset not found") => {
                missing.get_or_insert(e);
            }
            done => return done,
        }
    }
    Err(missing.unwrap_or_else(|| format!("asset not found: {name:?}")))
}

/// Most bytes one host call (setup, or one frame) may read through [`read_from`] in all: a loop
/// re-reading a big asset would otherwise fill memory (V8 does not limit external buffers).
pub(crate) const MAX_READ_PER_CALL: u64 = 4 << 30;

/// Add `n` bytes to `used` (this call's total so far), or refuse once over [`MAX_READ_PER_CALL`].
pub(crate) fn charge(used: &mut u64, n: usize, name: &str) -> Result<(), String> {
    *used = used.saturating_add(n as u64);
    if *used > MAX_READ_PER_CALL {
        return Err(format!("asset {name:?}: this script read more than {} MB of assets in one setup or frame", MAX_READ_PER_CALL >> 20));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/assets")
    }

    #[test]
    fn reads_nested_files() {
        assert!(read(&root(), "textures/checker.png").is_ok());
        assert!(read(&root(), "./models/quad.gltf").is_ok());
    }

    #[test]
    fn denies_escapes() {
        for bad in ["../Cargo.toml", "models/../../Cargo.toml", "/etc/hosts", "", "a\\b", "C:\\x"] {
            let e = read(&root(), bad).err().unwrap_or_default();
            assert!(e.starts_with("asset access denied"), "{bad}: {e}");
        }
    }

    #[test]
    fn refuses_files_over_the_size_limit() {
        let dir = std::env::temp_dir().join(format!("appa-asset-cap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::File::create(dir.join("huge.bin")).unwrap().set_len(MAX_ASSET_BYTES + 1).unwrap(); // sparse
        let e = read(&dir, "huge.bin").err().unwrap_or_default();
        std::fs::remove_dir_all(&dir).ok();
        assert!(e.contains("is too large"), "{e}");
    }

    #[test]
    fn missing_file_and_directory_are_not_found() {
        let e = read(&root(), "nope.png").err().unwrap_or_default();
        assert!(e.starts_with("asset not found"), "{e}");
        let e = read(&root(), "textures").err().unwrap_or_default();
        assert!(e.starts_with("asset not found"), "{e}");
    }

    #[test]
    fn falls_back_to_the_script_folder_and_reads_file_urls_inside_roots() {
        let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/scripts");
        let (assets, script) = (root(), script.as_path());
        assert!(read_from(&[&assets, script], "common.js").is_ok());
        assert!(read_from(&[&assets, script], "textures/checker.png").is_ok());
        let e = read_from(&[&assets, script], "nope.png").err().unwrap_or_default();
        assert!(e.starts_with("asset not found"), "{e}");
        let e = read_from(&[&assets, script], "../Cargo.toml").err().unwrap_or_default();
        assert!(e.starts_with("asset access denied"), "{e}");
        let inside = deno_core::url::Url::from_file_path(assets.join("models/quad.gltf")).map(String::from).unwrap_or_default();
        assert!(read_from(&[&assets], &inside).is_ok(), "{inside}");
        let dotted = format!("{}/../../Cargo.toml", deno_core::url::Url::from_file_path(&assets).map(String::from).unwrap_or_default());
        // A missing file outside the roots is denied, not "not found" (that would tell a script
        // which paths exist on disk).
        for bad in ["file:///etc/hosts", dotted.as_str(), "file://host/x", "file:///no/such/appa-file.pdf"] {
            let e = read_from(&[&assets, script], bad).err().unwrap_or_default();
            assert!(e.starts_with("asset access denied") && e.contains("file URLs must point inside"), "{bad}: {e}");
        }
    }

    #[test]
    fn reads_past_the_per_call_budget_are_refused() {
        let mut used = 0;
        assert!(charge(&mut used, (MAX_READ_PER_CALL / 2) as usize, "a").is_ok());
        assert!(charge(&mut used, (MAX_READ_PER_CALL / 2) as usize, "a").is_ok());
        let e = charge(&mut used, 1, "a").err().unwrap_or_default();
        assert!(e.contains("more than"), "{e}");
    }

    #[cfg(unix)]
    #[test]
    fn denies_symlink_out_of_root() {
        let dir = std::env::temp_dir().join(format!("appa-assets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_default();
        let outside = dir.join("outside.txt");
        let root = dir.join("root");
        std::fs::create_dir_all(&root).unwrap_or_default();
        std::fs::write(&outside, b"secret").unwrap_or_default();
        std::os::unix::fs::symlink(&outside, root.join("link.txt")).unwrap_or_default();
        let e = read(&root, "link.txt").err().unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(e.contains("links outside"), "{e}");
    }
}

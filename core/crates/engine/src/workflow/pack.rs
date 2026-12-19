//! Packs: workflow templates and show guides kept outside the engine (a show's private pack, for example).
//! A pack is a folder holding `templates/*.json` (workflow graphs; one with a bundled template's id replaces it) and
//! `shows/<show>.md` (a show guide, loaded for plan requests whose show setting or project path names `<show>`).
//! Packs are read from `APPA_PACK_DIR` (one pack folder) when it is set, else from every folder in
//! `<Assembly Pro folder>/packs/` (macOS `~/Library/Application Support/Assembly Pro/packs/`). No pack, no change:
//! the engine then uses its bundled templates and no show guide.
use std::path::{Path, PathBuf};

pub const ENV: &str = "APPA_PACK_DIR";

/// The installed pack folders, sorted by path.
pub fn dirs() -> Vec<PathBuf> {
    if let Some(dir) = std::env::var_os(ENV).filter(|v| !v.is_empty()) {
        return vec![PathBuf::from(dir)];
    }
    let Some(root) = crate::autosave::assembly_pro_dir().map(|d| d.join("packs")) else { return Vec::new() };
    sorted(&root, |path| path.is_dir())
}

fn sorted(dir: &Path, keep: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| keep(p)).collect();
    out.sort();
    out
}

/// `<pack>/<sub>/*.<ext>` across `dirs`, in pack order then name order.
pub fn files(dirs: &[PathBuf], sub: &str, ext: &str) -> Vec<PathBuf> {
    dirs.iter().flat_map(|d| sorted(&d.join(sub), |p| p.is_file() && p.extension().is_some_and(|e| e == ext))).collect()
}

/// Show guides as (show id, guide text); the id is the file name without `.md`, lower-cased.
pub fn shows(dirs: &[PathBuf]) -> Vec<(String, String)> {
    files(dirs, "shows", "md")
        .into_iter()
        .filter_map(|path| {
            let id = path.file_stem()?.to_string_lossy().to_lowercase();
            Some((id, std::fs::read_to_string(&path).ok()?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_pack_folder_is_empty_and_files_come_sorted() {
        let none = [PathBuf::from("/nonexistent/pack")];
        assert!(files(&none, "templates", "json").is_empty() && shows(&none).is_empty());
        let dir = std::env::temp_dir().join(format!("appa-pack-unit-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("shows")).unwrap();
        std::fs::write(dir.join("shows/zeta.md"), "z").unwrap();
        std::fs::write(dir.join("shows/Alpha.md"), "a").unwrap();
        std::fs::write(dir.join("shows/notes.txt"), "ignored").unwrap();
        assert_eq!(shows(std::slice::from_ref(&dir)), vec![("alpha".into(), "a".into()), ("zeta".into(), "z".into())]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

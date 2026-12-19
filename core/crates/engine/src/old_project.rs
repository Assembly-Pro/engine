//! Old project files (`.fcproj`, written before the rename) are never rewritten. Saving a project opened
//! from one writes `<same folder>/<same name>.assembly` instead, so older builds keep opening the old file
//! and the old file is its own backup. The new file gets a small marker beside it
//! (`<new>.converted-from.json`: the old file's name and checksum); opening the old file again opens the
//! newest conversion of exactly those bytes. When `<name>.assembly` already exists and is not a
//! conversion of this old file, the save picks `<name> (2).assembly`, `<name> (3).assembly`, ...
//! Files beside the old project named `<old file>.<suffix>` (project note, version history, Chat, workflow
//! data, ...) are copied to `<new file>.<suffix>` when that name is free; the originals stay as they are.
// rename-keep-file: this file names the old project extension on purpose.

use std::io::Read;
use std::path::Path;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Beside a converted project: which old file it came from.
pub const MARKER_SUFFIX: &str = ".converted-from.json";
const MARKER_FORMAT: &str = "assembly.converted-from/1";
/// `<name>.assembly`, then `<name> (2).assembly` up to this number.
const MAX_CANDIDATES: u32 = 50;
/// Sidecars that belong to one running process (locks, half-written temp files) are not copied.
const NOT_COPIED: [&str; 2] = [".lock", ".tmp"];

/// True for a project path with the old extension (not a branch file inside a version history, which
/// keeps its own names).
pub fn is_old_project_path(path: &str) -> bool {
    Path::new(path).extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case(assembly_format::PROJECT_EXTENSIONS[1]))
        && !crate::versions::is_branch_path(path)
}

/// Where a conversion of `old` may go, in order of preference.
pub fn candidates(old: &str) -> impl Iterator<Item = String> + '_ {
    let stem = assembly_format::strip_project_extension(old).unwrap_or(old);
    let ext = assembly_format::PROJECT_EXTENSIONS[0];
    (1..=MAX_CANDIDATES).map(move |n| if n == 1 { format!("{stem}.{ext}") } else { format!("{stem} ({n}).{ext}") })
}

fn file_name(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn checksum(path: &str) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hash.update(buf.get(..n)?);
    }
    Some(format!("{:x}", hash.finalize()))
}

fn marker_matches(new: &str, old_name: &str, old_sum: &str) -> bool {
    let Ok(bytes) = std::fs::read(format!("{new}{MARKER_SUFFIX}")) else { return false };
    let Ok(m) = serde_json::from_slice::<Value>(&bytes) else { return false };
    m["format"] == MARKER_FORMAT && m["old_file"] == old_name && m["old_sha256"] == old_sum
}

/// The old project file `new` was converted from (named by its marker), for data kept under the old
/// path's name that has no copy of its own (saved chats are filed by a hash of the project path).
pub fn converted_from(new: &str) -> Option<String> {
    let m: Value = serde_json::from_slice(&std::fs::read(format!("{new}{MARKER_SUFFIX}")).ok()?).ok()?;
    let name = m["old_file"].as_str().filter(|n| m["format"] == MARKER_FORMAT && !n.contains(['/', '\\']))?;
    Some(Path::new(new).parent()?.join(name).to_string_lossy().into_owned())
}

/// The existing conversion of `old` (same old file name and the same bytes as when it was converted),
/// if there is one.
pub fn successor(old: &str) -> Option<String> {
    if !is_old_project_path(old) {
        return None;
    }
    let mut existing = candidates(old).filter(|c| Path::new(c).is_file() && Path::new(&format!("{c}{MARKER_SUFFIX}")).is_file()).peekable();
    existing.peek()?;
    let (name, sum) = (file_name(old), checksum(old)?);
    existing.find(|c| marker_matches(c, &name, &sum))
}

/// The file a save of the old project `old` writes: its existing conversion, else the first free name.
pub fn save_target(old: &str) -> Option<String> {
    successor(old).or_else(|| candidates(old).find(|c| !Path::new(c).exists()))
}

/// After the first save to `new`: mark where it came from and copy the old project's sidecars.
/// Returns the sidecar names copied. Failures here never fail the save (the project itself is saved);
/// they are returned as warnings.
pub fn finish_conversion(old: &str, new: &str) -> (Vec<String>, Vec<String>) {
    let mut warnings = Vec::new();
    if let Some(sum) = checksum(old) {
        let marker = json!({"format": MARKER_FORMAT, "old_file": file_name(old), "old_sha256": sum});
        if let Err(e) = std::fs::write(format!("{new}{MARKER_SUFFIX}"), format!("{marker:#}\n")) {
            warnings.push(format!("{new}{MARKER_SUFFIX}: {e}"));
        }
    }
    let copied = copy_sidecars(old, new, &mut warnings);
    (copied, warnings)
}

/// Copy every `<old file>.<suffix>` beside `old` to `<new file>.<suffix>` beside `new`, when that name is
/// free. Folders are copied whole; links are skipped; nothing of the old project is changed.
fn copy_sidecars(old: &str, new: &str, warnings: &mut Vec<String>) -> Vec<String> {
    let (old_path, new_path) = (Path::new(old), Path::new(new));
    let (Some(dir), Some(new_dir)) = (old_path.parent(), new_path.parent()) else { return Vec::new() };
    let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
    let new_dir = if new_dir.as_os_str().is_empty() { Path::new(".") } else { new_dir };
    let prefix = format!("{}.", file_name(old));
    let new_name = file_name(new);
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut names: Vec<String> = entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    let mut copied = Vec::new();
    for name in names {
        let Some(suffix) = name.strip_prefix(&prefix) else { continue };
        if suffix.is_empty() || NOT_COPIED.iter().any(|n| suffix.ends_with(n)) || format!(".{suffix}") == MARKER_SUFFIX {
            continue;
        }
        let (from, to) = (dir.join(&name), new_dir.join(format!("{new_name}.{suffix}")));
        if std::fs::symlink_metadata(&to).is_ok() {
            continue;
        }
        match copy_tree(&from, &to) {
            Ok(true) => copied.push(to.to_string_lossy().into_owned()),
            Ok(false) => {}
            Err(e) => warnings.push(format!("{}: {e}", to.display())),
        }
    }
    copied
}

/// Copy a file or a folder (recursively). Links and other special files are skipped. False when nothing
/// was copied.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<bool> {
    let meta = std::fs::symlink_metadata(from)?;
    if meta.is_file() {
        std::fs::copy(from, to)?;
        return Ok(true);
    }
    if !meta.is_dir() {
        return Ok(false);
    }
    std::fs::create_dir(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        copy_tree(&entry.path(), &to.join(entry.file_name()))?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::PathBuf;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("assembly-old-project-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn old_paths_and_candidates() {
        assert!(is_old_project_path("/a/Show.fcproj"));
        assert!(is_old_project_path("/a/Show.FCPROJ"));
        assert!(!is_old_project_path("/a/Show.assembly"));
        assert!(!is_old_project_path("/a/Show.fcproj.md"));
        assert!(!is_old_project_path("/a/Show.assembly.fcversions/branches/branch-0000000000000001.fcproj"));
        let c: Vec<String> = candidates("/a/My Show.fcproj").take(3).collect();
        assert_eq!(c, ["/a/My Show.assembly", "/a/My Show (2).assembly", "/a/My Show (3).assembly"]);
    }

    #[test]
    fn target_successor_and_collisions() {
        let d = dir("target");
        let old = d.join("Show.fcproj").to_string_lossy().into_owned();
        std::fs::write(&old, b"old bytes").unwrap();
        let first = d.join("Show.assembly").to_string_lossy().into_owned();
        // nothing there yet: the plain name, no successor
        assert_eq!(save_target(&old).as_deref(), Some(first.as_str()));
        assert_eq!(successor(&old), None);
        // converted: the marker makes it this old file's successor
        std::fs::write(&first, b"new").unwrap();
        finish_conversion(&old, &first);
        assert_eq!(successor(&old).as_deref(), Some(first.as_str()));
        assert_eq!(save_target(&old).as_deref(), Some(first.as_str()));
        assert_eq!(converted_from(&first).as_deref(), Some(old.as_str()));
        // the old file changed since (an older build saved it): not the same old file any more
        std::fs::write(&old, b"edited by an older build").unwrap();
        assert_eq!(successor(&old), None);
        let second = d.join("Show (2).assembly").to_string_lossy().into_owned();
        assert_eq!(save_target(&old).as_deref(), Some(second.as_str()));
        // an unrelated Show.assembly (no marker) is never taken
        let other = d.join("Other.fcproj").to_string_lossy().into_owned();
        std::fs::write(&other, b"x").unwrap();
        std::fs::write(d.join("Other.assembly"), b"someone else's").unwrap();
        assert_eq!(successor(&other), None);
        assert_eq!(save_target(&other).as_deref(), Some(d.join("Other (2).assembly").to_string_lossy().as_ref()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn sidecars_are_copied_not_moved() {
        let d = dir("sidecars");
        let old = d.join("Show.fcproj").to_string_lossy().into_owned();
        let new = d.join("Show.assembly").to_string_lossy().into_owned();
        std::fs::write(&old, b"old").unwrap();
        std::fs::write(&new, b"new").unwrap();
        std::fs::write(format!("{old}.md"), b"note").unwrap();
        std::fs::write(format!("{old}.fcassistant.json"), b"{}").unwrap();
        std::fs::write(format!("{old}.fcgraph-workflow.json.lock"), b"").unwrap();
        std::fs::create_dir_all(format!("{old}.fcversions/snapshots")).unwrap();
        std::fs::write(format!("{old}.fcversions/index.json"), b"{}").unwrap();
        std::fs::write(format!("{old}.fcversions/snapshots/0000000000000001.fcproj.gz"), b"gz").unwrap();
        std::fs::write(format!("{new}.appa-show.json"), b"already here").unwrap();
        std::fs::write(format!("{old}.appa-show.json"), b"old show").unwrap();
        std::fs::write(d.join("Show.fcprojX"), b"not a sidecar").unwrap();
        let (copied, warnings) = finish_conversion(&old, &new);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(copied.len(), 3, "{copied:?}");
        assert_eq!(std::fs::read(format!("{new}.md")).unwrap(), b"note");
        assert_eq!(std::fs::read(format!("{new}.fcassistant.json")).unwrap(), b"{}");
        assert_eq!(std::fs::read(format!("{new}.fcversions/snapshots/0000000000000001.fcproj.gz")).unwrap(), b"gz");
        assert!(!Path::new(&format!("{new}.fcgraph-workflow.json.lock")).exists());
        // an existing sidecar of the new file is never overwritten
        assert_eq!(std::fs::read(format!("{new}.appa-show.json")).unwrap(), b"already here");
        // the old ones are all still there, unchanged
        assert_eq!(std::fs::read(format!("{old}.md")).unwrap(), b"note");
        assert_eq!(std::fs::read(&old).unwrap(), b"old");
        assert!(Path::new(&format!("{old}.fcversions/index.json")).is_file());
        let _ = std::fs::remove_dir_all(&d);
    }
}

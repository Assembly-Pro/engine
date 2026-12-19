//! End to end: a project opened from an old `.fcproj` file (written before the rename) is saved as
//! `<name>.assembly` beside it; the old file stays byte-for-byte the same, its sidecars are copied, and the
//! next run with the old path opens the new file (`assembly_engine::old_project`).
// rename-keep-file: this file names the old project extension on purpose.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

/// A real project written by an older build (`"format": "filmcraft.project"`, schema 19).
const OLD_PROJECT: &[u8] = include_bytes!("../../../crates/engine/tests/fixtures/keyboard-short-v19.assembly");

fn cli(data: &Path, args: &[&str]) -> Output {
    let o = Command::new(env!("CARGO_BIN_EXE_assembly")).env("ASSEMBLY_DATA_DIR", data).args(args).output().expect("spawn assembly");
    assert!(o.status.success(), "{args:?} failed: {}", String::from_utf8_lossy(&o.stderr));
    o
}

fn last_json(o: &Output) -> Value {
    let text = String::from_utf8_lossy(&o.stdout);
    serde_json::from_str(text.lines().rfind(|l| l.starts_with('{')).expect("JSON on stdout")).expect("JSON")
}

fn temp() -> PathBuf {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/cli-tests").join(format!("old-project-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d.canonicalize().unwrap()
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// Look-only commands (no --save) on an old project or a new one change no file and add none: a check or a still
/// must not rewrite a project a running app may hold, nor drop `.assembly` files next to an old `.fcproj`.
#[test]
fn look_only_commands_write_nothing() {
    // its own folder: temp() is shared with the other test of this file, which may run at the same time
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/cli-tests").join(format!("look-only-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let data = dir.join("data");
    let old = dir.join("Show.fcproj");
    std::fs::write(&old, OLD_PROJECT).unwrap();
    let listing = |d: &Path| {
        let mut v: Vec<String> = std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).filter(|n| n != "data").collect();
        v.sort();
        v
    };
    let before = listing(&dir);
    for args in [&["exec", "media.findMissing"][..], &["exec", "sequence.inspect"][..], &["exec", "qc.sequence", "compact=true"][..]] {
        let mut a = vec!["--project", s(&old)];
        a.extend_from_slice(args);
        let _ = Command::new(env!("CARGO_BIN_EXE_assembly")).env("ASSEMBLY_DATA_DIR", &data).args(&a).output().unwrap();
        assert_eq!(std::fs::read(&old).unwrap(), OLD_PROJECT, "{args:?}");
        assert_eq!(listing(&dir), before, "{args:?} added files");
    }
    // a saved .assembly stays byte for byte the same too
    let new = dir.join("New.assembly");
    cli(&data, &["--project", s(&old), "--save-as", s(&new), "exec", "project.notes.set", "text=x"]);
    let (bytes, listing_new) = (std::fs::read(&new).unwrap(), listing(&dir));
    let _ = Command::new(env!("CARGO_BIN_EXE_assembly"))
        .env("ASSEMBLY_DATA_DIR", &data)
        .args(["--project", s(&new), "exec", "media.findMissing"])
        .output()
        .unwrap();
    assert_eq!(std::fs::read(&new).unwrap(), bytes);
    assert_eq!(listing(&dir), listing_new);
}

#[test]
fn saving_an_old_project_writes_a_new_file_and_leaves_the_old_one() {
    let dir = temp();
    let data = dir.join("data");
    let old = dir.join("Show.fcproj");
    std::fs::write(&old, OLD_PROJECT).unwrap();
    // sidecars an older build left beside it: a project note, Chat, and a real version history
    std::fs::write(dir.join("Show.fcproj.md"), "# old project note\n").unwrap();
    std::fs::write(dir.join("Show.fcproj.fcassistant.json"), "{\"threads\":[]}").unwrap();
    let stage = dir.join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    std::fs::write(stage.join("Show.assembly"), OLD_PROJECT).unwrap();
    cli(&data, &["--project", s(&stage.join("Show.assembly")), "exec", "version.checkpoint", "label=Before"]);
    std::fs::rename(stage.join("Show.assembly.fcversions"), dir.join("Show.fcproj.fcversions")).unwrap();
    let has_before = |h: &Value| h["commits"].as_array().unwrap().iter().any(|c| c["label"] == "Before");

    // a still from the old file, then an edit saved "in place"
    let before = dir.join("before.png");
    let new = dir.join("Show.assembly");
    let o = cli(&data, &["--project", s(&old), "render", "--seconds", "1", "--out", s(&before)]);
    assert!(!new.exists(), "a render saves nothing: {}", String::from_utf8_lossy(&o.stderr));
    let o = cli(&data, &["--project", s(&old), "exec", "project.notes.set", "text=first run", "--save"]);
    let err = String::from_utf8_lossy(&o.stderr);
    let saved_as = format!("saved as {}", s(&new));
    assert_eq!(err.lines().filter(|l| l.contains(&saved_as)).count(), 1, "one line names the new file: {err}");
    assert!(err.contains("unchanged"), "{err}");

    // the old file: untouched, no schema backup made; the new file: new format, marked, sidecars copied
    assert_eq!(std::fs::read(&old).unwrap(), OLD_PROJECT);
    let names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert!(!names.iter().any(|n| n.contains("backup")), "{names:?}");
    let v: Value = serde_json::from_slice(&std::fs::read(&new).unwrap()).unwrap();
    assert_eq!(v["format"], "assembly.project");
    assert!(dir.join("Show.assembly.converted-from.json").is_file());
    assert_eq!(std::fs::read(dir.join("Show.assembly.fcassistant.json")).unwrap(), b"{\"threads\":[]}");
    assert!(dir.join("Show.assembly.md").is_file());
    assert_eq!(std::fs::read(dir.join("Show.fcproj.md")).unwrap(), b"# old project note\n");
    let history = last_json(&cli(&data, &["--project", s(&new), "exec", "version.list"]));
    assert!(has_before(&history), "the version history follows: {history}");

    // the new file renders the same picture
    let after = dir.join("after.png");
    cli(&data, &["--project", s(&new), "render", "--seconds", "1", "--out", s(&after)]);
    assert_eq!(std::fs::read(&before).unwrap(), std::fs::read(&after).unwrap());

    // even a read that only teaches the project note something saves (CLI memory): it lands in the new file
    let o = cli(&data, &["--project", s(&old), "exec", "version.list"]);
    assert!(has_before(&last_json(&o)));
    assert_eq!(std::fs::read(&old).unwrap(), OLD_PROJECT);

    // a second run with the old path opens the new file (first run's edit there) and saves into it
    let o = cli(&data, &["--project", s(&old), "exec", "project.summary"]);
    assert!(String::from_utf8_lossy(&o.stderr).contains(&format!("opened {}", s(&new))), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(last_json(&o)["notes"].as_str().unwrap_or_default().contains("first run"), "{}", String::from_utf8_lossy(&o.stdout));
    cli(&data, &["--project", s(&old), "exec", "project.notes.set", "text=second run", "--save"]);
    assert!(!dir.join("Show (2).assembly").exists());
    let summary = last_json(&cli(&data, &["--project", s(&new), "exec", "project.summary"]));
    assert!(summary["notes"].as_str().unwrap().contains("second run"), "{summary}");
    assert_eq!(std::fs::read(&old).unwrap(), OLD_PROJECT);

    // a `run` script says where the project is now
    let other = dir.join("Other.fcproj");
    std::fs::write(&other, OLD_PROJECT).unwrap();
    // an unrelated Other.assembly is never overwritten: the save picks the next free name
    std::fs::write(dir.join("Other.assembly"), b"someone else's file").unwrap();
    let script = dir.join("edit.jsonl");
    std::fs::write(&script, "{\"id\":\"project.notes.set\",\"params\":{\"text\":\"run\"}}\n").unwrap();
    let done = last_json(&cli(&data, &["--project", s(&other), "run", s(&script), "--save"]));
    let second = dir.join("Other (2).assembly");
    assert_eq!(done["projectPath"], s(&second), "{done}");
    assert!(second.is_file());
    assert_eq!(std::fs::read(dir.join("Other.assembly")).unwrap(), b"someone else's file");
    assert_eq!(std::fs::read(&other).unwrap(), OLD_PROJECT);
    let _ = std::fs::remove_dir_all(&dir);
}

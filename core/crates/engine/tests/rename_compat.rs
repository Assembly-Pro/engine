//! Rename compatibility (Assembly Pro Engine, 2026-11-25): files, folders and names written before the
//! rename keep working. Old `.fcproj` projects open unchanged and save as `.assembly`; old format tags,
//! preset files and preview folders are read. The fixtures are real files written by earlier builds.
// rename-keep-file: this file names the old names on purpose.
use assembly_engine::Session;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// A real project written by an older build (`"format": "filmcraft.project"`, schema 19).
const OLD_PROJECT: &[u8] = include_bytes!("fixtures/keyboard-short-v19.assembly");

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("assembly-rename-compat-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn read_json(p: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
}

#[test]
fn an_old_fcproj_opens_unchanged_saves_as_assembly_and_reopens() {
    let dir = temp("open");
    assert!(std::str::from_utf8(OLD_PROJECT).unwrap().contains("\"format\":\"filmcraft.project\""), "fixture is an old-format file");
    let old = dir.join("Show.fcproj");
    std::fs::write(&old, OLD_PROJECT).unwrap();

    let mut s = Session::default();
    s.execute("file.open", json!({"path": old})).unwrap();
    let sequences = s.project.items.len();
    assert!(sequences > 0);
    // opening never rewrites the old file
    assert_eq!(std::fs::read(&old).unwrap(), OLD_PROJECT);

    let new = dir.join("Show.assembly");
    s.execute("file.saveAs", json!({"path": new})).unwrap();
    let name = s.project.name.clone();
    let v = read_json(&new);
    assert_eq!(v["format"], assembly_engine::format::FORMAT_ID);
    assert_eq!(v["format"], "assembly.project");
    assert!(v["generator"].as_str().unwrap().starts_with("Assembly Pro Engine "), "{}", v["generator"]);

    let mut again = Session::default();
    again.execute("file.open", json!({"path": new})).unwrap();
    assert_eq!(again.project.name, name);
    assert_eq!(again.project.items.len(), sequences);
    // and the old file still opens after the new one was written
    let mut third = Session::default();
    third.execute("file.open", json!({"path": old})).unwrap();
    assert_eq!(third.project.items.len(), sequences);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn old_and_new_format_tags_decode_and_others_are_refused() {
    assert!(assembly_engine::format::decode(OLD_PROJECT).is_ok());
    let text = std::str::from_utf8(OLD_PROJECT).unwrap();
    let renamed = text.replacen("\"format\":\"filmcraft.project\"", "\"format\":\"assembly.project\"", 1);
    assert!(assembly_engine::format::decode(renamed.as_bytes()).is_ok());
    let other = text.replacen("\"format\":\"filmcraft.project\"", "\"format\":\"someone-else.project\"", 1);
    assert!(assembly_engine::format::decode(other.as_bytes()).is_err());
}

#[test]
fn project_extensions_old_and_new() {
    use assembly_engine::format::{is_project_path, strip_project_extension};
    assert!(is_project_path("/a/Show.assembly") && is_project_path("/a/Show.fcproj") && is_project_path("/a/SHOW.FCPROJ"));
    assert!(!is_project_path("/a/Show.json"));
    assert_eq!(strip_project_extension("/a/Show.fcproj"), Some("/a/Show"));
    assert_eq!(strip_project_extension("/a/Show.assembly"), Some("/a/Show"));
}

#[test]
fn the_old_renderer_name_in_old_projects_shows_as_the_new_one() {
    let dir = temp("renderer");
    let old = dir.join("Show.fcproj");
    std::fs::write(&old, OLD_PROJECT).unwrap();
    let mut s = Session::default();
    s.execute("file.open", json!({"path": old})).unwrap();
    assert_eq!(s.project.settings.renderer, "FilmCraft GPU Acceleration (wgpu)", "stored value is kept as read");
    assert_eq!(assembly_engine::project_tools::renderer_name(&s.project.settings.renderer), assembly_engine::project_tools::RENDERER_GPU);
    s.execute("file.projectSettings.general", json!({"renderer": "FilmCraft Software Only (CPU)"})).unwrap();
    assert_eq!(s.project.settings.renderer, assembly_engine::project_tools::RENDERER_SOFTWARE);
}

#[test]
fn export_preset_files_with_the_old_tag_import() {
    let dir = temp("presets");
    let file = dir.join("old-presets.json");
    let preset = json!({"name": "Old Tag Preset", "settings": {}});
    std::fs::write(&file, json!({"format": "filmcraft.export-presets", "version": 1, "presets": [preset], "favorites": []}).to_string()).unwrap();
    let mut s = Session::default();
    let r = s.execute("export.presets.import", json!({"path": file}));
    // the tag is accepted; a preset body this small may still be refused for its own reasons, never for the tag
    if let Err(e) = &r {
        assert!(!e.to_string().contains("not an export preset file (format"), "{e}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_old_previews_folder_is_used_until_a_new_one_exists() {
    let dir = temp("previews");
    let project = dir.join("Film.fcproj").to_string_lossy().into_owned();
    assert_eq!(assembly_engine::previews::dir_for_project(&project), dir.join("Assembly Pro Engine Previews").join("Film"));
    std::fs::create_dir_all(dir.join("FilmCraft Previews").join("Film")).unwrap();
    assert_eq!(assembly_engine::previews::dir_for_project(&project), dir.join("FilmCraft Previews").join("Film"));
    std::fs::create_dir_all(dir.join("Assembly Pro Engine Previews").join("Film")).unwrap();
    assert_eq!(assembly_engine::previews::dir_for_project(&project), dir.join("Assembly Pro Engine Previews").join("Film"));
    // the old folder is never moved or deleted
    assert!(dir.join("FilmCraft Previews").join("Film").is_dir());
    let _ = std::fs::remove_dir_all(&dir);
}

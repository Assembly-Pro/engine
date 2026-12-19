//! Rename compatibility (Assembly Pro Engine, 2026-11-25): motion projects and auto-saves written
//! before the rename (`.ecproj`) are still recognised; new ones are `.assembly`.
// rename-keep-file: this file names the old names on purpose.
use assembly_motion_engine::autosave;

#[test]
fn old_and_new_project_extensions() {
    assert!(autosave::is_project_extension("assembly"));
    assert!(autosave::is_project_extension("ecproj") && autosave::is_project_extension("ECPROJ"));
    assert!(!autosave::is_project_extension("json"));
    assert_eq!(autosave::OLD_EXT, "ecproj");
}

#[test]
fn old_auto_save_files_keep_their_slot() {
    assert_eq!(autosave::file_name("Promo", 3), "Promo auto-save 3.assembly");
    assert_eq!(autosave::slot_of("Promo", "Promo auto-save 3.assembly"), Some(3));
    assert_eq!(autosave::slot_of("Promo", "Promo auto-save 2.ecproj"), Some(2));
    assert_eq!(autosave::slot_of("Promo", "Promo auto-save 2.json"), None);
}

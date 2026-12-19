//! System fonts off (`disable_system_fonts`, i.e. `ASSEMBLY_NO_SYSTEM_FONTS=1`): no system font is ever read, every bundled family still
//! resolves and renders exactly as on any other machine, and unknown families fall back to Inter.

mod common;

use assembly_text::fonts;

#[test]
fn renders_with_system_fonts_off() {
    fonts::disable_system_fonts();
    assert!(fonts::system_fonts_disabled());
    let r = assembly_text::resolve("Helvetica", "Bold");
    assert!(r.missing && fonts::face(r.face).info.family == "Inter");
    assert!(fonts::system_scanned() && fonts::scan_system() == 0);
    assert!(fonts::all_faces().iter().all(|f| f.info.origin == "bundled"));
    let h = common::bundled_render_hash();
    assert_eq!(h, common::PINNED, "bundled render hash changed: {h:#x}");
}

//! A project that uses only bundled families renders the same whether or not the system fonts
//! were scanned, and the same as the pinned hash (which `no_system_fonts.rs` also checks).

mod common;

#[test]
fn bundled_render_ignores_system_fonts() {
    let fams = assembly_text::families();
    for f in [
        "Inter",
        "Roboto",
        "Montserrat",
        "Poppins",
        "Oswald",
        "Bebas Neue",
        "Anton",
        "Archivo Black",
        "Luckiest Guy",
        "Noto Serif",
        "EB Garamond",
        "DM Serif Display",
        "JetBrains Mono",
        "Nunito",
        "Caveat",
        "Permanent Marker",
        "Pacifico",
        "Noto Sans",
        "Noto Sans Arabic",
        "Noto Sans Hebrew",
        "Noto Sans Devanagari",
        "Noto Sans Thai",
        "League Spartan",
        "TikTok Sans",
        "Instrument Serif",
        "Playfair Display",
        "Fraunces",
        "Young Serif",
        "Abril Fatface",
        "Shrikhand",
        "Bangers",
        "Lilita One",
        "Righteous",
        "Bungee",
        "Rubik Mono One",
        "Rubik",
        "Barlow Condensed",
        "Syne",
        "Unbounded",
        "Space Mono",
        "Special Elite",
        "Press Start 2P",
        "VT323",
        "Silkscreen",
        "UnifrakturMaguntia",
        "Rye",
        "Patrick Hand",
        "Gochi Hand",
    ] {
        assert!(fams.iter().any(|(g, _)| g == f), "{f} bundled");
    }
    let before = common::bundled_render_hash();
    assert!(!assembly_text::fonts::system_scanned(), "bundled families never trigger a system scan");
    assembly_text::fonts::scan_system();
    let after = common::bundled_render_hash();
    assert_eq!(before, after, "installed fonts changed a bundled render");
    assert_eq!(before, common::PINNED, "bundled render hash changed: {before:#x} (update common::PINNED if intended)");
}

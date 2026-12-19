//! Shared by the bundled-font tests: one hash over every bundled family and style rendered.

use assembly_text::{ParagraphStyle, TextStyle, fonts, layout::layout_uncached, render};

/// The bundled library's render hash. It changes only when the fonts, shaping or rasterisation
/// change; the same value with and without system fonts is the determinism guarantee.
pub const PINNED: u64 = 0x83f3_a890_1690_f29f;

/// Lay out and rasterise a sample (Latin, Greek, Cyrillic, plus Arabic and Hebrew that most
/// families take from the coverage fonts) in every style of every bundled family; FNV-1a over the
/// masks quantised to 8 bits, the faces used and the glyph ids. Also checks nothing is missing.
pub fn bundled_render_hash() -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |b: &[u8]| {
        for &x in b {
            h = (h ^ x as u64).wrapping_mul(0x100_0000_01b3);
        }
    };
    let faces = fonts::all_faces();
    for (family, styles) in fonts::families().into_iter().filter(|(f, _)| faces.iter().any(|g| g.info.origin == "bundled" && g.info.family == *f)) {
        for style in styles {
            let st = TextStyle { family: family.clone(), style: style.clone(), size: 40.0, ..Default::default() };
            let l = layout_uncached("Hamburgefonstiv 0123 ÀÉÎ Ωж سلام שלום", &st, &ParagraphStyle::default());
            assert!(!l.missing_font, "{family} {style}");
            for g in &l.glyphs {
                let f = fonts::face(g.face);
                eat(f.info.family.as_bytes());
                eat(f.info.style.as_bytes());
                eat(&g.id.to_le_bytes());
            }
            let (m, _, _) = render::rasterize(&l, &render::at(0.0, 0.0));
            eat(&(m.w as u64).to_le_bytes());
            eat(&(m.h as u64).to_le_bytes());
            eat(&m.a.iter().map(|a| (a.clamp(0.0, 1.0) * 255.0).round() as u8).collect::<Vec<_>>());
        }
    }
    h
}

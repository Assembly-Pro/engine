//! Every bundled family the caption presets may pick (docs/captions-lanes/fonts.md) resolves by
//! name, carries each of its styles as a real face (no synthetic bold/italic), draws the accented
//! sample with its own glyphs (no tofu, no fallback face) and burns a visible caption.

use assembly_captions::burn::render_caption;
use assembly_project::{Caption, CaptionStyle, ClipId};
use assembly_text::{ParagraphStyle, TextStyle, fonts, layout::layout_uncached};
use assembly_time::Tick;

const SAMPLE: &str = "Ñandú Ölçü 5,000$";

/// Family -> the styles it must carry (exact face, not synthesised).
const CAPTION_FAMILIES: &[(&str, &[&str])] = &[
    ("Inter", &["Regular", "SemiBold", "Bold"]),
    ("Montserrat", &["Bold", "ExtraBold", "Black"]),
    ("Poppins", &["Bold", "ExtraBold", "Black"]),
    ("Roboto", &["Bold", "Black"]),
    ("League Spartan", &["Bold", "ExtraBold", "Black"]),
    ("TikTok Sans", &["Bold", "ExtraBold", "Black"]),
    ("Rubik", &["Bold", "Black"]),
    ("Nunito", &["ExtraBold", "Black"]),
    ("Oswald", &["Bold"]),
    ("Bebas Neue", &["Regular"]),
    ("Barlow Condensed", &["ExtraBold", "ExtraBold Italic"]),
    ("Anton", &["Regular"]),
    ("Archivo Black", &["Regular"]),
    ("Luckiest Guy", &["Regular"]),
    ("Bangers", &["Regular"]),
    ("Lilita One", &["Regular"]),
    ("Rubik Mono One", &["Regular"]),
    ("Unbounded", &["Black"]),
    ("Syne", &["ExtraBold"]),
    ("Righteous", &["Regular"]),
    ("Bungee", &["Regular"]),
    ("Shrikhand", &["Regular"]),
    ("Rye", &["Regular"]),
    ("UnifrakturMaguntia", &["Book"]),
    ("DM Serif Display", &["Regular", "Italic"]),
    ("Instrument Serif", &["Regular", "Italic"]),
    ("Playfair Display", &["Bold", "Italic", "Bold Italic"]),
    ("Fraunces", &["Black", "Italic", "Black Italic"]),
    ("Young Serif", &["Regular"]),
    ("Abril Fatface", &["Regular"]),
    ("EB Garamond", &["Regular", "Italic"]),
    ("JetBrains Mono", &["Regular", "Bold"]),
    ("Space Mono", &["Regular", "Bold"]),
    ("Special Elite", &["Regular"]),
    ("Press Start 2P", &["Regular"]),
    ("VT323", &["Regular"]),
    ("Silkscreen", &["Regular", "Bold"]),
    ("Caveat", &["Bold"]),
    ("Permanent Marker", &["Regular"]),
    ("Pacifico", &["Regular"]),
    ("Patrick Hand", &["Regular"]),
    ("Gochi Hand", &["Regular"]),
];

fn cap(text: &str) -> Caption {
    Caption {
        id: ClipId(1),
        start: Tick(0),
        duration: Tick(100),
        text: text.into(),
        speaker: None,
        cue_id: None,
        settings: String::new(),
        media: Vec::new(),
        style: Default::default(),
        words: Vec::new(),
        untimed: false,
    }
}

#[test]
fn caption_families_resolve_and_render_without_tofu() {
    fonts::disable_system_fonts(); // bundled faces only, as on any machine
    let listed = fonts::families();
    for &(family, styles) in CAPTION_FAMILIES {
        let carried = listed.iter().find(|(f, _)| f == family).map(|(_, s)| s).unwrap_or_else(|| panic!("{family} is not bundled"));
        for &style in styles {
            assert!(carried.iter().any(|s| s == style), "{family} lacks a {style} face (has {carried:?})");
            let r = assembly_text::resolve(family, style);
            assert!(!r.missing && !r.synth_bold && !r.synth_italic, "{family} {style} resolves to a real face");
            let face = fonts::face(r.face);
            assert_eq!(face.info.family, family);
            for c in SAMPLE.chars().filter(|c| *c != ' ') {
                assert!(face.has_char(c), "{family} {style} has no glyph for {c:?}");
            }
            let st = TextStyle { family: family.into(), style: style.into(), size: 64.0, ..Default::default() };
            let l = layout_uncached(SAMPLE, &st, &ParagraphStyle::default());
            assert!(!l.missing_font, "{family} {style}");
            assert!(l.glyphs.iter().all(|g| g.id != 0 && g.face == r.face), "{family} {style}: every glyph from its own face, none .notdef");
        }
        let style = CaptionStyle { font: family.into(), background: false, ..Default::default() };
        let o = render_caption(&cap(SAMPLE), &style, 1080, 1920).unwrap_or_else(|| panic!("{family} burns a caption"));
        assert!(o.px.chunks(4).filter(|p| p[3] > 0.5).count() > 500, "{family} caption has ink");
    }
}

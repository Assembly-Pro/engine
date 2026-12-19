//! Bundled-first resolution and CSS weight matching together: an installed copy of a bundled
//! family (with styles the bundle lacks) is ignored, and CSS weights resolve within the bundled
//! faces in CSS order. Its own test binary, because it adds fake installed faces to the database.

use assembly_motion_text::fonts::{self, FaceData, FaceInfo, FontSource, INTER_BOLD};

struct Installed;

impl FontSource for Installed {
    fn faces(&self) -> Vec<FaceInfo> {
        let f = |family: &str, style: &str, weight| FaceInfo {
            family: family.into(),
            style: style.into(),
            weight,
            italic: false,
            index: 0,
            data: FaceData::Static(INTER_BOLD),
            origin: "system",
            native_family: None,
            full_name: format!("{family} {style}"),
            postscript: None,
            coords: Vec::new(),
        };
        vec![f("Inter", "ExtraBold", 800), f("Inter", "Black", 900), f("Inter", "Thin", 100), f("Installed Only Sans", "Regular", 400)]
    }
}

#[test]
fn bundled_family_wins_and_css_weights_resolve_in_order() {
    assert_eq!(fonts::add_source(&Installed), 4);
    let pick = |style: &str| {
        let f = fonts::face(fonts::resolve("Inter", style).face);
        assert_eq!(f.info.origin, "bundled", "Inter {style} took an installed face");
        (f.info.style.clone(), f.info.weight)
    };
    // the installed Black / ExtraBold / Thin never win over the bundled family
    assert_eq!(pick("Black").0, "Bold");
    assert_eq!(pick("900").0, "Bold");
    assert_eq!(pick("800").0, "Bold");
    assert_eq!(pick("100").0, "Regular");
    // CSS order within the bundled faces: exact, then nearest, ties heavier above 500, lighter at or below
    assert_eq!(pick("500").0, "Medium");
    assert_eq!(pick("600").0, "SemiBold");
    assert_eq!(pick("550").0, "SemiBold");
    assert_eq!(pick("450").0, "Regular");
    let ws: Vec<u16> = (1..=9).map(|i| pick(&(i * 100).to_string()).1).collect();
    assert!(ws.windows(2).all(|p| p[0] <= p[1]), "weights not monotonic: {ws:?}");
    // a family the app does not carry still resolves to the installed face
    let r = fonts::resolve("Installed Only Sans", "Regular");
    assert!(!r.missing && fonts::face(r.face).info.origin == "system");
}

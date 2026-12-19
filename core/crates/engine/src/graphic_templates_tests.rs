use serde_json::json;

use crate::Session;
use crate::media_test_util::tmp_dir;
use assembly_project::{ClipId, TrackItem};

fn demo(dir: &str) -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s.prefs_path = Some(tmp_dir(dir).join("prefs.json"));
    // far after the demo clips, so graphics have free tracks around them
    s.execute("playhead.set", json!({"seconds": 600})).unwrap();
    s
}

fn item(s: &Session, clip: ClipId) -> TrackItem {
    s.active_sequence().unwrap().find_item(clip).unwrap().1.clone()
}

#[test]
fn upgrade_caption_to_graphic() {
    let mut s = demo("gt-caption");
    s.execute("captions.add", json!({"text": "Hello <i>there</i>", "seconds": 600, "durationSeconds": 2})).unwrap();
    let caps = s.execute("captions.list", json!({})).unwrap()["tracks"][0]["captions"].clone();
    let before = caps.as_array().unwrap().len();
    let cap = caps.as_array().unwrap().iter().find(|c| c["text"] == "Hello <i>there</i>").unwrap().clone();
    let r = s.execute("graphics.upgradeCaption", json!({})).unwrap();
    assert_eq!(r["upgraded"], 1);
    let c = ClipId(r["clips"][0].as_u64().unwrap());
    let it = item(&s, c);
    assert_eq!(it.start.0, cap["start"].as_i64().unwrap());
    assert_eq!(it.end().0, cap["end"].as_i64().unwrap());
    // One kind of graphic: the caption becomes a native composition (via the converter), with
    // the italic run kept as a per-character style.
    let g = s.project.podcast_graphics.get(&it.item).expect("native graphic");
    let work = crate::podcast_graphics::load(g).unwrap();
    let layers = &work.project.comp(assembly_motion_engine::project::ItemId(g.comp)).unwrap().layers;
    let Some(assembly_motion_engine::keyframe::Value::Text(doc)) = layers.iter().find_map(|l| l.props.prop("text/sourceText")).map(|p| p.value.clone()) else {
        panic!("no native text layer")
    };
    assert_eq!(doc.text, "Hello there");
    assert!(!doc.style_at(2).faux_italic && doc.style_at(6).faux_italic && doc.style_at(10).faux_italic);
    assert_eq!(r["unmapped"], json!([]));
    let after = s.execute("captions.list", json!({})).unwrap()["tracks"][0]["captions"].as_array().unwrap().len();
    assert_eq!(after, before - 1, "the caption became a graphic");
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.active_sequence().unwrap().find_item(c).is_none());
    assert_eq!(s.execute("captions.list", json!({})).unwrap()["tracks"][0]["captions"].as_array().unwrap().len(), before);
}

#[test]
fn replace_fonts_in_project() {
    let mut s = demo("gt-fonts");
    // two motion graphics' text in Noto Serif, one of them only on its first two characters
    s.execute("graphics.newText", json!({"text": "Serif", "font": "Noto Serif", "newClip": true})).unwrap();
    let r = s.execute("graphics.newText", json!({"text": "Sans", "newClip": true})).unwrap();
    let set = json!([{"id": "layer.setText", "params": {"layer": r["layer"], "range": [0, 2], "font": "Noto Serif"}}]);
    s.execute("podcast.graphic.command", json!({"item": r["item"], "commands": set})).unwrap();
    let used = s.execute("graphics.fonts.used", json!({})).unwrap();
    assert!(used.as_array().unwrap().iter().any(|f| f["family"] == "Noto Serif" && f["missing"] == false), "{used}");
    let r = s.execute("file.replaceFonts", json!({"from": "Noto Serif", "to": "JetBrains Mono"})).unwrap();
    assert_eq!(r["replaced"], 2);
    let used = s.execute("graphics.fonts.used", json!({})).unwrap();
    assert!(!used.as_array().unwrap().iter().any(|f| f["family"] == "Noto Serif"));
    s.execute("edit.undo", json!({})).unwrap();
    let used = s.execute("graphics.fonts.used", json!({})).unwrap();
    assert!(used.as_array().unwrap().iter().any(|f| f["family"] == "Noto Serif"));
}

#[test]
fn caption_formats_through_the_engine() {
    let mut s = demo("gt-capfmt");
    s.execute("captions.add", json!({"text": "One", "seconds": 1, "durationSeconds": 2})).unwrap();
    s.execute("captions.add", json!({"text": "Two\nlines", "seconds": 4, "durationSeconds": 1})).unwrap();
    let d = tmp_dir("gt-capfmt-files");
    let want = s.execute("captions.list", json!({})).unwrap()["tracks"][0]["captions"].clone();
    for ext in ["mcc", "stl", "ttml", "dfxp"] {
        let path = d.join(format!("caps.{ext}")).to_string_lossy().to_string();
        let r = s.execute("captions.export", json!({"path": path})).unwrap();
        assert_eq!(r["captions"], 2, "{ext}");
        let imp = s.execute("captions.import", json!({"path": path})).unwrap();
        assert_eq!(imp["captions"], 2, "{ext}: {imp}");
        let got = s.execute("captions.list", json!({"track": "C1"})).unwrap()["tracks"][0]["captions"].clone();
        for i in 0..2 {
            assert_eq!(got[i]["text"], want[i]["text"], "{ext}");
            assert_eq!(got[i]["in"], want[i]["in"], "{ext}");
            assert_eq!(got[i]["out"], want[i]["out"], "{ext}");
        }
    }
}

/// Older motion graphics store the PostScript name (`Poppins-SemiBold`). They render (the motion
/// engine finds faces by PostScript name), so the open prompt must not call them missing.
#[test]
fn postscript_font_names_are_not_missing() {
    assert!(assembly_text::resolve("Poppins-SemiBold", "SemiBold").missing, "the caption resolver alone has no PostScript lookup");
    for (family, style) in [("Poppins-SemiBold", "SemiBold"), ("Poppins-Bold", "Bold"), ("SpaceMono-Regular", "Regular"), ("Poppins", "SemiBold")] {
        assert!(!super::font_missing(family, style), "{family} {style}");
    }
    assert!(super::font_missing("NoSuchFamily-Regular", "Regular"));
}

/// Older graphics name "DM Sans"; the bundled faces are "DM Sans 9pt". Both text engines draw the
/// bundled face for it (not Inter), and the open prompt does not call it missing.
#[test]
fn dm_sans_maps_to_the_bundled_dm_sans_9pt() {
    assert!(!super::font_missing("DM Sans", "Regular"));
    assert!(!super::font_missing("dm sans", "SemiBold"));
    let r = assembly_motion_engine::text::resolve("DM Sans", "Medium");
    assert!(!r.missing);
    assert_eq!(assembly_motion_engine::text::fonts::face(r.face).info.family, "DM Sans 9pt");
    let r = assembly_text::resolve("DM Sans", "Regular");
    assert!(!r.missing);
    assert_eq!(assembly_text::fonts::face(r.face).info.family, "DM Sans 9pt");
}

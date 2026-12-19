//! Word-timing export and styled caption import through the commands (spec 097 items 22, 23).

use serde_json::json;

use crate::Session;
use assembly_project::{Transcript, Word};
use assembly_time::Tick;

fn with_captions() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let a = s.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let sec = |x: f64| a.source_in + Tick::from_seconds_f64(x);
    let mut t = Transcript { language: "en".into(), ..Default::default() };
    for (text, x, y) in [("Hello", 0.2, 0.5), ("big", 0.6, 0.9), ("world.", 1.0, 1.4), ("Second", 2.6, 3.0), ("line", 3.0, 3.5), ("here.", 3.5, 4.0)] {
        t.words.push(Word::new(text, sec(x), sec(y)));
    }
    t.source = "fixed".into();
    s.execute("transcript.set", json!({"item": a.item.0, "transcript": t})).unwrap();
    s.execute("transcript.createCaptions", json!({"preset": "karaoke"})).unwrap();
    s
}

fn tmp(name: &str) -> String {
    std::env::temp_dir().join(format!("fc-capfmt-{}-{name}", std::process::id())).to_string_lossy().to_string()
}

#[test]
fn export_word_timing_and_import_it_back() {
    let mut s = with_captions();
    let track = s.active_sequence().unwrap().caption_tracks[0].clone();
    assert!(track.captions.iter().all(|c| !c.untimed && !c.words.is_empty()));

    // WebVTT: inline timestamps by default, none with wordTiming:false
    let vtt = tmp("a.vtt");
    s.execute("captions.export", json!({"path": vtt})).unwrap();
    let text = std::fs::read_to_string(&vtt).unwrap();
    assert!(text.contains("Hello <00:00:"), "{text}");
    s.execute("captions.export", json!({"path": vtt, "wordTiming": false})).unwrap();
    assert!(!std::fs::read_to_string(&vtt).unwrap().contains("<00:"));
    s.execute("captions.export", json!({"path": vtt})).unwrap();

    // ASS: karaoke tags, the look's highlight as PrimaryColour
    let ass = tmp("a.ass");
    let r = s.execute("captions.export", json!({"path": ass, "wordTiming": "fill"})).unwrap();
    assert_eq!(r["format"], "ASS/SSA (Advanced SubStation Alpha)");
    let text = std::fs::read_to_string(&ass).unwrap();
    assert!(text.contains("\\kf"), "{text}");

    // import both: timed words within a frame of the originals; the ASS look comes along
    let frame = s.sequence_rate().frame_duration();
    for path in [&vtt, &ass] {
        let r = s.execute("captions.import", json!({"path": path})).unwrap();
        assert_eq!(r["captions"], track.captions.len(), "{r}");
        let got = s.active_sequence().unwrap().caption_tracks[0].clone();
        for (a, b) in track.captions.iter().zip(&got.captions) {
            assert!(!b.untimed, "{path}");
            assert_eq!(a.words.len(), b.words.len());
            for (wa, wb) in a.words.iter().zip(&b.words) {
                let (x, y) = (a.start + wa.start, b.start + wb.start);
                assert!((x.0 - y.0).abs() <= frame.0, "{path}: {} {x:?} {y:?}", wa.text);
            }
        }
        if path == &ass {
            assert_eq!(got.style.active.color, track.style.highlight, "karaoke highlight = ASS PrimaryColour");
            assert_eq!(got.style.color, track.style.color);
            assert_eq!(got.style.font, track.style.font);
        }
    }
    let _ = (std::fs::remove_file(vtt), std::fs::remove_file(ass));
}

#[test]
fn styled_ass_import_reports_what_it_skipped() {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let path = tmp("styled.ssa");
    std::fs::write(
        &path,
        "[Script Info]\nPlayResY: 720\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, Bold, BorderStyle, Outline, Alignment, MarginV\nStyle: Default,Montserrat,40,&H0000FFFF,-1,1,2,8,40\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\fad(100,100)}Hi {\\i1}there\nDialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,{\\k50}Two {\\k50}words\n",
    )
    .unwrap();
    let r = s.execute("captions.import", json!({"path": path})).unwrap();
    assert_eq!(r["captions"], 2, "{r}");
    assert!(r["warnings"].to_string().contains("\\\\fad"), "{r}");
    let t = s.active_sequence().unwrap().caption_tracks[0].clone();
    assert_eq!(t.style.font, "Montserrat");
    assert_eq!(t.style.size, 60.0);
    assert_eq!(t.style.color, [255, 255, 0, 255]);
    assert_eq!(t.style.anchor, assembly_project::CaptionAnchor::Top);
    assert_eq!(t.captions[0].text, "Hi <i>there</i>");
    assert!(t.captions[0].untimed && !t.captions[1].untimed);
    // undo removes the imported track
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.active_sequence().unwrap().caption_tracks.iter().all(|c| c.name != t.name));
    let _ = std::fs::remove_file(path);
}

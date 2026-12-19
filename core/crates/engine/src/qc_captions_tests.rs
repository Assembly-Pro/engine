//! `qc.captions` (qc_captions.rs): each check with concrete inputs, then the command end to end.
use std::sync::Arc;

use assembly_project::safe_zone::SafePlatform;
use assembly_project::{Caption, CaptionStyle, Transcript, Word};
use assembly_time::{FrameRate, Tick};
use serde_json::{Value, json};

use crate::Session;
use crate::qc_captions::{Finding, caption_box, contrast, lum, outlined, placement, ratio, timing};

fn secs(x: f64) -> Tick {
    Tick::from_seconds_f64(x)
}

/// A caption from JSON, so fields other lanes add (with serde defaults) never break these tests.
fn cap(id: u64, start: f64, dur: f64, text: &str) -> Caption {
    serde_json::from_value(json!({"id": id, "start": secs(start).0, "duration": secs(dur).0, "text": text})).unwrap()
}

fn fd30() -> Tick {
    FrameRate::FPS_30.frame_duration()
}

fn kinds(f: &[Finding]) -> Vec<(u64, &'static str)> {
    f.iter().map(|x| (x.id, x.kind)).collect()
}

#[test]
fn timing_flags_overlap_flicker_short_and_fast_captions() {
    let a = cap(1, 0.0, 2.0, "Hello there");
    let b = cap(2, 1.5, 2.0, "Overlaps the first"); // starts 0.5 s before 1 ends
    let c = cap(3, 3.53, 1.0, "One frame gap"); // 0.03 s after 2 ends (< 2 frames at 30 fps)
    let d = cap(4, 5.0, 0.4, "Hi"); // 0.4 s on screen
    let e = cap(5, 6.0, 1.0, "This line is far too long to read in one second"); // 47 chars/s
    let f = timing(&[&e, &d, &c, &b, &a], fd30(), &[]);
    assert_eq!(kinds(&f), vec![(2, "overlap"), (3, "flicker"), (4, "short"), (5, "cps")], "{f:?}");
    assert_eq!((f[0].value, f[0].limit), (0.5, 0.0));
    assert_eq!((f[1].value, f[1].limit), (0.03, 0.07), "gap vs 2 frames");
    assert_eq!((f[2].value, f[2].limit), (0.4, 0.7));
    assert_eq!((f[3].value, f[3].limit), (47.0, 17.0));
    // A comfortable caption: nothing.
    assert!(timing(&[&cap(9, 0.0, 2.0, "Fine")], fd30(), &[]).is_empty());
}

/// Today's word-highlight captions are one cue per word with the same text: one shown caption.
#[test]
fn back_to_back_highlight_cues_are_checked_as_one_caption() {
    let cues = [cap(1, 0.0, 0.3, "<b>one</b> two three"), cap(2, 0.3, 0.3, "one <b>two</b> three"), cap(3, 0.6, 0.3, "one two <b>three</b>")];
    let refs: Vec<&Caption> = cues.iter().collect();
    assert!(timing(&refs, fd30(), &[]).is_empty(), "0.9 s, 13 chars: neither short nor fast");
}

#[test]
fn timing_flags_drift_from_the_spoken_words() {
    let words = vec![
        (secs(1.0), secs(1.4), "Hello".to_string()),
        (secs(1.4), secs(1.8), "there".to_string()),
        (secs(4.0), secs(4.3), "late".to_string()),
        (secs(6.0), secs(6.4), "early".to_string()),
        (secs(6.4), secs(7.2), "ending".to_string()),
    ];
    let on_time = cap(1, 1.0, 1.2, "Hello, there!"); // ends 0.4 s after "there": lingering is fine
    let late = cap(2, 4.5, 0.75, "Late"); // 0.5 s after the word
    let cut = cap(3, 6.0, 0.8, "Early ending"); // gone 0.4 s before "ending" ends
    let f = timing(&[&on_time, &late, &cut], fd30(), &words);
    assert_eq!(kinds(&f), vec![(2, "driftStart"), (3, "driftEnd")], "{f:?}");
    assert_eq!((f[0].value, f[0].limit), (0.5, 0.25));
    assert_eq!((f[1].value, f[1].limit), (-0.4, -0.25));
    // Lingering over a second after the last word is drift too.
    let f = timing(&[&cap(4, 1.0, 2.0, "Hello there")], fd30(), &words);
    assert_eq!((kinds(&f), f[0].value), (vec![(4, "driftEnd")], 1.2), "{f:?}");
}

#[test]
fn timing_uses_a_captions_own_word_timing() {
    use assembly_project::CaptionWord;
    // "$5,000." never matches the spoken "five ... dollars", so text matching finds nothing...
    let words = vec![(secs(1.5), secs(1.9), "five".to_string()), (secs(1.9), secs(2.2), "dollars".to_string())];
    let mut c = cap(1, 1.0, 2.5, "$5,000.");
    assert_eq!(timing(&[&c], fd30(), &words), vec![]);
    // ...its own word (spoken 1.5 s to 2.2 s) does: starts 0.5 s early, lingers 1.3 s
    c.words = vec![CaptionWord::new("$5,000.", secs(0.5), secs(1.2))];
    let f = timing(&[&c], fd30(), &[]);
    assert_eq!(kinds(&f), vec![(1, "driftStart"), (1, "driftEnd")], "{f:?}");
    assert_eq!((f[0].value, f[1].value), (-0.5, 1.3));
    // estimated (untimed) words are not speech: back to matching the transcript text
    c.untimed = true;
    assert_eq!(timing(&[&c], fd30(), &[]), vec![]);
}

#[test]
fn placement_flags_the_safe_zone_and_the_frame_edges() {
    let c = cap(7, 2.0, 1.0, "x");
    let tiktok = SafePlatform::TikTok.insets(1080, 1920);
    // Centred, at 60% down: clear of everything.
    assert!(placement(&c, [200.0, 1100.0, 880.0, 1200.0], 1080, 1920, tiktok).is_empty());
    // The usual bottom caption sits in TikTok's caption/handle area (bottom 35%).
    let f = placement(&c, [200.0, 1600.0, 880.0, 1700.0], 1080, 1920, tiktok);
    assert_eq!(f.len(), 1);
    assert_eq!((f[0].kind, f[0].edge, f[0].value, f[0].limit), ("safeZone", Some("bottom"), 0.89, 0.65));
    // Under the like/share rail, and off the left edge.
    let f = placement(&c, [-20.0, 1000.0, 1000.0, 1100.0], 1080, 1920, tiktok);
    assert_eq!(f.iter().map(|x| (x.kind, x.edge.unwrap())).collect::<Vec<_>>(), vec![("offscreen", "left"), ("safeZone", "right")]);
    // Shorts keeps less of the bottom clear than TikTok: the same box is fine there.
    assert!(placement(&c, [200.0, 1300.0, 880.0, 1400.0], 1080, 1920, SafePlatform::Shorts.insets(1080, 1920)).is_empty());
}

/// The real burn-in layout: a default bottom caption on a 9:16 frame lands in TikTok's unsafe bottom,
/// a caption moved up to the middle does not.
#[test]
fn caption_box_is_the_burn_in_layout() {
    let style = CaptionStyle::default();
    let c = cap(1, 0.0, 1.0, "Short words");
    let b = caption_box(&c, &style, 1080, 1920).unwrap();
    assert!(b[3] > 1500.0 && b[3] <= 1920.0 && b[0] >= 0.0 && b[2] <= 1080.0, "{b:?}");
    let tiktok = SafePlatform::TikTok.insets(1080, 1920);
    assert_eq!(kinds(&placement(&c, b, 1080, 1920, tiktok)), vec![(1, "safeZone")]);
    let mid = CaptionStyle { y: Some(0.5), ..CaptionStyle::default() };
    let b = caption_box(&c, &mid, 1080, 1920).unwrap();
    assert!(placement(&c, b, 1080, 1920, tiktok).is_empty(), "{b:?}");
    // A huge one-word caption shrinks to the frame (the box is what is drawn, not the bitmap's soft
    // margin) but still fills it edge to edge, into the app UI.
    let huge = CaptionStyle { size: 600.0, background: false, ..CaptionStyle::default() };
    let b = caption_box(&cap(2, 0.0, 1.0, "Enormous"), &huge, 1080, 1920).unwrap();
    let f = placement(&cap(2, 0.0, 1.0, "Enormous"), b, 1080, 1920, tiktok);
    assert!(f.iter().any(|x| x.kind == "safeZone" && x.edge == Some("right")), "{b:?} {f:?}");
}

#[test]
fn contrast_is_the_wcag_ratio_and_counts_the_box() {
    assert!((ratio(lum([255, 255, 255, 255]), lum([0, 0, 0, 255])) - 21.0).abs() < 1e-6);
    assert!((ratio(1.0, 1.0) - 1.0).abs() < 1e-9);
    let white_text = CaptionStyle { background: false, ..CaptionStyle::default() };
    // White text on a bright sky (linear luminance 0.8): about 1.2:1.
    let r = contrast(&white_text, &mut vec![0.8; 50]).unwrap();
    assert!(r < 1.3, "{r}");
    // The default box (black at 75%) brings it to ~3.4:1, a solid box to 21:1.
    let boxed = CaptionStyle::default();
    let r = contrast(&boxed, &mut vec![0.8; 50]).unwrap();
    assert!((3.0..4.5).contains(&r), "{r}");
    let solid = CaptionStyle { background_color: [0, 0, 0, 255], ..CaptionStyle::default() };
    assert!(contrast(&solid, &mut vec![0.8; 50]).unwrap() > 20.0);
    // The median picture counts, not a few dark pixels; the highlight colour is checked too.
    let mut mostly_bright: Vec<f64> = [vec![0.0; 10], vec![0.8; 40]].concat();
    assert!(contrast(&white_text, &mut mostly_bright).unwrap() < 1.3);
    let yellow_hi = CaptionStyle { background: false, highlight: Some([255, 255, 0, 255]), ..CaptionStyle::default() };
    let on_dark = contrast(&white_text, &mut [0.0; 4]).unwrap();
    assert!(contrast(&yellow_hi, &mut [0.0; 4]).unwrap() < on_dark);
    assert_eq!(contrast(&white_text, &mut []), None);
}

#[test]
fn a_thick_contrasting_outline_needs_no_contrast_check() {
    let base = CaptionStyle { background: false, ..CaptionStyle::default() };
    assert!(!outlined(&base));
    assert!(outlined(&CaptionStyle { outline: 3.0, ..base.clone() }));
    assert!(!outlined(&CaptionStyle { outline: 1.0, ..base.clone() }), "thin outline alone");
    assert!(outlined(&CaptionStyle { outline: 1.0, shadow: 4.0, shadow_color: [0, 0, 0, 255], ..base.clone() }), "thin outline plus shadow");
    assert!(!outlined(&CaptionStyle { outline: 3.0, outline_color: [230, 230, 230, 255], ..base }), "an outline the colour of the text");
}

// ------------------------------------------------------------------ the command

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

fn seq_mut(s: &mut Session) -> &mut assembly_project::Sequence {
    let id = s.state.active_sequence.unwrap();
    Arc::make_mut(&mut s.project).sequence_mut(id).unwrap()
}

fn found(r: &Value) -> Vec<(String, String)> {
    r["findings"].as_array().unwrap().iter().map(|f| (f["kind"].as_str().unwrap().to_string(), f["edge"].as_str().unwrap_or("").to_string())).collect()
}

#[test]
fn qc_captions_checks_a_vertical_short_for_the_platform() {
    let mut s = demo();
    let item = s.active_sequence().unwrap().video_tracks[0].items[0].item.0;
    s.execute("sequence.makeShort", json!({"item": item, "start": 0, "end": 4, "captions": false})).unwrap();
    s.execute("captions.newTrack", json!({})).unwrap();
    s.execute("captions.add", json!({"track": "C1", "seconds": 0.5, "durationSeconds": 2.0, "text": "Low"})).unwrap();
    // Black picture: contrast is not the point here.
    for t in &mut seq_mut(&mut s).video_tracks {
        t.enabled = false;
    }
    let r = s.execute("qc.captions", json!({"platform": "tiktok"})).unwrap();
    assert_eq!(r["platform"], "tiktok");
    assert_eq!(found(&r), vec![("safeZone".into(), "bottom".into())], "{r}");
    let f = &r["findings"][0];
    assert!(f["id"].as_u64().is_some() && f["value"].as_f64().unwrap() > f["limit"].as_f64().unwrap(), "{f}");
    assert!(r["skipped"][0].as_str().unwrap().contains("no transcript"), "{r}");
    assert!(r.to_string().len() < 300, "token-cheap: {r}");
    // Moved to the middle, it is safe on every platform.
    seq_mut(&mut s).caption_tracks[0].style.y = Some(0.5);
    for p in ["tiktok", "reels", "shorts", "all"] {
        assert_eq!(found(&s.execute("qc.captions", json!({"platform": p})).unwrap()), vec![], "{p}");
    }
    assert!(s.execute("qc.captions", json!({"platform": "vine"})).unwrap_err().to_string().contains("tiktok|reels|shorts|all"));
    assert!(s.execute("qc.captions", json!({"from": 3.0, "to": 1.0})).is_err());
}

#[test]
fn qc_captions_measures_contrast_against_the_picture() {
    let mut s = demo();
    s.execute("captions.newTrack", json!({})).unwrap();
    s.execute("captions.add", json!({"track": "C1", "seconds": 1.0, "durationSeconds": 2.0, "text": "Dark words"})).unwrap();
    let q = seq_mut(&mut s);
    for t in &mut q.video_tracks {
        t.enabled = false; // a black picture
    }
    q.caption_tracks[0].style = CaptionStyle { background: false, color: [20, 20, 20, 255], y: Some(0.5), ..CaptionStyle::default() };
    let r = s.execute("qc.captions", json!({})).unwrap();
    assert_eq!(found(&r), vec![("contrast".into(), String::new())], "{r}");
    assert!(r["findings"][0]["value"].as_f64().unwrap() < 1.5, "{r}");
    // A box behind it, or an outline, or the check switched off: no finding.
    seq_mut(&mut s).caption_tracks[0].style.background = true;
    seq_mut(&mut s).caption_tracks[0].style.background_color = [255, 255, 255, 255];
    assert_eq!(found(&s.execute("qc.captions", json!({})).unwrap()), vec![]);
    let st = &mut seq_mut(&mut s).caption_tracks[0].style;
    st.background = false;
    (st.outline, st.outline_color) = (3.0, [255, 255, 255, 255]);
    assert_eq!(found(&s.execute("qc.captions", json!({})).unwrap()), vec![]);
    seq_mut(&mut s).caption_tracks[0].style.outline = 0.0;
    assert_eq!(found(&s.execute("qc.captions", json!({"contrast": false})).unwrap()), vec![]);
}

#[test]
fn qc_captions_reports_drift_against_the_transcript() {
    let mut s = demo();
    let a = s.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let at = |x: f64| a.source_in + secs(x);
    let words = vec![Word::new("Hello", at(1.0), at(1.4)), Word::new("there", at(1.4), at(1.8))];
    Arc::make_mut(&mut s.project).transcripts.insert(a.item, Arc::new(Transcript { words, ..Default::default() }));
    let tl = |x: f64| (a.start + secs(x)).seconds();
    s.execute("captions.newTrack", json!({})).unwrap();
    s.execute("captions.add", json!({"track": "C1", "seconds": tl(1.6), "durationSeconds": 1.0, "text": "Hello there"})).unwrap();
    seq_mut(&mut s).caption_tracks[0].style.y = Some(0.5);
    let r = s.execute("qc.captions", json!({"contrast": false})).unwrap();
    assert!(r.get("skipped").is_none(), "{r}");
    let f = r["findings"].as_array().unwrap();
    assert_eq!(f.len(), 1, "{r}");
    // captions.add snaps the start to a frame: about 0.6 s late.
    assert_eq!(f[0]["kind"], "driftStart", "{r}");
    assert!((0.5..0.7).contains(&f[0]["value"].as_f64().unwrap()), "{r}");
}

#[test]
fn qc_captions_is_a_read_for_the_assistant() {
    assert_eq!((crate::podcast_assistant::risk::command_risk("qc.captions"), crate::podcast_assistant::kinds::kind("qc.captions")), ("read", Some("look")));
}

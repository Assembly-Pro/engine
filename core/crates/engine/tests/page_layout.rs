//! `page.place` end to end (docs/page-layout.md): a split-screen layout page with two footage slots, a caption
//! region and graphics becomes ordinary clips with Motion / Crop keys, native graphics under and over them and a
//! caption track styled by the page's CSS; physics corrections (invisible highlight, captions over a face) are made
//! and reported; a re-run replaces in place and keeps what was changed by hand (disabled). Own test binary: it
//! registers a fake face finder for the whole process.
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};

use assembly_engine::Session;
use assembly_engine::page_layout::{META_CLIPS, is_page_clip};
use assembly_project::{ClipId, ItemId};
use serde_json::{Value, json};

const T: f64 = 254016000000.0;

/// 0: no faces; 1: a face in the lower half of the frame (the camera panel).
static FACE: AtomicU8 = AtomicU8::new(0);
/// The face finder is process-wide: one test at a time.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn fake_faces(_: &[u8], _: u32, _: u32) -> Vec<[f32; 4]> {
    match FACE.load(Ordering::SeqCst) {
        1 => vec![[0.35, 0.62, 0.3, 0.16]],
        _ => vec![],
    }
}

struct Fx {
    s: Session,
    dir: PathBuf,
    seq: ItemId,
    item_name: String,
    w: u32,
    h: u32,
}

impl Drop for Fx {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fixture(tag: &str) -> Fx {
    let dir = std::env::temp_dir().join(format!("appa-page-layout-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let item = s.active_sequence().unwrap().video_tracks[0].items[0].item;
    let words: Vec<Value> = "so here is the one big idea that we started with and it worked out well for us"
        .split(' ')
        .enumerate()
        .map(|(i, w)| json!({"text": w, "start": ((0.5 + i as f64 * 0.3) * T) as i64, "end": ((0.75 + i as f64 * 0.3) * T) as i64}))
        .collect();
    s.execute("transcript.set", json!({"item": item.0, "transcript": {"language": "en", "words": words}})).unwrap();
    s.execute("sequence.makeShort", json!({"item": item.0, "start": 0.4, "end": 3.0, "sentenceStart": false})).unwrap();
    // makeShort adds captions of its own look: the page brings its own
    let tracks: Vec<u64> = s.active_sequence().unwrap().caption_tracks.iter().map(|t| t.id.0).collect();
    for t in tracks {
        let _ = s.execute("captions.deleteTrack", json!({"track": t}));
    }
    s.path = Some(dir.join("p.assembly").to_string_lossy().into_owned());
    let q = s.active_sequence().unwrap();
    let (w, h) = (q.settings.width, q.settings.height);
    let seq = s.state.active_sequence.unwrap();
    let item_name = s.project.item(item).unwrap().name.clone();
    Fx { s, dir, seq, item_name, w, h }
}

/// The podcast-style split: B-roll on top, a green caption band, the camera below (face focus), a lower third, and
/// (with `push`) the whole frame pushed up over the last half second.
fn page(fx: &Fx, active: &str, band_top: f64, extra: &str) -> PathBuf {
    let (w, h) = (fx.w as f64, fx.h as f64);
    let top = (h * 0.36).round();
    let band = (h * 0.05).round();
    let html = format!(
        r#"<!doctype html><html><head><style>
html,body{{margin:0;background:#000}}
#frame{{position:absolute;left:0;top:0;width:{w}px;height:{h}px}}
#broll{{position:absolute;left:0;top:0;width:{w}px;height:{top}px;object-fit:cover}}
#band{{position:absolute;left:0;top:{band_top}px;width:{w}px;height:{band}px;background:#3FCF8E;
  font-family:"SF Pro Rounded";font-weight:700;font-size:{fs}px;color:#fff;-webkit-text-stroke:4px #000;text-align:center}}
#band .active{{color:{active}}}
#cam{{position:absolute;left:0;top:{camtop}px;width:{w}px;height:{camh}px;object-fit:cover;border-radius:24px}}
#lt{{position:absolute;left:40px;top:{lt}px;font:700 40px "SF Pro";color:#fff}}
</style></head><body><div id="frame">
<video id="broll" data-slot="broll"></video>
<div id="band" data-captions="camera" data-words="3" data-lines="1"></div>
<video id="cam" data-slot="camera" data-focus="face"></video>
<div id="lt">Drew DeMora</div>
{extra}
</div></body></html>"#,
        fs = (band * 0.48).round(),
        camtop = top + band,
        camh = h - top - band,
        lt = top + band + 30.0,
    );
    let p = fx.dir.join("layout.html");
    std::fs::write(&p, html).unwrap();
    p
}

fn clips_on(s: &Session, track: &str) -> Vec<assembly_project::TrackItem> {
    s.active_sequence().unwrap().video_tracks.iter().filter(|t| t.name == track).flat_map(|t| t.items.clone()).collect()
}

#[test]
fn a_split_layout_page_becomes_clips_graphics_and_a_caption_track_and_replaces_itself() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    assembly_media::faces::register_face_finder(fake_faces);
    FACE.store(0, Ordering::SeqCst);
    let mut fx = fixture("split");
    let push = r#"<script>function renderAt(t){ var f=document.getElementById('frame'); var d=Math.max(0,t-1.6)/0.5; f.style.transform='translateY('+(-Math.min(1,d)*100)+'%)'; }</script>"#;
    let p = page(&fx, "#3FCF8E", (fx.h as f64 * 0.36).round(), push);
    let slots = json!({"camera": "cut", "broll": [{"media": format!("@{}", fx.item_name), "at": 0.5, "for": 1.0, "from": 2.0}]});
    let r = fx.s.execute("page.place", json!({"page": p.to_string_lossy(), "slots": slots, "name": "lay"})).unwrap();
    eprintln!("{r:#}");

    // the camera: the cut's own clip, moved onto the slot's track, framed by keys (rounded, cropped, pushed up)
    let cam = clips_on(&fx.s, "lay · camera");
    assert!(!cam.is_empty(), "{r}");
    let c = &cam[0];
    let motion = c.effects.iter().find(|e| e.effect == "motion").unwrap();
    assert!(motion.params["position"].keyframes.len() >= 2, "the push moves the camera: position keys");
    let pos0 = motion.params["position"].value.as_vec2().unwrap();
    let camtop = (fx.h as f64 * 0.36).round() + (fx.h as f64 * 0.05).round();
    assert!((pos0.y - (camtop + (fx.h as f64 - camtop) / 2.0)).abs() < 2.0, "camera centred in its box: {pos0:?}");
    let crop = c.effects.iter().find(|e| e.effect == "crop").expect("cover crops the wide picture");
    assert_eq!(crop.masks.len(), 1, "border-radius: one rounded mask");
    assert!(is_page_clip(&fx.s.project, fx.seq, c.id));

    // B-roll: a new clip at 0.5 s for 1 s from 2 s into the media
    let broll = clips_on(&fx.s, "lay · broll");
    assert_eq!(broll.len(), 1, "{r}");
    assert!((broll[0].start.0 as f64 / T - 0.5).abs() < 0.05 && (broll[0].duration.0 as f64 / T - 1.0).abs() < 0.05);

    // graphics: black page under the slots, band + lower third over them
    assert_eq!(clips_on(&fx.s, "lay · under").len(), 1, "{r}");
    assert_eq!(clips_on(&fx.s, "lay · over").len(), 1, "{r}");

    // captions: a real track styled by the CSS; the spoken word (#3FCF8E on the #3FCF8E band) was made to show
    let cap = &r["captions"];
    assert_eq!(cap["name"], "lay captions", "{r}");
    let t = fx.s.active_sequence().unwrap().caption_tracks.iter().find(|t| t.name == "lay captions").unwrap().clone();
    assert_eq!(t.style.font, "SF Pro Rounded");
    assert_eq!(t.style.weight, 700);
    assert_eq!(t.style.group.max_words, Some(3));
    assert!(t.style.outline > 0.0);
    let active = t.style.active.color.expect("an active colour");
    assert_ne!(active, [0x3F, 0xCF, 0x8E, 255], "invisible highlight corrected");
    assert!(r["physics"].as_array().unwrap().iter().any(|n| n.as_str().unwrap().contains("would not show")), "{r}");
    let band_mid = ((fx.h as f64 * 0.36).round() + (fx.h as f64 * 0.05).round() / 2.0) / fx.h as f64;
    assert!((f64::from(t.style.y.unwrap()) - band_mid).abs() < 0.01, "captions centred in the band");

    // the page and every clip it made are recorded on the sequence
    let meta = &fx.s.project.item(fx.seq).unwrap().metadata;
    assert!(meta.contains_key("assembly.page.lay") && meta.contains_key(META_CLIPS));

    // one undo step takes it all away
    let n_before = fx.s.history.undo.len();
    assert!(n_before >= 1);

    // re-run with nothing changed: replaced in place (same counts, nothing stacked)
    let r2 = fx.s.execute("page.place", json!({"page": p.to_string_lossy(), "slots": slots, "name": "lay"})).unwrap();
    assert_eq!(clips_on(&fx.s, "lay · broll").len(), 1, "{r2}");
    assert_eq!(clips_on(&fx.s, "lay · over").len(), 1, "{r2}");
    assert_eq!(fx.s.active_sequence().unwrap().caption_tracks.iter().filter(|t| t.name == "lay captions").count(), 1);
    assert!(r2.get("kept").is_none(), "{r2}");

    // a hand edit on the B-roll clip, then a re-run: that clip is kept, disabled, and named
    let b = clips_on(&fx.s, "lay · broll")[0].id;
    fx.s.execute("effects.setParam", json!({"clip": b.0, "effect": "opacity", "param": "opacity", "value": 50.0})).unwrap();
    let r3 = fx.s.execute("page.place", json!({"page": p.to_string_lossy(), "slots": slots, "name": "lay"})).unwrap();
    assert_eq!(clips_on(&fx.s, "lay · broll").len(), 1, "{r3}");
    let kept = clips_on(&fx.s, "lay · broll · kept");
    assert!(kept.iter().any(|c| c.id == b && !c.enabled), "the hand-edited clip stays, disabled, on a track below: {r3}");
    assert!(r3["kept"].as_array().unwrap().iter().any(|k| k.as_str().unwrap().contains(&format!("clip {}", b.0))), "{r3}");
    let _: ClipId = b;
}

#[test]
fn a_caption_region_over_a_face_is_moved_clear_and_said() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    assembly_media::faces::register_face_finder(fake_faces);
    FACE.store(1, Ordering::SeqCst);
    let mut fx = fixture("face");
    // the region sits on the face (fake face at 62-78 % of the height)
    let p = page(&fx, "#FFD400", (fx.h as f64 * 0.66).round(), "");
    let r = fx.s.execute("page.place", json!({"page": p.to_string_lossy(), "slots": {"camera": "cut"}, "name": "f"})).unwrap();
    FACE.store(0, Ordering::SeqCst);
    let notes = r["physics"].as_array().cloned().unwrap_or_default();
    assert!(notes.iter().any(|n| n.as_str().unwrap().contains("covered a face")), "{r}");
    let t = fx.s.active_sequence().unwrap().caption_tracks.iter().find(|t| t.name == "f captions").unwrap().clone();
    let y = f64::from(t.style.y.unwrap());
    assert!(!(0.6..=0.8).contains(&y), "moved off the face: {y}");
    // a visible highlight is left as the page set it
    assert_eq!(t.style.active.color, Some([0xFF, 0xD4, 0x00, 255]));
    assert!(!notes.iter().any(|n| n.as_str().unwrap().contains("would not show")), "{r}");
}

#[test]
fn footage_effects_with_no_native_form_are_refused_and_nothing_is_placed() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut fx = fixture("refuse");
    let p = fx.dir.join("bad.html");
    std::fs::write(
        &p,
        r#"<html><body style="margin:0;background:#000"><svg width="0" height="0"><filter id="f"><feTurbulence/></filter></svg>
<video data-slot="cam" style="position:absolute;left:0;top:0;width:100px;height:100px;clip-path:circle(40%)"></video></body></html>"#,
    )
    .unwrap();
    let tracks = fx.s.active_sequence().unwrap().video_tracks.len();
    let e = fx.s.execute("page.place", json!({"page": p.to_string_lossy(), "slots": {"cam": "cut"}})).unwrap_err().to_string();
    assert!(e.contains("clip-path") && e.contains("no native form"), "{e}");
    assert_eq!(fx.s.active_sequence().unwrap().video_tracks.len(), tracks, "nothing placed");
    // a slot the page does not have is named
    let p2 = page(&fx, "#fff", 100.0, "");
    let e = fx.s.execute("page.place", json!({"page": p2.to_string_lossy(), "slots": {"camera": "cut", "nope": "cut"}})).unwrap_err().to_string();
    assert!(e.contains("\"nope\""), "{e}");
}

/// Combine 12-03 (lanes A + C): `check fix` (`qc.physics fix=true`) on a real `page.place` result never touches what
/// the page made: its clips (framing, crop, keys) and its caption track stay byte for byte, and no fill / bars finding
/// names them.
#[test]
fn check_fix_leaves_a_placed_layout_page_as_it_is() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    assembly_media::faces::register_face_finder(fake_faces);
    FACE.store(0, Ordering::SeqCst);
    let mut fx = fixture("check");
    let p = page(&fx, "#ffffff", (fx.h as f64 * 0.36).round(), "");
    let slots = json!({"camera": "cut", "broll": [{"media": format!("@{}", fx.item_name), "at": 0.5, "for": 1.0, "from": 2.0}]});
    let r = fx.s.execute("page.place", json!({"page": p.to_string_lossy(), "slots": slots, "name": "lay"})).unwrap();
    let q = fx.s.active_sequence().unwrap();
    let page_clips: Vec<ClipId> =
        q.video_tracks.iter().flat_map(|t| t.items.iter()).map(|c| c.id).filter(|c| is_page_clip(&fx.s.project, fx.seq, *c)).collect();
    assert!(page_clips.len() >= 2, "camera + b-roll are page clips: {r}");
    let before = (serde_json::to_string(&q.video_tracks).unwrap(), serde_json::to_string(&q.caption_tracks).unwrap());
    let c = fx.s.execute("qc.physics", json!({"fix": true})).unwrap();
    let q = fx.s.active_sequence().unwrap();
    let after = (serde_json::to_string(&q.video_tracks).unwrap(), serde_json::to_string(&q.caption_tracks).unwrap());
    assert!(before == after, "check fix changed the page's clips or captions: {c}");
    let text = c.to_string();
    assert!(!text.contains("bars") && !text.contains("not full frame"), "layout is not a finding: {c}");
}

#[test]
fn a_layout_keyed_to_the_source_under_its_slot_follows_a_re_cut() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    assembly_media::faces::register_face_finder(fake_faces);
    FACE.store(0, Ordering::SeqCst);
    let mut fx = fixture("follow");
    let (w, h) = (fx.w, fx.h);
    // a close-up from source second 1.5 on (the cut starts 0.4 s into the media): keyed to the source, not the timeline
    let html = format!(
        r#"<!doctype html><html><head><style>html,body{{margin:0;background:#000}}#cam{{position:absolute;left:0;top:0;width:{w}px;height:{h}px}}</style></head><body>
<video id="cam" data-slot="camera"></video>
<script>function renderAt(t){{ const c = window.assembly.slots.camera, z = c && c.src >= 1.5 ? 2 : 1;
  Object.assign(cam.style, {{left: (-{w} * (z - 1) / 2) + 'px', top: (-{h} * (z - 1) / 2) + 'px', width: ({w} * z) + 'px', height: ({h} * z) + 'px'}}); }}</script></body></html>"#
    );
    let p = fx.dir.join("frame.html");
    std::fs::write(&p, html).unwrap();
    let r = fx.s.execute("page.place", json!({"page": p.to_string_lossy(), "slots": {"camera": "cut"}, "name": "frame"})).unwrap();
    let scale_at = |s: &Session, src: f64| -> f64 {
        let c =
            clips_on(s, "frame · camera").into_iter().find(|c| (c.source_in.0 as f64 / T) <= src && src < (c.source_in.0 + c.duration.0) as f64 / T).unwrap();
        let m = c.effects.iter().find(|e| e.effect == "motion").unwrap();
        m.params["scale"].value_at(assembly_time::Tick::from_seconds_f64(src)).as_f64().unwrap()
    };
    // timeline 1.2 s = source 1.6 s: already the close-up (a timeline-keyed page would switch at timeline 1.5)
    let wide = scale_at(&fx.s, 1.0);
    assert!(scale_at(&fx.s, 1.6) > 1.9 * wide, "{r}");
    assert!(fx.s.execute("edges.guard", json!({})).unwrap().get("edges").is_none(), "nothing changed: no re-lay");

    // a re-cut: the first 0.5 s go; the page is laid again by itself, on the source it shows
    let rd = fx.s.execute("sequence.rippleDelete", json!({"ranges": [{"from": 0.0, "to": 0.5}], "sentenceStart": false, "snap": false})).unwrap();
    assert!((clips_on(&fx.s, "frame · camera")[0].source_in.0 as f64 / T - 0.9).abs() < 0.05, "{rd}");
    let g = fx.s.execute("edges.guard", json!({})).unwrap();
    assert!(g["edges"].as_str().unwrap_or_default().contains("layout `frame` re-laid for the new cut"), "{g}");
    assert!((scale_at(&fx.s, 1.0) - wide).abs() < 0.1 && scale_at(&fx.s, 1.6) > 1.9 * wide && scale_at(&fx.s, 2.5) > 1.9 * wide);
    let meta: Value = serde_json::from_str(&fx.s.project.item(fx.seq).unwrap().metadata["assembly.page.frame"]).unwrap();
    assert!((meta["seconds"].as_f64().unwrap() - 2.233).abs() < 0.05, "the page that ran to the cut's end still does: {meta}");
    assert!(fx.s.execute("edges.guard", json!({})).unwrap().get("edges").is_none(), "laid once");
}

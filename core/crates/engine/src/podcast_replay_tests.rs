use super::*;
use assembly_project::ItemId;
use assembly_time::TICKS_PER_SECOND;

/// A replay-style spec: `frames` frames at 30 fps, a box keyed on every frame, a title that only lives in
/// the second half, and the page background.
fn spec(frames: i64) -> Value {
    let keys: Vec<Value> = (0..frames).map(|k| json!([if k % 30 == 0 { json!(k / 30) } else { json!(format!("{k}/30")) }, [k as f64, 90.0]])).collect();
    let half = frames / 2;
    json!({"format": "appa-comp-spec-1", "root": "Page", "comps": {"Page": {"size": [320, 180], "fps": 30, "duration": frames as f64 / 30.0, "layers": [
        {"name": "Box", "shape": [{"rect": {"size": [20, 20]}}, {"fill": {"color": "#ff0000"}}], "position": {"keys": keys}},
        {"name": "\"Title\"", "in": format!("{half}/30"), "text": {"text": "Title", "size": 20}, "position": [160, 40]},
        {"name": "Page background", "solid": {"color": "#000000", "size": [320, 180]}}
    ]}}})
}

/// A capture folder holding `spec` and a source link, as tools/capture writes it.
fn capture(tag: &str, spec: &Value) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("appa-replay-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("spec.json"), spec.to_string()).unwrap();
    std::fs::write(dir.join("source.json"), r#"{"path":"/work/page.html","sha256":"abc123"}"#).unwrap();
    dir
}

fn session() -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width": 320, "height": 180, "fps": 30})).unwrap();
    s
}

fn key_times(layer: &Value) -> Vec<f64> {
    layer["position"]["keys"].as_array().unwrap().iter().map(|k| secs(&k[0]).unwrap()).collect()
}

#[test]
fn a_window_keeps_its_own_keys_and_layers_retimed() {
    let sp = spec(90);
    let g = Grid { fps: 30.0 };
    // the first third: frames 0..30, the title (from frame 45) is not alive
    let w = window(&sp, g, 0, 30, "Page (1/3)").unwrap();
    let layers = w["comps"]["Page (1/3)"]["layers"].as_array().unwrap();
    assert_eq!(layers.iter().map(|l| l["name"].as_str().unwrap()).collect::<Vec<_>>(), ["Box", "Page background"]);
    let t = key_times(&layers[0]);
    assert_eq!((t[0], *t.last().unwrap()), (0.0, 1.0), "keys 0..=30: the window plus one neighbour");
    assert_eq!(t.len(), 31);
    assert_eq!(w["comps"]["Page (1/3)"]["duration"], json!(1.0));
    // the middle third: keys shifted to start at 0, one neighbour before; the title starts 15 frames in
    let w = window(&sp, g, 30, 60, "Page (2/3)").unwrap();
    let layers = w["comps"]["Page (2/3)"]["layers"].as_array().unwrap();
    assert_eq!(layers.len(), 3);
    let t = key_times(&layers[0]);
    assert_eq!((t[0], *t.last().unwrap()), (0.0, 1.0), "a key sits on the window start, so no earlier neighbour is kept");
    let first = &layers[0]["position"]["keys"][0];
    assert_eq!((secs(&first[0]), &first[1]), (Some(0.0), &json!([30.0, 90.0])), "the value at the window start is the capture's frame 30");
    // a key between frames: the neighbour before the window start stays
    let mut sp2 = spec(90);
    sp2["comps"]["Page"]["layers"][0]["position"]["keys"] = json!([[0, [0, 0]], [2, [60, 0]]]);
    let w2 = window(&sp2, g, 30, 60, "W").unwrap();
    assert_eq!(key_times(&w2["comps"]["W"]["layers"][0]), [-1.0, 1.0]);
    assert_eq!(layers[1]["in"], json!("15/30"));
    // the last third: the title was alive from before the window, so it has no `in`
    let w = window(&sp, g, 60, 90, "Page (3/3)").unwrap();
    assert!(w["comps"]["Page (3/3)"]["layers"][1].get("in").is_none());
}

#[test]
fn a_window_keeps_an_image_sequence_on_the_captures_frame() {
    // a canvas captured frame by frame: footage frame i = capture frame i, so a later window starts the layer earlier
    let mut sp = spec(90);
    sp["footage"] = json!({"raster frames_0_00000": {"path": "/c/frames_0_00000.png", "kind": "Sequence"}});
    sp["comps"]["Page"]["layers"].as_array_mut().unwrap().insert(0, json!({"name": "canvas", "footage": "raster frames_0_00000"}));
    let g = Grid { fps: 30.0 };
    let first = window(&sp, g, 0, 30, "W1").unwrap();
    assert!(first["comps"]["W1"]["layers"][0].get("start").is_none());
    let mid = window(&sp, g, 30, 60, "W2").unwrap();
    assert_eq!(mid["comps"]["W2"]["layers"][0]["start"], json!(-1.0));
    assert!(mid["comps"]["W2"]["layers"][1].get("start").is_none(), "shape layers keep their time");
    assert!(mid["footage"]["raster frames_0_00000"].is_object());
}

/// A keyed value at layer time `lt` seconds (linear between keys, held past the ends), as the engine reads it.
fn value_at(prop: &Value, lt: f64) -> f64 {
    let keys = prop["keys"].as_array().unwrap();
    let kv = |k: &Value| (secs(&k[0]).unwrap(), k[1].as_f64().unwrap());
    let (mut t0, mut v0) = kv(&keys[0]);
    if lt <= t0 {
        return v0;
    }
    for k in &keys[1..] {
        let (t1, v1) = kv(k);
        if lt <= t1 {
            return v0 + (v1 - v0) * (lt - t0) / (t1 - t0);
        }
        (t0, v0) = (t1, v1);
    }
    v0
}

#[test]
fn a_footage_layer_hidden_for_a_while_stays_hidden_in_a_later_window() {
    // a sprite (a still raster) shown on frames 30-39, hidden 40-49 (the capture drops it: replay keys opacity 0),
    // shown again 50-69; like replay.mjs writes it, alive 30..70 with a key on every frame
    let op = |k: i64| if (40..50).contains(&k) { 0.0 } else { 100.0 };
    let keys: Vec<Value> = (30..70).map(|k| json!([format!("{k}/30"), op(k)])).collect();
    let pos: Vec<Value> = (30..70).map(|k| json!([format!("{k}/30"), k as f64])).collect();
    let mut sp = spec(90);
    sp["footage"] = json!({"raster raster_0": {"path": "/c/raster_0.png", "kind": "Still"}});
    sp["comps"]["Page"]["layers"]
        .as_array_mut()
        .unwrap()
        .insert(0, json!({"name": "sprite", "footage": "raster raster_0", "in": 1, "out": "70/30", "opacity": {"keys": keys}, "rotation": {"keys": pos}}));
    let g = Grid { fps: 30.0 };
    for (a, b) in [(0, 45), (30, 60), (45, 90), (42, 48)] {
        let w = window(&sp, g, a, b, "W").unwrap();
        let l = &w["comps"]["W"]["layers"][0];
        assert_eq!(l["name"], "sprite");
        let start = l.get("start").and_then(secs).unwrap_or(0.0);
        let (lo, hi) = (l.get("in").and_then(secs).map_or(0, |s| g.frame(s)), l.get("out").and_then(secs).map_or(b - a, |s| g.frame(s)));
        for f in lo..hi {
            // the engine reads keys at layer time: window time minus the layer's start
            let lt = f as f64 / 30.0 - start;
            assert!((value_at(&l["opacity"], lt) - op(a + f)).abs() < 1e-6, "window {a}..{b}, frame {f}: opacity as captured at frame {}", a + f);
            assert!((value_at(&l["rotation"], lt) - (a + f) as f64).abs() < 1e-9, "window {a}..{b}, frame {f}: the capture's frame {}", a + f);
        }
    }
}

#[test]
fn a_later_window_keeps_a_keyed_footage_layers_keys_in_its_own_time() {
    // footage keys are in layer time: the layer's start moves back with the window, so its keys must not move too
    let mut sp = spec(90);
    let keys: Vec<Value> = (0..90).map(|k| json!([format!("{k}/30"), [k as f64, 90.0]])).collect();
    sp["comps"]["Page"]["layers"].as_array_mut().unwrap().insert(0, json!({"name": "sprite", "footage": "still", "position": {"keys": keys}}));
    let g = Grid { fps: 30.0 };
    let w = window(&sp, g, 30, 60, "W2").unwrap();
    let l = &w["comps"]["W2"]["layers"][0];
    assert_eq!(l["start"], json!(-1.0));
    let t = key_times(l);
    assert_eq!((t[0], *t.last().unwrap(), t.len()), (1.0, 2.0, 31), "keys 30..=60 of the layer's own time, unshifted");
    // window time 0.5 s = layer time 1.5 s = the capture's frame 45
    let at = l["position"]["keys"].as_array().unwrap().iter().find(|k| secs(&k[0]) == Some(1.5)).unwrap();
    assert_eq!(at[1], json!([45.0, 90.0]));
    // the shape layer keeps its start, so its keys move instead
    assert_eq!(key_times(&w["comps"]["W2"]["layers"][1])[0], 0.0);
}

/// The x of the red sprite's left edge on row `y` of the program frame `frame`.
fn red_left_edge(s: &mut Session, frame: i64, y: usize) -> Option<usize> {
    let (w, _, px) = crate::media_test_util::frame_rgba(s, frame, 1.0);
    (0..w).find(|x| px.get((y * w + x) * 4..(y * w + x) * 4 + 3).is_some_and(|p| p[0] > 200 && p[1] < 60 && p[2] < 60))
}

#[test]
fn a_split_capture_renders_like_the_one_piece_capture() {
    // A capture split into windows (as a long page is) must show every frame as the one-piece capture shows it:
    // a raster sprite (footage) moved by keys on every frame, plus a shape layer, over 3 s.
    let frames = 90;
    let mut sp = spec(frames);
    let dir = capture("split-render", &sp);
    let png = dir.join("raster_0.png");
    image::RgbaImage::from_pixel(10, 10, image::Rgba([255, 0, 0, 255])).save(&png).unwrap();
    sp["footage"] = json!({"raster raster_0": {"path": png.to_string_lossy(), "kind": "Still", "has_video": true, "duration": 914457600000000_i64,
        "frame_rate": {"num": 30, "den": 1}, "width": 10, "height": 10}});
    let keys: Vec<Value> = (0..frames).map(|k| json!([format!("{k}/30"), [10.0 + 3.0 * k as f64, 120.0]])).collect();
    sp["comps"]["Page"]["layers"]
        .as_array_mut()
        .unwrap()
        .insert(0, json!({"name": "sprite", "footage": "raster raster_0", "anchor": [0, 0], "position": {"keys": keys}}));
    std::fs::write(dir.join("spec.json"), sp.to_string()).unwrap();
    let approve = |s: &mut Session| s.prefs.media.approved_import_folders.push(std::fs::canonicalize(&dir).unwrap().to_string_lossy().into_owned());
    let mut one = session();
    approve(&mut one);
    assert_eq!(one.execute(CMD, json!({"capture": dir.to_string_lossy(), "time": 0, "windows": 1})).unwrap()["windows"], 1);
    let mut split = session();
    approve(&mut split);
    assert_eq!(split.execute(CMD, json!({"capture": dir.to_string_lossy(), "time": 0, "windows": 3})).unwrap()["windows"], 3);
    for k in [15, 36, 45, 63, 75, 87] {
        let want = red_left_edge(&mut one, k, 125);
        assert_eq!(want, Some(10 + 3 * k as usize), "one piece, frame {k}");
        assert_eq!(red_left_edge(&mut split, k, 125), want, "split, frame {k}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn big_windows_keep_layers_in_precomps_with_their_mattes() {
    let mut layers: Vec<Value> =
        vec![json!({"name": "Clip a", "shape": [{"rect": {"size": [10, 10]}}, {"fill": {"color": "#ffffff"}}], "switches": {"video": false}})];
    for i in 0..1100 {
        let mut l = json!({"name": format!("Dot {i}"), "shape": [{"ellipse": {"size": [4, 4]}}, {"fill": {"color": "#ffffff"}}], "position": [i % 320, 10]});
        if i == 1050 {
            l["track_matte"] = json!({"layer": "Clip a", "kind": "Alpha"});
        }
        layers.push(l);
    }
    layers.push(json!({"name": "Page background", "solid": {"color": "#000000", "size": [320, 180]}}));
    let sp = json!({"format": "appa-comp-spec-1", "root": "Page", "comps": {"Page": {"size": [320, 180], "fps": 30, "duration": 1, "layers": layers}}});
    let w = window(&sp, Grid { fps: 30.0 }, 0, 30, "Page").unwrap();
    let root = w["comps"]["Page"]["layers"].as_array().unwrap();
    assert_eq!(root.iter().map(|l| l["name"].as_str().unwrap()).collect::<Vec<_>>(), ["Group 1", "Group 2", "Page background"]);
    let g2 = w["comps"]["Page · group 2"]["layers"].as_array().unwrap();
    assert_eq!(g2[0]["name"], "Clip a", "the matte travels with the layer that uses it");
    assert_eq!(g2.len(), 301);
    assert!(w["comps"]["Page · group 1"]["layers"].as_array().unwrap().iter().all(|l| l["name"] != "Clip a"));
    // and the engine accepts it as one graphic
    let mut s = session();
    let dir = capture("groups", &sp);
    let r = s.execute(CMD, json!({"capture": dir.to_string_lossy(), "time": 0})).unwrap();
    assert_eq!(r["windows"], 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn replay_places_a_captured_graphic_with_its_source_link_in_one_undo_step() {
    let mut s = session();
    let dir = capture("one", &spec(60));
    let undo = s.history.undo.len();
    let r = s.execute(CMD, json!({"capture": dir.to_string_lossy(), "time": 0})).unwrap();
    assert_eq!(r["windows"], 1);
    assert_eq!(r["source"]["sha256"], "abc123");
    let item = ItemId(r["items"][0].as_u64().unwrap());
    let meta = &s.project.item(item).unwrap().metadata;
    assert_eq!(meta.get(META_DIR).map(String::as_str), Some(&*dir.to_string_lossy()));
    assert_eq!(meta.get("capture.source").map(String::as_str), Some("/work/page.html"));
    assert_eq!(meta.get("capture.sha256").map(String::as_str), Some("abc123"));
    assert_eq!(meta.get("capture.window").map(String::as_str), Some("1/1"));
    assert_eq!(s.history.undo.len(), undo + 1);
    // the graphic is the spec: native layers, keys kept
    let spec_back = s.execute("podcast.graphic.toSpec", json!({"item": item.0})).unwrap()["spec"].clone();
    let root = spec_back["root"].as_str().unwrap().to_string();
    let names: Vec<&str> = spec_back["comps"][&root]["layers"].as_array().unwrap().iter().filter_map(|l| l["name"].as_str()).collect();
    assert!(names.contains(&"Box") && names.contains(&"Page background"), "{names:?}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn replay_cuts_into_back_to_back_windows() {
    let mut s = session();
    let dir = capture("windows", &spec(90));
    let start = TICKS_PER_SECOND; // at 1 s
    let undo = s.history.undo.len();
    let r = s.execute(CMD, json!({"capture": dir.to_string_lossy(), "time": start, "windows": 3, "name": "Chart"})).unwrap();
    assert_eq!(r["windows"], 3);
    assert_eq!(s.history.undo.len(), undo + 1, "all windows are one undo step");
    let seq = s.project.sequence(s.state.active_sequence.unwrap()).unwrap();
    let mut clips: Vec<_> = seq.video_tracks.iter().flat_map(|t| &t.items).map(|c| (c.start.0, c.duration.0, c.name.clone(), c.item)).collect();
    clips.sort();
    assert_eq!(clips.iter().map(|c| c.2.as_str()).collect::<Vec<_>>(), ["Chart (1/3)", "Chart (2/3)", "Chart (3/3)"]);
    for (i, c) in clips.iter().enumerate() {
        assert_eq!(c.0, start + i as i64 * TICKS_PER_SECOND, "window {i} starts where the one before ends");
        assert_eq!(c.1, TICKS_PER_SECOND);
        let meta = &s.project.item(c.3).unwrap().metadata;
        assert_eq!(meta.get("capture.window").cloned(), Some(format!("{}/3", i + 1)));
        assert_eq!(meta.get("capture.start").cloned(), Some(format!("{i}")));
    }
    s.undo();
    let seq = s.project.sequence(s.state.active_sequence.unwrap()).unwrap();
    assert_eq!(seq.video_tracks.iter().map(|t| t.items.len()).sum::<usize>(), 0);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn bad_captures_are_refused_and_place_nothing() {
    let mut s = session();
    assert!(s.execute(CMD, json!({})).unwrap_err().to_string().contains("capture is required"));
    let missing = std::env::temp_dir().join("appa-replay-test-missing-nothing-here");
    assert!(s.execute(CMD, json!({"capture": missing.to_string_lossy()})).is_err());
    let mut sp = spec(30);
    sp["comps"]["Page"]["fps"] = json!(0);
    let dir = capture("bad", &sp);
    assert!(s.execute(CMD, json!({"capture": dir.to_string_lossy()})).unwrap_err().to_string().contains("fps"));
    // footage outside the approved folders is refused, as podcast.graphic.fromSpec refuses it
    let mut sp = spec(30);
    sp["footage"] = json!({"still": {"path": "/somewhere/else/x.png", "kind": "Still", "has_video": true, "duration": 254016000000_i64, "frame_rate": {"num": 30, "den": 1}, "width": 10, "height": 10}});
    sp["comps"]["Page"]["layers"][0]["footage"] = json!("still");
    std::fs::write(dir.join("spec.json"), sp.to_string()).unwrap();
    assert!(s.execute(CMD, json!({"capture": dir.to_string_lossy()})).is_err());
    let seq = s.project.sequence(s.state.active_sequence.unwrap()).unwrap();
    assert_eq!(seq.video_tracks.iter().map(|t| t.items.len()).sum::<usize>(), 0);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn window_counts_start_from_the_spec_size() {
    assert_eq!(tries(10_000, 5, 300, None)[0], 1);
    assert_eq!(tries(4_000_000, 5, 300, None)[..3], [4, 5, 6]);
    assert_eq!(tries(4_000_000, 5, 300, Some(7)), [7]);
    assert_eq!(tries(10_000_000, 5, 3, None), [3], "never more windows than frames");
    assert!(is_cap(&bad(CMD, "composition exceeds 64 MB")));
    assert!(is_cap(&bad(CMD, "spec exceeds 16 MB")));
    assert!(!is_cap(&bad(CMD, "footage is not approved")));
}

#[test]
fn replay_places_the_page_sound_as_audio_clips_at_their_time_trim_and_volume() {
    let mut s = session();
    let dir = capture("audio", &spec(60));
    std::fs::write(dir.join("audio_0.wav"), assembly_media::wav::write_wav16(&vec![0.2; 16000], 1, 8000)).unwrap(); // 2 s
    std::fs::write(dir.join("audio_1.wav"), assembly_media::wav::write_wav16(&vec![0.3; 4000], 1, 8000)).unwrap(); // 0.5 s
    // music from 0.2 s in at 80 %, a fade-in on a second play of it, and an effect overlapping the music
    let audio = json!({"clips": [
        {"file": "audio_0.wav", "at": 0.5, "in": 0.2, "dur": 0.7, "volume": 0.8, "key": "#music"},
        {"file": "audio_1.wav", "at": 1.0, "in": 0.0, "dur": 3.0, "volume": 1.0, "key": "audio:2"},
        {"file": "audio_0.wav", "at": 1.5, "in": 1.0, "dur": 0.5, "volume": 0.0, "volumeKeys": [[0, 0.0], [0.25, 1.0]], "key": "#music"}
    ]});
    std::fs::write(dir.join("audio.json"), audio.to_string()).unwrap();
    let undo = s.history.undo.len();
    let r = s.execute(CMD, json!({"capture": dir.to_string_lossy(), "time": Tick::from_seconds_f64(2.0).0})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "graphic and sound are one undo step");
    let a = r["audio"].as_array().unwrap();
    assert_eq!(a.len(), 3, "{r}");
    assert_eq!(a[0]["item"], a[2]["item"], "a source file is imported once");
    assert_eq!(
        (a[0]["track"].as_str(), a[1]["track"].as_str(), a[2]["track"].as_str()),
        (Some("A1"), Some("A2"), Some("A1")),
        "overlapping sounds get their own track"
    );
    let q = s.active_sequence().unwrap();
    let clip = |i: usize| q.find_item(assembly_project::ClipId(a[i]["clip"].as_u64().unwrap())).unwrap().1.clone();
    let near = |t: Tick, sec: f64| (t.seconds() - sec).abs() < 0.02;
    let music = clip(0);
    assert!(near(music.start, 2.5) && near(music.source_in, 0.2) && near(music.duration, 0.7), "{music:?}");
    let level = |c: &assembly_project::TrackItem, t: Tick| c.effect("volume").unwrap().param("level").unwrap().f64_at(t);
    assert!((level(&music, music.source_in) - 20.0 * 0.8f64.log10()).abs() < 1e-6);
    let fx = clip(1);
    assert!(near(fx.start, 3.0) && near(fx.duration, 0.5), "the effect stops at its file's end: {fx:?}");
    assert!(level(&fx, fx.source_in).abs() < 1e-9, "full volume stays 0 dB");
    let fade = clip(2);
    let keys = &fade.effect("volume").unwrap().param("level").unwrap().keyframes;
    assert_eq!(keys.len(), 2);
    assert!(near(keys[0].time, 1.0) && keys[0].value.as_f64().unwrap() < -200.0 && keys[1].value.as_f64().unwrap().abs() < 1e-9, "{keys:?}");
    let _ = std::fs::remove_dir_all(dir);
}

/// Enabled video clips of the active sequence: (track index, start, enabled, item, clip).
fn video_clips(s: &Session) -> Vec<(usize, i64, bool, ItemId, ClipId)> {
    let q = s.active_sequence().unwrap();
    let mut v: Vec<_> = q.video_tracks.iter().enumerate().flat_map(|(i, t)| t.items.iter().map(move |c| (i, c.start.0, c.enabled, c.item, c.id))).collect();
    v.sort_by_key(|c| (c.1, c.0));
    v
}

#[test]
fn replaying_the_same_graphic_again_replaces_it_in_place_with_its_clip_edits() {
    let mut s = session();
    let first = capture("again-1", &spec(60));
    let r1 = s.execute(CMD, json!({"capture": first.to_string_lossy(), "time": TICKS_PER_SECOND, "name": "Card"})).unwrap();
    let old_clip = r1["clips"][0].as_u64().unwrap();
    let old_item = ItemId(r1["items"][0].as_u64().unwrap());
    // the user moves and shortens it
    s.execute("effects.setParam", json!({"clip": old_clip, "effect": "motion", "param": "scale", "value": 50.0})).unwrap();
    s.execute("timeline.trim", json!({"clip": old_clip, "edge": "out", "deltaFrames": -6})).unwrap();
    let before = video_clips(&s);
    assert_eq!(before.len(), 1);
    // the agent fixes the page (red box -> blue) and replays it: same source file, new capture folder
    let mut fixed = spec(60);
    fixed["comps"]["Page"]["layers"][0]["shape"][1]["fill"]["color"] = json!("#0000ff");
    let second = capture("again-2", &fixed);
    let undo = s.history.undo.len();
    let r2 = s.execute(CMD, json!({"capture": second.to_string_lossy(), "name": "Card"})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "the replacement is one undo step");
    let after = video_clips(&s);
    assert_eq!(after.len(), 1, "replaced, not stacked: {after:?}");
    let (track, start, enabled, item, clip) = after[0];
    assert_eq!((track, start, enabled), (before[0].0, before[0].1, true), "same track and start");
    assert_ne!(item, old_item);
    assert!(s.project.item(old_item).is_none(), "the earlier graphic's project item is gone with it");
    let q = s.active_sequence().unwrap();
    let c = q.find_item(clip).unwrap().1;
    assert_eq!(c.effect("motion").unwrap().f64_at("scale", Tick::ZERO), 50.0, "the user's Motion edit carried over");
    assert_eq!(c.duration.0, 2 * TICKS_PER_SECOND - 6 * TICKS_PER_SECOND / 30, "the user's trim carried over");
    assert_eq!(r2["replaced"]["kept"], false);
    assert_eq!(r2["replaced"]["clips"], json!([old_clip]));
    assert!(r2["replaced"]["note"].as_str().unwrap().contains("in place (V1 at 1.00s)"), "{}", r2["replaced"]["note"]);
    // undo brings the earlier one back
    s.undo();
    assert_eq!(video_clips(&s).iter().map(|c| c.4.0).collect::<Vec<_>>(), [old_clip]);
    let _ = std::fs::remove_dir_all(first);
    let _ = std::fs::remove_dir_all(second);
}

/// A replay at another size (the page recorded again at the right size) does not keep the earlier clip's position
/// and scale: they were fitted to the old size.
#[test]
fn replaying_at_another_size_starts_with_fresh_position_and_scale() {
    let mut s = session();
    let first = capture("resize-1", &spec(60));
    let r1 = s.execute(CMD, json!({"capture": first.to_string_lossy(), "name": "Card"})).unwrap();
    let old_clip = r1["clips"][0].as_u64().unwrap();
    s.execute("effects.setParam", json!({"clip": old_clip, "effect": "motion", "param": "scale", "value": 50.0})).unwrap();
    let mut bigger = spec(60);
    bigger["comps"]["Page"]["size"] = json!([160, 90]);
    let second = capture("resize-2", &bigger);
    let r2 = s.execute(CMD, json!({"capture": second.to_string_lossy(), "name": "Card"})).unwrap();
    let clip = ClipId(r2["clips"][0].as_u64().unwrap());
    let c = s.active_sequence().unwrap().find_item(clip).unwrap().1.clone();
    assert_ne!(c.effect("motion").map(|m| m.f64_at("scale", Tick::ZERO)), Some(50.0), "the old scale is not carried to a new size");
    let note = r2["replaced"]["note"].as_str().unwrap();
    assert!(note.contains("size changed (320x180 -> 160x90)") && !note.contains("Kept from the earlier clip: position"), "{note}");
    let _ = std::fs::remove_dir_all(first);
    let _ = std::fs::remove_dir_all(second);
}

#[test]
fn a_replaced_graphic_whose_layers_were_edited_stays_disabled() {
    let mut s = session();
    let first = capture("edited-1", &spec(60));
    let r1 = s.execute(CMD, json!({"capture": first.to_string_lossy(), "time": 0})).unwrap();
    let old_clip = r1["clips"][0].as_u64().unwrap();
    let old_item = r1["items"][0].as_u64().unwrap();
    // a hand edit inside the graphic (the title's text)
    s.execute("podcast.graphic.fromSpec", json!({"item": old_item, "mode": "merge", "spec": {"format": "appa-comp-spec-1", "root": "Page", "comps": {"Page": {"layers": [{"name": "\"Title\"", "text": {"text": "Edited", "size": 20}}]}}}}))
        .unwrap();
    let second = capture("edited-2", &spec(60));
    let r2 = s.execute(CMD, json!({"capture": second.to_string_lossy()})).unwrap();
    let after = video_clips(&s);
    assert_eq!(after.len(), 2, "{after:?}");
    let old = after.iter().find(|c| c.4.0 == old_clip).expect("the edited clip is kept");
    assert!(!old.2, "kept but disabled");
    let new = after.iter().find(|c| c.4.0 != old_clip).unwrap();
    assert!(new.2 && new.1 == old.1, "the new one is enabled at the same start");
    assert_eq!(r2["replaced"]["kept"], true);
    assert!(r2["replaced"]["note"].as_str().unwrap().contains("disabled"));
    let _ = std::fs::remove_dir_all(first);
    let _ = std::fs::remove_dir_all(second);
}

#[test]
fn another_graphic_or_new_true_adds_a_clip() {
    let mut s = session();
    let first = capture("other-1", &spec(60));
    s.execute(CMD, json!({"capture": first.to_string_lossy(), "time": 0})).unwrap();
    // the same page asked for as another copy
    let again = capture("other-2", &spec(60));
    let r = s.execute(CMD, json!({"capture": again.to_string_lossy(), "time": 0, "new": true})).unwrap();
    assert!(r.get("replaced").is_none());
    assert_eq!(video_clips(&s).iter().filter(|c| c.2).count(), 2);
    // a different page
    let other = capture("other-3", &spec(60));
    std::fs::write(other.join("source.json"), r#"{"path":"/work/other.html","sha256":"def456"}"#).unwrap();
    let r = s.execute(CMD, json!({"capture": other.to_string_lossy(), "time": 0})).unwrap();
    assert!(r.get("replaced").is_none());
    assert_eq!(video_clips(&s).iter().filter(|c| c.2).count(), 3);
    // the same project folder with another composition is another graphic too
    let comp = capture("other-4", &spec(60));
    std::fs::write(comp.join("source.json"), r#"{"path":"/work/page.html","sha256":"abc123","composition":"Outro"}"#).unwrap();
    assert!(s.execute(CMD, json!({"capture": comp.to_string_lossy(), "time": 0})).unwrap().get("replaced").is_none());
    for d in [first, again, other, comp] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[test]
fn replay_with_item_swaps_a_changed_capture_in_place_as_one_step_and_asks_for_a_new_conversion() {
    let mut s = session();
    let first = capture("swap-a", &spec(60));
    let r = s.execute(CMD, json!({"capture": first.to_string_lossy(), "start": 1.0})).unwrap();
    let item = r["items"][0].as_u64().unwrap();
    let clip_of = |s: &Session| {
        let q = s.active_sequence().unwrap();
        q.video_tracks
            .iter()
            .enumerate()
            .flat_map(|(i, t)| t.items.iter().map(move |c| (i, c)))
            .find(|(_, c)| c.item.0 == item)
            .map(|(i, c)| (i, c.id.0, c.start, c.duration))
            .unwrap()
    };
    let before = clip_of(&s);
    assert_eq!(before.2, Tick::from_seconds_f64(1.0), "start in seconds");
    // the converter ran on it
    s.execute("metadata.set", json!({"item": item, "fields": {"convert.sha256": "old", "convert.dir": "/x"}})).unwrap();
    let mut changed = spec(60);
    changed["comps"]["Page"]["layers"][1]["text"]["text"] = json!("Changed");
    let second = capture("swap-b", &changed);
    let undo = s.history.undo.len();
    let r = s.execute(CMD, json!({"capture": second.to_string_lossy(), "item": item})).unwrap();
    assert_eq!((r["replaced"].as_bool(), r["items"].clone(), r["clips"].clone()), (Some(true), json!([item]), json!([before.1])));
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
    assert_eq!(clip_of(&s), before, "same clip, track, time and length");
    let meta = |s: &Session, k: &str| s.project.item(ItemId(item)).unwrap().metadata.get(k).cloned().unwrap_or_default();
    assert_eq!(meta(&s, META_DIR), second.to_string_lossy());
    assert_eq!(meta(&s, "convert.sha256"), "", "the editor converts it again");
    let text = s.execute("podcast.graphic.toSpec", json!({"item": item})).unwrap()["spec"].to_string();
    assert!(text.contains("Changed"));
    s.undo();
    assert_eq!(meta(&s, META_DIR), first.to_string_lossy());
    assert_eq!(meta(&s, "convert.sha256"), "old");
    // a graphic that is not a capture is refused
    let other = s.execute("podcast.graphic.fromSpec", json!({"spec": spec(30), "time": 0})).unwrap()["item"].as_u64().unwrap();
    assert!(s.execute(CMD, json!({"capture": second.to_string_lossy(), "item": other})).is_err());
    let _ = std::fs::remove_dir_all(first);
    let _ = std::fs::remove_dir_all(second);
}

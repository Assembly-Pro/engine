//! `edit.check` end to end: a fixture sequence with planted issues, the report, the fixes as one Undo, and a clean
//! sequence that reports nothing.
use assembly_engine::Session;
use assembly_engine::workflow::graph_runtime;
use assembly_project::transcript::{Transcript, Word};
use assembly_project::{Caption, CaptionFormat, CaptionTrack, ClipId, TrackId};
use assembly_time::{TICKS_PER_SECOND, Tick};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
const S: i64 = TICKS_PER_SECOND;

struct Fixture {
    root: PathBuf,
    s: Session,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn request(s: &mut Session, p: Value) -> Value {
    graph_runtime::request(s, &p).unwrap()
}
fn action(s: &mut Session, op: &str, extra: Value) -> Value {
    let i = request(s, json!({"op":"inspect"}));
    let mut p =
        json!({"op":op,"run_id":i["snapshot"]["run_id"],"expected_run_revision":i["snapshot"]["revision"],"expected_project_revision":i["project_revision"]});
    p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    request(s, p)
}
fn settle(s: &mut Session) -> Value {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(120);
    loop {
        let r = action(s, "poll", json!({}));
        assert_eq!(r["ok"], true, "{r}");
        if r["snapshot"]["status"] != "preparing" && r["snapshot"]["status"] != "applying" {
            return r["snapshot"].clone();
        }
        assert!(std::time::Instant::now() < until, "preparation timed out");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
fn bars(s: &mut Session) -> u64 {
    s.execute("file.newBarsAndTone", json!({"seconds":6})).unwrap()["item"].as_u64().unwrap()
}
/// Place `item` on V1/A1 at `at` for `duration` ticks; returns (video clip, audio clip).
fn place(s: &mut Session, item: u64, at: i64, duration: i64) -> (u64, u64) {
    let r = s.execute("timeline.place", json!({"item":item,"track":"V1","audioTrack":"A1","time":at,"duration":duration})).unwrap();
    let c: Vec<u64> = r["clips"].as_array().unwrap().iter().map(|c| c.as_u64().unwrap()).collect();
    (c[0], c[1])
}
fn new_fixture() -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-check-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Check","width":320,"height":180,"video":2,"audio":2,"fps":30,"sampleRate":48000})).unwrap();
    Fixture { root, s }
}
fn save(f: &mut Fixture) {
    f.s.execute("edit.deselectAll", json!({})).unwrap();
    f.s.execute("file.saveAs", json!({"path":f.root.join("check.assembly")})).unwrap();
}
fn graph(settings: Value) -> Value {
    let node = |id: &str, kind: &str, settings: Value| json!({"id":id,"type":kind,"type_version":"1","settings":settings,"skills":[]});
    let edge = |a: &str, ap: &str, b: &str, bp: &str| json!({"from":{"node":a,"port":ap},"to":{"node":b,"port":bp}});
    json!({"format":"appa.workflow","version":1,"id":"check-test","name":"Check","nodes":[
        node("project","project.context",json!({})),node("check","edit.check",settings),node("review","review.native",json!({})),node("apply","native.apply",json!({}))],
        "edges":[edge("project","project","check","project"),edge("check","proposal","review","proposal"),edge("review","reviewed","apply","reviewed")],
        "outputs":[{"name":"result","node":"apply","port":"result"}]})
}
fn check(f: &mut Fixture, settings: Value) -> Value {
    let bound = request(&mut f.s, json!({"op":"inspect"}));
    let snap = request(
        &mut f.s,
        json!({"op":"start","run_id":"check-run","expected_project_revision":bound["project_revision"],"binding":bound["binding"],"graph":graph(settings)}),
    );
    assert_eq!(snap["ok"], true, "{snap}");
    let done = settle(&mut f.s);
    assert_eq!(done["status"], "awaiting_review", "{done}");
    done
}
fn kinds(proposal: &Value) -> Vec<String> {
    proposal["issues"].as_array().unwrap().iter().map(|i| i["kind"].as_str().unwrap().to_owned()).collect()
}

/// V1/A1: A 0-4 s (quiet, "hello" spans the cut at 4 s), B 4-8 s, gap 8-9 s, C 9-11 s, a one-frame flash D, E.
/// A2: a mic file that has gone offline. A caption track drawn on the frame edge.
fn planted() -> Fixture {
    let mut f = new_fixture();
    let s = &mut f.s;
    let fd = S / 30;
    let items: Vec<u64> = (0..5).map(|_| bars(s)).collect();
    let (_, a_audio) = place(s, items[0], 0, 4 * S);
    place(s, items[1], 4 * S, 4 * S);
    place(s, items[2], 9 * S, 2 * S);
    place(s, items[3], 11 * S, fd);
    place(s, items[4], 11 * S + fd, 2 * S);
    // A's media says "so ... hello world"; the cut at 4.0 s chops "hello" (3.8-4.2 s).
    let word = |text: &str, a: i64, b: i64| Word { text: text.into(), start: Tick(a), end: Tick(b), speaker: None, confidence: 1.0 };
    let transcript = Transcript {
        language: "en".into(),
        source: "manual".into(),
        speakers: vec![],
        words: vec![word("so", S, S * 13 / 10), word("hello", S * 38 / 10, S * 42 / 10), word("world", S * 43 / 10, S * 46 / 10)],
    };
    Arc::make_mut(&mut s.project).transcripts.insert(assembly_project::ItemId(items[0]), Arc::new(transcript));
    // An offline mic on A2.
    let path = f.root.join("mic.wav");
    let samples: Vec<f32> = (0..48_000 * 2).map(|i| 0.05 * ((i / 2) as f32 * 0.13).sin()).collect();
    let bytes = assembly_engine::previews::write_wav_f32(&samples, 48_000);
    std::fs::write(&path, &bytes).unwrap();
    let mic = assembly_engine::commands::import_bytes(s, path.to_str().unwrap(), bytes.into(), None).unwrap();
    s.execute("timeline.place", json!({"item":mic.0,"audioTrack":"A2","video":false,"time":0,"duration":S})).unwrap();
    std::fs::remove_file(&path).unwrap();
    s.media.remove(mic);
    s.edit_sequence("plant", |q, _, _| {
        // A plays 20 dB under B: a loudness jump at the cut.
        let a = q.audio_tracks[0].items.iter_mut().find(|i| i.id == ClipId(a_audio)).unwrap();
        a.gain_db = -20.0;
        let mut track = CaptionTrack::new(TrackId(9001), "Subtitles".into(), CaptionFormat::Subtitle);
        track.style.margin = 0.0;
        track.captions.push(Caption {
            id: ClipId(9002),
            start: Tick(S),
            duration: Tick(S),
            text: "On the very edge".into(),
            speaker: None,
            cue_id: None,
            settings: String::new(),
            media: vec![],
            style: Default::default(),
            words: Vec::new(),
            untimed: false,
        });
        q.caption_tracks.push(track);
        Ok(())
    })
    .unwrap();
    save(&mut f);
    f
}

#[test]
fn planted_issues_are_reported_and_mechanical_fixes_land_as_one_undo() {
    let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut f = planted();
    let before = f.s.project.clone();
    let length = f.s.active_sequence().unwrap().duration();
    let done = check(&mut f, json!({}));
    let preview = &done["waiting"][0]["preview"];
    let proposal = &preview["proposal"];
    assert_eq!(proposal["kind"], "edit-check");
    let found = kinds(proposal);
    for kind in ["cut_in_word", "gap", "offline_media", "flash_frame", "loudness_jump", "caption_safe_area"] {
        assert!(found.iter().any(|k| k == kind), "{kind} not found in {found:?}: {proposal}");
    }
    let by = |kind: &str| proposal["issues"].as_array().unwrap().iter().find(|i| i["kind"] == kind).unwrap().clone();
    let word = by("cut_in_word");
    assert!((word["at"]["seconds"].as_f64().unwrap() - 4.0).abs() < 1e-6);
    assert!(word["detail"].as_str().unwrap().contains("\"hello\""), "{word}");
    assert_eq!(word["auto_fix"], true, "{word}");
    assert_eq!(word["commands"][0]["params"]["delta"], json!(S / 5), "rolls 6 frames later to the end of \"hello\"");
    assert_eq!(by("gap")["auto_fix"], true);
    assert_eq!(by("flash_frame")["auto_fix"], true);
    for taste in ["loudness_jump", "offline_media", "caption_safe_area"] {
        assert_eq!(by(taste)["auto_fix"], false, "{taste} is reported only");
    }
    assert!((by("loudness_jump")["at"]["seconds"].as_f64().unwrap() - 4.0).abs() < 1e-6);
    let summary = preview["summary"].as_str().unwrap();
    assert!(summary.contains("1 cut inside a word at 0:04") && summary.contains("3 can be fixed automatically."), "{summary}");
    assert_eq!(f.s.project, before, "the check changes nothing before review");

    assert_eq!(action(&mut f.s, "review", json!({"node_id":"review","decisions":{"approved":true}}))["ok"], true);
    let undo = f.s.history.undo.len();
    let token = request(&mut f.s, json!({"op":"inspect"}))["snapshot"]["waiting"][0]["review_token"].clone();
    let applied = action(&mut f.s, "apply", json!({"node_id":"apply","review_token":token}));
    assert_eq!(applied["snapshot"]["status"], "succeeded", "{applied}");
    assert_eq!(f.s.history.undo.len(), undo + 1, "one Undo");
    let q = f.s.active_sequence().unwrap();
    let v1 = &q.video_tracks[0].items;
    // Cut rolled to 4.2 s; the 1 s gap closed; the flash frame turned off (still there, its sound still on).
    assert!(v1.iter().any(|i| i.start == Tick(S * 42 / 10)), "cut moved to the word gap");
    let fd = S / 30;
    assert_eq!(q.duration(), length - Tick(S));
    let flash = v1.iter().find(|i| i.duration == Tick(fd)).unwrap();
    assert!(!flash.enabled, "flash frame turned off, not deleted");
    let sound = q.audio_tracks[0].items.iter().find(|i| i.link.is_some() && i.link == flash.link).unwrap();
    assert!(sound.enabled, "its sound keeps playing");
    let mut sorted: Vec<_> = v1.iter().map(|i| (i.start, i.end())).collect();
    sorted.sort();
    assert!(sorted.windows(2).all(|w| w[0].1 == w[1].0), "no gaps left: {sorted:?}");
    f.s.undo().unwrap();
    assert_eq!(f.s.project.sequence(q_id(&f.s)).unwrap().duration(), length);
}
fn q_id(s: &Session) -> assembly_project::ItemId {
    s.state.active_sequence.unwrap()
}

#[test]
fn a_clean_sequence_reports_zero_issues() {
    let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut f = new_fixture();
    let item = bars(&mut f.s);
    place(&mut f.s, item, 0, 4 * S);
    save(&mut f);
    // Bars and tone measure about -20.7 LUFS (a -20 dBFS 1 kHz tone on both channels).
    let done = check(&mut f, json!({"target_lufs":-21.0}));
    let preview = &done["waiting"][0]["preview"];
    assert_eq!(preview["proposal"]["issues"], json!([]), "{preview}");
    assert_eq!(preview["summary"], "No issues found.");
    assert_eq!(preview["proposal"]["commands"], json!([]));
}

/// A keyed show with the stacked camera layout: V1 is the key background, the cameras are "A: Host" and "B: Guest"
/// with clips turned off where the other camera plays. A gap is only where no camera track has a clip, and the flash
/// check reads every camera track's clips that are on.
#[test]
fn gaps_and_flash_frames_read_the_camera_tracks_over_a_key_background() {
    let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut f = new_fixture();
    let s = &mut f.s;
    let fd = S / 30;
    let matte = s.execute("file.newColorMatte", json!({"color":"#204060","seconds":12,"name":"Key background"})).unwrap()["item"].as_u64().unwrap();
    s.execute("timeline.place", json!({"item":matte,"track":"V1","time":0,"duration":11 * S + fd,"audio":false})).unwrap();
    let (host, guest) = (bars(s), bars(s));
    let pieces = [
        ("V2", host, 0, 4 * S),
        ("V2", host, 4 * S, 4 * S),
        ("V2", host, 9 * S, 2 * S),
        ("V3", guest, 0, 4 * S),
        ("V3", guest, 4 * S, 4 * S),
        ("V3", guest, 11 * S, fd),
    ];
    for (track, item, at, duration) in pieces {
        s.execute("timeline.place", json!({"item":item,"track":track,"time":at,"duration":duration,"audio":false,"addTracks":true})).unwrap();
    }
    s.edit_sequence("stack", |q, _, _| {
        for (k, name, off) in [(1, "A: Host", 4 * S), (2, "B: Guest", 0)] {
            let t = &mut q.video_tracks[k];
            t.name = name.into();
            t.items.iter_mut().filter(|i| i.start == Tick(off)).for_each(|i| i.enabled = false);
        }
        Ok(())
    })
    .unwrap();
    save(&mut f);
    let done = check(&mut f, json!({"check_word_cuts":false,"check_picture":false,"check_loudness":false,"check_clipping":false}));
    let proposal = &done["waiting"][0]["preview"]["proposal"];
    let of = |kind: &str| proposal["issues"].as_array().unwrap().iter().filter(|i| i["kind"] == kind).cloned().collect::<Vec<_>>();
    let gaps = of("gap");
    assert_eq!(gaps.len(), 1, "only 8-9 s has no camera: {proposal}");
    assert!((gaps[0]["at"]["seconds"].as_f64().unwrap() - 8.0).abs() < 1e-6, "{gaps:?}");
    let flashes = of("flash_frame");
    assert_eq!(flashes.len(), 1, "{proposal}");
    assert!(flashes[0]["detail"].as_str().unwrap().contains("B: Guest"), "{flashes:?}");
}

/// A full-screen chart on a dark ground covers the camera: no black passage is reported under it; a black shot
/// after it still is.
#[test]
fn no_black_passage_is_reported_under_a_full_screen_graphic() {
    let mut f = new_fixture();
    let black = f.s.execute("file.newBlackVideo", json!({"seconds":8})).unwrap()["item"].as_u64().unwrap();
    f.s.execute("timeline.place", json!({"item":black,"track":"V1","time":0,"duration":8 * S})).unwrap();
    let scene = json!({"version":1,"width":320,"height":180,"fps":30,"duration":4.0,"source":{"layout":"full_screen"},"layers":[
        {"key":"ground","name":"Ground","kind":"rect","rect":[320,180],"position":[160,90],"fill":[0.02,0.03,0.05,1]}]});
    f.s.execute("podcast.graphic.importScene", json!({"scene":scene,"name":"Chart","time":0})).unwrap();
    save(&mut f);
    let done = check(&mut f, json!({"check_word_cuts":false,"check_loudness":false,"check_clipping":false,"sample_seconds":1.0}));
    let proposal = &done["waiting"][0]["preview"]["proposal"];
    let black: Vec<f64> =
        proposal["issues"].as_array().unwrap().iter().filter(|i| i["kind"] == "black_frames").map(|i| i["at"]["seconds"].as_f64().unwrap()).collect();
    assert!(!black.is_empty(), "the black shot after the chart is reported: {proposal}");
    assert!(black.iter().all(|t| *t >= 3.5), "nothing under the chart: {black:?}");
    // It fills the frame and covers the graphics under it on purpose: neither outside the safe area nor an overlap.
    let mut f = new_fixture();
    let ground = json!({"version":1,"width":320,"height":180,"fps":30,"duration":4.0,"source":{"layout":"full_screen"},"layers":[
        {"key":"ground","name":"Ground","kind":"rect","rect":[320,180],"position":[160,90],"fill":[0.02,0.03,0.05,1]}]});
    let card = json!({"version":1,"width":320,"height":180,"fps":30,"duration":2.0,"source":{"layout":"corner_card"},"layers":[
        {"key":"box","name":"Box","kind":"rect","rect":[100,30],"position":[90,140],"fill":[1,1,1,1]}]});
    f.s.execute("podcast.graphic.importScene", json!({"scene":card,"name":"Card","time":S})).unwrap();
    f.s.execute("podcast.graphic.importScene", json!({"scene":ground,"name":"Chart","time":0})).unwrap();
    save(&mut f);
    let done = check(&mut f, json!({"check_word_cuts":false,"check_loudness":false,"check_clipping":false,"check_picture":false}));
    let kinds = kinds(&done["waiting"][0]["preview"]["proposal"]);
    assert!(!kinds.iter().any(|k| k == "graphic_overlap" || k == "graphic_safe_area"), "{kinds:?}");
}

/// Captions stay on top of full-screen charts and maps by design (screen layout spec section 4): not an overlap. A
/// caption over a popup still is (ep12 v4 reported 70 captions over its charts and maps).
#[test]
fn a_caption_over_a_full_screen_graphic_is_not_an_overlap() {
    let mut f = new_fixture();
    let ground = json!({"version":1,"width":320,"height":180,"fps":30,"duration":2.0,"source":{"layout":"full_screen"},"layers":[
        {"key":"ground","name":"Ground","kind":"rect","rect":[320,180],"position":[160,90],"fill":[0.02,0.03,0.05,1]}]});
    let card = json!({"version":1,"width":320,"height":180,"fps":30,"duration":2.0,"source":{"layout":"corner_card"},"layers":[
        {"key":"box","name":"Box","kind":"rect","rect":[300,60],"position":[160,150],"fill":[1,1,1,1]}]});
    f.s.execute("podcast.graphic.importScene", json!({"scene":ground,"name":"Chart","time":0})).unwrap();
    f.s.execute("podcast.graphic.importScene", json!({"scene":card,"name":"Card","time":4 * S})).unwrap();
    f.s.edit_sequence("captions", |q, _, _| {
        let mut track = CaptionTrack::new(TrackId(9101), "Captions".into(), CaptionFormat::Subtitle);
        for (id, at) in [(9102, 0), (9103, 4)] {
            track.captions.push(Caption {
                id: ClipId(id),
                start: Tick(at * S),
                duration: Tick(S),
                text: "Over it".into(),
                speaker: None,
                cue_id: None,
                settings: String::new(),
                media: vec![],
                style: Default::default(),
                words: Vec::new(),
                untimed: false,
            });
        }
        q.caption_tracks.push(track);
        Ok(())
    })
    .unwrap();
    save(&mut f);
    let done = check(&mut f, json!({"check_word_cuts":false,"check_loudness":false,"check_clipping":false,"check_picture":false}));
    let proposal = &done["waiting"][0]["preview"]["proposal"];
    let over: Vec<f64> =
        proposal["issues"].as_array().unwrap().iter().filter(|i| i["kind"] == "caption_overlap").map(|i| i["at"]["seconds"].as_f64().unwrap()).collect();
    assert_eq!(over, [4.0], "only the caption over the card: {proposal}");
}

/// Run 2/3 kept B-roll under the sidebar; the stacking order wants full-screen pictures over it. edit.check flags the
/// B-roll (reported only) and suggests moving it to a new track above the sidebar.
#[test]
fn b_roll_under_the_sidebar_is_flagged_as_stacking() {
    let mut f = new_fixture();
    let s = &mut f.s;
    let camera = bars(s);
    place(s, camera, 0, 6 * S);
    let sidebar = json!({"version":1,"width":320,"height":180,"fps":30,"duration":6.0,"source":{},"layers":[
        {"key":"panel","name":"Panel","kind":"rect","rect":[80,180],"position":[280,90],"fill":[0,0,0,1]}]});
    s.execute("podcast.graphic.importScene", json!({"scene":sidebar,"name":"Sidebar","time":0})).unwrap();
    s.execute("sequence.addTracks", json!({"video":1,"audio":0,"videoPlacement":"V1","name":"B-roll"})).unwrap();
    let still = s.execute("file.newColorMatte", json!({"color":"#204060","seconds":2,"name":"Still"})).unwrap()["item"].as_u64().unwrap();
    s.execute("timeline.place", json!({"item":still,"track":"V2","time":S,"duration":2 * S,"audio":false})).unwrap();
    save(&mut f);
    let done = check(&mut f, json!({"check_word_cuts":false,"check_picture":false,"check_loudness":false,"check_clipping":false}));
    let proposal = &done["waiting"][0]["preview"]["proposal"];
    let found: Vec<&Value> = proposal["issues"].as_array().unwrap().iter().filter(|i| i["kind"] == "stacking").collect();
    assert_eq!(found.len(), 1, "{proposal}");
    let detail = found[0]["detail"].as_str().unwrap();
    assert!(detail.contains("(visual, V2) is under \"Sidebar\" (furniture, V3)"), "{detail}");
    assert_eq!((found[0]["suggested_fix"]["track"].as_str(), found[0]["suggested_fix"]["new_track"].as_bool()), (Some("V4"), Some(true)), "{proposal}");
    assert_eq!(found[0]["auto_fix"], false, "reported, never moved");
}

/// Lecture II (2026-11-06): cleanup snaps cuts to word edges, and the frame grid moves them up to half a frame. With
/// words butted together that half frame is in the next word; the check used to report almost every cut (149 of 198 on
/// the lecture) as "inside a word". Half a frame from a word's edge is not a chopped word; deeper is.
#[test]
fn a_cut_within_half_a_frame_of_a_word_edge_is_not_inside_the_word() {
    let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut f = new_fixture();
    let s = &mut f.s;
    let (a, b) = (bars(s), bars(s));
    place(s, a, 0, 4 * S);
    place(s, b, 4 * S, 2 * S);
    let word = |text: &str, x: i64, y: i64| Word { text: text.into(), start: Tick(x), end: Tick(y), speaker: None, confidence: 1.0 };
    // "money" ends 10 ms after the cut at 4.0 s (less than half a 30 fps frame); "prices" follows at once.
    let words = vec![word("money", 3 * S, 4 * S + S / 100), word("prices", 4 * S + S / 100, 4 * S + S / 2)];
    let transcript = Transcript { language: "en".into(), source: "manual".into(), speakers: vec![], words };
    Arc::make_mut(&mut s.project).transcripts.insert(assembly_project::ItemId(a), Arc::new(transcript));
    save(&mut f);
    let done = check(&mut f, json!({"check_picture":false,"check_loudness":false,"check_clipping":false}));
    let found = kinds(&done["waiting"][0]["preview"]["proposal"]);
    assert!(!found.iter().any(|k| k == "cut_in_word"), "{found:?}");
}

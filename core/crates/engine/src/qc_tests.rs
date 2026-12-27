//! `file.exportStills`, `qc.motion`, `qc.sequence` (qc.rs): one test per check.
use std::sync::Arc;

use assembly_project::{ItemId, Transcript, Word};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::Session;

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

fn approved(s: &mut Session, name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("fc-qc-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let d = std::fs::canonicalize(d).unwrap();
    s.prefs.media.approved_import_folders.push(d.to_string_lossy().into_owned());
    d
}

/// The findings without their `[fix id]` prefix.
fn lines(v: &Value) -> Vec<String> {
    raw(v).iter().map(|f| f.split_once("] ").filter(|_| f.starts_with('[')).map_or(f.clone(), |(_, l)| l.to_string())).collect()
}

fn raw(v: &Value) -> Vec<String> {
    v["findings"].as_array().unwrap().iter().map(|f| f.as_str().unwrap().to_string()).collect()
}

fn secs(x: f64) -> Tick {
    Tick::from_seconds_f64(x)
}

fn seq_mut(s: &mut Session) -> &mut assembly_project::Sequence {
    let id = s.state.active_sequence.unwrap();
    Arc::make_mut(&mut s.project).sequence_mut(id).unwrap()
}

/// A saved project in an approved folder; stills go to its Stills folder.
fn saved(s: &mut Session, name: &str) -> std::path::PathBuf {
    let project = approved(s, name);
    s.path = Some(project.join("p.assembly").to_string_lossy().into_owned());
    project.join("Stills")
}

#[test]
fn export_stills_writes_stills_and_a_sheet_and_returns_paths_only() {
    let mut s = demo();
    let dir = saved(&mut s, "stills");
    let playhead = s.playhead();
    let r = s.execute("file.exportStills", json!({"times": [1.0, 2.0, 3.0], "name": "Look"})).unwrap();
    let stills = r["stills"].as_array().unwrap();
    assert_eq!(stills.len(), 3);
    for st in stills {
        let path = st["path"].as_str().unwrap();
        assert!(path.starts_with(dir.to_str().unwrap()), "{path}");
        assert_eq!(&std::fs::read(path).unwrap()[..8], b"\x89PNG\r\n\x1a\n");
    }
    assert_eq!(r["size"], json!([480, 270]), "small by default");
    assert_eq!(r["sheet"]["grid"], json!([3, 1]));
    let sheet = image::open(r["sheet"]["path"].as_str().unwrap()).unwrap();
    assert_eq!((sheet.width(), sheet.height()), (3 * 320 + 2 * 4, 180), "small cells, whatever the still size");
    assert!(r["note"].as_str().unwrap().contains("not shown"), "{r}");
    assert!(r.to_string().len() < 1000, "paths only, no pixels: {r}");
    assert_eq!(s.playhead(), playhead, "the playhead stays put");
    // Markers, a size, no sheet.
    let n = s.active_sequence().unwrap().markers.len();
    let r = s.execute("file.exportStills", json!({"markers": true, "size": 160, "sheet": false})).unwrap();
    assert_eq!((r["stills"].as_array().unwrap().len(), r["size"][0].as_u64()), (n, Some(160)));
    assert!(r.get("sheet").is_none());
    // A size wider than the sequence: its full width, said in the reply (not an error).
    let sw = u64::from(s.active_sequence().unwrap().settings.width);
    let r = s.execute("file.exportStills", json!({"times": [1.0], "size": sw + 500, "sheet": false})).unwrap();
    assert_eq!(r["size"][0].as_u64(), Some(sw), "{r}");
    assert!(r["sized"].as_str().is_some_and(|n| n.contains("wider than the sequence")), "{r}");
}

/// A time between two frames gives the still of the frame the playhead and the Program monitor show there
/// (the one starting at or before it), not an in-between moment no export has: here an opacity ramp over
/// two frames is 30 % further along 0.6 frame later.
#[test]
fn export_stills_between_frames_shows_the_frame_the_playhead_shows() {
    let mut s = demo();
    let dir = saved(&mut s, "subframe");
    let rate = s.active_sequence().unwrap().settings.frame_rate;
    let (c, start) = {
        let it = &s.active_sequence().unwrap().video_tracks[0].items[1];
        (it.id.0, it.start)
    };
    let f = rate.frame_at(start) + 4;
    s.execute("effects.toggleAnimation", json!({"clip": c, "effect": "opacity", "param": "opacity"})).unwrap();
    for (frame, value) in [(f, 0.0), (f + 2, 100.0)] {
        s.execute("playhead.set", json!({"time": rate.tick_of(frame).0})).unwrap();
        s.execute("effects.setParam", json!({"clip": c, "effect": "opacity", "param": "opacity", "value": value})).unwrap();
    }
    let frame_start = rate.tick_of(f + 1).seconds();
    let between = frame_start + 0.6 / rate.as_f64();
    s.execute("playhead.set", json!({"seconds": between})).unwrap();
    assert_eq!(s.playhead(), rate.tick_of(f + 1), "the playhead shows the frame that starts before the time");
    let pixels = |s: &mut Session, t: f64, name: &str| {
        let r = s.execute("file.exportStills", json!({"times": [t], "size": 160, "sheet": false, "pattern": name})).unwrap();
        image::open(r["stills"][0]["path"].as_str().unwrap()).unwrap().to_rgba8().into_raw()
    };
    let at_start = pixels(&mut s, frame_start, "start.png");
    let between_frames = pixels(&mut s, between, "between.png");
    assert!(dir.join("between.png").is_file());
    assert!(at_start == between_frames, "a still between frames shows the frame that starts before it");
}

/// `sequences`: the same moments of several sequences on one sheet, one row each (one look for many shorts).
#[test]
fn export_stills_puts_several_sequences_on_one_sheet() {
    let mut s = demo();
    saved(&mut s, "multi");
    let first = s.state.active_sequence.unwrap().0;
    let item = s.active_sequence().unwrap().video_tracks[0].items[0].item.0;
    let second = s.execute("sequence.makeShort", json!({"item": item, "start": 0, "end": 3, "captions": false})).unwrap()["sequence"].as_u64().unwrap();
    assert_eq!(s.state.active_sequence.unwrap().0, second);
    let r = s.execute("file.exportStills", json!({"sequences": [first, second], "times": [0.5, 1.0, 1.5], "name": "Both"})).unwrap();
    assert_eq!(r["stills"].as_array().unwrap().len(), 6, "{r}");
    assert_eq!(r["sheet"]["grid"], json!([3, 2]), "one row per sequence");
    assert!(r["stills"][3]["path"].as_str().unwrap().contains("Both-2-"), "{r}");
    // The 9:16 row fits the 16:9 cells (480x270) instead of padding every cell to 480x480.
    let png = std::fs::read(r["sheet"]["path"].as_str().unwrap()).unwrap();
    let dim = |o: usize| u32::from_be_bytes(png[o..o + 4].try_into().unwrap());
    assert_eq!((dim(16), dim(20)), (3 * 320 + 2 * 4, 2 * 180 + 4), "sheet size");
    assert_eq!(s.state.active_sequence.unwrap().0, second, "the active sequence stays");
    let err = |s: &mut Session, p: Value| s.execute("file.exportStills", p).unwrap_err().to_string();
    assert!(err(&mut s, json!({"sequences": [first, 999_999], "times": [0.5]})).contains("not a sequence"));
    assert!(err(&mut s, json!({"sequences": [], "times": [0.5]})).contains("1-16"));
    assert!(err(&mut s, json!({"sequences": [first, second], "times": (0..33).map(|i| f64::from(i) * 0.01).collect::<Vec<_>>()})).contains("give 1-64"));
}

/// Inline (the in-app Chat): the sheet comes back as one image, sized to what the AI sees, and nothing is written.
#[test]
fn export_stills_inline_returns_the_sheet_as_an_image_and_writes_nothing() {
    let mut s = demo();
    let times: Vec<f64> = (1..=9).map(f64::from).collect();
    let r = s.execute("file.exportStills", json!({"times": times, "inline": true})).unwrap();
    assert_eq!(r["image"]["media_type"], "image/png");
    assert_eq!(r["sheet"]["grid"], json!([3, 3]));
    assert!(r.get("stills").is_none() && r["sheet"].get("path").is_none(), "{}", r["sheet"]);
    assert!(r["size"][0].as_u64().unwrap() * 3 <= 1568, "{}", r["size"]);
    let one = s.execute("file.exportStills", json!({"times": [1.0], "inline": true})).unwrap();
    assert!(one["image"]["data"].as_str().is_some_and(|d| !d.is_empty()));
}

#[test]
fn export_stills_writes_only_inside_approved_folders() {
    let mut s = demo();
    let err = |s: &mut Session, p: Value| s.execute("file.exportStills", p).unwrap_err().to_string();
    assert!(err(&mut s, json!({"times": [1.0]})).contains("save the project first"));
    let stills = saved(&mut s, "bounds");
    assert!(err(&mut s, json!({"times": [9999.0]})).contains("past the end"));
    assert!(err(&mut s, json!({})).contains("give 1-64"));
    // dir outside every approved folder: refused, and no folder is made there.
    let outside = std::env::temp_dir().join(format!("fc-qc-{}-outside", std::process::id()));
    let _ = std::fs::remove_dir_all(&outside);
    assert!(err(&mut s, json!({"times": [1.0], "dir": outside.join("deep").to_string_lossy()})).contains("outside the approved"));
    assert!(!outside.exists(), "nothing made outside");
    assert!(err(&mut s, json!({"times": [1.0], "dir": "a/../../x"})).contains("`..`"));
    // Patterns name one plain .png each.
    for (bad, why) in [("t.png", "both be"), ("{s}.jpg", "ending in .png"), ("../{s}.png", "plain file name"), ("{when}.png", "unknown {when}")] {
        assert!(err(&mut s, json!({"times": [1.0, 2.0], "pattern": bad})).contains(why), "{bad}");
    }
    assert!(!stills.join("t.png").exists(), "a refused call writes nothing");
}

/// `dir` + `pattern`: the caller's folder (made if missing, relative to the project) and file names.
#[test]
fn export_stills_writes_to_a_chosen_folder_with_a_name_pattern() {
    let mut s = demo();
    let stills = saved(&mut s, "pattern");
    let r = s.execute("file.exportStills", json!({"times": [1.5, 3.0], "dir": "out/stills", "pattern": "t{s:05.1f}.png", "sheet": false})).unwrap();
    let out = stills.parent().unwrap().join("out/stills");
    let paths: Vec<_> = r["stills"].as_array().unwrap().iter().map(|x| std::path::PathBuf::from(x["path"].as_str().unwrap())).collect();
    assert_eq!(paths, [out.join("t001.5.png"), out.join("t003.0.png")], "{r}");
    assert!(paths.iter().all(|p| std::fs::read(p).unwrap().starts_with(b"\x89PNG")));
    // Absolute dir, numbers, the sheet beside them; the default stays <project>/Stills.
    let r =
        s.execute("file.exportStills", json!({"times": [1.0, 2.0], "dir": out.to_string_lossy(), "pattern": "{name}_{i:02}_{s}.png", "name": "Look"})).unwrap();
    assert_eq!(r["stills"][1]["path"].as_str().unwrap(), out.join("Look_02_2.00.png").to_string_lossy());
    assert_eq!(r["sheet"]["path"].as_str().unwrap(), out.join("Look-sheet.png").to_string_lossy());
    let r = s.execute("file.exportStills", json!({"times": [1.0]})).unwrap();
    assert!(r["stills"][0]["path"].as_str().unwrap().starts_with(stills.to_str().unwrap()), "{r}");
}

/// A project opened by a relative path (MCP `file.open {path: "proj/p.assembly"}` keeps it as given):
/// stills still go to its folder, by default and with a relative `dir`.
#[test]
fn export_stills_works_for_a_project_opened_by_a_relative_path() {
    let mut s = demo();
    let rel = format!("fc-qc-rel-{}", std::process::id());
    let folder = std::fs::canonicalize(".").unwrap().join(&rel);
    std::fs::create_dir_all(&folder).unwrap();
    s.path = Some(format!("{rel}/p.assembly"));
    let a = s.execute("file.exportStills", json!({"times": [1.0], "sheet": false}));
    let b = s.execute("file.exportStills", json!({"times": [1.0], "sheet": false, "dir": "out"}));
    let _ = std::fs::remove_dir_all(&folder);
    let (a, b) = (a.unwrap(), b.unwrap());
    assert!(a["stills"][0]["path"].as_str().unwrap().starts_with(folder.join("Stills").to_str().unwrap()), "{a}");
    assert!(b["stills"][0]["path"].as_str().unwrap().starts_with(folder.join("out").to_str().unwrap()), "{b}");
}

#[test]
fn qc_sequence_reports_gaps_overlaps_and_black_frames() {
    let mut s = demo();
    let q = seq_mut(&mut s);
    // Push the last V1 clip 2 s later (a gap), and drop V2's overlay onto V1's first clip.
    let last = q.video_tracks[0].items.last_mut().unwrap();
    last.start += secs(2.0);
    let end = last.end();
    let mut over = q.video_tracks[0].items[0].clone();
    over.id = assembly_project::ClipId(777);
    over.name = "Dupe".into();
    over.start += secs(0.5);
    q.video_tracks[0].items.insert(1, over);
    let r = s.execute("qc.sequence", json!({})).unwrap();
    let f = lines(&r);
    assert!(f.iter().any(|l| l.starts_with("Timeline @") && l.contains("gap with no video")), "{f:?}");
    assert!(f.iter().any(|l| l.starts_with("V1 \"Dupe\"") && l.contains("overlaps")), "{f:?}");
    // V1 and V2 switched off: the program is black; the range keeps it to two seconds.
    for t in &mut seq_mut(&mut s).video_tracks {
        t.enabled = false;
    }
    let f = lines(&s.execute("qc.sequence", json!({"from": 1.0, "to": 3.0})).unwrap());
    assert!(f.iter().any(|l| l.starts_with("Program @1.00s: black frames")), "{f:?}");
    assert!(s.execute("qc.sequence", json!({"from": 3.0, "to": 1.0})).is_err());
    let _ = end;
}

/// An empty sequence says so, not "the range is empty" about a range nobody gave.
#[test]
fn qc_sequence_on_an_empty_sequence_says_it_is_empty() {
    let mut s = demo();
    s.execute("file.newSequence", json!({"name": "Main", "width": 320, "height": 180, "fps": 30, "video": 1, "audio": 1})).unwrap();
    let e = s.execute("qc.sequence", json!({"compact": true})).unwrap_err().to_string();
    assert!(e.contains("the sequence is empty") && !e.contains("from must be before to"), "{e}");
}

#[test]
fn qc_sequence_reports_audio_clipping_and_silence() {
    let mut s = demo();
    for t in &mut seq_mut(&mut s).audio_tracks {
        t.volume_db = 40.0;
    }
    let f = lines(&s.execute("qc.sequence", json!({"from": 1.0, "to": 3.0})).unwrap());
    assert!(
        f.iter().any(|l| l.starts_with("Mix @") && l.contains("audio clips") && l.contains("mixer.addInsert") && l.contains("hard_limiter")),
        "the fix names the call: {f:?}"
    );
    for t in &mut seq_mut(&mut s).audio_tracks {
        t.muted = true;
    }
    let f = lines(&s.execute("qc.sequence", json!({"from": 1.0, "to": 4.0})).unwrap());
    assert!(f.iter().any(|l| l.starts_with("Mix @1.00s: 3.0s of silence")), "{f:?}");
}

#[test]
fn qc_sequence_reports_overlapping_captions() {
    let mut s = demo();
    s.execute("captions.newTrack", json!({})).unwrap();
    s.execute("captions.newTrack", json!({})).unwrap();
    s.execute("captions.add", json!({"track": "C1", "seconds": 1.0, "durationSeconds": 2.0, "text": "Hello there"})).unwrap();
    s.execute("captions.add", json!({"track": "C2", "seconds": 2.0, "durationSeconds": 2.0, "text": "Hola"})).unwrap();
    let f = lines(&s.execute("qc.sequence", json!({})).unwrap());
    assert!(f.iter().any(|l| l.starts_with("C1 caption \"Hello there\" @1.96s: overlaps C2 caption \"Hola\" for 1.00s")), "{f:?}");
}

#[test]
fn qc_sequence_reports_a_cut_in_the_middle_of_a_word() {
    let mut s = demo();
    let a = s.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let out_src = a.source_in + a.duration;
    // One word straddles the clip's end by 0.2 s each side, one sits well inside.
    let words = vec![Word::new("inside", a.source_in + secs(0.2), a.source_in + secs(0.5)), Word::new("example", out_src - secs(0.2), out_src + secs(0.2))];
    Arc::make_mut(&mut s.project).transcripts.insert(a.item, Arc::new(Transcript { words, ..Default::default() }));
    let f = lines(&s.execute("qc.sequence", json!({})).unwrap());
    let want =
        format!("A1 \"{}\" @{:.2}s: cut mid-word \"example\" at its end; move the edit to {:.2}s", a.name, a.end().seconds(), (a.end() - secs(0.2)).seconds());
    assert!(f.iter().any(|l| l.starts_with(&want)), "{want}\n{f:?}");
    assert!(!f.iter().any(|l| l.contains("\"inside\"")), "{f:?}");
}

fn graphic(s: &mut Session, commands: Value) -> ItemId {
    let r = s.execute("podcast.graphic.new", json!({"time": 0, "duration": 2, "commands": commands})).unwrap();
    ItemId(r["item"].as_u64().unwrap())
}

#[test]
fn qc_motion_checks_a_graphic_on_the_program_and_against_markers() {
    let mut s = demo();
    let (w, h) = {
        let q = s.active_sequence().unwrap();
        (f64::from(q.settings.width), f64::from(q.settings.height))
    };
    let item = graphic(&mut s, json!([{"id": "layer.newText", "params": {"text": "Way out", "size": 80, "fill": [1, 1, 1], "position": [w * 3.0, h / 2.0]}}]));
    let r = s.execute("qc.motion", json!({"item": item.0})).unwrap();
    let f = lines(&r);
    assert!(f.iter().any(|l| l.starts_with("Way out @0.00s: text is off-frame")), "{f:?}");
    assert_eq!(r["times"], "composition seconds");
    assert!(r["clip"].is_u64() && r["clipStart"].as_f64() == Some(0.0), "{r}");
    // Contrast is measured on the program frame: black text over the shots is legible or not by what's under it.
    let item = graphic(&mut s, json!([{"id": "layer.newText", "params": {"text": "Fine", "size": 120, "fill": [1, 1, 1], "position": [w / 2.0, h / 2.0]}}]));
    let f = lines(&s.execute("qc.motion", json!({"item": item.0, "times": [1.0]})).unwrap());
    assert!(!f.iter().any(|l| l.contains("off-frame") || l.contains("title-safe")), "{f:?}");
    // White text is low contrast over the fixture's bright shot (over black alone it would be 21:1).
    assert!(f.iter().any(|l| l.starts_with("Fine @1.00s: low contrast")), "{f:?}");
    // A sequence marker 0.3 s before the graphic's first key is a missed cue.
    s.execute(
        "podcast.graphic.command",
        json!({"item": item.0, "commands": [{"id": "prop.addKey", "params": {"layer": 1, "path": "transform/opacity", "time": 1.3, "value": 100}}]}),
    )
    .unwrap();
    let q = seq_mut(&mut s);
    let mut m = q.markers[0].clone();
    (m.start, m.duration, m.name) = (secs(1.0), Tick::ZERO, "Beat".into());
    q.markers = vec![m];
    // Only when asked: podcast markers are mostly chapters and notes.
    let f = lines(&s.execute("qc.motion", json!({"item": item.0})).unwrap());
    assert!(!f.iter().any(|l| l.contains("Beat")), "{f:?}");
    let f = lines(&s.execute("qc.motion", json!({"item": item.0, "markers": true})).unwrap());
    assert!(f.iter().any(|l| l.contains("cue \"Beat\" at 1.00s is missed by 0.29s (late)")), "{f:?}");
    assert!(s.execute("qc.motion", json!({"item": 999_999})).is_err());
}

/// A clip trimmed shorter than its composition: only the part that plays is checked (the rest has no graphic on
/// the program frame, so its contrast and layout would be false findings).
#[test]
fn qc_motion_checks_only_the_part_a_trimmed_clip_plays() {
    let mut s = demo();
    let w = f64::from(s.active_sequence().unwrap().settings.width);
    // "Later" waits off-frame until composition 1 s, then cuts in: its off-frame wait is trimmed off.
    let item = graphic(
        &mut s,
        json!([
            {"id": "layer.newText", "params": {"text": "Fine", "size": 120, "fill": [1, 1, 1], "position": [w / 2.0, 300]}},
            {"id": "layer.newText", "params": {"text": "Later", "size": 120, "fill": [1, 1, 1], "position": [w * 3.0, 600]}}
        ]),
    );
    let key = |t: f64, x: f64| json!({"id": "prop.addKey", "params": {"layer": 1, "path": "transform/position", "time": t, "value": [x, 600]}});
    s.execute("podcast.graphic.command", json!({"item": item.0, "commands": [key(0.96, w * 3.0), key(1.0, w / 2.0)]})).unwrap();
    let q = seq_mut(&mut s);
    let c = q.video_tracks.iter_mut().flat_map(|t| &mut t.items).find(|c| c.item == item).unwrap();
    (c.source_in, c.duration) = (secs(1.0), secs(1.0));
    let r = s.execute("qc.motion", json!({"item": item.0})).unwrap();
    let f = lines(&r);
    let at = |l: &str| l.split(" @").nth(1).and_then(|t| t.split('s').next()).and_then(|t| t.parse::<f64>().ok()).unwrap();
    assert!(f.iter().all(|l| at(l) >= 1.0), "only composition 1-2 s plays: {f:?}");
    assert_eq!(r["clipStart"].as_f64(), Some(-1.0), "{r}");
}

/// `layout: true`: what is on screen as text at the asked times (or 3 moments over the part that plays).
#[test]
fn qc_motion_layout_describes_the_screen_in_text() {
    let mut s = demo();
    let item = graphic(
        &mut s,
        json!([{"id": "layer.newText", "params": {"name": "Headline", "text": "Hello there", "size": 100, "fill": [1, 1, 1], "position": [960, 540]}}]),
    );
    let r = s.execute("qc.motion", json!({"item": item.0, "times": [0.5, 1.5], "layout": true})).unwrap();
    let l: Vec<&str> = r["layout"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert_eq!(l.len(), 2, "{r}");
    assert!(l[0].starts_with("@0.50s: Headline [") && l[0].ends_with("100% \"Hello there\""), "{l:?}");
    assert_eq!(s.execute("qc.motion", json!({"item": item.0, "layout": true})).unwrap()["layout"].as_array().unwrap().len(), 3);
    assert!(r.to_string().len() < 1000, "cheap: {r}");
}

/// The assistant may run all three without asking: they are vetted reads (look), never outward exports.
#[test]
fn stills_and_checks_are_reads_for_the_assistant() {
    for id in ["file.exportStills", "qc.motion", "qc.review", "qc.sequence"] {
        assert_eq!((crate::podcast_assistant::risk::command_risk(id), crate::podcast_assistant::kinds::kind(id)), ("read", Some("look")), "{id}");
    }
}

/// Footage that should move but repeats the same picture (a stuck decoder) is a frozen frame; the same
/// picture from a generator or still is not.
#[test]
fn qc_sequence_reports_frozen_movie_footage() {
    let mut s = demo();
    let matte = s.project.items.iter().find(|(_, i)| i.name == "Color Matte").map(|(id, _)| *id).unwrap();
    let q = seq_mut(&mut s);
    for t in q.video_tracks.iter_mut().skip(1) {
        t.enabled = false;
    }
    let c = &mut q.video_tracks[0].items[0];
    c.item = matte;
    let (start, name) = (c.start, c.name.clone());
    let range = json!({"from": start.seconds() + 1.0, "to": start.seconds() + 4.0});
    let f = lines(&s.execute("qc.sequence", range.clone()).unwrap());
    assert!(!f.iter().any(|l| l.contains("frozen")), "a generator may hold still: {f:?}");
    if let Some(assembly_project::ItemKind::Media(m)) = Arc::make_mut(&mut s.project).item_mut(matte).map(|i| &mut i.kind) {
        m.info.kind = assembly_media::MediaKind::Movie;
    }
    let f = lines(&s.execute("qc.sequence", range).unwrap());
    let want = format!("V1 \"{name}\" @{:.2}s: frozen picture until about", start.seconds() + 1.0);
    assert!(f.iter().any(|l| l.starts_with(&want) && l.contains("clip.frameHold")), "{want}\n{f:?}");
}

#[test]
fn qc_sequence_reports_captions_off_their_spoken_word() {
    let mut s = demo();
    let f = s.execute("qc.sequence", json!({"from": 1.0, "to": 2.0})).unwrap();
    assert!(f["skipped"][0].as_str().unwrap().contains("no transcript"), "{f}");
    let a = s.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let at = |x: f64| a.source_in + secs(x);
    let words = vec![Word::new("Hello", at(1.0), at(1.4)), Word::new("there", at(1.4), at(1.8)), Word::new("again", at(3.0), at(3.4))];
    Arc::make_mut(&mut s.project).transcripts.insert(a.item, Arc::new(Transcript { words, ..Default::default() }));
    let tl = |x: f64| (a.start + secs(x)).seconds();
    s.execute("captions.newTrack", json!({})).unwrap();
    s.execute("captions.add", json!({"track": "C1", "seconds": tl(1.6), "durationSeconds": 1.0, "text": "Hello, there"})).unwrap();
    s.execute("captions.add", json!({"track": "C1", "seconds": tl(3.0), "durationSeconds": 0.5, "text": "again"})).unwrap();
    // a word-highlight caption starts on its bold word, not its first word: on time
    s.execute("captions.add", json!({"track": "C1", "seconds": tl(1.4), "durationSeconds": 0.1, "text": "Hello <b>there</b>"})).unwrap();
    let r = s.execute("qc.sequence", json!({})).unwrap();
    let f = lines(&r);
    assert!(r.get("skipped").is_none(), "{r}");
    let late: Vec<&String> = f.iter().filter(|l| l.contains("the spoken")).collect();
    assert_eq!(late.len(), 1, "only the late one: {f:?}");
    assert!(late[0].starts_with("C1 caption \"Hello, there\"") && late[0].contains("after the spoken \"Hello\""), "{late:?}");
    assert!(raw(&r).iter().any(|l| l.starts_with("[captime-")), "qc.fix retimes it: {r}");
}

#[test]
fn qc_sequence_checks_integrated_loudness_against_a_target() {
    let mut s = demo();
    let range = |l: Value| json!({"from": 1.0, "to": 5.0, "loudness": l});
    let f = lines(&s.execute("qc.sequence", range(json!(-5.0))).unwrap());
    let line = f.iter().find(|l| l.contains("integrated loudness")).unwrap_or_else(|| panic!("{f:?}"));
    assert!(line.contains("your target -5 LUFS") && line.contains("mixer.setStrip {strip: \"Mix\", volumeDb: "), "{line}");
    let lufs: f64 = line.split("integrated loudness ").nth(1).and_then(|x| x.split(' ').next()).and_then(|x| x.parse().ok()).unwrap();
    let f = lines(&s.execute("qc.sequence", range(json!(lufs.round()))).unwrap());
    assert!(!f.iter().any(|l| l.contains("integrated loudness")), "on target: {f:?}");
    for off in [json!(false), Value::Null] {
        let f = lines(&s.execute("qc.sequence", range(off)).unwrap());
        assert!(!f.iter().any(|l| l.contains("integrated loudness")), "off unless asked: {f:?}");
    }
    assert!(s.execute("qc.sequence", range(json!("radio"))).is_err());
}

/// qc reads true peak as the export delivers it (through the export's -1 dBTP output ceiling): a mix whose
/// own peaks sit between -1 and 0 dBTP is not called "over -1 dBTP", because no export of it is.
#[test]
fn qc_sequence_reads_true_peak_through_the_export_ceiling() {
    let mut s = demo();
    let tp = |s: &mut Session| s.execute("audio.levels", json!({})).unwrap()["mix"]["truePeakDbtp"].as_f64().unwrap();
    let gain = -0.5 - tp(&mut s);
    for t in &mut seq_mut(&mut s).audio_tracks {
        t.volume_db += gain;
    }
    let hot = tp(&mut s);
    // the mix itself now peaks at about -0.5 dBTP; audio.levels reads it as exported, through the ceiling
    assert!(hot <= -1.0, "audio.levels reads the mix through the export ceiling: {hot} dBTP");
    let f = lines(&s.execute("qc.sequence", json!({"loudness": "online"})).unwrap());
    assert!(!f.iter().any(|l| l.contains("true peak") || l.contains("audio clips")), "{f:?}");
}

/// docs audit 12-27: a mix raised to -14 LUFS has samples over 0 before the export's ceiling; `check loudness=online`
/// listed 33 "audio clips" moments and a limiter for a file that measured -1.5 dBTP. The exported WAV is the judge.
#[test]
fn qc_sequence_with_loudness_reports_no_clipping_the_exported_sound_does_not_have() {
    let mut s = demo();
    s.execute("audio.levels", json!({"loudness": -14})).unwrap();
    for t in &mut seq_mut(&mut s).audio_tracks {
        t.volume_db += 12.0;
    }
    let plain = lines(&s.execute("qc.sequence", json!({})).unwrap());
    assert!(plain.iter().any(|l| l.contains("audio clips")), "the mix itself runs over 0: {plain:?}");
    let f = lines(&s.execute("qc.sequence", json!({"loudness": "online"})).unwrap());
    assert!(!f.iter().any(|l| l.contains("audio clips") || l.contains("true peak")), "{f:?}");
    assert!(f.iter().any(|l| l.contains("integrated loudness")), "too loud is still said: {f:?}");
    let tp = s.execute("audio.levels", json!({})).unwrap()["mix"]["truePeakDbtp"].as_f64().unwrap();
    assert!(tp <= -1.0, "{tp}");
}

#[test]
fn compact_replies_drop_hints_and_cap_the_list() {
    let mut s = demo();
    for t in &mut seq_mut(&mut s).video_tracks {
        t.enabled = false;
    }
    let f = lines(&s.execute("qc.sequence", json!({"from": 1.0, "to": 3.0, "compact": true})).unwrap());
    assert!(f.iter().any(|l| l == "Program @1.00s: black frames until about 3.00s"), "{f:?}");
    assert!(f.iter().all(|l| !l.contains("; ")), "{f:?}");
    assert!(s.execute("qc.sequence", json!({"compact": "yes"})).is_err());
    let item = graphic(&mut s, json!([{"id": "layer.newText", "params": {"text": "Hi", "size": 80, "fill": [1, 1, 1], "position": [960, 540]}}]));
    let r = s.execute("qc.motion", json!({"item": item.0, "compact": true, "safe": "short"})).unwrap();
    assert_eq!(r["safe"], "short");
    assert_eq!(s.execute("qc.motion", json!({"item": item.0})).unwrap()["safe"], "title", "16:9 defaults to title-safe");
}

/// `stills: false`: one contact sheet file and its times, no per-time stills (one look, one file).
#[test]
fn export_stills_can_write_only_the_contact_sheet() {
    let mut s = demo();
    let dir = saved(&mut s, "sheet-only");
    let r = s.execute("file.exportStills", json!({"times": [1.0, 2.0, 3.0], "name": "Only", "stills": false})).unwrap();
    assert!(r.get("stills").is_none(), "{r}");
    assert_eq!(r["times"], json!([1.0, 2.0, 3.0]));
    let sheet = r["sheet"]["path"].as_str().unwrap();
    assert!(std::path::Path::new(sheet).is_file());
    let files: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
    assert_eq!(files.len(), 1, "only the sheet is written");
    // One time still gives one sheet file.
    let r = s.execute("file.exportStills", json!({"times": [1.0], "name": "One", "stills": false})).unwrap();
    assert!(std::path::Path::new(r["sheet"]["path"].as_str().unwrap()).is_file(), "{r}");
    assert!(s.execute("file.exportStills", json!({"times": [1.0], "stills": "no"})).is_err());
}

fn clip_at(s: &Session, t: f64) -> u64 {
    let q = s.active_sequence().unwrap();
    q.video_tracks[0].items.iter().find(|c| c.start <= secs(t) && secs(t) < c.end()).unwrap().id.0
}

/// `times`: what is on screen at each time as one line of text, so an edit is checked without a look.
#[test]
fn qc_sequence_times_describe_each_frame_in_text() {
    let mut s = demo();
    let frame = |s: &mut Session, t: f64| {
        let r = s.execute("qc.sequence", json!({"times": [t], "from": 0.0, "to": 0.5})).unwrap();
        r["frames"][0].as_str().unwrap().to_string()
    };
    let f = frame(&mut s, 1.0);
    assert!(f.starts_with("@1.00s: V1 \""), "{f}");
    assert!(f.contains(" src ") && f.contains(" [") && (f.contains("fills frame") || f.contains("bars")), "{f}");
    let clip = clip_at(&s, 1.0);
    s.execute("effects.setParam", json!({"clip": clip, "effect": "motion", "param": "scale", "value": 50})).unwrap();
    s.execute("effects.apply", json!({"clips": [clip], "effect": "Gaussian Blur"})).unwrap();
    let f = frame(&mut s, 1.0);
    assert!(f.contains("smaller than frame") && f.contains("fx Gaussian Blur"), "{f}");
    s.execute("captions.newTrack", json!({})).unwrap();
    s.execute("captions.add", json!({"track": "C1", "seconds": 0.5, "durationSeconds": 2.0, "text": "Hello there"})).unwrap();
    let f = frame(&mut s, 1.0);
    assert!(f.contains("; C1 \"Hello there\" ["), "{f}");
    for t in &mut seq_mut(&mut s).video_tracks {
        t.enabled = false;
    }
    s.execute("captions.deleteTrack", json!({"track": "C1"})).unwrap();
    let f = frame(&mut s, 1.0);
    assert!(f.contains("no video") && f.contains("program frame is black"), "{f}");
    assert!(s.execute("qc.sequence", json!({"times": "1"})).is_err());
}

#[test]
fn qc_sequence_reports_flash_frames() {
    let mut s = demo();
    let q = seq_mut(&mut s);
    let fd = q.settings.frame_rate.frame_duration();
    let c = &mut q.video_tracks[0].items[0];
    c.duration = Tick(fd.0 * 2);
    let name = c.name.clone();
    let f = lines(&s.execute("qc.sequence", json!({})).unwrap());
    assert!(f.iter().any(|l| l.starts_with(&format!("V1 \"{name}\" @")) && l.contains("only 2 frames")), "{f:?}");
    let f = lines(&s.execute("qc.sequence", json!({"shortClipFrames": 0})).unwrap());
    assert!(!f.iter().any(|l| l.contains("frames on screen")), "{f:?}");
}

#[test]
fn qc_sequence_silence_length_is_a_param() {
    let mut s = demo();
    for t in &mut seq_mut(&mut s).audio_tracks {
        t.muted = true;
    }
    let f = lines(&s.execute("qc.sequence", json!({"from": 1.0, "to": 4.0, "silenceSeconds": 5})).unwrap());
    assert!(!f.iter().any(|l| l.contains("of silence")), "{f:?}");
    let f = lines(&s.execute("qc.sequence", json!({"from": 1.0, "to": 4.0, "silenceSeconds": 1})).unwrap());
    assert!(f.iter().any(|l| l.contains("3.0s of silence")), "{f:?}");
}

/// On a 9:16 frame, captions under the app's own interface are a finding (and named in `frames`).
#[test]
fn qc_sequence_reports_captions_in_the_app_ui_zone_of_a_tall_frame() {
    let mut s = demo();
    s.execute("file.newSequence", json!({"name": "Tall", "width": 1080, "height": 1920, "fps": 30})).unwrap();
    s.execute("captions.newTrack", json!({})).unwrap();
    s.execute("captions.add", json!({"track": "C1", "seconds": 0.0, "durationSeconds": 2.0, "text": "Down at the bottom"})).unwrap();
    s.execute("captions.setStyle", json!({"track": "C1", "anchor": "bottom", "margin": 0.02, "size": 60})).unwrap();
    let r = s.execute("qc.sequence", json!({"times": [1.0]})).unwrap();
    let f = lines(&r);
    assert!(
        f.iter().any(|l| l.starts_with("C1 caption \"Down at the bottom\" @0.00s: 1 caption(s) run into the app's bars or the frame edge (bottom")),
        "{f:?}"
    );
    let fr = r["frames"][0].as_str().unwrap();
    assert!(fr.contains("in the app UI zone (bottom"), "{fr}");
    s.execute("captions.setStyle", json!({"track": "C1", "anchor": "middle"})).unwrap();
    let f = lines(&s.execute("qc.sequence", json!({})).unwrap());
    assert!(!f.iter().any(|l| l.contains("app's bars")), "{f:?}");
}

/// A tall frame: captions that read small, captions in two-word fragments, and pictures with black bars are
/// findings; the default social captions are none of these.
#[test]
fn qc_sequence_reports_small_fragment_captions_and_bars_on_a_tall_frame() {
    let mut s = demo();
    let item = s.active_sequence().unwrap().video_tracks[0].items[0].item.0;
    s.execute("file.newSequence", json!({"name": "Tall", "width": 1080, "height": 1920, "fps": 30})).unwrap();
    s.execute("timeline.place", json!({"item": item, "track": "V1", "seconds": 0, "fit": "fit"})).unwrap();
    s.execute("captions.newTrack", json!({})).unwrap();
    for i in 0..8 {
        s.execute("captions.add", json!({"track": "C1", "seconds": f64::from(i) * 0.5, "durationSeconds": 0.5, "text": format!("two words{i}")})).unwrap();
    }
    s.execute("captions.setStyle", json!({"track": "C1", "size": 40, "anchor": "middle"})).unwrap();
    let f = lines(&s.execute("qc.sequence", json!({})).unwrap());
    assert!(f.iter().any(|l| l.starts_with("C1 captions: text is 3.7% of the frame height")), "{f:?}");
    assert!(f.iter().any(|l| l.starts_with("C1 captions: 2.0 words each")), "{f:?}");
    assert!(f.iter().any(|l| l.contains("black bars on the vertical frame") && l.contains("scale 177.8%")), "{f:?}");
    // The default social look is big enough, and stays clear of the app's bars.
    s.execute("captions.applyPreset", json!({"track": "C1", "preset": "vertical"})).unwrap();
    let f = lines(&s.execute("qc.sequence", json!({})).unwrap());
    assert!(!f.iter().any(|l| l.contains("of the frame height") || l.contains("app's bars")), "{f:?}");
}

/// A speaker the transcript names but no graphic names is a finding on a landscape edit.
#[test]
fn qc_sequence_reports_a_named_speaker_without_a_lower_third() {
    let mut s = demo();
    let audio = s.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let w = |t: &str, a: f64, b: f64| json!({"text": t, "start": ((audio.source_in.seconds() + a) * 254016000000.0) as i64, "end": ((audio.source_in.seconds() + b) * 254016000000.0) as i64, "speaker": 0});
    s.execute(
        "transcript.set",
        json!({"item": audio.item.0, "transcript": {"language": "en", "speakers": [{"name": "Maya Chen"}], "words": [w("hello", 1.0, 1.5)]}}),
    )
    .unwrap();
    // a hint, not a problem: counted under `optional`, listed with `all`
    let r = s.execute("qc.sequence", json!({"all": true})).unwrap();
    let o: Vec<&str> = r["optional"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(o.iter().any(|l| l.starts_with("Maya Chen @") && l.contains("lower third") && !l.contains("graphics.make")), "{r}");
    assert!(!lines(&r).iter().any(|l| l.starts_with("Maya Chen @")), "{r}");
    s.execute("graphics.make.lowerThird", json!({"name": "Maya Chen", "start": 0.5, "style": "auto"})).unwrap();
    let r = s.execute("qc.sequence", json!({"all": true})).unwrap();
    assert!(!r["optional"].to_string().contains("Maya Chen @"), "{r}");
}

#[test]
fn captions_list_compact_is_rows_in_seconds() {
    let mut s = demo();
    s.execute("captions.newTrack", json!({})).unwrap();
    s.execute("captions.add", json!({"track": "C1", "seconds": 1.0, "durationSeconds": 2.0, "text": "Hello there"})).unwrap();
    let full = s.execute("captions.list", json!({})).unwrap();
    let r = s.execute("captions.list", json!({"compact": true})).unwrap();
    let row = &r["tracks"][0]["captions"][0];
    assert_eq!(row[3], "Hello there", "{r}");
    assert_eq!(r["tracks"][0]["label"], "C1");
    assert!(row[1].as_f64().unwrap() > 0.9 && row[2].as_f64().unwrap() > 2.9, "{r}");
    assert!(r.get("selection").is_none());
    assert!(r.to_string().len() < full.to_string().len(), "{r} vs {full}");
    assert!(s.execute("captions.list", json!({"compact": "yes"})).is_err());
}

/// `again: true` redoes the last stills request of the sequence (remembered in the project, saved even
/// without --save when the project was otherwise unchanged), with extra times added.
#[test]
fn export_stills_again_redoes_the_remembered_request() {
    let mut s = demo();
    let dir = saved(&mut s, "again");
    assert!(s.execute("file.exportStills", json!({"again": true})).is_err(), "nothing remembered yet");
    let out = dir.parent().unwrap().join("out");
    s.execute("file.exportStills", json!({"times": [1.0, 2.0], "dir": out.to_string_lossy(), "pattern": "t{s:05.1f}.png", "size": 160, "sheet": false}))
        .unwrap();
    assert!(!s.is_dirty(), "the memory was saved with the clean project");
    // a one-frame check elsewhere does not replace the deliverables' request
    s.execute("file.exportStills", json!({"times": [0.5], "dir": dir.to_string_lossy(), "sheet": false})).unwrap();
    let mut r = Session::default();
    r.prefs.media.approved_import_folders = s.prefs.media.approved_import_folders.clone();
    r.execute("file.open", json!({"path": s.path.clone().unwrap()})).unwrap();
    std::fs::remove_dir_all(&out).unwrap();
    let again = r.execute("file.exportStills", json!({"again": true, "times": [3.0]})).unwrap();
    let names: Vec<String> = again["stills"].as_array().unwrap().iter().map(|x| x["path"].as_str().unwrap().rsplit('/').next().unwrap().to_string()).collect();
    assert_eq!(names, ["t001.0.png", "t002.0.png", "t003.0.png"], "{again}");
    assert_eq!(again["size"][0].as_u64(), Some(160));
    assert!(again.get("sheet").is_none());
    let sum = r.execute("project.summary", json!({})).unwrap();
    assert!(sum.to_string().contains("again: true"), "{sum}");
}

#[test]
fn frame_finish_flags_empty_and_dim_frames() {
    let px = |n: usize, f: &dyn Fn(usize) -> [u8; 4]| (0..n).flat_map(f).collect::<Vec<u8>>();
    // a dark frame with one small title: mostly empty
    let empty = px(10_000, &|i| if i < 200 { [255, 255, 255, 255] } else { [20, 20, 24, 255] });
    assert!(crate::qc::frame_finish(&empty, 100).is_some_and(|f| f.starts_with("frame mostly empty")));
    // a third of it covered by grey text on a dark ground: dim
    let dim = px(10_000, &|i| if i % 3 == 0 { [90, 90, 90, 255] } else { [20, 20, 24, 255] });
    assert!(crate::qc::frame_finish(&dim, 100).is_some_and(|f| f.starts_with("frame is dim")));
    // the same with white text: finished
    let ok = px(10_000, &|i| if i % 3 == 0 { [250, 250, 250, 255] } else { [20, 20, 24, 255] });
    assert_eq!(crate::qc::frame_finish(&ok, 100), None);
    assert_eq!(crate::qc::frame_finish(&px(100, &|_| [0, 0, 0, 255]), 10), None, "black frames are qc.sequence's");
    // a big number on a plain card: 3% of the pixels, but 10% of the frame tall (the size the advice asks for)
    let card = px(10_000, &|i| if (40..50).contains(&(i / 100)) && (35..65).contains(&(i % 100)) { [250, 250, 250, 255] } else { [20, 20, 24, 255] });
    assert_eq!(crate::qc::frame_finish(&card, 100), None);
    // the same few pixels as one thin line (2% tall): still mostly empty
    let line = px(10_000, &|i| if (40..42).contains(&(i / 100)) && (i % 100) < 75 { [250, 250, 250, 255] } else { [20, 20, 24, 255] });
    assert!(crate::qc::frame_finish(&line, 100).is_some_and(|f| f.starts_with("frame mostly empty")));
}

/// A full-frame title card on a plain background (a replayed stat card) is neither "mostly empty" nor "bars inside the
/// picture"; a card with only tiny text still is mostly empty, and footage letterboxed inside its picture still has bars.
#[test]
fn qc_review_does_not_call_a_full_frame_card_empty_or_letterboxed() {
    let card = |text_size: f64| {
        json!({"format": "appa-comp-spec-1", "root": "Stat card", "comps": {"Stat card": {"size": [1080, 1920], "fps": 30, "duration": 3, "layers": [
            {"name": "Number", "text": {"text": "2.4M", "size": text_size, "fill": "#3FCF8E", "justify": "center"}, "position": [540, 960]},
            {"name": "Background", "solid": {"color": "#101418", "size": [1080, 1920]}}
        ]}}})
    };
    let review = |text_size: f64| {
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"name": "Card", "width": 1080, "height": 1920, "fps": 30})).unwrap();
        s.execute("podcast.graphic.fromSpec", json!({"spec": card(text_size), "time": 0})).unwrap();
        let r = s.execute("qc.review", json!({})).unwrap();
        r["issues"].as_array().unwrap().iter().filter_map(Value::as_str).map(str::to_string).collect::<Vec<_>>()
    };
    let issues = review(220.0);
    assert!(!issues.iter().any(|l| l.contains("mostly empty") || l.contains("bars") || l.contains("black bands")), "{issues:?}");
    let issues = review(24.0);
    assert!(issues.iter().any(|l| l.contains("mostly empty")), "tiny text on a big card is still mostly empty: {issues:?}");
    // footage with bars in its own picture (cropped top and bottom, still filling the frame by its size)
    let mut s = demo();
    let clip = s.active_sequence().unwrap().video_tracks[0].items[0].id.0;
    s.execute("effects.apply", json!({"clips": [clip], "effect": "crop"})).unwrap();
    for side in ["top", "bottom"] {
        s.execute("effects.setParam", json!({"clip": clip, "effect": "crop", "param": side, "value": 20.0})).unwrap();
    }
    let r = s.execute("qc.review", json!({})).unwrap();
    assert!(r["issues"].to_string().contains("the picture has bars inside it (top/bottom"), "{r}");
}

#[test]
fn black_bands_find_letterboxed_footage_in_a_tall_frame() {
    let (w, h) = (10usize, 40usize);
    let frame = |row: &dyn Fn(usize) -> u8| (0..h).flat_map(|y| (0..w).flat_map(move |_| [row(y), row(y), row(y), 255])).collect::<Vec<u8>>();
    let letterboxed = frame(&|y| if (12..28).contains(&y) { 120 } else { 0 });
    assert!(crate::qc::black_bands(&letterboxed, w));
    assert!(!crate::qc::black_bands(&frame(&|_| 120), w), "a full picture");
    assert!(!crate::qc::black_bands(&frame(&|_| 0), w), "a black frame is reported as black, not banded");
}

/// The contact sheet is small by default: cells 320 px on the long side, the sheet at most 1280 wide.
#[test]
fn contact_sheet_grid_is_small_and_balanced() {
    use crate::qc::sheet_grid;
    assert_eq!(sheet_grid(6, 1, 9.0 / 16.0, 320), (3, (320.0, 180.0)), "16:9: 3 x 2");
    assert_eq!(sheet_grid(6, 1, 16.0 / 9.0, 320), (6, (180.0, 320.0)), "9:16: one row of 6");
    assert_eq!(sheet_grid(9, 1, 9.0 / 16.0, 320), (3, (320.0, 180.0)));
    assert_eq!(sheet_grid(1, 1, 9.0 / 16.0, 320).0, 1);
    for (n, rows, a, cell) in [(64, 1, 0.5625, 320), (16, 4, 0.5625, 320), (12, 2, 1.78, 640), (5, 1, 1.0, 1024)] {
        let (cols, (cw, _)) = sheet_grid(n, rows, a, cell);
        assert!(cols as f32 * cw + (cols as f32 - 1.0) * 4.0 <= 1280.0, "{n} {rows} {a} {cell}");
    }
    // A 9:16 sheet of 6 stills, sheet only: one small labelled image.
    let mut s = demo();
    saved(&mut s, "tall-sheet");
    let item = s.active_sequence().unwrap().video_tracks[0].items[0].item.0;
    s.execute("file.newSequence", json!({"name": "Tall", "width": 1080, "height": 1920, "fps": 30})).unwrap();
    s.execute("timeline.place", json!({"item": item, "seconds": 0})).unwrap();
    let r = s.execute("file.exportStills", json!({"times": [0.5, 1.0, 1.5, 2.0, 2.5, 3.0], "stills": false, "name": "T"})).unwrap();
    let sheet = image::open(r["sheet"]["path"].as_str().unwrap()).unwrap().to_rgba8();
    assert_eq!((sheet.width(), sheet.height()), (6 * 180 + 5 * 4, 320), "{r}");
    assert_eq!(r["sheet"]["px"], json!([6 * 180 + 5 * 4, 320]));
    // The time label: white pixels on a black box in the first cell's corner.
    assert!((0..14).any(|y| (0..40).any(|x| sheet.get_pixel(x, y).0[..3] == [255, 255, 255])), "label drawn");
    let r = s.execute("file.exportStills", json!({"times": [0.5, 1.0], "stills": false, "name": "Big", "cell": 640})).unwrap();
    assert_eq!(r["sheet"]["px"], json!([2 * 360 + 4, 640]), "cell is a param");
    assert!(s.execute("file.exportStills", json!({"times": [0.5], "cell": 8})).is_err());
}

/// A removed filler ("um") at a cut is meant, not a cut in the middle of a word.
#[test]
fn qc_sequence_ignores_removed_fillers_at_a_cut() {
    let mut s = demo();
    let a = s.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let out_src = a.source_in + a.duration;
    let words = vec![Word::new("Um,", out_src - secs(0.2), out_src + secs(0.2))];
    Arc::make_mut(&mut s.project).transcripts.insert(a.item, Arc::new(Transcript { words, ..Default::default() }));
    let f = lines(&s.execute("qc.sequence", json!({})).unwrap());
    assert!(!f.iter().any(|l| l.contains("mid-word")), "{f:?}");
}

/// Captions made with the `vertical` look are inside the safe zone the check uses.
#[test]
fn vertical_caption_preset_passes_the_app_ui_check() {
    let mut s = demo();
    s.execute("file.newSequence", json!({"name": "Tall", "width": 1080, "height": 1920, "fps": 30})).unwrap();
    s.execute("captions.newTrack", json!({})).unwrap();
    for (i, text) in ["Thank you. Don't", "WHAT DO YOU", "so that that", "CONGRATULATIONS everybody", "was no export"].iter().enumerate() {
        s.execute("captions.add", json!({"track": "C1", "seconds": i as f64, "durationSeconds": 1.0, "text": text})).unwrap();
    }
    s.execute("captions.applyPreset", json!({"track": "C1", "preset": "vertical"})).unwrap();
    let f = lines(&s.execute("qc.sequence", json!({})).unwrap());
    assert!(!f.iter().any(|l| l.contains("interface")), "{f:?}");
    // the full platform boxes (qc.captions) keep the side button rail clear too; the preset stays big and wraps in
    // 90 % of the width instead (a 75 %-wide box made 3-line captions over the face), so only off-frame is checked
    let c = s.execute("qc.captions", json!({})).unwrap();
    assert!(!c["findings"].as_array().unwrap().iter().any(|x| x["kind"] == "offscreen"), "{c}");
}

fn tall_short(s: &mut Session, name: &str) {
    saved(s, name);
    let item = s.active_sequence().unwrap().video_tracks[0].items[0].item.0;
    s.execute("file.newSequence", json!({"name": "Tall", "width": 1080, "height": 1920, "fps": 30})).unwrap();
    s.execute("timeline.place", json!({"item": item, "seconds": 0, "fit": "none"})).unwrap();
}

/// qc.review: one reply with frames, issues, finishing hints and a verdict; one small sheet on request.
#[test]
fn qc_review_gives_one_verdict_with_frames_and_a_small_sheet() {
    let mut s = demo();
    tall_short(&mut s, "review");
    let r = s.execute("qc.review", json!({"target": 60, "sheet": true})).unwrap();
    assert_eq!(r["frames"].as_array().unwrap().len(), 6, "6 moments by default: {r}");
    let issues: Vec<&str> = r["issues"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    // the clip's bars once (with its fix), not again as program bands
    assert_eq!(issues.iter().filter(|l| l.contains("black bars") || l.contains("letterboxed")).count(), 1, "{issues:?}");
    assert!(issues.iter().any(|l| l.contains("target 60s")), "{issues:?}");
    // the finishing hints are optional polish: a count, listed with `all`
    assert_eq!(r["optional"], json!(2), "{r}");
    assert!(r["verdict"].as_str().unwrap().contains(&format!("{} issue(s)", issues.len())), "{r}");
    assert!(r["verdict"].as_str().unwrap().contains("fixed by one call (qc.fix)"), "{r}");
    let all = s.execute("qc.review", json!({"target": 60, "all": true})).unwrap()["optional"].to_string();
    assert!(all.contains("no_hook_title") && all.contains("no_end_card"), "{all}");
    let px = r["sheet"]["px"].as_array().unwrap();
    assert!(px[0].as_u64().unwrap() <= 1280 && px[1].as_u64().unwrap() <= 320, "{r}");
    assert!(std::path::Path::new(r["sheet"]["path"].as_str().unwrap()).is_file());
    assert!(r["sheet"]["note"].as_str().unwrap().contains("not shown"));
    assert!(r.get("image").is_none() && r.to_string().len() < 4000, "text only, short: {} bytes", r.to_string().len());
    // A named .png path.
    let dir = std::path::Path::new(r["sheet"]["path"].as_str().unwrap()).parent().unwrap().to_path_buf();
    let want = dir.join("mine.png");
    let r = s.execute("qc.review", json!({"times": [1.0], "sheet": want.to_string_lossy()})).unwrap();
    assert_eq!(r["sheet"]["path"].as_str().unwrap(), want.to_string_lossy());
    assert!(s.execute("qc.review", json!({"sheet": "x.jpg"})).is_err());
}

/// "ok" when nothing is wrong; a revision that changes nothing on screen is named.
#[test]
fn qc_review_says_ok_and_names_a_revision_with_no_visible_change() {
    let mut s = demo();
    saved(&mut s, "review-ok");
    let r = s.execute("qc.review", json!({"times": [1.0, 2.0], "from": 1.0, "to": 12.0})).unwrap();
    assert_eq!(r["issues"], json!([]), "{r}");
    assert!(r["verdict"].as_str().unwrap().starts_with("ok: 0 problems"), "{r}");
    assert!(r["verdict"].as_str().unwrap().ends_with("no still needed") && r.get("look").is_none(), "nothing to look at: {r}");
    // An edit nobody can see (a marker): the picture is the same.
    s.execute("markers.add", json!({"seconds": 1.5, "name": "note"})).unwrap();
    let r = s.execute("qc.review", json!({"times": [1.0, 2.0], "from": 1.0, "to": 12.0})).unwrap();
    assert!(r["note"].to_string().contains("no_visible_change"), "{r}");
    // A visible change: no such hint.
    let clip = clip_at(&s, 1.0);
    s.execute("effects.setParam", json!({"clip": clip, "effect": "motion", "param": "scale", "value": 50})).unwrap();
    let r = s.execute("qc.review", json!({"times": [1.0, 2.0], "from": 1.0, "to": 12.0})).unwrap();
    assert!(r.get("note").is_none(), "{r}");
}

/// Captions in 1-2 word fragments, and tiny captions, are issues.
#[test]
fn qc_review_reports_fragmented_and_tiny_captions() {
    let mut s = demo();
    s.execute("captions.newTrack", json!({})).unwrap();
    for i in 0..8 {
        s.execute("captions.add", json!({"track": "C1", "seconds": f64::from(i) * 0.5, "durationSeconds": 0.4, "text": "two words"})).unwrap();
    }
    s.execute("captions.setStyle", json!({"track": "C1", "size": 14})).unwrap();
    let r = s.execute("qc.review", json!({"times": [1.0]})).unwrap();
    let issues = r["issues"].to_string();
    assert!(issues.contains("broken fragments") && issues.contains("tiny"), "{issues}");
    s.execute("captions.setStyle", json!({"track": "C1", "size": 60})).unwrap();
    let r = s.execute("qc.review", json!({"times": [1.0]})).unwrap();
    assert!(!r["issues"].to_string().contains("tiny"), "{r}");
}

/// Bars inside the picture (a letterboxed source) are found from the pixels; plain or busy frames are not bars.
#[test]
fn picture_bars_finds_a_letterboxed_source() {
    let (w, h) = (96usize, 170usize);
    let img = |bar: usize| {
        let mut v = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let g = if y < bar || y >= h - bar { 30 } else { ((x * 37 + y * 11) % 200) as u8 };
                v[(y * w + x) * 4..(y * w + x) * 4 + 4].copy_from_slice(&[g, g, g, 255]);
            }
        }
        v
    };
    let (side, share) = crate::qc::picture_bars(&img(38), w, h).unwrap();
    assert_eq!(side, "top/bottom");
    assert!((share - 38.0 / 170.0).abs() < 0.01, "{share}");
    assert!(crate::qc::picture_bars(&img(0), w, h).is_none(), "busy frame");
    assert!(crate::qc::picture_bars(&img(5), w, h).is_none(), "thin edge, not bars");
    assert!(crate::qc::picture_bars(&vec![40u8; w * h * 4], w, h).is_none(), "one flat colour is not bars");
}

#[test]
fn a_cut_opening_a_hair_after_its_first_word_starts_still_hears_it() {
    // "Can you help me? Can you share it": the clip opens 0.03 s into the first "Can"; its caption is on
    // time, not 0.87 s early against the second "Can"
    let mut s = demo();
    let a = s.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let at = |x: f64| a.source_in + secs(x);
    let w = |t: &str, x: f64, y: f64| Word::new(t, at(x), at(y));
    let words = vec![
        w("Can", -0.03, 0.25),
        w("you", 0.3, 0.45),
        w("help", 0.5, 0.65),
        w("me?", 0.66, 0.8),
        w("Can", 0.87, 1.0),
        w("you", 1.05, 1.2),
        w("share", 1.25, 1.5),
        w("it", 1.55, 1.7),
    ];
    Arc::make_mut(&mut s.project).transcripts.insert(a.item, Arc::new(Transcript { words, ..Default::default() }));
    let tl = |x: f64| (a.start + secs(x)).seconds();
    s.execute("captions.newTrack", json!({})).unwrap();
    s.execute("captions.add", json!({"track": "C1", "seconds": tl(0.0), "durationSeconds": 0.85, "text": "Can you help me?"})).unwrap();
    s.execute("captions.add", json!({"track": "C1", "seconds": tl(0.87), "durationSeconds": 0.85, "text": "Can you share it"})).unwrap();
    let f = lines(&s.execute("qc.sequence", json!({})).unwrap());
    assert!(!f.iter().any(|l| l.contains("the spoken")), "{f:?}");
}

#[test]
fn export_stills_spreads_more_markers_than_fit() {
    let mut s = demo();
    saved(&mut s, "many-markers");
    let len = s.active_sequence().unwrap().duration().seconds();
    for i in 0..80 {
        s.execute("markers.add", json!({"seconds": len * i as f64 / 81.0, "name": format!("m{i}")})).unwrap();
    }
    let n = s.active_sequence().unwrap().markers.len();
    assert!(n > 64, "{n}");
    let r = s.execute("file.exportStills", json!({"markers": true, "size": 32, "stills": false, "times": [0.5]})).unwrap();
    let times = r["times"].as_array().unwrap();
    assert_eq!(times.len(), 64, "the cap, not an error: {r}");
    assert!(times.iter().any(|t| (t.as_f64().unwrap() - 0.5).abs() < 1e-6), "a given time always stays: {r}");
    let last = times.last().unwrap().as_f64().unwrap();
    assert!(last > len * 0.8, "spread over the whole sequence: {last} of {len}");
    assert!(r["markers"].as_str().unwrap().contains("an even spread"), "{r}");
}

/// qc.review gives ONE line per graphic with ONE combined fix (how far in, how dark a backdrop), not one line per text
/// per moment (2026-11-30: 11 separate lines sent an agent round four fix-and-check loops).
#[test]
fn qc_review_gives_one_combined_fix_per_graphic() {
    let mut s = demo();
    let h = f64::from(s.active_sequence().unwrap().settings.height);
    let item = graphic(
        &mut s,
        json!([
            {"id": "layer.newText", "params": {"text": "EDGE ONE", "size": 80, "fill": [1, 1, 1], "position": [190, h / 2.0 - 60.0]}},
            {"id": "layer.newText", "params": {"text": "EDGE TWO", "size": 80, "fill": [1, 1, 1], "position": [190, h / 2.0 + 60.0]}}
        ]),
    );
    let r = s.execute("qc.review", json!({})).unwrap();
    let issues: Vec<&str> = r["issues"].as_array().unwrap().iter().filter_map(Value::as_str).filter(|l| l.starts_with("graphic ")).collect();
    assert_eq!(issues.len(), 1, "one line for the graphic: {issues:?}");
    let line = issues[0];
    assert!(line.contains("EDGE ONE") && line.contains("EDGE TWO") && line.contains("outside title-safe (left)"), "{line}");
    assert!(line.contains("One fix: move the text ") && line.matches("One fix").count() == 1, "{line}");
    assert!(line.contains(" px in from the left"), "{line}");
    // the numbers behind it
    let d = s.execute("qc.motion", json!({"item": item.0, "detail": true})).unwrap();
    assert!(d["detail"].as_array().unwrap().iter().any(|f| (f["kind"] == "safe" || f["kind"] == "cut") && f["amount"].as_f64().unwrap() > 0.0), "{d}");
}

#[test]
fn graphic_fix_merges_placement_contrast_and_size_into_one_change() {
    let d = [
        json!({"who": "TITLE", "kind": "safe", "msg": "text is outside title-safe (left); keep it 10% in", "amount": 31.0, "sides": "left", "light": false}),
        json!({"who": "SUB", "kind": "safe", "msg": "text is outside title-safe (top); keep it 10% in", "amount": 12.0, "sides": "top", "light": false}),
        json!({"who": "SUB", "kind": "contrast", "msg": "low contrast 1.8:1 ...; add a plate", "amount": 1.8, "sides": "", "light": true}),
        json!({"who": "Credit", "kind": "small", "msg": "text is 20px tall at most; use at least 27px", "amount": 27.0, "sides": "", "light": false}),
    ];
    let refs: Vec<&Value> = d.iter().collect();
    let line = crate::qc::graphic_fix(&refs, Some("titles/end/index.html")).unwrap();
    assert_eq!(
        line,
        "TITLE, SUB outside title-safe (left/top); SUB low contrast 1.8:1 (needs 3:1); Credit too small. One fix in titles/end/index.html, then replay it once: move the text 40 px in from the left/top and add a 60% dark backdrop (a shaded box or gradient) behind SUB and make Credit at least 27 px tall"
    );
    assert!(crate::qc::graphic_fix(&[], None).is_none());
}

/// Framing on a tall frame from measured face boxes: centred, near an edge, cut off, or outside the crop.
#[test]
fn framing_names_where_the_face_is_without_a_picture() {
    use crate::qc::{Framing, framing};
    // nothing found anywhere (B-roll): no verdict
    assert_eq!(framing(&[], &[]), None);
    // one face in the middle
    assert_eq!(framing(&[[0.4, 0.2, 0.2, 0.12]], &[]), Some(Framing::Centered(0.5)));
    // a tiny box is not a face that matters
    assert_eq!(framing(&[[0.0, 0.0, 0.02, 0.01]], &[]), None);
    // the main face sits at 88 % across
    assert!(matches!(framing(&[[0.8, 0.2, 0.16, 0.1]], &[]), Some(Framing::NearEdge(x)) if (x - 0.88).abs() < 1e-4));
    // the main face runs past the right edge; a small face fully inside does not save it
    let cut = framing(&[[0.85, 0.2, 0.3, 0.2], [0.3, 0.3, 0.06, 0.05]], &[]);
    assert!(matches!(cut, Some(Framing::CutOff(x)) if x > 0.5), "{cut:?}");
    // a second face half visible at the edge next to a full one: fine
    assert!(matches!(framing(&[[0.35, 0.2, 0.3, 0.2], [0.9, 0.2, 0.25, 0.2]], &[]), Some(Framing::Centered(_))));
    // no face in the frame, the source's face maps right of the crop
    assert!(matches!(framing(&[], &[[1.3, 0.2, 0.3, 0.2]]), Some(Framing::Outside(x)) if x > 1.0));
    // a source face inside the crop that the frame did not show (covered by a graphic): no verdict
    assert_eq!(framing(&[], &[[0.3, 0.2, 0.3, 0.2]]), None);
}

/// A captioned edit with speech nobody captioned (a move or trim dropped them): one line with the words and the call.
#[test]
fn qc_sequence_reports_speech_with_no_caption() {
    let mut s = demo();
    let a = s.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let at = |x: f64| a.source_in + secs(x);
    let words = vec![
        Word::new("Hello", at(1.0), at(1.4)),
        Word::new("there", at(1.4), at(1.8)),
        Word::new("um", at(2.0), at(2.3)),
        Word::new("two", at(3.0), at(3.3)),
        Word::new("dollars", at(3.3), at(3.8)),
        Word::new("again", at(5.0), at(5.4)),
    ];
    Arc::make_mut(&mut s.project).transcripts.insert(a.item, Arc::new(Transcript { words, ..Default::default() }));
    let tl = |x: f64| (a.start + secs(x)).seconds();
    s.execute("captions.newTrack", json!({})).unwrap();
    s.execute("captions.add", json!({"track": "C1", "seconds": tl(1.0), "durationSeconds": 0.8, "text": "Hello there"})).unwrap();
    s.execute("captions.add", json!({"track": "C1", "seconds": tl(5.0), "durationSeconds": 0.4, "text": "again"})).unwrap();
    let r = s.execute("qc.sequence", json!({})).unwrap();
    let gap: Vec<String> = raw(&r).into_iter().filter(|l| l.contains("speech with no caption")).collect();
    assert_eq!(gap.len(), 1, "one stretch, the filler is not counted: {r}");
    assert!(gap[0].starts_with("[capadd-C1-") && gap[0].contains("C1 @") && gap[0].contains("\"two dollars\""), "{gap:?}");
    // captioned: clean
    s.execute("captions.add", json!({"track": "C1", "seconds": tl(3.0), "durationSeconds": 0.8, "text": "two dollars"})).unwrap();
    let f = lines(&s.execute("qc.sequence", json!({})).unwrap());
    assert!(!f.iter().any(|l| l.contains("speech with no caption")), "{f:?}");
}

/// A Crop effect shows part of the picture: frames lines give the box that shows (a side-by-side half reads as one).
#[test]
fn frames_lines_box_the_cropped_picture() {
    let mut s = demo();
    let c = clip_at(&s, 1.0);
    s.execute("effects.apply", json!({"clips": [c], "effect": "Crop"})).unwrap();
    s.execute("effects.setParam", json!({"clip": c, "effect": "crop", "param": "left", "value": 50})).unwrap();
    let r = s.execute("qc.sequence", json!({"times": [1.0], "from": 1.0, "to": 1.1})).unwrap();
    let line = r["frames"][0].as_str().unwrap();
    let w = s.active_sequence().unwrap().settings.width;
    assert!(line.contains(&format!("[{},0 {}x", w / 2, w / 2)) && line.contains("right half"), "{line}");
}

/// qc.fix: one call makes every [id] fix (here: letterboxed footage filled, small captions sized up, a speech gap
/// captioned), in ONE undo step, and re-checks: "fixed N, 0 left".
#[test]
fn qc_fix_makes_every_fix_in_one_undo_step_and_rechecks() {
    let mut s = demo();
    tall_short(&mut s, "fix");
    let clip = clip_at(&s, 1.0);
    let a = s.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let at = |x: f64| a.source_in + secs(x);
    let words = vec![Word::new("two", at(3.0), at(3.3)), Word::new("dollars", at(3.3), at(3.8)), Word::new("each", at(3.8), at(4.2))];
    Arc::make_mut(&mut s.project).transcripts.insert(a.item, Arc::new(Transcript { words, ..Default::default() }));
    s.execute("captions.newTrack", json!({})).unwrap();
    s.execute("captions.add", json!({"track": "C1", "seconds": 0.2, "durationSeconds": 1.0, "text": "Hello there"})).unwrap();
    s.execute("captions.setStyle", json!({"track": "C1", "size": 40, "anchor": "middle"})).unwrap();
    let r = s.execute("qc.review", json!({"times": [1.0]})).unwrap();
    let ids: Vec<String> =
        r["issues"].as_array().unwrap().iter().filter_map(Value::as_str).flat_map(|l| crate::qc::line_ids(l).into_iter().map(String::from)).collect();
    assert!(ids.contains(&format!("fill-{clip}")) && ids.contains(&"capsize-C1".to_string()) && ids.iter().any(|i| i.starts_with("capadd-C1-")), "{r}");
    assert!(r["verdict"].as_str().unwrap().contains("qc.fix"), "{r}");
    let undo = s.history.undo.len();
    let f = s.execute("qc.fix", json!({})).unwrap();
    assert!(f["verdict"].as_str().unwrap().starts_with(&format!("fixed {}, 0 left", f["fixed"].as_array().unwrap().len())), "{f}");
    assert!(f["verdict"].as_str().unwrap().ends_with("no still needed"), "{f}");
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step: {f}");
    let q = s.active_sequence().unwrap();
    let c = q.video_tracks[0].items.iter().find(|c| c.id.0 == clip).unwrap();
    assert!((c.effect("motion").unwrap().param("scale").unwrap().f64_at(Tick::ZERO) - 177.8).abs() < 0.2, "filled");
    assert_eq!(q.caption_tracks[0].style.size, 64.0);
    assert!(q.caption_tracks[0].captions.iter().any(|c| c.text.contains("two dollars")), "captioned");
    let again = s.execute("qc.review", json!({"times": [1.0]})).unwrap();
    assert_eq!(again["issues"], json!([]), "{again}");
    // one undo puts it all back
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().caption_tracks[0].style.size, 40.0);
    // named ids: only those; a stale id is said plainly
    let f = s.execute("qc.review", json!({"fix": ["capsize-C1", "face-1"]})).unwrap();
    assert_eq!(f["fixed"].as_array().unwrap().len(), 1, "{f}");
    assert!(f["failed"][0].as_str().unwrap().starts_with("face-1: no such fix"), "{f}");
}

/// A camera change inside continuous sound (the two clips' sources meet within a frame) is not a mid-word cut.
#[test]
fn a_camera_change_inside_continuous_sound_is_not_a_mid_word_cut() {
    let mut s = demo();
    let a = s.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let cut = a.start + secs(2.0);
    let src = a.source_in + secs(2.0);
    let words = vec![Word::new("continuous", src - secs(0.3), src + secs(0.3))];
    Arc::make_mut(&mut s.project).transcripts.insert(a.item, Arc::new(Transcript { words, ..Default::default() }));
    s.execute("timeline.razor", json!({"time": cut.0})).unwrap();
    // the next shot's source starts 10 ms on (a multicam switch rounded to the camera's frame)
    for t in &mut seq_mut(&mut s).audio_tracks {
        if let Some(c) = t.items.iter_mut().find(|c| c.start == cut) {
            c.source_in += secs(0.01);
        }
    }
    let f = lines(&s.execute("qc.sequence", json!({})).unwrap());
    assert!(!f.iter().any(|l| l.contains("mid-word")), "{f:?}");
}

/// A face only a sliver past the edge is polish (optional), not a cut-off face.
#[test]
fn a_face_touching_the_edge_is_optional() {
    use crate::qc::{Framing, framing};
    // 4% of the face past the right edge
    assert!(matches!(framing(&[[0.75, 0.2, 0.26, 0.2]], &[]), Some(Framing::Edge(_))));
    // half of it past: cut off
    assert!(matches!(framing(&[[0.87, 0.2, 0.26, 0.2]], &[]), Some(Framing::CutOff(_))));
    // clamped at the left edge: how much is off is unknown, so it counts
    assert!(matches!(framing(&[[0.0, 0.2, 0.26, 0.2]], &[]), Some(Framing::CutOff(_))));
}

/// qc.fix keeps each sequence's last check next to the saved project and answers from it while nothing the check
/// reads changed; a change to the sequence or its transcript checks again, a change to another sequence does not.
#[test]
fn qc_fix_reuses_a_check_only_while_what_it_reads_is_unchanged() {
    let mut s = demo();
    saved(&mut s, "fixmemo");
    let seq = s.state.active_sequence.unwrap();
    s.execute("qc.fix", json!({})).unwrap();
    let file = std::path::Path::new(s.path.as_deref().unwrap()).parent().unwrap().join(".qc-fix.json");
    let plant = |file: &std::path::Path| {
        let mut all: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        assert!(all[seq.0.to_string()]["key"].is_string(), "{all}");
        all[seq.0.to_string()]["issues"] = json!(["marker: from the stored check"]);
        std::fs::write(file, all.to_string()).unwrap();
    };
    let marked = |v: &Value| v.to_string().contains("marker: from the stored check");
    plant(&file);
    assert!(marked(&s.execute("qc.fix", json!({})).unwrap()), "unchanged: the stored check");
    // another sequence changed: still the stored check
    s.execute("file.newSequence", json!({"name": "Other"})).unwrap();
    let other = s.state.active_sequence.unwrap();
    assert_ne!(other, seq);
    s.execute("captions.newTrack", json!({})).unwrap();
    s.state.active_sequence = Some(seq);
    assert!(marked(&s.execute("qc.fix", json!({})).unwrap()), "another sequence's change does not count");
    // its transcript changed: checked again
    let a = s.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    Arc::make_mut(&mut s.project)
        .transcripts
        .insert(a.item, Arc::new(Transcript { words: vec![Word::new("hello", a.source_in, a.source_in + secs(0.4))], ..Default::default() }));
    assert!(!marked(&s.execute("qc.fix", json!({})).unwrap()), "transcript changed");
    // the sequence itself changed: checked again
    plant(&file);
    assert!(marked(&s.execute("qc.fix", json!({})).unwrap()));
    s.execute("timeline.razor", json!({"time": a.start.0 + secs(1.0).0})).unwrap();
    assert!(!marked(&s.execute("qc.fix", json!({})).unwrap()), "cut changed");
    // an unsaved project keeps nothing
    let mut u = demo();
    u.execute("qc.fix", json!({})).unwrap();
    assert!(u.path.is_none());
}

/// render_frames: the frames one decoder gives, in the same order, however many lanes it splits them over.
#[test]
fn render_frames_matches_one_by_one_rendering() {
    let s = demo();
    let seq = s.state.active_sequence.unwrap();
    let dur = s.active_sequence().unwrap().duration();
    let times: Vec<Tick> = (0..40).map(|i| Tick(dur.0 * i / 41)).collect();
    let opts = assembly_render::RenderOptions { scale: 0.1, captions: true, ..Default::default() };
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let one: Vec<Vec<u8>> = times.iter().map(|t| assembly_render::render_sequence(&s.project, seq, *t, opts, &provider).over_black_rgba8()).collect();
    let jobs: Vec<crate::qc::FrameJob> = times.iter().map(|t| (seq, *t, opts)).collect();
    let lanes: Vec<Vec<u8>> = crate::qc::render_frames(&s, &jobs).into_iter().map(|f| f.2).collect();
    assert_eq!(one.len(), lanes.len());
    assert!(one.iter().zip(&lanes).all(|(a, b)| a == b), "same frames, same order");
}

/// `look item=@clip` / `look sources` (bundle-11): ONE timestamped sheet of the source footage, rows in the order
/// given, written next to the project; nothing changes in the edit.
#[test]
fn look_sources_is_one_sheet_of_the_footage() {
    let mut s = demo();
    let dir = saved(&mut s, "sources");
    let clips: Vec<(u64, String)> = {
        let mut v: Vec<_> =
            s.project.items.values().filter(|i| i.as_media().is_some_and(|m| m.info.video.is_some())).map(|i| (i.id.0, i.name.clone())).collect();
        v.sort();
        v
    };
    assert!(clips.len() >= 2, "the fixture has footage");
    let before = s.project.clone();
    let r = s.execute("look", json!({"what": "sources"})).unwrap();
    let path = r["sheet"].as_str().unwrap();
    assert!(path.starts_with(dir.to_str().unwrap()), "{r}");
    let rows = r["rows"].as_array().unwrap();
    assert_eq!(rows.len(), clips.len(), "{r}");
    assert!(rows[0].as_str().unwrap().starts_with(&format!("1 {}", clips[0].1)), "{r}");
    let sheet = image::open(path).unwrap();
    assert_eq!(format!("{}x{}", sheet.width(), sheet.height()), r["size"].as_str().unwrap());
    assert!(sheet.width() <= 1280 && sheet.height() <= 1600, "{r}");
    // one clip, a window: a grid of its frames
    let r = s.execute("look", json!({"item": format!("@{}", clips[0].1), "from": 0.5, "to": 2.5})).unwrap();
    assert!(r["of"].as_str().unwrap().ends_with("0.5-2.5 s"), "{r}");
    assert!(image::open(r["sheet"].as_str().unwrap()).is_ok());
    assert!(s.execute("look", json!({"item": "@nope.mp4"})).is_err());
    assert!(Arc::ptr_eq(&before, &s.project), "looking changes nothing");
}

/// `again` repeats the DELIVERED stills: a later default-size check in the same folder or a same-length check does not
/// replace them, a rebuilt sequence (same name, or the old one gone) gets its predecessor's recipe aimed at itself, and
/// a key `file.exportStills` does not take fails instead of silently giving 480 px stills.
#[test]
fn export_stills_again_repeats_the_delivered_stills() {
    let mut s = demo();
    let _ = saved(&mut s, "delivered");
    let seq = s.state.active_sequence.unwrap();
    let full = s.project.sequence(seq).unwrap().settings.width;
    s.execute("file.exportStills", json!({"times": [1.0, 2.0, 3.0], "size": full, "pattern": "t{s:05.1f}.png", "sheet": false})).unwrap();
    // checks after it: the same folder at the default size, and as many stills at the default size elsewhere
    s.execute("file.exportStills", json!({"times": [0.5], "sheet": false})).unwrap();
    let elsewhere = s.path.as_deref().map(|p| std::path::Path::new(p).parent().unwrap().join("chk")).unwrap();
    s.execute("file.exportStills", json!({"times": [0.5, 1.5, 2.5], "dir": elsewhere.to_string_lossy(), "sheet": false})).unwrap();
    let again = s.execute("file.exportStills", json!({"again": true})).unwrap();
    let names: Vec<&str> = again["stills"].as_array().unwrap().iter().map(|x| x["path"].as_str().unwrap().rsplit('/').next().unwrap()).collect();
    assert_eq!(names, ["t001.0.png", "t002.0.png", "t003.0.png"], "{again}");
    assert_eq!(again["size"][0].as_u64(), Some(u64::from(full.min(1920))), "{again}");
    // the old sequence is gone (a rebuild): its recipe is aimed at the open sequence
    let text = Arc::make_mut(&mut s.project).agent_stills.remove(&seq).unwrap();
    Arc::make_mut(&mut s.project).agent_stills.insert(ItemId(999_999), text.replace(&format!("[{}]", seq.0), "[999999]"));
    let again = s.execute("file.exportStills", json!({"again": true})).unwrap();
    assert_eq!(again["stills"].as_array().map(Vec::len), Some(3), "{again}");
    assert!(crate::qc::remembered(&s, seq).iter().all(|r| r["sequences"] == json!([seq.0])));
    // a newer sequence of the same name (a rebuilt edit) gets the delivered recipe, aimed at it
    let name = s.project.item(seq).unwrap().name.clone();
    s.execute("file.newSequence", json!({"name": name, "width": 320, "height": 180, "fps": 30})).unwrap();
    let new = s.state.active_sequence.unwrap();
    let best = crate::qc::delivered(&s, crate::qc::stills_memory(&s, new)).unwrap();
    assert_eq!((best["sequences"].clone(), best["pattern"].clone()), (json!([new.0]), json!("t{s:05.1f}.png")), "{best}");
    // a key the command does not take fails, naming what to use
    let e = s.execute("file.exportStills", json!({"sequences": [seq.0], "times": [1.0], "width": 1920})).unwrap_err().to_string();
    assert!(e.contains("`width` is not a param") && e.contains("size"), "{e}");
}

#[test]
fn physics_gap_is_black_only_where_no_track_covers_it_and_never_between_shorts_on_a_review() {
    // final test 12-14 (lane F3): "V1 gap (black)" with the picture on an upper track, and on every review timeline
    let mut s = demo();
    let q = seq_mut(&mut s);
    let first = q.video_tracks[0].items[0].clone();
    let last = q.video_tracks[0].items.last_mut().unwrap();
    let gap0 = last.start;
    last.start += secs(2.0);
    let gaps = |s: &mut Session| {
        let r = s.execute("qc.physics", json!({})).unwrap();
        r["findings"].as_array().unwrap().iter().filter(|f| f["check"] == "gaps").count()
    };
    assert_eq!(gaps(&mut s), 1);
    // a clip on an upper track over the whole gap: picture, not black
    let q = seq_mut(&mut s);
    while q.video_tracks.len() < 2 {
        let t = q.video_tracks[0].clone();
        q.video_tracks.push(assembly_project::Track { items: vec![], ..t });
    }
    let mut over = first;
    over.id = assembly_project::ClipId(778);
    over.start = gap0 - secs(0.5);
    over.duration = secs(3.0);
    q.video_tracks[1].items = vec![over];
    assert_eq!(gaps(&mut s), 0);
    // no cover, but the sequence is a review timeline: its gaps are the layout
    seq_mut(&mut s).video_tracks[1].items.clear();
    assert_eq!(gaps(&mut s), 1);
    let id = s.state.active_sequence.unwrap();
    Arc::make_mut(&mut s.project).item_mut(id).unwrap().metadata.insert("assembly.reviewLayout".into(), "{}".into());
    assert_eq!(gaps(&mut s), 0);
}

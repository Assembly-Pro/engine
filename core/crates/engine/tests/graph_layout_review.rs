//! `layout.review` end to end: a caption box under a corner card and B-roll under an episode-long sidebar give two
//! flags with their times and a PNG still each; a clean sequence gives none.
use assembly_engine::Session;
use assembly_engine::workflow::graph_runtime;
use assembly_project::{Caption, CaptionFormat, CaptionTrack, ClipId, TrackId};
use assembly_time::{TICKS_PER_SECOND, Tick};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);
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
fn settle(s: &mut Session) -> Value {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(120);
    loop {
        let i = request(s, json!({"op":"inspect"}));
        let r = request(
            s,
            json!({"op":"poll","run_id":i["snapshot"]["run_id"],"expected_run_revision":i["snapshot"]["revision"],"expected_project_revision":i["project_revision"]}),
        );
        assert_eq!(r["ok"], true, "{r}");
        if r["snapshot"]["status"] != "preparing" && r["snapshot"]["status"] != "applying" {
            return r["snapshot"].clone();
        }
        assert!(std::time::Instant::now() < until, "preparation timed out");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
fn scene(layout: &str, rect: [i64; 2], position: [i64; 2], seconds: f64) -> Value {
    json!({"version":1,"width":320,"height":180,"fps":30,"duration":seconds,"source":{"layout":layout},"layers":[
        {"key":"box","name":"Box","kind":"rect","rect":rect,"position":position,"fill":[1,1,1,1]}]})
}
/// V1 camera 0-8 s, captions 0-8 s, an 8 s sidebar on the right and a 2 s card at 1 s; `card_at` its centre.
fn fixture(card_at: [i64; 2], broll: bool) -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-layout-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Layout","width":320,"height":180,"video":2,"audio":1,"fps":30,"sampleRate":48000})).unwrap();
    let bars = |s: &mut Session| s.execute("file.newBarsAndTone", json!({"seconds":8})).unwrap()["item"].as_u64().unwrap();
    let cam = bars(&mut s);
    s.execute("timeline.place", json!({"item":cam,"track":"V1","time":0,"duration":8 * S,"audio":false})).unwrap();
    if broll {
        let b = bars(&mut s);
        s.execute("timeline.place", json!({"item":b,"track":"V2","time":4 * S,"duration":2 * S,"audio":false})).unwrap();
    }
    s.execute("podcast.graphic.importScene", json!({"scene":scene("sidebar",[50,180],[295,90],8.0),"name":"Sidebar","time":0})).unwrap();
    s.execute("podcast.graphic.importScene", json!({"scene":scene("corner_card",[100,30],card_at,2.0),"name":"Card","time":S})).unwrap();
    s.edit_sequence("captions", |q, _, _| {
        let mut track = CaptionTrack::new(TrackId(9001), "Subtitles".into(), CaptionFormat::Subtitle);
        track.captions.push(Caption {
            id: ClipId(9002),
            start: Tick::ZERO,
            duration: Tick(8 * S),
            text: "Words at the bottom".into(),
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
    s.execute("edit.deselectAll", json!({})).unwrap();
    s.execute("file.saveAs", json!({"path":root.join("layout.assembly")})).unwrap();
    Fixture { root, s }
}
fn review(f: &mut Fixture) -> Value {
    let node = |id: &str, kind: &str| json!({"id":id,"type":kind,"type_version":"1","settings":{},"skills":[]});
    let graph = json!({"format":"appa.workflow","version":1,"id":"layout-test","name":"Layout","nodes":[node("project","project.context"),node("review","layout.review")],
        "edges":[{"from":{"node":"project","port":"project"},"to":{"node":"review","port":"project"}}],
        "outputs":[{"name":"report","node":"review","port":"report"}]});
    let bound = request(&mut f.s, json!({"op":"inspect"}));
    let snap = request(
        &mut f.s,
        json!({"op":"start","run_id":"layout-run","expected_project_revision":bound["project_revision"],"binding":bound["binding"],"graph":graph}),
    );
    assert_eq!(snap["ok"], true, "{snap}");
    let done = settle(&mut f.s);
    // The step's report, wherever the snapshot carries it.
    fn find(v: &Value) -> Option<&Value> {
        if v["kind"] == "layout-review" && v["flags"].is_array() {
            return Some(v);
        }
        match v {
            Value::Object(m) => m.values().find_map(find),
            Value::Array(a) => a.iter().find_map(find),
            _ => None,
        }
    }
    find(&done).cloned().unwrap_or_else(|| panic!("no report: {done}"))
}

#[test]
fn a_card_on_the_caption_area_and_broll_under_the_sidebar_are_flagged_with_stills() {
    // Card 40-140 x 125-155: into the caption box (bottom centre, from y 151).
    let mut f = fixture([90, 140], true);
    let report = review(&mut f);
    let flags = report["flags"].as_array().unwrap();
    let got: Vec<(&str, f64)> = flags.iter().map(|g| (g["kind"].as_str().unwrap(), g["at"]["seconds"].as_f64().unwrap())).collect();
    assert_eq!(got, vec![("caption_over_popup", 1.0), ("visual_under_furniture", 4.0)], "{report}");
    assert!(flags[1]["clips"].as_array().unwrap().iter().any(|c| c == "Sidebar"), "{report}");
    for g in flags {
        let path = g["still"].as_str().unwrap();
        assert!(path.contains("layout-review"), "{path}");
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(bytes.get(..8), Some(&b"\x89PNG\r\n\x1a\n"[..]), "{path}");
    }
}

#[test]
fn a_clean_sequence_gives_no_flags() {
    // Card high on the left, clear of the caption box; no B-roll.
    let mut f = fixture([70, 40], false);
    let report = review(&mut f);
    assert_eq!(report["flags"], json!([]), "{report}");
    assert!(report["summary"].as_str().unwrap().starts_with("No layout problems"), "{report}");
    assert!(!f.root.join("layout-review").exists(), "no stills without flags");
}

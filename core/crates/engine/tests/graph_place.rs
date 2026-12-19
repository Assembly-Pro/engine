//! `media.place` and `audio.place` end to end on a saved episode with a transcript: Import media -> Place -> review
//! -> apply as one Undo. Placement by spoken words and by seconds, slow-zoom keyframes, music ducked under speech,
//! reruns that plan the same and never stack a second copy. Fixtures are generated here (PNG, WAV).
use assembly_engine::Session;
use assembly_engine::workflow::{graph_place, graph_runtime};
use assembly_project::{AudioType, ClipId, TrackItem};
use assembly_time::Tick;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    root: PathBuf,
    s: Session,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
const SR: u32 = 8000;
fn tone(seconds: f64, hz: f64, amp: f32, on: impl Fn(f64) -> bool) -> Vec<f32> {
    (0..(seconds * SR as f64) as usize)
        .map(|i| {
            let t = i as f64 / SR as f64;
            if on(t) { amp * (2.0 * std::f64::consts::PI * hz * t).sin() as f32 } else { 0.0 }
        })
        .collect()
}
/// 10 s episode; words "the real problem" at 3.0-4.0 s and "I started Northwind" at 6.0-7.2 s; the voice talks
/// (a 180 Hz tone) only from 3.0 to 7.2 s. Next to it: logo.png, broll.png, music.wav (10 s), hit.wav (0.5 s).
fn fixture() -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-place-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    let sheet =
        json!({"version":2,"episode":{"id":"p","title":"Place","durationSeconds":10,"sources":[{"id":"main","role":"audio","file":"voice.wav"}]},"edits":[]});
    std::fs::write(root.join("edits.json"), serde_json::to_vec(&sheet).unwrap()).unwrap();
    let words: Vec<Value> =
        [("so", 0.5, 0.7), ("the", 3.0, 3.2), ("real", 3.2, 3.5), ("problem", 3.5, 4.0), ("I", 6.0, 6.2), ("started", 6.2, 6.6), ("Northwind", 6.6, 7.2)]
            .into_iter()
            .map(|(w, a, b)| json!({"word":w,"start":a,"end":b,"speaker":0}))
            .collect();
    std::fs::write(root.join("transcript.json"), serde_json::to_vec(&json!({"words":words})).unwrap()).unwrap();
    let wav = |name: &str, x: Vec<f32>| std::fs::write(root.join(name), assembly_media::wav::write_wav16(&x, 1, SR)).unwrap();
    wav("voice.wav", tone(10.0, 180.0, 0.4, |t| (3.0..7.2).contains(&t)));
    wav("music.wav", tone(10.0, 440.0, 0.2, |_| true));
    wav("hit.wav", tone(0.5, 900.0, 0.5, |_| true));
    image::RgbaImage::from_pixel(32, 32, image::Rgba([255, 255, 255, 255])).save(root.join("logo.png")).unwrap();
    image::RgbaImage::from_pixel(16, 9, image::Rgba([0, 120, 255, 255])).save(root.join("broll.png")).unwrap();
    let mut s = Session::default();
    s.execute("podcast.episode.import", json!({"path":root})).unwrap();
    s.execute("file.saveAs", json!({"path":root.join("episode.assembly")})).unwrap();
    Fixture { root, s }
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
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let r = action(s, "poll", json!({}));
        assert_eq!(r["ok"], true, "{r}");
        if r["snapshot"]["status"] != "preparing" && r["snapshot"]["status"] != "applying" {
            return r["snapshot"].clone();
        }
        assert!(std::time::Instant::now() < until, "timed out");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
/// Approve `review`, apply `apply`; returns (snapshot after, Undo entries added).
fn approve(s: &mut Session, review: &str, apply: &str) -> (Value, usize) {
    assert_eq!(action(s, "review", json!({"node_id":review,"decisions":{"approved":true}}))["ok"], true);
    let i = request(s, json!({"op":"inspect"}));
    let token = i["snapshot"]["waiting"].as_array().unwrap().iter().find(|w| w["node_id"] == apply).unwrap_or_else(|| panic!("{i}"))["review_token"].clone();
    let undo = s.history.undo.len();
    let r = action(s, "apply", json!({"node_id":apply,"review_token":token}));
    assert_eq!(r["ok"], true, "{r}");
    let snap = settle(s);
    (snap, s.history.undo.len() - undo)
}
fn waiting_proposal(snap: &Value, node: &str) -> Value {
    snap["waiting"].as_array().unwrap().iter().find(|w| w["node_id"] == node).unwrap_or_else(|| panic!("{snap}"))["preview"]["proposal"].clone()
}
fn clip(s: &Session, id: u64) -> TrackItem {
    s.active_sequence().unwrap().find_item(ClipId(id)).unwrap().1.clone()
}
fn media_settings() -> Value {
    json!({"items":[
        {"name":"broll","when":{"quote":"the real problem"},"duration":2.0,"motion":"slow_zoom_in"},
        {"name":"logo","when_seconds":0.0,"duration":10.0,"fit":"fit","position":"top_right","size":10.0,"opacity":80.0,"stays_over_visuals":true}]})
}
fn audio_settings() -> Value {
    json!({"items":[
        {"name":"music","when_seconds":0.0,"until_seconds":10.0,"volume_db":-6.0,"fade_in":1.0,"fade_out":1.0,"role":"music"},
        {"name":"hit","when":{"quote":"I started Northwind"},"role":"sfx"}],
        "duck_under_speech":true,"duck_amount_db":12.0})
}

#[test]
fn place_media_and_audio_after_import_review_apply_one_undo_each() {
    let mut f = fixture();
    let s = &mut f.s;
    let p = |n: &str| f.root.join(n).to_string_lossy().into_owned();
    let node = |id: &str, kind: &str, settings: Value| json!({"id":id,"type":kind,"type_version":"1","settings":settings,"skills":[]});
    let edge = |a: &str, ap: &str, b: &str, bp: &str| json!({"from":{"node":a,"port":ap},"to":{"node":b,"port":bp}});
    let graph = json!({"format":"appa.workflow","version":1,"id":"place","name":"Place","nodes":[
        node("project","project.context",json!({})),
        node("import","media.import",json!({"paths":[p("broll.png"),p("logo.png"),p("music.wav"),p("hit.wav")]})),
        node("review_import","review.native",json!({})),
        node("apply_import","native.apply",json!({})),
        node("media","media.place",media_settings()),
        node("review_media","review.native",json!({})),
        node("apply_media","native.apply",json!({})),
        node("after_media","native.result_context",json!({})),
        node("audio","audio.place",audio_settings()),
        node("review_audio","review.native",json!({})),
        node("apply_audio","native.apply",json!({})),
    ],"edges":[edge("project","project","import","project"),edge("import","proposal","review_import","proposal"),edge("review_import","reviewed","apply_import","reviewed"),
        edge("project","project","media","project"),edge("apply_import","result","media","media"),edge("media","proposal","review_media","proposal"),edge("review_media","reviewed","apply_media","reviewed"),
        edge("apply_media","result","after_media","result"),edge("after_media","project","audio","project"),edge("apply_import","result","audio","media"),edge("audio","proposal","review_audio","proposal"),edge("review_audio","reviewed","apply_audio","reviewed")],
    "outputs":[{"name":"media","node":"apply_media","port":"result"},{"name":"audio","node":"apply_audio","port":"result"}]});
    let bound = request(s, json!({"op":"inspect"}));
    let started =
        request(s, json!({"op":"start","run_id":"place","expected_project_revision":bound["project_revision"],"binding":bound["binding"],"graph":graph}));
    assert_eq!(started["ok"], true, "{started}");
    assert_eq!(settle(s)["status"], "awaiting_review");
    let (snap, undos) = approve(s, "review_import", "apply_import");
    assert_eq!(undos, 1);

    // Media: planned from the import result's names, reviewed, applied as one Undo.
    let media = waiting_proposal(&snap, "review_media");
    assert_eq!(media["kind"], "media-place", "{snap}");
    let broll = &media["placements"][0];
    assert_eq!((broll["track"].as_str(), media["placements"][1]["track"].as_str()), (Some("V2"), Some("V3")), "{media}");
    let at = broll["start_seconds"].as_f64().unwrap();
    assert!((2.85..3.0).contains(&at), "placed in the gap just before the words: {at}");
    assert_eq!(broll["moment"]["matched"], "the real problem");
    let (snap, undos) = approve(s, "review_media", "apply_media");
    assert_eq!(undos, 1, "media placement is one Undo");
    let audio = waiting_proposal(&snap, "review_audio");
    let result = s.history.undo.len();
    let q = s.active_sequence().unwrap();
    let on = |track: usize| q.video_tracks.get(track).map(|t| t.items.clone()).unwrap_or_default();
    let (v2, v3) = (on(1), on(2));
    assert_eq!((v2.len(), v3.len()), (1, 1));
    assert_eq!(v2[0].start, Tick(broll["start"].as_i64().unwrap()));
    assert!((v2[0].duration.seconds() - 2.0).abs() < 0.05, "{}", v2[0].duration.seconds());
    let scale = v2[0].effect("motion").unwrap().param("scale").unwrap().clone();
    let keys: Vec<f64> = scale.keyframes.iter().map(|k| k.value.as_f64().unwrap()).collect();
    assert_eq!(keys.len(), 2, "slow zoom: a start and an end keyframe");
    assert!((keys[1] / keys[0] - 1.1).abs() < 1e-9 && keys[0] > 100.0, "fills the frame, then grows 10%: {keys:?}");
    let logo = &v3[0];
    let motion = logo.effect("motion").unwrap();
    let pos = motion.param("position").unwrap().value.clone();
    let (fw, fh) = (q.settings.width as f64, q.settings.height as f64);
    let logo_scale = motion.param("scale").unwrap().value.as_f64().unwrap();
    assert!((logo_scale / 100.0 * 32.0 - 0.1 * fw).abs() < 1e-6, "10% of the frame width: {logo_scale}");
    let assembly_project::ParamValue::Vec2(pos) = pos else { panic!("{pos:?}") };
    let half = 0.05 * fw; // half the logo: 10% of the frame width, square
    assert!((pos.x - (fw - 0.04 * fh - half)).abs() < 1e-6 && (pos.y - (0.04 * fh + half)).abs() < 1e-6, "top right corner: {pos:?}");
    assert_eq!(logo.effect("opacity").unwrap().param("opacity").unwrap().value.as_f64(), Some(80.0));

    // Audio: music bed with fades and gain, ducked under speech; the sound effect on the words.
    assert_eq!(audio["kind"], "audio-place");
    let tracks: Vec<&str> = audio["placements"].as_array().unwrap().iter().map(|p| p["track"].as_str().unwrap()).collect();
    let used = s.active_sequence().unwrap().audio_tracks.iter().take_while(|t| !t.items.is_empty()).count();
    assert_eq!(tracks, [format!("A{}", used + 1), format!("A{}", used + 2)], "music and the overlapping hit each take an empty track");
    let (done, undos) = approve(s, "review_audio", "apply_audio");
    assert_eq!(done["status"], "succeeded", "{done}");
    assert_eq!(undos, 1, "audio placement is one Undo");
    let clips: Vec<u64> = done["outputs"]["audio"]["payload"]["clips"].as_array().unwrap().iter().map(|c| c.as_u64().unwrap()).collect();
    assert_eq!(clips.len(), 2, "{done}");
    let (music, hit) = (clip(s, clips[0]), clip(s, clips[1]));
    assert_eq!(music.essential.as_ref().unwrap().kind, AudioType::Music);
    assert_eq!(hit.essential.as_ref().unwrap().kind, AudioType::Sfx);
    assert_eq!(music.gain_db, -6.0);
    let level = music.effect("volume").unwrap().param("level").unwrap().clone();
    assert!(level.keyframes.iter().any(|k| k.value.as_f64() == Some(-12.0)), "ducked 12 dB under speech: {:?}", level.keyframes);
    assert_eq!(level.f64_at(music.source_time_at(Tick::from_seconds_f64(5.0))), -12.0, "down while the voice talks");
    assert_eq!(level.f64_at(music.source_time_at(Tick::from_seconds_f64(1.0))), 0.0, "open before it");
    let fades = s.active_sequence().unwrap().audio_tracks.iter().flat_map(|t| t.transitions.iter()).count();
    assert_eq!(fades, 2, "fade in and fade out");
    assert!((hit.start.seconds() - 6.0).abs() < 0.15, "the hit lands on \"I started Northwind\": {}", hit.start.seconds());
    let names = |audio: bool| {
        let q = s.active_sequence().unwrap();
        let t = if audio { &q.audio_tracks } else { &q.video_tracks };
        t.iter().map(|t| t.name.clone()).collect::<Vec<_>>()
    };
    // New tracks are named for their role (the logo is furniture: "Sidebar"); the sequence's own tracks keep theirs.
    assert_eq!(
        (names(false), names(true)),
        (["Video 1", "Video 2", "Sidebar"].map(String::from).to_vec(), ["Audio 1", "Music", "SFX"].map(String::from).to_vec())
    );

    // One Undo takes the whole audio placement back.
    s.undo().unwrap();
    assert!(s.active_sequence().unwrap().find_item(ClipId(clips[0])).is_none());
    s.redo().unwrap();
    assert_eq!(s.history.undo.len(), result + 1);
    s.undo().unwrap();
    s.undo().unwrap();
    assert!(s.active_sequence().unwrap().video_tracks.iter().all(|t| t.items.is_empty()), "media Undo removed the media");
}

#[test]
fn reruns_plan_identically_and_never_stack_copies() {
    let mut f = fixture();
    let s = &mut f.s;
    let a = |n: &str| f.root.join(n).to_string_lossy().into_owned();
    let imported = s.execute("media.importApproved", json!({"paths":[a("broll.png"),a("logo.png"),a("music.wav"),a("hit.wav")]})).unwrap();
    let ids = imported["items"].as_array().unwrap();
    let names = json!({"items":{"broll":ids[0],"logo":ids[1],"music":ids[2],"hit":ids[3]}});
    let binding = json!({"sequence":s.state.active_sequence.unwrap().0});
    for (audio, settings) in [(false, media_settings()), (true, audio_settings())] {
        let first = graph_place::plan(s, &binding, Some(&names), &settings, audio).unwrap();
        assert_eq!(graph_place::plan(s, &binding, Some(&names), &settings, audio).unwrap(), first, "same input, same proposal");
        let r = graph_place::apply(s, &first).unwrap();
        assert_eq!((r["placed"].as_u64(), r["already"].as_u64()), (Some(2), Some(0)));
        let project = s.project.clone();
        let again = graph_place::plan(s, &binding, Some(&names), &settings, audio).unwrap();
        assert!(again["placements"].as_array().unwrap().iter().all(|p| p["already"] == true), "{again}");
        assert!(again["summary"].as_str().unwrap().contains("Place 0"), "{}", again["summary"]);
        let r = graph_place::apply(s, &again).unwrap();
        assert_eq!((r["placed"].as_u64(), r["already"].as_u64()), (Some(0), Some(2)));
        if !audio {
            assert_eq!(s.project, project, "nothing stacked on a rerun");
        }
    }
    // Plan errors are clear and change nothing.
    let before = s.project.clone();
    for (settings, why) in [
        (json!({"items":[]}), "at least one"),
        (json!({"items":[{"name":"nope","when_seconds":1.0}]}), "not in the imported media"),
        (json!({"items":[{"name":"broll"}]}), "set when it starts"),
        (json!({"items":[{"name":"broll","when":{"quote":"never said"}}]}), "never said"),
        (json!({"items":[{"name":"broll","when_seconds":1.0,"track":"A2"}]}), "not an V1-V99 track"),
    ] {
        let e = graph_place::plan(s, &binding, Some(&names), &settings, false).unwrap_err();
        assert!(e.contains(why), "{settings}: {e}");
    }
    let e = graph_place::plan(s, &binding, Some(&names), &json!({"items":[{"name":"broll","when_seconds":1.0}]}), true).unwrap_err();
    assert!(e.contains("has no sound"), "{e}");
    let e = graph_place::plan(s, &binding, Some(&names), &json!({"items":[{"name":"music","when_seconds":5.0,"until_seconds":4.0}]}), true).unwrap_err();
    assert!(e.contains("ends before it starts"), "{e}");
    assert_eq!(s.project, before);
}

#[test]
fn catalog_contracts_and_settings_validate() {
    use assembly_engine::workflow::node_registry::{catalog, contract};
    for (id, emits) in [("media.place", graph_place::MEDIA_EMITS), ("audio.place", graph_place::AUDIO_EMITS)] {
        let node = catalog().into_iter().find(|n| n.id == id).unwrap();
        assert!(node.executable());
        assert_eq!(contract(id).unwrap().emits, emits);
        assert!(node.inputs.iter().any(|p| p.name == "media" && !p.required));
        let ok = if id == "media.place" { media_settings() } else { audio_settings() };
        node.validate_settings(&ok).unwrap();
        assert!(node.validate_settings(&json!({"items":[{"name":"x","when":{"words":"hi"}}]})).is_err(), "moment refs are closed objects");
        assert!(node.validate_settings(&json!({"items":[{"name":"x","bogus":1}]})).is_err());
    }
}

#[test]
fn overlapping_full_frame_stills_cut_on_one_track_instead_of_stacking() {
    let mut f = fixture();
    let s = &mut f.s;
    let a = |n: &str| f.root.join(n).to_string_lossy().into_owned();
    let imported = s.execute("media.importApproved", json!({"paths":[a("broll.png"),a("logo.png")]})).unwrap();
    let ids = imported["items"].as_array().unwrap();
    let names = json!({"items":{"broll":ids[0],"logo":ids[1]}});
    let binding = json!({"sequence":s.state.active_sequence.unwrap().0});
    // Two full-frame stills 4 s long, 1 s apart, and a small logo over both.
    let settings = json!({"items":[
        {"name":"broll","when_seconds":1.0,"duration":4.0},
        {"name":"broll","when_seconds":2.0,"duration":4.0},
        {"name":"logo","when_seconds":0.0,"duration":10.0,"fit":"fit","position":"top_right","size":10.0,"stays_over_visuals":true}]});
    let plan = graph_place::plan(s, &binding, Some(&names), &settings, false).unwrap();
    let p = plan["placements"].as_array().unwrap();
    assert_eq!((p[0]["track"].as_str(), p[1]["track"].as_str()), (Some("V2"), Some("V2")), "the second still cuts in on the same track: {plan}");
    assert!((p[0]["end_seconds"].as_f64().unwrap() - p[1]["start_seconds"].as_f64().unwrap()).abs() < 1e-6, "the first ends where the second starts");
    assert_eq!((p[2]["track"].as_str(), p[2]["screen_role"].as_str()), (Some("V3"), Some("furniture")), "a logo that stays over visuals stacks above them");
    graph_place::apply(s, &plan).unwrap();
    let project = s.project.clone();
    let again = graph_place::plan(s, &binding, Some(&names), &settings, false).unwrap();
    assert!(again["placements"].as_array().unwrap().iter().all(|p| p["already"] == true), "{again}");
    graph_place::apply(s, &again).unwrap();
    assert_eq!(s.project, project, "a rerun stacks nothing");
}

/// Archival framing on a vertical short: the image at its own proportions with a margin, rounded corners (an
/// opacity mask), on a dark backdrop on the track under it, for the same time.
#[test]
fn a_framed_image_keeps_its_proportions_on_a_dark_backdrop_with_rounded_corners() {
    let mut f = fixture();
    let s = &mut f.s;
    s.execute("podcast.frame.canvas", json!({"width":1080,"height":1920})).unwrap();
    let a = |n: &str| f.root.join(n).to_string_lossy().into_owned();
    let imported = s.execute("media.importApproved", json!({"paths":[a("broll.png")]})).unwrap();
    let names = json!({"items":{"broll":imported["items"][0]}});
    let binding = json!({"sequence":s.state.active_sequence.unwrap().0});
    let settings = json!({"items":[{"name":"broll","when_seconds":1.0,"duration":3.0,"fit":"framed","motion":"slow_zoom_in"}]});
    let plan = graph_place::plan(s, &binding, Some(&names), &settings, false).unwrap();
    let p = &plan["placements"][0];
    assert_eq!((p["backdrop_track"].as_str(), p["track"].as_str()), (Some("V2"), Some("V3")), "{plan}");
    assert_eq!(p["backdrop_color"], "#000000", "no show kit: black");
    let r = graph_place::apply(s, &plan).unwrap();
    let q = s.active_sequence().unwrap();
    let image = q.find_item(ClipId(r["clips"][0].as_u64().unwrap())).unwrap().1.clone();
    let backdrop = &q.video_tracks[1].items[0];
    assert_eq!((backdrop.start, backdrop.duration), (image.start, image.duration), "the backdrop spans the image");
    assert!(matches!(&s.project.item(backdrop.item).unwrap().kind,
        assembly_project::ItemKind::Media(m) if matches!(m.media, assembly_project::MediaRef::Generator(assembly_media::generators::Generator::ColorMatte { .. }))));
    // 16x9 source on 1080 wide with a 6 % margin each side: 950.4 px wide, so a scale of 5940 %.
    let scale = image.effect("motion").unwrap().f64_at("scale", Tick::ZERO);
    assert!((scale - 950.4 / 16.0 * 100.0).abs() < 1e-6, "{scale}");
    let opacity = image.effect("opacity").unwrap();
    assert_eq!(opacity.masks.len(), 1, "rounded corners");
    let path = opacity.masks[0].path_at(Tick::ZERO);
    assert_eq!(path.vertices.len(), 8);
    let (lo, hi) = path.bounds();
    assert_eq!((lo.x, lo.y, hi.x, hi.y), (0.0, 0.0, 16.0, 9.0), "the mask covers the whole image");
    // A rerun stacks nothing (no second backdrop either).
    let project = s.project.clone();
    let again = graph_place::plan(s, &binding, Some(&names), &settings, false).unwrap();
    graph_place::apply(s, &again).unwrap();
    assert_eq!(s.project, project);
    // An explicit V2 leaves no track for the backdrop above the main picture.
    let mut low = settings.clone();
    low["items"][0]["track"] = json!("V2");
    low["items"][0]["when_seconds"] = json!(6.0);
    assert!(graph_place::plan(s, &binding, Some(&names), &low, false).unwrap_err().contains("backdrop"));
}

/// Portrait on name (History Shorts rule, restored 2026-11-05): the picture enters framed when the person is named,
/// pushes in slowly about the face (the face holds its place while the picture grows), and a name label from the
/// data sits over the bottom of the picture for its whole time, above it.
#[test]
fn a_portrait_is_framed_pushes_toward_the_face_and_carries_its_name() {
    let mut f = fixture();
    image::RgbaImage::from_pixel(30, 40, image::Rgba([200, 180, 160, 255])).save(f.root.join("ada.png")).unwrap();
    let s = &mut f.s;
    s.execute("podcast.frame.canvas", json!({"width":1080,"height":1920})).unwrap();
    let imported = s.execute("media.importApproved", json!({"paths":[f.root.join("ada.png").to_string_lossy()]})).unwrap();
    let names = json!({"items":{"ada":imported["items"][0]}});
    let binding = json!({"sequence":s.state.active_sequence.unwrap().0});
    let item =
        json!({"name":"ada","when":{"quote":"I started Northwind"},"duration":3.0,"motion":"portrait","face":[0.3, 0.1, 0.2, 0.2],"label":"Ada Lovelace"});
    let plan = graph_place::plan(s, &binding, Some(&names), &json!({"items":[item.clone()]}), false).unwrap();
    let p = &plan["placements"][0];
    assert_eq!((p["fit"].as_str(), p["backdrop_track"].as_str(), p["label"].as_str()), (Some("framed"), Some("V2"), Some("Ada Lovelace")), "{plan}");
    let r = graph_place::apply(s, &plan).unwrap();
    let q = s.active_sequence().unwrap();
    let image = q.find_item(ClipId(r["clips"][0].as_u64().unwrap())).unwrap().1.clone();
    let track = q.video_tracks.iter().position(|t| t.items.iter().any(|it| it.id == image.id)).unwrap();
    assert!((image.start.seconds() - 6.0).abs() < 0.1, "enters as the person is named: {}", image.start.seconds());
    let motion = image.effect("motion").unwrap();
    let (m0, m1) = (image.source_time_at(image.start), image.source_time_at(image.end() - q.settings.frame_rate.frame_duration()));
    let (k0, k1) = (motion.f64_at("scale", m0), motion.f64_at("scale", m1));
    // 30x40 on 1080x1920 with a 6 % margin: width-limited, 950.4 px wide.
    assert!((k0 - 950.4 / 30.0 * 100.0).abs() < 1e-6 && (k1 / k0 - 1.1).abs() < 1e-9, "{k0} -> {k1}");
    let face = |t: Tick, k: f64| {
        let at = motion.vec2_at("position", t);
        [at.x + (0.4 - 0.5) * 30.0 * k / 100.0, at.y + (0.2 - 0.5) * 40.0 * k / 100.0]
    };
    let (a, b) = (face(m0, k0), face(m1, k1));
    assert!((a[0] - b[0]).abs() < 1e-6 && (a[1] - b[1]).abs() < 1e-6, "the face holds its place: {a:?} {b:?}");
    let label: Vec<_> = q
        .video_tracks
        .iter()
        .enumerate()
        .flat_map(|(t, tr)| tr.items.iter().map(move |it| (t, it)))
        .filter(|(_, it)| s.project.podcast_graphics.contains_key(&it.item))
        .collect();
    assert_eq!(label.len(), 1);
    let (lt, l) = label[0];
    assert_eq!((l.start, l.duration, l.name.as_str()), (image.start, image.duration, "Ada Lovelace (name)"));
    assert!(lt > track, "the label sits above the picture");
    // A portrait is always framed.
    let mut filled = item.clone();
    filled["fit"] = json!("fill");
    assert!(graph_place::plan(s, &binding, Some(&names), &json!({"items":[filled]}), false).unwrap_err().contains("a portrait is framed"));
}

/// The stacking order on a sequence with a camera and a sidebar (screen layout spec section 2): a full-frame still
/// (visual) goes on a new "Graphics" track above the sidebar, a framed image (popup) at another time has its backdrop
/// on that track and itself one above; graphics placed later find their own places: a lower third (popup) over the B-roll, a full-screen chart
/// (visual) over the sidebar and under the framed image, a logo bug that stays over visuals above the visuals and
/// the popups. edit.check then finds nothing stacked wrong; a rerun adds no tracks.
#[test]
fn every_role_lands_in_stacking_order_over_cameras_and_sidebar() {
    let mut f = fixture();
    let s = &mut f.s;
    let a = |n: &str| f.root.join(n).to_string_lossy().into_owned();
    let imported = s.execute("media.importApproved", json!({"paths":[a("broll.png")]})).unwrap();
    let names = json!({"items":{"broll":imported["items"][0]}});
    let scene = |source: Value, seconds: f64| {
        json!({"version":1,"width":1920,"height":1080,"fps":30,"duration":seconds,"source":source,"layers":[
        {"key":"panel","name":"Panel","kind":"rect","rect":[480,1080],"position":[1680,540],"fill":[0,0,0,1]}]})
    };
    let graphic = |s: &mut Session, source: Value, seconds: f64, name: &str, at: f64| {
        s.execute("podcast.graphic.importScene", json!({"scene":scene(source, seconds),"name":name,"time":Tick::from_seconds_f64(at).0})).unwrap();
    };
    let camera = s.execute("file.newBlackVideo", json!({"seconds":10})).unwrap()["item"].as_u64().unwrap();
    s.execute("timeline.place", json!({"item":camera,"track":"V1","time":0,"audio":false})).unwrap();
    graphic(s, json!({"role":"furniture"}), 10.0, "Sidebar", 0.0);
    let track = |s: &Session, name: &str| {
        s.active_sequence().unwrap().video_tracks.iter().position(|t| t.items.iter().any(|i| i.name == name)).unwrap_or_else(|| panic!("{name}"))
    };
    assert_eq!(track(s, "Sidebar"), 1, "the sidebar is on V2, over the camera");
    let binding = json!({"sequence":s.state.active_sequence.unwrap().0});
    let settings = json!({"items":[{"name":"broll","when_seconds":1.0,"duration":2.0},{"name":"broll","when_seconds":5.0,"duration":2.0,"fit":"framed"}]});
    let plan = graph_place::plan(s, &binding, Some(&names), &settings, false).unwrap();
    let p = plan["placements"].as_array().unwrap();
    assert_eq!((p[0]["track"].as_str(), p[0]["screen_role"].as_str(), p[0]["insert"].as_bool()), (Some("V3"), Some("visual"), Some(true)), "{plan}");
    assert_eq!((p[1]["backdrop_track"].as_str(), p[1]["track"].as_str(), p[1]["screen_role"].as_str()), (Some("V3"), Some("V4"), Some("popup")), "{plan}");
    let r = graph_place::apply(s, &plan).unwrap();
    let (still, framed) = (r["clips"][0].as_u64().unwrap(), r["clips"][1].as_u64().unwrap());
    let marker = |s: &Session, clip: u64| s.active_sequence().unwrap().find_item(ClipId(clip)).unwrap().1.markers[0].comment.clone();
    assert_eq!(marker(s, still), "Screen role: visual; span: moment; cover: full frame", "the role is recorded on the clip");
    assert_eq!(marker(s, framed), "Screen role: popup; span: moment; cover: box");
    let on = |s: &Session, clip: u64| {
        let q = s.active_sequence().unwrap();
        let (id, _) = q.find_item(ClipId(clip)).unwrap();
        q.video_tracks.iter().position(|t| t.id == id).unwrap()
    };
    assert_eq!((track(s, "Sidebar"), on(s, still)), (1, 2), "full-frame B-roll covers the sidebar");
    graphic(s, json!({"layout":"corner_card"}), 2.0, "Lower third", 1.0);
    graphic(s, json!({"layout":"full_screen"}), 2.0, "Chart", 5.0);
    graphic(s, json!({"role":"furniture","stays_over_visuals":true}), 10.0, "Logo", 0.0);
    let (sidebar, chart, logo, lower) = (track(s, "Sidebar"), track(s, "Chart"), track(s, "Logo"), track(s, "Lower third"));
    assert!(sidebar < on(s, still) && on(s, still) < lower && lower < logo, "camera < sidebar < B-roll < lower third < logo");
    assert!(sidebar < chart && chart < on(s, framed) && on(s, framed) < logo, "sidebar < chart < framed image < logo");
    let q = s.active_sequence().unwrap();
    for (name, role) in [("Sidebar", "furniture"), ("Chart", "visual"), ("Lower third", "popup")] {
        let clip = q.video_tracks.iter().flat_map(|t| &t.items).find(|i| i.name == name).unwrap().id;
        assert_eq!(assembly_engine::workflow::screen_layout::role_of(s, q, clip).map(|r| r.name()), Some(role), "{name}");
    }
    let check = assembly_engine::workflow::graph_check::plan(
        s,
        &binding,
        &json!({"check_word_cuts":false,"check_loudness":false,"check_clipping":false,"check_picture":false,"check_gaps":false,"check_short_shots":false}),
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    assert!(!check["issues"].as_array().unwrap().iter().any(|i| i["kind"] == "stacking"), "{check}");
    let tracks = s.active_sequence().unwrap().video_tracks.len();
    let again = graph_place::plan(s, &binding, Some(&names_of(&imported)), &settings, false).unwrap();
    graph_place::apply(s, &again).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks.len(), tracks, "a rerun adds no tracks");
}
/// Graphics share one "Graphics" track (ep12 v4 review, 2026-11-05): over a camera and a sidebar (on its own
/// "Sidebar" track), a chart, a lower third and full-frame B-roll at different times all land on it; a popup over the
/// chart goes on a second "Graphics" track just above. edit.check finds nothing stacked wrong.
#[test]
fn graphics_that_never_overlap_share_one_graphics_track() {
    let mut f = fixture();
    let s = &mut f.s;
    let imported = s.execute("media.importApproved", json!({"paths":[f.root.join("broll.png").to_string_lossy()]})).unwrap();
    let camera = s.execute("file.newBlackVideo", json!({"seconds":10})).unwrap()["item"].as_u64().unwrap();
    s.execute("timeline.place", json!({"item":camera,"track":"V1","time":0,"audio":false})).unwrap();
    let graphic = |s: &mut Session, source: Value, seconds: f64, name: &str, at: f64| {
        let scene = json!({"version":1,"width":1920,"height":1080,"fps":30,"duration":seconds,"source":source,"layers":[
            {"key":"panel","name":"Panel","kind":"rect","rect":[480,300],"position":[400,800],"fill":[0,0,0,1]}]});
        s.execute("podcast.graphic.importScene", json!({"scene":scene,"name":name,"time":Tick::from_seconds_f64(at).0})).unwrap();
    };
    graphic(s, json!({"role":"furniture"}), 10.0, "Sidebar", 0.0);
    graphic(s, json!({"layout":"full_screen"}), 2.0, "Chart", 1.0);
    graphic(s, json!({"layout":"corner_card"}), 1.5, "Lower third", 4.0);
    let binding = json!({"sequence":s.state.active_sequence.unwrap().0});
    let plan =
        graph_place::plan(s, &binding, Some(&names_of(&imported)), &json!({"items":[{"name":"broll","when_seconds":6.0,"duration":2.0}]}), false).unwrap();
    graph_place::apply(s, &plan).unwrap();
    graphic(s, json!({"layout":"corner_card"}), 1.0, "Callout", 1.5);
    let q = s.active_sequence().unwrap();
    let track = |name: &str| q.video_tracks.iter().position(|t| t.items.iter().any(|i| i.name == name)).unwrap_or_else(|| panic!("{name}"));
    let names: Vec<&str> = q.video_tracks.iter().map(|t| t.name.as_str()).collect();
    let g = track("Chart");
    assert_eq!(names[track("Sidebar")], "Sidebar", "{names:?}");
    assert_eq!((track("Sidebar"), names[g]), (1, "Graphics"), "{names:?}");
    assert_eq!(q.video_tracks[g].items.len(), 3, "chart, lower third and B-roll share the track: {names:?}");
    assert_eq!(track("Lower third"), g);
    assert_eq!((track("Callout"), names[g + 1]), (g + 1, "Graphics"), "the popup over the chart goes one track above: {names:?}");
    assert_eq!(names.len(), 4, "{names:?}");
    let check = assembly_engine::workflow::graph_check::plan(
        s,
        &binding,
        &json!({"check_word_cuts":false,"check_loudness":false,"check_clipping":false,"check_picture":false,"check_gaps":false,"check_short_shots":false}),
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    assert!(!check["issues"].as_array().unwrap().iter().any(|i| i["kind"] == "stacking"), "{check}");
}
fn names_of(imported: &Value) -> Value {
    json!({"items":{"broll":imported["items"][0]}})
}

/// A free track named for other material (here "Cutout") does not take B-roll; the still goes on the next one.
#[test]
fn pictures_skip_a_track_named_for_other_material() {
    let mut f = fixture();
    let s = &mut f.s;
    let path = f.root.join("broll.png").to_string_lossy().into_owned();
    let imported = s.execute("media.importApproved", json!({"paths":[path]})).unwrap();
    s.execute("sequence.addTracks", json!({"video":1,"audio":0,"videoPlacement":"V1","name":"Cutout"})).unwrap();
    let binding = json!({"sequence":s.state.active_sequence.unwrap().0});
    let plan =
        graph_place::plan(s, &binding, Some(&names_of(&imported)), &json!({"items":[{"name":"broll","when_seconds":1.0,"duration":2.0}]}), false).unwrap();
    assert_eq!(plan["placements"][0]["track"], "V3", "{plan}");
}

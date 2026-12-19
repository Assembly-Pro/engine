//! Words tools (`captions.add`, `chapters.find`, `text.write`) on a saved episode with a transcript fixture.
//! No AI: the "AI" files are stub replies written here, as the webview would save them on Decide.
use assembly_engine::Session;
use assembly_engine::workflow::{graph_runtime, screen_layout, words};
use assembly_project::{CaptionAnchor, MarkerKind};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    root: PathBuf,
    session: Session,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
/// 10 s episode: "so before we start" (0.5-1.6), "um" (2.0-2.3), "the real problem" (3.0-4.0), "is time" (4.5-5.2),
/// "I started Northwind" (6.0-7.2), "in 2020" (7.5-8.3).
fn fixture() -> Fixture {
    fixture_with(|_| 0, json!([]))
}
/// The same episode with a speaker per word (`speaker(i)` for word `i`) and the sheet's speaker names.
fn fixture_with(speaker: impl Fn(usize) -> u64, names: Value) -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-words-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    let sheet = json!({"version":2,"episode":{"id":"w","title":"Words","durationSeconds":10,"speakers":names,
        "sources":[{"id":"main","role":"audio","file":"voice.wav"}]},"edits":[]});
    std::fs::write(root.join("edits.json"), serde_json::to_vec(&sheet).unwrap()).unwrap();
    let words: Vec<Value> = [
        ("so", 0.5, 0.7),
        ("before", 0.7, 1.0),
        ("we", 1.0, 1.2),
        ("start", 1.2, 1.6),
        ("um", 2.0, 2.3),
        ("the", 3.0, 3.2),
        ("real", 3.2, 3.5),
        ("problem", 3.5, 4.0),
        ("is", 4.5, 4.7),
        ("time", 4.7, 5.2),
        ("I", 6.0, 6.2),
        ("started", 6.2, 6.6),
        ("Northwind", 6.6, 7.2),
        ("in", 7.5, 7.7),
        ("2020", 7.7, 8.3),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (w, a, b))| json!({"word":w,"start":a,"end":b,"speaker":speaker(i)}))
    .collect();
    std::fs::write(root.join("transcript.json"), serde_json::to_vec(&json!({"words":words})).unwrap()).unwrap();
    std::fs::write(root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.1; 10 * 8000], 1, 8000)).unwrap();
    let mut session = Session::default();
    session.execute("podcast.episode.import", json!({"path":root})).unwrap();
    session.execute("file.saveAs", json!({"path":root.join("episode.assembly")})).unwrap();
    Fixture { root, session }
}
fn request(s: &mut Session, p: Value) -> Value {
    graph_runtime::request(s, &p).unwrap()
}
fn inspect(s: &mut Session) -> Value {
    request(s, json!({"op":"inspect"}))
}
fn action(s: &mut Session, op: &str, extra: Value) -> Value {
    let i = inspect(s);
    let mut p =
        json!({"op":op,"run_id":i["snapshot"]["run_id"],"expected_run_revision":i["snapshot"]["revision"],"expected_project_revision":i["project_revision"]});
    p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    request(s, p)
}
fn binding(s: &Session) -> Value {
    json!({"sequence":s.state.active_sequence.unwrap().0})
}
/// What the webview does on Decide: read the context, save the stub AI reply as a file, set path + decided_for.
fn decide(f: &mut Fixture, settings: Value, reply: Value) -> Value {
    let context = request(&mut f.session, json!({"op":"words_context","settings":settings}));
    assert_eq!(context["ok"], true, "{context}");
    let path = f.root.join(format!("ai-{}.json", NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::write(&path, serde_json::to_vec(&reply).unwrap()).unwrap();
    let mut settings = settings;
    settings["path"] = json!(path);
    settings["decided_for"] = context["context"]["fingerprint"].clone();
    settings
}
/// project -> `kind` -> review.native -> native.apply; returns the run after review, applied.
fn run_and_apply(f: &mut Fixture, run_id: &str, kind: &str, settings: Value) -> Value {
    let node = |id: &str, kind: &str, settings: Value| json!({"id":id,"type":kind,"type_version":"1","settings":settings,"skills":[]});
    let edge = |a: &str, ap: &str, b: &str, bp: &str| json!({"from":{"node":a,"port":ap},"to":{"node":b,"port":bp}});
    let graph = json!({"format":"appa.workflow","version":1,"id":format!("{run_id}-graph"),"name":"Words","nodes":[
        node("project","project.context",json!({})),node("step",kind,settings),node("review","review.native",json!({})),node("apply","native.apply",json!({}))],
        "edges":[edge("project","project","step","project"),edge("step","proposal","review","proposal"),edge("review","reviewed","apply","reviewed")],
        "outputs":[{"name":"result","node":"apply","port":"result"}]});
    let bound = inspect(&mut f.session);
    let snap = request(
        &mut f.session,
        json!({"op":"start","run_id":run_id,"expected_project_revision":bound["project_revision"],"binding":bound["binding"],"graph":graph,"expected_previous_run_revision":bound["snapshot"]["revision"]}),
    );
    assert_eq!(snap["snapshot"]["status"], "awaiting_review", "{snap}");
    let proposal = snap["snapshot"]["waiting"][0]["preview"]["proposal"].clone();
    assert_eq!(action(&mut f.session, "review", json!({"node_id":"review","decisions":{"approved":true}}))["ok"], true);
    let token = inspect(&mut f.session)["snapshot"]["waiting"][0]["review_token"].clone();
    let applied = action(&mut f.session, "apply", json!({"node_id":"apply","review_token":token}));
    assert_eq!(applied["snapshot"]["status"], "succeeded", "{applied}");
    proposal
}
fn chapters_reply() -> Value {
    json!({"version":1,"chapters":[{"title":"Before we start","first_quote":"so before we start"},{"title":"Founding Northwind","first_quote":"I started Northwind"}]})
}
fn chapter_settings() -> Value {
    json!({"min_chapters":2,"max_chapters":4,"min_minutes":0.05})
}

#[test]
fn captions_land_styled_as_one_undo_and_reruns_replace_their_track() {
    let mut f = fixture();
    let before = f.session.project.clone();
    let undo = f.session.history.undo.len();
    let settings = json!({"font":"DM Sans","size":64.0,"color":"#FFCC00","position":"top","max_chars":16,"lines":1,"language":"es","track":"Episode captions"});
    let proposal = run_and_apply(&mut f, "captions-1", "captions.add", settings.clone());
    assert_eq!(proposal["kind"], "captions");
    assert_eq!(f.session.history.undo.len(), undo + 1, "one Undo");
    let q = f.session.active_sequence().unwrap();
    let t = q.caption_tracks.iter().find(|t| t.name == "Episode captions").unwrap();
    assert_eq!((t.style.font.as_str(), t.style.size, t.style.color, t.style.anchor), ("DM Sans", 64.0, [255, 204, 0, 255], CaptionAnchor::Top));
    assert_eq!(t.language, "es");
    assert_eq!(t.captions.len() as u64, proposal["captions"].as_u64().unwrap());
    assert!(t.captions.iter().all(|c| c.text.chars().count() <= 16), "max chars per line");
    // "we" leans on the next word, so the page breaks before it
    assert_eq!(t.captions[0].text, "so before");
    // Rerun-deterministic: same proposal, and the second apply replaces the track instead of adding one.
    let again = run_and_apply(&mut f, "captions-2", "captions.add", settings);
    assert_eq!(again["captions_sha256"], proposal["captions_sha256"]);
    assert_eq!(again["replaces"].as_array().unwrap().len(), 1);
    assert_eq!(f.session.active_sequence().unwrap().caption_tracks.iter().filter(|t| t.name == "Episode captions").count(), 1);
    f.session.undo().unwrap();
    f.session.undo().unwrap();
    assert_eq!(f.session.project, before);
}

#[test]
fn highlighted_captions_get_one_cue_per_word() {
    let f = fixture();
    let b = binding(&f.session);
    let plain = words::captions(&f.session, &b, &json!({})).unwrap();
    let lit = words::captions(&f.session, &b, &json!({"highlight_words":true})).unwrap();
    assert_eq!(lit["captions"], 15, "one cue per word");
    assert!(plain["captions"].as_u64().unwrap() < 15);
    assert!(lit["first"][0].as_str().unwrap().starts_with("<b>so</b> before we"), "{}", lit["first"]);
    assert!(lit["first"][1].as_str().unwrap().starts_with("so <b>before</b> we"), "{}", lit["first"]);
    // Default style is the clean default (no show style kit yet).
    assert_eq!(plain["style"]["font"], "Inter");
}

#[test]
fn chapters_resolve_to_exact_frames_and_land_as_chapter_markers() {
    let mut f = fixture();
    let settings = decide(&mut f, chapter_settings(), chapters_reply());
    let out = words::chapters(&f.session, &binding(&f.session), &settings).unwrap();
    let list = &out["chapters"]["chapters"];
    // Two frames (30 fps) before the first word of each quote.
    assert!((list[0]["start_seconds"].as_f64().unwrap() - (0.5 - 2.0 / 30.0)).abs() < 1e-6, "{list}");
    assert!((list[1]["start_seconds"].as_f64().unwrap() - (6.0 - 2.0 / 30.0)).abs() < 1e-6, "{list}");
    assert_eq!(list[0]["end_seconds"], list[1]["start_seconds"]);
    assert_eq!(list[1]["quote"], "I started Northwind");
    assert_eq!(out, words::chapters(&f.session, &binding(&f.session), &settings).unwrap(), "replay is deterministic");
    let undo = f.session.history.undo.len();
    run_and_apply(&mut f, "chapters-1", "chapters.find", settings.clone());
    assert_eq!(f.session.history.undo.len(), undo + 1, "one Undo");
    let chapters =
        |s: &Session| s.active_sequence().unwrap().markers.iter().filter(|m| m.kind == MarkerKind::Chapter).map(|m| m.name.clone()).collect::<Vec<_>>();
    assert_eq!(chapters(&f.session), ["Before we start", "Founding Northwind"]);
    // A rerun replaces its own markers.
    let proposal = run_and_apply(&mut f, "chapters-2", "chapters.find", settings);
    assert!(proposal["summary"].as_str().unwrap().contains("replacing 2"), "{}", proposal["summary"]);
    assert_eq!(chapters(&f.session), ["Before we start", "Founding Northwind"]);
}

#[test]
fn chapter_checks_reject_invented_quotes_bad_order_and_short_chapters() {
    let mut f = fixture();
    let b = binding(&f.session);
    let mut rejected = |settings: Value, reply: Value| {
        let settings = decide(&mut f, settings, reply);
        let (code, message) = words::chapters(&f.session, &b, &settings).unwrap_err();
        assert_eq!(code, "decision_check", "{message}");
        message
    };
    let invented = json!({"version":1,"chapters":[{"title":"Intro","first_quote":"so before we start"},{"title":"Money","first_quote":"we talk about money"}]});
    assert!(rejected(chapter_settings(), invented).contains("not spoken"));
    let order = json!({"version":1,"chapters":[{"title":"Founding","first_quote":"I started Northwind"},{"title":"Intro","first_quote":"so before we start"}]});
    assert!(rejected(chapter_settings(), order).contains("does not come after"));
    let short = json!({"version":1,"chapters":[{"title":"Intro","first_quote":"so before we start"},{"title":"Problem","first_quote":"the real problem"}]});
    assert!(rejected(json!({"min_chapters":2,"max_chapters":4,"min_minutes":0.1}), short).contains("chapters last at least"));
    let long_title =
        json!({"version":1,"chapters":[{"title":"x".repeat(61),"first_quote":"so before we start"},{"title":"Founding","first_quote":"I started Northwind"}]});
    assert!(rejected(chapter_settings(), long_title).contains("1 to 60 characters"));
    assert!(rejected(json!({"min_chapters":3,"max_chapters":4,"min_minutes":0.05}), chapters_reply()).contains("write 3 to 4"));
    assert_eq!(words::chapters(&f.session, &b, &chapter_settings()).unwrap_err().0, "decision_required");
}

#[test]
fn chapter_list_is_deterministic_and_written_next_to_the_project() {
    let mut f = fixture();
    let settings = decide(&mut f, chapter_settings(), chapters_reply());
    let b = binding(&f.session);
    let chapters = words::chapters(&f.session, &b, &settings).unwrap()["chapters"].clone();
    let out = words::text(&f.session, &b, &chapters, &json!({"kind":"chapter_list"}), "list").unwrap();
    assert_eq!(out["items"][0], "0:00 Before we start\n0:05 Founding Northwind");
    let file = PathBuf::from(out["file"].as_str().unwrap());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "0:00 Before we start\n0:05 Founding Northwind\n");
    assert_eq!(out, words::text(&f.session, &b, &chapters, &json!({"kind":"chapter_list"}), "list").unwrap());
    // The context Decide reads for text.write carries the same checked chapters.
    let context = request(&mut f.session, json!({"op":"words_context","settings":{},"chapters":settings}));
    assert_eq!(context["context"]["chapters"], chapters["chapters"]);
}

#[test]
fn written_text_rejects_invented_chapter_times_and_unknown_names() {
    let mut f = fixture();
    let chapter_decision = decide(&mut f, chapter_settings(), chapters_reply());
    let b = binding(&f.session);
    let chapters = words::chapters(&f.session, &b, &chapter_decision).unwrap()["chapters"].clone();
    let base = json!({"kind":"description","names":"Eric"});
    let ok = decide(
        &mut f,
        base.clone(),
        json!({"version":1,"kind":"description","items":[{"text":"Eric on why he started Northwind. 0:05 Founding.","names":["Eric"]}]}),
    );
    let out = words::text(&f.session, &b, &chapters, &ok, "desc").unwrap();
    assert_eq!(std::fs::read_to_string(out["file"].as_str().unwrap()).unwrap(), "Eric on why he started Northwind. 0:05 Founding.\n");
    let mut rejected = |reply: Value| {
        let settings = decide(&mut f, base.clone(), reply);
        let (code, message) = words::text(&f.session, &b, &chapters, &settings, "desc").unwrap_err();
        assert_eq!(code, "decision_check", "{message}");
        message
    };
    assert!(rejected(json!({"version":1,"kind":"description","items":[{"text":"Jump to 0:07 for the story."}]})).contains("0:07 is not a chapter start"));
    assert!(rejected(json!({"version":1,"kind":"description","items":[{"text":"Maria explains.","names":["Maria"]}]})).contains("not a known name"));
    assert!(rejected(json!({"version":1,"kind":"titles","items":[{"text":"x"}]})).contains("kind \"description\""));
    let titles = decide(
        &mut f,
        json!({"kind":"titles","count":3,"max_chars":10}),
        json!({"version":1,"kind":"titles","items":[{"text":"Short"},{"text":"Far too long a title"}]}),
    );
    let message = words::text(&f.session, &b, &chapters, &titles, "titles").unwrap_err().1;
    assert!(message.contains("write exactly 3") && message.contains("write 1 to 10"), "{message}");
}

/// Host Bob asks (words 0-7: "so before we start um the real problem"), guest Robert answers mid-sentence with no pause
/// ("is time I started Northwind in 2020"), so a block would mix them if it did not break at the speaker change.
fn interview() -> Fixture {
    fixture_with(|i| if i < 8 { 1 } else { 0 }, json!([{"id":1,"name":"Bob Hale"},{"id":0,"name":"Robert Rivera"}]))
}
const MINT: [u8; 4] = [0xA3, 0xE5, 0xB5, 255];

#[test]
fn captions_hold_one_speaker_each_and_take_that_speakers_color() {
    let mut f = interview();
    // wide blocks and a long pause allowance would happily join "problem" and "is" if speakers were ignored
    let settings = json!({"max_chars":80,"lines":2,"speaker_colors":[{"speaker":"Bob Hale","color":"#A3E5B5"}]});
    let undo = f.session.history.undo.len();
    let proposal = run_and_apply(&mut f, "speakers-1", "captions.add", settings.clone());
    assert_eq!(f.session.history.undo.len(), undo + 1, "one Undo");
    assert!(proposal["summary"].as_str().unwrap().contains("colored by speaker (Bob Hale)"), "{}", proposal["summary"]);
    let q = f.session.active_sequence().unwrap();
    let t = q.caption_tracks.iter().find(|t| t.name == "Captions").unwrap();
    let words: Vec<_> = assembly_edit::transcript::sequence_words(q, &f.session.project.transcripts);
    // Every cue's words come from one speaker, and the cue carries that speaker.
    for c in &t.captions {
        let inside: Vec<_> = words.iter().filter(|w| w.start >= c.start && w.end <= c.end()).collect();
        assert!(!inside.is_empty(), "{}", c.text);
        assert!(inside.iter().all(|w| w.speaker == c.speaker), "mixed speakers in {:?}", c.text);
    }
    let bob: Vec<_> = t.captions.iter().filter(|c| c.speaker.as_deref() == Some("Bob Hale")).collect();
    let robert: Vec<_> = t.captions.iter().filter(|c| c.speaker.as_deref() == Some("Robert Rivera")).collect();
    assert!(!bob.is_empty() && !robert.is_empty());
    assert!(bob.iter().all(|c| c.style.color == Some(MINT)), "host in mint");
    assert!(robert.iter().all(|c| c.style.color.is_none()), "guest keeps the track color (white)");
    assert_eq!(t.style.color, [255, 255, 255, 255]);
    assert!(t.captions.iter().any(|c| c.text.ends_with("problem")) && t.captions.iter().any(|c| c.text.starts_with("is time")));
    // Drawn: Bob's cue is mint, Robert's white.
    let ink = |c: &assembly_project::Caption| {
        let o = assembly_captions::burn::render_caption(c, &t.style, 1920, 1080).unwrap();
        o.px.chunks(4).filter(|p| p[3] > 0.99).fold([0.0f32; 3], |a, p| [a[0] + p[0], a[1] + p[1], a[2] + p[2]])
    };
    let (b, r) = (ink(bob[0]), ink(robert[0]));
    assert!(b[1] > b[0] * 1.2, "mint text is greener than red: {b:?}");
    assert!((r[0] - r[1]).abs() < r[0] * 0.05, "white text: {r:?}");
    // Speaker numbers work too (on a transcript without names), and a name nobody speaks is refused.
    let b = binding(&f.session);
    let err = words::captions(&f.session, &b, &json!({"speaker_colors":[{"speaker":"Bob Hendrix","color":"#A3E5B5"}]})).unwrap_err();
    assert!(err.1.contains("No speaker \"Bob Hendrix\"") && err.1.contains("Robert Rivera"), "{}", err.1);
    assert!(words::captions(&f.session, &b, &json!({"speaker_colors":[{"speaker":"Bob Hale","color":"mint"}]})).is_err());
    let numbered = fixture_with(|i| if i < 8 { 1 } else { 0 }, json!([]));
    let p = words::captions(&numbered.session, &binding(&numbered.session), &json!({"speaker_colors":[{"speaker":"1","color":"#A3E5B5"}]})).unwrap();
    assert_eq!(p["speaker_colors"], json!({"Speaker 1":[0xA3, 0xE5, 0xB5, 255]}));
    // Rerun: same cues, replaces the track, colors kept; both Undos restore the project.
    let again = run_and_apply(&mut f, "speakers-2", "captions.add", settings);
    assert_eq!(again["captions_sha256"], proposal["captions_sha256"]);
    assert_eq!(again["replaces"].as_array().unwrap().len(), 1);
    let tracks: Vec<_> = f.session.active_sequence().unwrap().caption_tracks.iter().filter(|t| t.name == "Captions").collect();
    assert_eq!(tracks.len(), 1);
    assert!(tracks[0].captions.iter().filter(|c| c.speaker.as_deref() == Some("Bob Hale")).all(|c| c.style.color == Some(MINT)));
}

#[test]
fn captions_center_in_the_frame_minus_the_reserved_edges_from_the_show_or_the_step() {
    let mut f = interview();
    f.session.persistence = Some(
        assembly_engine::autosave::Persistence::start(
            &assembly_engine::autosave::AutosaveConfig::new(f.root.join("appdata")),
            assembly_engine::autosave::AutoSavePrefs::default(),
        )
        .unwrap(),
    );
    assembly_engine::workflow::show_library::show_set(&mut f.session, &json!({"show":"northwind"})).unwrap();
    let kit = json!({"captions":{"font":"DM Sans","size":54,"color":"#FFFFFF","outline":2,
        "speakers":[{"speaker":"Bob Hale","color":"#A3E5B5"}],"reserve":{"right_px":480}}});
    assembly_engine::workflow::show_library::kit_set(&mut f.session, &json!({"expected_revision":0,"style_kit":kit})).unwrap();
    let bad = json!({"captions":{"reserve":{"right":480}}});
    assert!(assembly_engine::workflow::show_library::kit_set(&mut f.session, &json!({"expected_revision":1,"style_kit":bad})).is_err(), "closed shape");
    let b = binding(&f.session);
    // The show's defaults: sidebar reserve, outline, host in mint.
    let p = words::captions(&f.session, &b, &json!({})).unwrap();
    assert_eq!(p["style"]["reserve"], json!({"left_px":0.0,"right_px":480.0,"top_px":0.0,"bottom_px":0.0}));
    assert_eq!(p["style"]["outline"], 2.0);
    assert_eq!(p["speaker_colors"], json!({"Bob Hale":[0xA3, 0xE5, 0xB5, 255]}));
    // The step overrides one edge and keeps the show's others; its colors win over the kit's.
    let settings = json!({"reserve":{"bottom_px":120},"speaker_colors":[{"speaker":"Bob Hale","color":"#FFCC00"}]});
    let p = words::captions(&f.session, &b, &settings).unwrap();
    assert_eq!(p["style"]["reserve"], json!({"left_px":0.0,"right_px":480.0,"top_px":0.0,"bottom_px":120.0}));
    assert_eq!(p["speaker_colors"]["Bob Hale"], json!([255, 204, 0, 255]));
    // Applied and drawn: every cue is centered on x = 720 (the middle of the 1440 px left of the sidebar), clear of it,
    // and sits on the 120 px bottom reserve (plus the 5 % caption margin).
    run_and_apply(&mut f, "reserve-1", "captions.add", json!({"reserve":{"bottom_px":120}}));
    let seq = f.session.active_sequence().unwrap();
    let t = seq.caption_tracks.iter().find(|t| t.name == "Captions").unwrap();
    assert_eq!(t.style.reserve.right_px, 480.0);
    for c in &t.captions {
        let o = assembly_captions::burn::render_caption(c, &t.style, 1920, 1080).unwrap();
        let cx = o.x as f32 + o.w as f32 / 2.0;
        assert!((cx - 720.0).abs() <= 1.0, "{}: centre {cx}", c.text);
        assert!(o.x as usize + o.w <= 1440, "{}: right edge {}", c.text, o.x as usize + o.w);
        assert!(o.y as usize + o.h <= 1080 - 120 - 54 + 4, "{}: bottom {}", c.text, o.y as usize + o.h);
    }
}

/// A graphic as the graphics steps place it: one rect `[cx, cy, w, h]` (centre, size), on screen `at`..`at + secs`.
/// Lecture II (2026-11-06): a show whose kit reserves a sidebar (`reserve.right_px`) on a sequence without it, captions
/// set to the full frame by the step. The candidate session that applies the step must read the same show library as
/// the session that planned it (it used to have no data folder, so its lines broke at another width and apply refused
/// with "changed since review"), and the line width follows the step's reserve, not the kit's sidebar.
#[test]
fn full_frame_captions_on_a_sidebar_show_apply_and_use_the_full_width() {
    let mut f = interview();
    let appdata = f.root.join("appdata");
    f.session.persistence = Some(
        assembly_engine::autosave::Persistence::start(
            &assembly_engine::autosave::AutosaveConfig::new(appdata.clone()),
            assembly_engine::autosave::AutoSavePrefs::default(),
        )
        .unwrap(),
    );
    f.session.data_dir = Some(appdata);
    assembly_engine::workflow::show_library::show_set(&mut f.session, &json!({"show":"demo-show"})).unwrap();
    let kit = json!({"captions":{"font":"DM Sans","size":45,"color":"#FFFFFF","lines":1,"width":0.3},"reserve":{"right_px":480}});
    assembly_engine::workflow::show_library::kit_set(&mut f.session, &json!({"expected_revision":0,"style_kit":kit})).unwrap();
    let full = json!({"reserve":{"left_px":0,"right_px":0,"top_px":0,"bottom_px":0}});
    run_and_apply(&mut f, "full-1", "captions.add", full);
    let seq = f.session.active_sequence().unwrap();
    let t = seq.caption_tracks.iter().find(|t| t.name == "Captions").unwrap();
    assert_eq!(t.style.reserve.right_px, 0.0);
    // The kit's 0.3 of 1920 px at 45 px: at most 23 characters a line (the sidebar's 1440 px would give 17).
    let longest = t.captions.iter().flat_map(|c| c.text.lines()).map(|l| l.chars().count()).max().unwrap();
    assert!((18..=23).contains(&longest), "lines broke at another width: {longest}");
}

fn place(s: &mut Session, at: f64, secs: f64, source: Value, rect: [f64; 4]) {
    let scene = json!({"version":1,"width":1920,"height":1080,"fps":30,"duration":secs,"source":source,"layers":[
        {"key":"box","name":"Box","kind":"rect","rect":[rect[2],rect[3]],"position":[rect[0],rect[1]],"fill":[1,1,1,1]}]});
    s.execute("podcast.graphic.importScene", json!({"scene":scene,"name":"Graphic","time":assembly_time::Tick::from_seconds_f64(at).0})).unwrap();
}
fn zones(s: &Session) -> screen_layout::Zones {
    screen_layout::zones(s, s.active_sequence().unwrap())
}
fn close(a: [f64; 4], b: [f64; 4]) {
    assert!(a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6), "{a:?} != {b:?}");
}

#[test]
fn zones_are_measured_from_the_furniture_on_screen() {
    let mut f = interview();
    // No furniture: the whole frame; the caption box is 45 px x 1.25 x 2 lines, 60 % wide, 5 % above the bottom.
    let z = zones(&f.session);
    close(z.visible, [0.0, 0.0, 1920.0, 1080.0]);
    close(z.caption_box, [384.0, 1026.0 - 112.5, 1152.0, 112.5]);
    // A 480 px sidebar on screen all episode: the visible area is what is left of it; captions centre on x 720.
    place(&mut f.session, 0.0, 10.0, json!({}), [1680.0, 540.0, 480.0, 1080.0]);
    let z = zones(&f.session);
    close(z.visible, [0.0, 0.0, 1440.0, 1080.0]);
    close(z.caption_box, [288.0, 1026.0 - 112.5, 864.0, 112.5]);
    assert!(z.popup_area[0] + z.popup_area[2] <= 1440.0 && z.popup_area[1] + z.popup_area[3] <= 1026.0 + 1e-6, "{:?}", z.popup_area);
    // Short graphics (a card, a full-screen chart) are not furniture: the zones do not change.
    place(&mut f.session, 7.0, 2.0, json!({"layout":"corner_card"}), [500.0, 800.0, 600.0, 200.0]);
    place(&mut f.session, 0.0, 2.0, json!({"layout":"full_screen"}), [960.0, 540.0, 1920.0, 1080.0]);
    assert_eq!(zones(&f.session), z);

    // A vertical frame: its own sizes, in shares of the frame (45 px at 1080 lines is 80 px on 1920 lines; 90 % wide).
    let mut v = fixture();
    v.session.execute("podcast.frame.canvas", json!({"width":1080,"height":1920})).unwrap();
    let z = zones(&v.session);
    close(z.visible, [0.0, 0.0, 1080.0, 1920.0]);
    close(z.caption_box, [54.0, 1824.0 - 200.0, 972.0, 200.0]);
}

#[test]
fn captions_keep_one_box_all_episode_over_cards_and_sit_low_over_full_screen_graphics() {
    let mut f = interview();
    place(&mut f.session, 0.0, 10.0, json!({}), [1680.0, 540.0, 480.0, 1080.0]);
    place(&mut f.session, 0.0, 2.0, json!({"layout":"full_screen"}), [960.0, 540.0, 1920.0, 1080.0]);
    place(&mut f.session, 7.0, 2.0, json!({"layout":"corner_card"}), [500.0, 800.0, 600.0, 200.0]);
    // An older workflow's `avoid: "auto"` is accepted and changes nothing.
    let b = binding(&f.session);
    let plain = words::captions(&f.session, &b, &json!({})).unwrap();
    assert_eq!(words::captions(&f.session, &b, &json!({"avoid":"auto"})).unwrap()["captions_sha256"], plain["captions_sha256"]);
    run_and_apply(&mut f, "box-1", "captions.add", json!({"avoid":"auto"}));
    let z = zones(&f.session);
    let q = f.session.active_sequence().unwrap();
    let t = q.caption_tracks.iter().find(|t| t.name == "Captions").unwrap();
    assert_eq!((t.style.size, t.style.reserve.right_px), (45.0, 480.0));
    assert!(t.captions[0].start.seconds() < 1.0, "captions run over the full-screen chart");
    let mut bottoms = vec![];
    // Over the full-screen chart (product decision, 2026-11-05): same size, bottom centre of the whole frame, low.
    let (under, rest): (Vec<_>, Vec<_>) = t.captions.iter().partition(|c| c.start.seconds() < 2.0);
    assert!(!under.is_empty() && !rest.is_empty());
    for c in under {
        assert_eq!((c.style.reserve, c.style.margin, c.style.size), (Some(Default::default()), Some(words::LOW_CAPTION_MARGIN as f32), None), "{}", c.text);
        let o = assembly_captions::burn::render_caption(c, &t.style, 1920, 1080).unwrap();
        assert!((o.x as f64 + o.w as f64 / 2.0 - 960.0).abs() <= 1.0 && o.y as usize + o.h > 1040 && o.y as usize + o.h <= 1080, "{}: low", c.text);
    }
    for c in rest {
        assert!(c.style.reserve.is_none() && c.style.size.is_none() && c.style.anchor.is_none(), "{}: no per-caption placement", c.text);
        let o = assembly_captions::burn::render_caption(c, &t.style, 1920, 1080).unwrap();
        let cx = o.x as f64 + o.w as f64 / 2.0;
        assert!((cx - 720.0).abs() <= 1.0, "{}: centre {cx}", c.text);
        let [x, y, w, h] = z.caption_box;
        assert!(
            o.x as f64 >= x - 16.0 && (o.x as usize + o.w) as f64 <= x + w + 16.0 && o.y as f64 >= y - 8.0,
            "{}: {} {} {} outside {:?}",
            c.text,
            o.x,
            o.y,
            o.w,
            z.caption_box
        );
        bottoms.push(o.y as usize + o.h);
        assert!(((o.y as usize + o.h) as f64 - (y + h)).abs() <= 8.0, "{}: bottom {}", c.text, o.y as usize + o.h);
    }
    bottoms.dedup();
    assert_eq!(bottoms.len(), 1, "one position everywhere else: {bottoms:?}");
}

#[test]
fn dramatic_captions_cover_their_section_big_in_the_middle() {
    let mut f = fixture();
    let settings = json!({"style":"dramatic","section":{"start":0,"end":5},"track":"Intro captions"});
    let p = run_and_apply(&mut f, "drama-1", "captions.add", settings);
    assert!(p["summary"].as_str().unwrap().contains("dramatic"), "{}", p["summary"]);
    let q = f.session.active_sequence().unwrap();
    let t = q.caption_tracks.iter().find(|t| t.name == "Intro captions").unwrap();
    assert_eq!((t.style.anchor, t.style.size, t.style.background), (CaptionAnchor::Middle, 45.0 * 2.2, false));
    assert!(t.captions.iter().all(|c| c.start.seconds() < 5.0 && !c.text.contains('\n') && c.text.chars().count() <= 16 + 7));
    // "problem" (7 letters) makes its phrase a key phrase: bold and bigger.
    let key: Vec<_> = t.captions.iter().filter(|c| c.style.size.is_some()).collect();
    assert_eq!(key.len(), 1, "{:?}", t.captions.iter().map(|c| &c.text).collect::<Vec<_>>());
    assert!(key[0].text.contains("<b>problem</b>"));
}

/// Vertical shorts: compact UPPERCASE captions about two-thirds down a 1080x1920 frame.
#[test]
fn shorts_captions_are_uppercase_and_sit_two_thirds_down_a_vertical_frame() {
    let mut f = fixture();
    f.session.execute("podcast.frame.canvas", json!({"width":1080,"height":1920})).unwrap();
    let q = f.session.active_sequence().unwrap();
    assert_eq!((q.settings.width, q.settings.height), (1080, 1920));
    let settings = json!({"uppercase":true,"y":0.67,"max_chars":16,"lines":2,"outline":4,"background":false});
    run_and_apply(&mut f, "shorts-1", "captions.add", settings);
    let q = f.session.active_sequence().unwrap();
    let t = q.caption_tracks.iter().find(|t| t.name == "Captions").unwrap();
    assert_eq!(t.style.y, Some(0.67));
    // no line ends on a hanging word ("we", "the")
    assert_eq!(t.captions[0].text, "SO BEFORE\nWE START UM");
    assert!(t.captions.iter().all(|c| c.text == c.text.to_uppercase()));
    for c in &t.captions {
        let o = assembly_captions::burn::render_caption(c, &t.style, 1080, 1920).unwrap();
        let mid = o.y as f32 + o.h as f32 / 2.0;
        assert!((mid - 0.67 * 1920.0).abs() < 12.0, "{}: centre at y {mid}", c.text);
        assert!(o.x >= 0 && o.x as usize + o.w <= 1080, "{} fits the width", c.text);
    }
    // A caption's own anchor (a full-screen graphic's bottom band) still wins over the track height.
    let mut c = t.captions[0].clone();
    c.style.anchor = Some(CaptionAnchor::Bottom);
    let o = assembly_captions::burn::render_caption(&c, &t.style, 1080, 1920).unwrap();
    assert!(o.y as f32 > 1500.0, "bottom band: {}", o.y);
}

/// Vertical shorts without a set height: one height for the whole short, recorded as the step's `y`; without face
/// analysis 78 % down. A horizontal episode keeps its bottom box.
#[test]
fn vertical_captions_without_a_height_get_one_clear_of_faces() {
    let mut f = fixture();
    let b = binding(&f.session);
    assert!(words::captions(&f.session, &b, &json!({})).unwrap()["settings"]["y"].is_null(), "horizontal: no height chosen");
    f.session.execute("podcast.frame.canvas", json!({"width":1080,"height":1920})).unwrap();
    let b = binding(&f.session);
    let p = words::captions(&f.session, &b, &json!({"uppercase":true})).unwrap();
    assert_eq!(p["settings"]["y"].as_f64(), Some(0.78));
    assert!((p["style"]["y"].as_f64().unwrap() - 0.78).abs() < 1e-6);
    assert!(p["summary"].as_str().unwrap().contains("Captions sit 78 % down the frame (no face analysis)."), "{}", p["summary"]);
    assert!((words::captions(&f.session, &b, &json!({"y":0.6})).unwrap()["style"]["y"].as_f64().unwrap() - 0.6).abs() < 1e-6, "an explicit height wins");
    run_and_apply(&mut f, "shorts-2", "captions.add", json!({"uppercase":true}));
    let q = f.session.active_sequence().unwrap();
    assert_eq!(q.caption_tracks.iter().find(|t| t.name == "Captions").unwrap().style.y, Some(0.78));
}

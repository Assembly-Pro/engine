//! Show library, `graphic.place` and `graphic.create` end to end on a saved episode. No AI: recipe files are
//! written here (the stub AI response), exactly as the webview saves them after Decide.
use assembly_engine::Session;
use assembly_engine::workflow::show_library::{self, Design, Slot, SlotKind, Status};
use assembly_engine::workflow::{graph_runtime, graphic_helpers, graphic_steps};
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
/// 10 s episode with "I started Northwind" at 6.0 s; the project's show is `northwind` with a two-color kit.
fn fixture() -> Fixture {
    fixture_with(&[("so", 0.5, 0.7), ("welcome", 0.7, 1.2), ("I", 6.0, 6.2), ("started", 6.2, 6.6), ("Northwind", 6.6, 7.2)], 10)
}
/// The same episode with these words and length (seconds).
fn fixture_with(spoken: &[(&str, f64, f64)], seconds: u32) -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-graphics-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    let sheet = json!({"version":2,"episode":{"id":"g","title":"Graphics","durationSeconds":seconds,"sources":[{"id":"main","role":"audio","file":"voice.wav"}]},"edits":[]});
    std::fs::write(root.join("edits.json"), serde_json::to_vec(&sheet).unwrap()).unwrap();
    let words: Vec<Value> = spoken.iter().map(|(w, a, b)| json!({"word":w,"start":a,"end":b,"speaker":0})).collect();
    std::fs::write(root.join("transcript.json"), serde_json::to_vec(&json!({"words":words})).unwrap()).unwrap();
    std::fs::write(root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.1; seconds as usize * 8000], 1, 8000)).unwrap();
    let mut session = Session::default();
    session.persistence = Some(
        assembly_engine::autosave::Persistence::start(
            &assembly_engine::autosave::AutosaveConfig::new(root.join("appdata")),
            assembly_engine::autosave::AutoSavePrefs::default(),
        )
        .unwrap(),
    );
    session.execute("podcast.episode.import", json!({"path":root})).unwrap();
    session.execute("file.saveAs", json!({"path":root.join("episode.assembly")})).unwrap();
    assembly_engine::workflow::show_library::show_set(&mut session, &json!({"show":"northwind"})).unwrap();
    assembly_engine::workflow::show_library::kit_set(
        &mut session,
        &json!({"expected_revision":0,"style_kit":{"colors":{"primary":"#E8424F","text":"#FFFFFF","navy":"#0A1722","mint":"#A3E5B5","soft":"#ADBDC4"},"fonts":{"heading":"DM Sans","body":"DM Sans"},
                "motion":{"in":"fade","out":"fade","in_seconds":0.5,"out_seconds":0.5},"captions":{"font":"DM Sans","size":42,"color":"#FFFFFF"}}}),
    )
    .unwrap();
    Fixture { root, session }
}
const RED: [f64; 4] = [232.0 / 255.0, 66.0 / 255.0, 79.0 / 255.0, 1.0];
fn lower_third_scene() -> Value {
    json!({"version":1,"width":1920,"height":1080,"fps":30,"duration":4,"source":{},"layers":[
        {"key":"plate","name":"Plate","kind":"rect","rect":[600,120],"position":[400,900],"fill":RED},
        {"key":"name","name":"Name","kind":"text","text":"Name","font":"DM Sans","style":"SemiBold","size":48,"position":[150,910],"fill":[1,1,1,1],
         "keys":[{"path":"transform/opacity","time":0,"value":0},{"path":"transform/opacity","time":0.5,"value":100},
                 {"path":"transform/opacity","time":3.5,"value":100},{"path":"transform/opacity","time":4,"value":0}]}]})
}
fn lower_third() -> Design {
    Design {
        name: "Lower third".into(),
        status: Status::Draft,
        version: 1,
        slots: vec![
            Slot { name: "name".into(), kind: SlotKind::Text, layer: "name".into(), ..Default::default() },
            Slot { name: "accent".into(), kind: SlotKind::Color, layer: "plate".into(), default: Some("#E8424F".into()), ..Default::default() },
        ],
        scene: lower_third_scene(),
        motion: vec![],
        out_at: Some(3.5),
        provenance: json!({"created_by":"test"}),
    }
}
fn approved_lower_third(s: &mut Session) {
    let saved = show_library::save_draft(s, "northwind", "lower-third", lower_third(), "test").unwrap();
    assembly_engine::workflow::show_library::approve(s, &json!({"design":"lower-third","version":saved.version})).unwrap();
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
fn graph(kind: &str, settings: Value) -> Value {
    let node = |id: &str, kind: &str, settings: Value| json!({"id":id,"type":kind,"type_version":"1","settings":settings,"skills":[]});
    let edge = |a: &str, ap: &str, b: &str, bp: &str| json!({"from":{"node":a,"port":ap},"to":{"node":b,"port":bp}});
    json!({"format":"appa.workflow","version":1,"id":"graphics-test","name":"Graphics","nodes":[
        node("project","project.context",json!({})),node("step",kind,settings),node("review","review.native",json!({})),node("apply","native.apply",json!({}))],
        "edges":[edge("project","project","step","project"),edge("step","proposal","review","proposal"),edge("review","reviewed","apply","reviewed")],
        "outputs":[{"name":"result","node":"apply","port":"result"}]})
}
/// Start, review, apply. Returns the proposal that was reviewed.
fn run_to_apply(s: &mut Session, kind: &str, settings: Value) -> Value {
    let bound = inspect(s);
    let snap = request(
        s,
        json!({"op":"start","run_id":format!("run-{}",NEXT.fetch_add(1, Ordering::SeqCst)),"expected_project_revision":bound["project_revision"],"binding":bound["binding"],"graph":graph(kind, settings),"expected_previous_run_revision":bound["snapshot"]["revision"]}),
    );
    assert_eq!(snap["snapshot"]["status"], "awaiting_review", "{snap}");
    let proposal = snap["snapshot"]["waiting"][0]["preview"]["proposal"].clone();
    assert_eq!(action(s, "review", json!({"node_id":"review","decisions":{"approved":true}}))["ok"], true);
    let token = inspect(s)["snapshot"]["waiting"][0]["review_token"].clone();
    let applied = action(s, "apply", json!({"node_id":"apply","review_token":token}));
    assert_eq!(applied["snapshot"]["status"], "succeeded", "{applied}");
    proposal
}
fn graphics_text(s: &Session) -> String {
    s.project.podcast_graphics.values().map(|g| g.project.to_string()).collect()
}

#[test]
fn library_is_scoped_to_the_show_and_copies_carry_provenance() {
    let mut f = fixture();
    let s = &mut f.session;
    approved_lower_third(s);
    show_library::save_draft(s, "northwind", "chapter-card", lower_third(), "test").unwrap();
    let mut other = lower_third();
    other.name = "Other show card".into();
    let v = show_library::save_draft(s, "other-show", "card", other, "test").unwrap().version;
    assembly_engine::workflow::show_library::approve(s, &json!({"show":"other-show","design":"card","version":v})).unwrap();

    let listed = assembly_engine::workflow::show_library::list(s, &json!({})).unwrap();
    let ids: Vec<&str> = listed["designs"].as_array().unwrap().iter().map(|d| d["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["lower-third"], "drafts and other shows' designs are invisible");
    assert_eq!(listed["style_kit"]["captions"]["font"], "DM Sans");
    assert!(assembly_engine::workflow::show_library::get(s, &json!({"design":"card"})).is_err());
    assert!(assembly_engine::workflow::show_library::get(s, &json!({"design":"chapter-card"})).is_err(), "drafts are not handed to tools");
    assert!(
        graphic_steps::plan_place(s, &binding(s), None, None, &json!({"design":"card","slots":[{"name":"name","value":"Eric"}],"when":[{"seconds":1}]}))
            .is_err()
    );
    assert!(assembly_engine::workflow::show_library::approve(s, &json!({"design":"chapter-card","version":9})).is_err(), "approve the version you reviewed");

    let copied = assembly_engine::workflow::show_library::copy(s, &json!({"from_show":"other-show","design":"card"})).unwrap();
    assert_eq!(copied["design"]["status"], "draft");
    assert_eq!(copied["design"]["provenance"]["copied_from"]["show"], "other-show");
    assembly_engine::workflow::show_library::approve(s, &json!({"design":"card","version":1})).unwrap();
    assert_eq!(assembly_engine::workflow::show_library::get(s, &json!({"design":"card"})).unwrap()["design"]["name"], "Other show card");
    // The source show is untouched.
    assert_eq!(assembly_engine::workflow::show_library::kit_get(s, &json!({"show":"other-show"})).unwrap()["style_kit"], json!({}));
    assert_eq!(show_library::style_kit(s).unwrap()["captions"]["size"], 42);
    // Approved designs are never overwritten by a new draft.
    assert!(show_library::save_draft(s, "northwind", "lower-third", lower_third(), "test").is_err());
}

#[test]
fn place_fills_slots_retimes_and_lands_as_one_undo() {
    let mut f = fixture();
    approved_lower_third(&mut f.session);
    let settings = json!({"design":"lower-third","slots":[{"name":"name","value":"Eric Founder"}],"when":[{"quote":"I started Northwind"},{"seconds":1}],"duration":4.5,"track":2});
    let s = &mut f.session;
    let first = graphic_steps::plan_place(s, &binding(s), None, None, &settings).unwrap();
    assert_eq!(first, graphic_steps::plan_place(s, &binding(s), None, None, &settings).unwrap(), "rerun is deterministic");
    assert_eq!(first["stills"].as_array().unwrap().len(), 3);
    let scene = &first["commands"][0]["params"]["scene"];
    assert_eq!(scene["layers"][1]["text"], "Eric Founder");
    assert_eq!(scene["duration"], 4.5);
    assert_eq!(scene["layers"][1]["keys"][3]["time"], 4.5, "the out animation moves to the new end");
    assert_eq!(scene["layers"][1]["keys"][1]["time"], 0.5, "the in animation stays");
    assert_eq!(first["commands"][0]["params"]["track"], 1);
    assert!((first["placements"][0]["at_seconds"].as_f64().unwrap() - (6.0 - 2.0 / 30.0)).abs() < 0.001, "{}", first["placements"]);
    assert!(
        graphic_steps::plan_place(s, &binding(s), None, None, &json!({"design":"lower-third","when":[{"seconds":1}]})).is_err(),
        "slot without default must be filled"
    );
    assert!(
        graphic_steps::plan_place(
            s,
            &binding(s),
            None,
            None,
            &json!({"design":"lower-third","slots":[{"name":"name","value":"x"}],"when":[{"seconds":1}],"duration":2})
        )
        .is_err()
    );

    let before = s.project.clone();
    let undo = s.history.undo.len();
    let proposal = run_to_apply(s, "graphic.place", settings);
    assert_eq!(proposal["kind"], "graphic-commands");
    assert_eq!(s.history.undo.len(), undo + 1, "one Undo");
    assert_eq!(s.project.podcast_graphics.len(), before.podcast_graphics.len() + 2);
    assert!(graphics_text(s).contains("Eric Founder"));
    let q = s.active_sequence().unwrap();
    let counts: Vec<usize> = q.video_tracks.iter().map(|t| t.items.len()).collect();
    assert!(q.video_tracks.get(1).is_some_and(|t| t.items.len() == 2), "both on V2: {counts:?}");
    s.undo().unwrap();
    assert_eq!(s.project, before);
}

fn decide(f: &mut Fixture, settings: &Value, recipe: Value) -> Value {
    let context = request(&mut f.session, json!({"op":"graphic_create_context","settings":settings}));
    assert_eq!(context["ok"], true, "{context}");
    assert!(context["context"]["motion_commands"].as_array().unwrap().iter().any(|c| c["id"] == "layer.style.add"));
    let path = f.root.join(format!("recipe-{}.json", NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::write(&path, serde_json::to_vec(&recipe).unwrap()).unwrap();
    let mut settings = settings.clone();
    settings["path"] = json!(path);
    settings["decided_for"] = context["context"]["fingerprint"].clone();
    settings
}
fn chart_recipe() -> Value {
    json!({"version":1,"note":"bars compare years",
        "scene":{"version":1,"width":1920,"height":1080,"fps":30,"duration":5,"source":{},"layers":[
            {"key":"title","name":"Title","kind":"text","text":"Revenue","font":"DM Sans","style":"SemiBold","size":64,"position":[200,150],"fill":[1,1,1,1]}]},
        "chart":{"kind":"bar","box":[200,300,800,500],"colors":["#E8424F"],"source_line":{"color":"#FFFFFF"}}})
}

#[test]
fn create_one_off_replays_the_saved_recipe_with_exact_chart_shapes() {
    let mut f = fixture();
    let data = f.root.join("data.json");
    std::fs::write(&data, json!({"source":"Source: test ledger, 2026","values":[{"label":"2024","value":10},{"label":"2025","value":40}]}).to_string())
        .unwrap();
    let settings = decide(&mut f, &json!({"brief":"revenue by year","mode":"one_off","data":data,"when":[{"seconds":2}]}), chart_recipe());
    let s = &mut f.session;
    let first = graphic_steps::plan_create(s, &binding(s), None, &settings, "one_off").unwrap();
    assert_eq!(first, graphic_steps::plan_create(s, &binding(s), None, &settings, "one_off").unwrap(), "replay without AI is deterministic");
    let layers = first["commands"][0]["params"]["scene"]["layers"].as_array().unwrap();
    let exact = graphic_helpers::chart("bar", &[10.0, 40.0], [200.0, 300.0, 800.0, 500.0], None).unwrap();
    let bar = &exact["bars"][0];
    let b0 = layers.iter().find(|l| l["key"] == "chart/0").unwrap();
    assert_eq!(b0["rect"], json!([bar["width"], bar["height"]]));
    assert_eq!(b0["position"][1].as_f64().unwrap(), bar["y"].as_f64().unwrap() + bar["height"].as_f64().unwrap() / 2.0);
    assert_eq!(layers.iter().find(|l| l["key"] == "chart/source").unwrap()["text"], "Source: test ledger, 2026");
    assert_eq!(first["note"], "bars compare years");
    assert_eq!(first["stills"].as_array().unwrap().len(), 3);
    // Names come from data: the step id names the one-off, chart helpers are numbered.
    assert_eq!(first["commands"][0]["params"]["name"], "one off");
    let names: Vec<&str> = layers.iter().filter_map(|l| l["name"].as_str()).collect();
    assert!(names.contains(&"Tick 1") && names.contains(&"Gridline 2") && names.contains(&"Category 2"), "{names:?}");

    let undo = s.history.undo.len();
    run_to_apply(s, "graphic.create", settings.clone());
    assert_eq!(s.history.undo.len(), undo + 1);
    assert!(graphics_text(s).contains("Source: test ledger, 2026"));
    let q = s.active_sequence().unwrap();
    assert!(q.video_tracks.iter().flat_map(|t| &t.items).any(|c| c.name == "step"), "the clip is named for the step");
    assert!(graphics_text(s).contains(r#""name":"step""#) && !graphics_text(s).contains("Original generated graphic"), "so is the composition");

    // A different brief is a different decision.
    let mut changed = settings.clone();
    changed["brief"] = json!("revenue, as a donut");
    assert_eq!(graphic_steps::plan_create(s, &binding(s), None, &changed, "one_off").unwrap_err().0, "decision_stale");
    let mut empty = settings;
    empty["path"] = json!("");
    assert_eq!(graphic_steps::plan_create(s, &binding(s), None, &empty, "one_off").unwrap_err().0, "decision_required");
}

#[test]
fn create_validation_rejects_disallowed_commands_and_off_kit_style() {
    let mut f = fixture();
    let base = json!({"brief":"a title","mode":"one_off","when":[{"seconds":1}]});
    let scene = |fill: Value, font: &str| {
        json!({"version":1,"width":1920,"height":1080,"fps":30,"duration":3,"source":{},"layers":[
            {"key":"t","name":"T","kind":"text","text":"Hi","font":font,"style":"SemiBold","size":64,"position":[200,150],"fill":fill}]})
    };
    for (recipe, reason) in [
        (json!({"version":1,"scene":scene(json!([1,1,1,1]),"DM Sans"),"motion":[{"id":"project.delete","params":{}}]}), "not an allowed motion command"),
        (json!({"version":1,"scene":scene(json!([0,0,1,1]),"DM Sans")}), "not a style kit color"),
        (json!({"version":1,"scene":scene(json!([1,1,1,1]),"Spectral")}), "not a style kit font"),
        (json!({"version":1,"scene":scene(json!([1,1,1,1]),"DM Sans"),"chart":{"kind":"bar","box":[0,0,10,10],"colors":["#E8424F"]}}), "needs a data file"),
        (json!({"version":1,"scene":scene(json!([1,1,1,1]),"DM Sans"),"script":"x"}), "no field `script`"),
    ] {
        let settings = decide(&mut f, &base, recipe);
        let (code, message) = graphic_steps::plan_create(&f.session, &binding(&f.session), None, &settings, "one_off").unwrap_err();
        assert_eq!(code, "graphic_recipe", "{message}");
        assert!(message.contains(reason), "{message}");
    }
    // The brief may override the kit, explicitly.
    let mut off = base.clone();
    off["off_kit"] = json!(true);
    let settings = decide(
        &mut f,
        &off,
        json!({"version":1,"scene":scene(json!([0,0,1,1]),"Spectral"),"motion":[{"id":"layer.style.add","params":{"layer":"T","style":"dropShadow"}}]}),
    );
    let ok = graphic_steps::plan_create(&f.session, &binding(&f.session), None, &settings, "one_off");
    assert!(ok.as_ref().is_ok_and(|p| p["commands"][1]["id"] == "podcast.graphic.command"), "{ok:?}");
}

/// A one-off without easing eases in and out; a longer placement only stretches the hold (out_at derived at the
/// exit); an out_at inside the entrance is refused.
#[test]
fn create_one_off_eases_its_keys_and_keeps_the_exit_at_the_end() {
    let mut f = fixture();
    let base = json!({"brief":"a name","mode":"one_off","when":[{"seconds":1}],"duration":6});
    let settings = decide(&mut f, &base, json!({"version":1,"scene":lower_third_scene()}));
    let p = graphic_steps::plan_create(&f.session, &binding(&f.session), None, &settings, "one_off").unwrap();
    let scene = &p["commands"][0]["params"]["scene"];
    assert_eq!(scene["version"], 2, "a plain version 1 scene moves up so it can ease");
    let keys = scene["layers"][1]["keys"].as_array().unwrap();
    assert!(keys.iter().all(|k| k["easing"]["in"]["influence"] == 60 && k["easing"]["out"]["influence"] == 60), "{keys:?}");
    let times: Vec<f64> = keys.iter().map(|k| k["time"].as_f64().unwrap()).collect();
    assert_eq!(times, [0.0, 0.5, 5.5, 6.0], "the exit moved with the end, the entrance stayed");
    let settings = decide(&mut f, &base, json!({"version":1,"scene":lower_third_scene(),"out_at":0.2}));
    let (code, message) = graphic_steps::plan_create(&f.session, &binding(&f.session), None, &settings, "one_off").unwrap_err();
    assert!(code == "graphic_recipe" && message.contains("out_at"), "{message}");
}

#[test]
fn create_reusable_saves_a_draft_that_place_can_use_once_approved() {
    let mut f = fixture();
    let mut recipe = json!({"version":1,"scene":lower_third_scene(),"out_at":3.5,"note":"name over a red plate",
        "slots":[{"name":"name","type":"text","layer":"name"},{"name":"accent","type":"color","layer":"plate","default":"#E8424F"}]});
    let settings = decide(
        &mut f,
        &json!({"brief":"lower third","mode":"reusable_design","design":"guest-lower-third","slots":[{"name":"name","type":"text"},{"name":"accent","type":"color"}]}),
        recipe.clone(),
    );
    let before = f.session.project.clone();
    let proposal = run_to_apply(&mut f.session, "graphic.create", settings);
    assert_eq!(proposal["kind"], "graphic-design");
    assert_eq!(proposal["stills"].as_array().unwrap().len(), 3);
    assert_eq!(f.session.project, before, "saving a design does not touch the timeline");
    let s = &mut f.session;
    assert!(assembly_engine::workflow::show_library::list(s, &json!({})).unwrap()["designs"].as_array().unwrap().is_empty(), "drafts wait for approval");
    let drafts = assembly_engine::workflow::show_library::drafts(s, &json!({})).unwrap();
    assert_eq!(drafts["designs"]["guest-lower-third"]["provenance"]["created_by"], "graphic.create");
    assert!(
        graphic_steps::plan_place(
            s,
            &binding(s),
            None,
            None,
            &json!({"design":"guest-lower-third","slots":[{"name":"name","value":"Eric"}],"when":[{"seconds":1}]})
        )
        .is_err()
    );
    assembly_engine::workflow::show_library::approve(s, &json!({"design":"guest-lower-third","version":1})).unwrap();
    let placed = graphic_steps::plan_place(
        s,
        &binding(s),
        None,
        None,
        &json!({"design":"guest-lower-third","slots":[{"name":"name","value":"Eric"}],"when":[{"seconds":1}]}),
    )
    .unwrap();
    assert_eq!(placed["commands"][0]["params"]["scene"]["layers"][1]["text"], "Eric");

    // Declared slots must match the step's slots.
    recipe["slots"] = json!([{"name":"title","type":"text","layer":"name"}]);
    let settings = decide(&mut f, &json!({"brief":"lower third","mode":"reusable_design","design":"other","slots":[{"name":"name","type":"text"}]}), recipe);
    let (code, message) = graphic_steps::plan_create(&f.session, &binding(&f.session), None, &settings, "one_off").unwrap_err();
    assert_eq!(code, "graphic_recipe", "{message}");
}

#[test]
fn helper_queries_are_assistant_reads_and_approval_is_not() {
    let mut f = fixture();
    let s = &mut f.session;
    let shapes = assembly_engine::workflow::graphic_helpers::chart_query(s, &json!({"kind":"pie","values":[1,1],"box":[0,0,100,100]})).unwrap();
    assert_eq!(shapes["wedges"][1]["start_deg"], 180.0);
    let map = assembly_engine::workflow::graphic_helpers::map_query(
        s,
        &json!({"view":{"bbox":[-10,-10,10,10],"width":200,"height":200},"places":[{"name":"c","lat":0,"lon":0}]}),
    )
    .unwrap();
    assert_eq!(map["places"][0]["x"], 100.0);
    assert_eq!(s.execute("podcast.assistant.query", json!({"id":"graphics.showLibrary","params":{}})).unwrap()["result"]["show"], "northwind");
    // Both steps are in the catalog with their contract (the assistant context caps the catalog at 64 types).
    let catalog = request(s, json!({"op":"catalog"}));
    let types = catalog["node_types"].as_array().unwrap();
    assert!(types.len() <= 64, "{}", types.len());
    let create = types.iter().find(|t| t["id"] == "graphic.create").unwrap();
    assert_eq!((create["grammar"].as_str(), create["ai_point"].as_str()), (Some("director"), Some("path")));
    assert_eq!(types.iter().find(|t| t["id"] == "graphic.place").unwrap()["emits"], json!(graphic_steps::EMITS));
}

// ---- Topic sidebar: list + index slots, timed index, chapter-list wiring, library save ----

const NAVY: &str = "#0A1722";
const MINT: &str = "#A3E5B5";
const SOFT: &str = "#ADBDC4";
fn rgba(hex: &str) -> Value {
    json!(graphic_helpers::rgba(hex).unwrap())
}
/// Panel with an entrance (fade in by 0.5 s) and an exit from 3.5 s, three rows of fill + text.
fn sidebar() -> Value {
    let mut layers = vec![json!({"key":"panel","name":"panel","kind":"rect","rect":[480,1080],"position":[1680,540],"fill":rgba(NAVY),
        "keys":[{"path":"transform/opacity","time":0,"value":0},{"path":"transform/opacity","time":0.5,"value":100},
                {"path":"transform/opacity","time":3.5,"value":100},{"path":"transform/opacity","time":4,"value":0}]})];
    for n in 1..=3 {
        layers.push(json!({"key":format!("row-{n}-fill"),"name":"fill","kind":"rect","rect":[428,62],"position":[1682,200 + n * 76],"fill":rgba(NAVY)}));
        layers.push(json!({"key":format!("row-{n}"),"name":"row","kind":"text","text":"","font":"DM Sans","style":"SemiBold","size":27,"position":[1486,210 + n * 76],"fill":[1,1,1,1]}));
    }
    json!({"name":"Topic sidebar","out_at":3.5,
        "scene":{"version":2,"width":1920,"height":1080,"fps":30,"duration":4,"source":{},"layers":layers},
        "slots":[{"name":"topics","type":"list","rows":[["row-1","row-1-fill"],["row-2","row-2-fill"],["row-3","row-3-fill"]]},
                 {"name":"current","type":"index","list":"topics","states":{"current":[NAVY,MINT],"past":[SOFT,null],"upcoming":["#FFFFFF",NAVY]}}]})
}
/// Library save and approve run the style kit check (and the layout region when the design names one).
#[test]
fn library_save_and_approve_check_the_style_kit_and_region() {
    let mut f = fixture();
    let s = &mut f.session;
    let mut off = sidebar();
    off["scene"]["layers"][0]["fill"] = json!([0.0, 0.0, 1.0, 1.0]);
    let err = assembly_engine::workflow::show_library::save(s, &json!({"id":"sidebar","design":off})).unwrap_err().to_string();
    assert!(err.contains("not a style kit color"), "{err}");
    let mut boxed = sidebar();
    boxed["scene"]["source"] = json!({"layout":"center_modal"});
    let err = assembly_engine::workflow::show_library::save(s, &json!({"id":"sidebar","design":boxed})).unwrap_err().to_string();
    assert!(err.contains("panel spans"), "the sidebar leaves a centred panel's region: {err}");
    // A draft that no longer matches the kit (the kit changed) is not approved.
    let saved = assembly_engine::workflow::show_library::save(s, &json!({"id":"sidebar","design":sidebar()})).unwrap();
    let revision = assembly_engine::workflow::show_library::kit_get(s, &json!({})).unwrap()["revision"].clone();
    assembly_engine::workflow::show_library::kit_set(s, &json!({"expected_revision":revision,"style_kit":{"colors":{"primary":"#E8424F"}}})).unwrap();
    let err = assembly_engine::workflow::show_library::approve(s, &json!({"design":"sidebar","version":saved["design"]["version"]})).unwrap_err().to_string();
    assert!(err.contains("not a style kit color"), "{err}");
}
fn approved_sidebar(s: &mut Session) {
    let saved = assembly_engine::workflow::show_library::save(s, &json!({"id":"sidebar","design":sidebar()})).unwrap();
    assert_eq!(saved["design"]["status"], "draft");
    assembly_engine::workflow::show_library::approve(s, &json!({"design":"sidebar","version":saved["design"]["version"]})).unwrap();
}
fn layer<'a>(scene: &'a Value, key: &str) -> Option<&'a Value> {
    scene["layers"].as_array().unwrap().iter().find(|l| l["key"] == key)
}
/// (time, color) of a layer's hold color keys.
fn color_keys(scene: &Value, key: &str) -> Vec<(f64, Value)> {
    let keys = layer(scene, key).unwrap()["keys"].as_array().cloned().unwrap_or_default();
    keys.iter()
        .filter(|k| k["path"] == "paint/fillColor")
        .map(|k| {
            assert_eq!(k["hold"], true, "color keys hold");
            (k["time"].as_f64().unwrap(), k["value"].clone())
        })
        .collect()
}
fn opacity_times(scene: &Value, key: &str) -> Vec<f64> {
    layer(scene, key).unwrap()["keys"].as_array().unwrap().iter().filter(|k| k["path"] == "transform/opacity").map(|k| k["time"].as_f64().unwrap()).collect()
}

#[test]
fn list_fills_rows_hides_unused_and_a_timed_index_holds_inside_one_placement() {
    let mut f = fixture();
    let s = &mut f.session;
    approved_sidebar(s);
    let settings = json!({"design":"sidebar","when":[{"seconds":1}],"duration":8,"slots":[{"name":"topics","items":["Opening","Founding Northwind"]},
        {"name":"current","timed":[{"at":{"seconds":2},"row":1},{"at":{"quote":"I started Northwind"},"row":2}]}]});
    let first = graphic_steps::plan_place(s, &binding(s), None, None, &settings).unwrap();
    assert_eq!(first, graphic_steps::plan_place(s, &binding(s), None, None, &settings).unwrap(), "rerun is deterministic");
    let imports: Vec<&Value> = first["commands"].as_array().unwrap().iter().filter(|c| c["id"] == "podcast.graphic.importScene").collect();
    assert_eq!(imports.len(), 1, "one placed graphic for the whole span");
    let scene = &imports[0]["params"]["scene"];
    assert_eq!(layer(scene, "row-1").unwrap()["text"], "Opening");
    assert_eq!(layer(scene, "row-2").unwrap()["text"], "Founding Northwind");
    assert!(layer(scene, "row-3").is_none() && layer(scene, "row-3-fill").is_none(), "the unused row is hidden");
    // The entrance plays once (0..0.5 s) and the exit moves to the end; the highlight moves with hold keys only.
    assert_eq!(opacity_times(scene, "panel"), [0.0, 0.5, 7.5, 8.0]);
    assert!(layer(scene, "row-1").unwrap()["keys"].as_array().unwrap().iter().all(|k| k["path"] == "paint/fillColor"));
    // Placed at 1 s: row 1 is current from 2 s (scene 1 s), row 2 from the quote (5.933 s, scene 4.933 s).
    let quote = 6.0 - 2.0 / 30.0 - 1.0;
    let near = |a: &[(f64, Value)], b: &[(f64, Value)]| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x.0 - y.0).abs() < 0.02 && x.1 == y.1);
    let ink = color_keys(scene, "row-1");
    assert!(near(&ink, &[(0.0, rgba("#FFFFFF")), (1.0, rgba(NAVY)), (quote, rgba(SOFT))]), "{ink:?}");
    let fill = color_keys(scene, "row-1-fill");
    assert!(near(&fill, &[(0.0, rgba(NAVY)), (1.0, rgba(MINT)), (quote, rgba(NAVY))]), "past keeps the design's fill: {fill:?}");
    let fill2 = color_keys(scene, "row-2-fill");
    assert!(near(&fill2, &[(0.0, rgba(NAVY)), (quote, rgba(MINT))]), "{fill2:?}");

    // A static row needs no keys; rows past the list and lists longer than the rows are refused.
    let fixed = graphic_steps::plan_place(
        s,
        &binding(s),
        None,
        None,
        &json!({"design":"sidebar","when":[{"seconds":1}],"slots":[{"name":"topics","items":["A","B"]},{"name":"current","row":2}]}),
    )
    .unwrap();
    let scene2 = &fixed["commands"][0]["params"]["scene"];
    assert!(color_keys(scene2, "row-2-fill").is_empty());
    assert_eq!(layer(scene2, "row-2-fill").unwrap()["fill"], rgba(MINT));
    assert_eq!(layer(scene2, "row-1").unwrap()["fill"], rgba(SOFT));
    for bad in [
        json!([{"name":"topics","items":["A"]},{"name":"current","row":2}]),
        json!([{"name":"topics","items":["A","B","C","D"]}]),
        json!([{"name":"current","row":1}]),
    ] {
        assert!(graphic_steps::plan_place(s, &binding(s), None, None, &json!({"design":"sidebar","when":[{"seconds":1}],"slots":bad})).is_err(), "{bad}");
    }

    let before = s.project.clone();
    let undo = s.history.undo.len();
    let proposal = run_to_apply(s, "graphic.place", settings);
    assert_eq!(proposal["commands"], first["commands"]);
    assert_eq!(s.history.undo.len(), undo + 1, "one Undo");
    assert_eq!(s.project.podcast_graphics.len(), before.podcast_graphics.len() + 1);
    assert!(graphics_text(s).contains("Founding Northwind"));
    s.undo().unwrap();
    assert_eq!(s.project, before);
}

#[test]
fn a_chapter_list_input_fills_the_sidebar_and_moves_the_highlight_at_each_chapter() {
    let mut f = fixture();
    approved_sidebar(&mut f.session);
    let chapter_settings = json!({"min_chapters":2,"max_chapters":4,"min_minutes":0.05});
    let context = request(&mut f.session, json!({"op":"words_context","settings":chapter_settings}));
    let path = f.root.join("chapters-ai.json");
    let reply =
        json!({"version":1,"chapters":[{"title":"Opening","first_quote":"so welcome"},{"title":"Founding Northwind","first_quote":"I started Northwind"}]});
    std::fs::write(&path, reply.to_string()).unwrap();
    let mut chapter_settings = chapter_settings;
    chapter_settings["path"] = json!(path);
    chapter_settings["decided_for"] = context["context"]["fingerprint"].clone();

    let place = json!({"design":"sidebar","chapters":{"list":"topics","index":"current"}});
    let s = &mut f.session;
    assert_eq!(graphic_steps::plan_place(s, &binding(s), None, None, &place).unwrap_err().0, "missing_input", "the chapters setting needs the input");
    let node = |id: &str, kind: &str, settings: Value| json!({"id":id,"type":kind,"type_version":"1","settings":settings,"skills":[]});
    let edge = |a: &str, ap: &str, b: &str, bp: &str| json!({"from":{"node":a,"port":ap},"to":{"node":b,"port":bp}});
    let graph = json!({"format":"appa.workflow","version":1,"id":"sidebar-test","name":"Sidebar","nodes":[
        node("project","project.context",json!({})),node("chapters","chapters.find",chapter_settings),node("step","graphic.place",place),
        node("review","review.native",json!({})),node("apply","native.apply",json!({}))],
        "edges":[edge("project","project","chapters","project"),edge("project","project","step","project"),edge("chapters","chapters","step","chapters"),
            edge("step","proposal","review","proposal"),edge("review","reviewed","apply","reviewed")],
        "outputs":[{"name":"result","node":"apply","port":"result"}]});
    let bound = inspect(s);
    let snap =
        request(s, json!({"op":"start","run_id":"sidebar-1","expected_project_revision":bound["project_revision"],"binding":bound["binding"],"graph":graph}));
    assert_eq!(snap["snapshot"]["status"], "awaiting_review", "{snap}");
    let proposal = &snap["snapshot"]["waiting"][0]["preview"]["proposal"];
    assert_eq!(proposal["chapters"]["count"], 2);
    assert_eq!(proposal["placements"].as_array().unwrap().len(), 1);
    let start = proposal["placements"][0]["at_seconds"].as_f64().unwrap();
    assert!((start - (0.5 - 2.0 / 30.0)).abs() < 0.001, "starts at the first chapter: {start}");
    assert!((proposal["duration_seconds"].as_f64().unwrap() - (10.0 - start)).abs() < 0.001, "spans to the last chapter's end");
    let scene = &proposal["commands"][0]["params"]["scene"];
    assert_eq!(layer(scene, "row-2").unwrap()["text"], "Founding Northwind");
    assert!(layer(scene, "row-3").is_none());
    let fill2 = color_keys(scene, "row-2-fill");
    assert_eq!(fill2.len(), 2);
    assert!((fill2[1].0 - (6.0 - 2.0 / 30.0 - start)).abs() < 0.02 && fill2[1].1 == rgba(MINT), "{fill2:?}");
    assert_eq!(layer(scene, "row-1-fill").unwrap()["fill"], rgba(MINT), "the first chapter is current as the sidebar enters");
}

#[test]
fn saving_a_design_is_the_users_command_and_versions_the_library_file() {
    let mut f = fixture();
    let s = &mut f.session;
    approved_sidebar(s);
    let file = f.root.join("appdata/show-library/northwind.json");
    let lib: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(lib["version"], 2, "a list/index design makes the file version 2");
    assert_eq!(lib["designs"]["sidebar"]["provenance"]["created_by"], "graphic.library.save");
    assert!(assembly_engine::workflow::show_library::list(s, &json!({})).unwrap()["designs"][0]["slots"][0]["rows"].is_array());
    // Broken slot maps are refused.
    let mut bad = sidebar();
    bad["slots"][1]["list"] = json!("nope");
    assert!(assembly_engine::workflow::show_library::save(s, &json!({"id":"bad","design":bad})).is_err());
    let mut bad = sidebar();
    bad["slots"][1]["states"]["past"] = json!([SOFT]);
    assert!(assembly_engine::workflow::show_library::save(s, &json!({"id":"bad","design":bad})).is_err());
    assert!(assembly_engine::workflow::show_library::save(s, &json!({"id":"sidebar","design":sidebar()})).is_err(), "approved designs are never overwritten");
}

/// Tonight's drafts (product decision, 2026-11-04): a draft lower third and chapter card are placed for review before anyone
/// approves them, but only when the workflow author asked (`allow_draft`), only from the current show, and labelled.
#[test]
fn a_draft_is_placed_only_when_allowed_labelled_and_once_per_chapter() {
    let mut f = fixture();
    let s = &mut f.session;
    show_library::save_draft(s, "northwind", "lower-third", lower_third(), "test").unwrap();
    let place = json!({"design":"lower-third","slots":[{"name":"name","value":"Bob Hale"}],"when":[{"seconds":1}]});
    let (code, message) = graphic_steps::plan_place(s, &binding(s), None, None, &place).unwrap_err();
    assert_eq!(code, "design", "approved-only stays the default: {message}");

    let mut allowed = place.clone();
    allowed["allow_draft"] = json!(true);
    let proposal = graphic_steps::plan_place(s, &binding(s), None, None, &allowed).unwrap();
    assert_eq!(
        (proposal["draft"].as_bool(), proposal["design"]["id"].as_str(), proposal["design"]["version"].as_u64()),
        (Some(true), Some("lower-third"), Some(1))
    );
    assert!(proposal["summary"].as_str().unwrap().contains("DRAFT"), "{proposal}");
    assert_eq!(proposal["commands"][0]["params"]["name"], "Lower third (draft v1, needs approval)");

    // Another show's draft is out of reach, even when drafts are allowed.
    show_library::save_draft(s, "othershow", "card", lower_third(), "test").unwrap();
    let mut other = allowed.clone();
    other["design"] = json!("card");
    assert_eq!(graphic_steps::plan_place(s, &binding(s), None, None, &other).unwrap_err().0, "design");

    // Applied through the runner: the graphic on the timeline carries the draft label.
    run_to_apply(s, "graphic.place", allowed);
    assert!(
        graphics_text(s).contains("needs approval") || s.project.items.values().any(|i| i.name.contains("needs approval")),
        "the placed graphic is labelled"
    );

    // One placement per chapter, the title slot filled from each chapter.
    let chapters = json!({"binding":binding(s),"sha256":"x","chapters":[
        {"title":"Opening","start_seconds":0.5,"end_seconds":6.0},{"title":"Founding Northwind","start_seconds":6.0,"end_seconds":10.0}]});
    let cards = json!({"design":"lower-third","allow_draft":true,"chapters":{"each":"name"},"duration":4});
    let proposal = graphic_steps::plan_place(s, &binding(s), Some(&chapters), None, &cards).unwrap();
    let at: Vec<f64> = proposal["placements"].as_array().unwrap().iter().map(|p| p["at_seconds"].as_f64().unwrap()).collect();
    assert_eq!(at.len(), 2);
    assert!((at[0] - 0.5).abs() < 0.04 && (at[1] - 6.0).abs() < 0.04, "{at:?}");
    let texts: Vec<&Value> = proposal["commands"].as_array().unwrap().iter().map(|c| &c["params"]["scene"]["layers"][1]["text"]).collect();
    assert_eq!(texts, [&json!("Opening"), &json!("Founding Northwind")]);
    assert_eq!(graphic_steps::plan_place(s, &binding(s), None, None, &cards).unwrap_err().0, "missing_input");
}

// ---- Axes, layouts, basemaps, sidebar scroll (ep12 review, 2026-11-04) ----

#[test]
fn a_chart_always_has_axes_and_a_layout_keeps_it_in_its_region() {
    let mut f = fixture();
    let data = f.root.join("spread.json");
    std::fs::write(
        &data,
        json!({"source":"Source: EIA","unit":"dollars per barrel","values":[{"label":"2010","value":1.5},{"label":"2011","value":-12.33},{"label":"2012","value":1.66}]})
            .to_string(),
    )
    .unwrap();
    let base = json!({"brief":"spread","mode":"one_off","data":data,"when":[{"seconds":2}],"layout":"full_screen"});
    let recipe = |bx: Value, extra: Value| {
        let mut r = json!({"version":1,"note":"signed bars",
            "scene":{"version":1,"width":1920,"height":1080,"fps":30,"duration":5,"source":{},"layers":[]},
            "chart":{"kind":"bar","box":bx,"colors":["#E8424F"],"axes":{"color":"#FFFFFF"},"source_line":{"color":"#FFFFFF"}}});
        r.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        r
    };
    let settings = decide(&mut f, &base, recipe(json!([200, 160, 900, 640]), json!({})));
    let p = graphic_steps::plan_create(&f.session, &binding(&f.session), None, &settings, "one_off").unwrap();
    assert_eq!(p["layout"], "full_screen");
    let layers = p["commands"][0]["params"]["scene"]["layers"].as_array().unwrap();
    let get = |k: &str| layers.iter().find(|l| l["key"] == k).unwrap_or_else(|| panic!("{k}"));
    // -14..2 in steps of 2 over 640 px: 80 px a step; zero at y 240.
    let ticks: Vec<(&str, f64)> = layers
        .iter()
        .filter(|l| l["key"].as_str().unwrap().starts_with("chart/tick/"))
        .map(|l| (l["text"].as_str().unwrap(), (l["position"][1].as_f64().unwrap() - 26.0 * 0.35).round()))
        .collect();
    assert_eq!(ticks.first(), Some(&("-14", 800.0)));
    assert_eq!(ticks.last(), Some(&("2", 160.0)));
    assert_eq!(get("chart/zero")["path"]["vertices"], json!([[200.0, 240.0], [1100.0, 240.0]]));
    assert_eq!(get("chart/x/1")["text"], "2011");
    assert_eq!(get("chart/unit")["text"], "dollars per barrel");

    // A full-screen graphic takes the track above the sidebar: an explicit track is refused.
    let mut tracked = settings.clone();
    tracked["track"] = json!(2);
    assert_eq!(graphic_steps::plan_create(&f.session, &binding(&f.session), None, &tracked, "one_off").unwrap_err().0, "invalid_settings");
    // Axes cannot be turned off, and a corner card must stay in the bottom-left region.
    for (settings, reason) in [
        (base.clone(), "the axes themselves are always drawn"),
        (
            {
                let mut c = base.clone();
                c["layout"] = json!("corner_card");
                c
            },
            "a corner_card graphic stays inside x 77..883, y 486..1004",
        ),
    ] {
        let r = if reason.contains("axes") {
            recipe(json!([200, 200, 900, 640]), json!({"chart":{"kind":"bar","box":[200,200,900,640],"colors":["#E8424F"],"axes":false}}))
        } else {
            recipe(json!([200, 200, 900, 640]), json!({}))
        };
        let s = decide(&mut f, &settings, r);
        let (code, message) = graphic_steps::plan_create(&f.session, &binding(&f.session), None, &s, "one_off").unwrap_err();
        assert_eq!(code, "graphic_recipe");
        assert!(message.contains(reason), "{message}");
    }
    // A center modal dims the frame behind it with the kit's darkest color.
    let modal = json!({"brief":"one number","mode":"one_off","when":[{"seconds":2}],"layout":"center_modal"});
    let s = decide(
        &mut f,
        &modal,
        json!({"version":1,"scene":{"version":1,"width":1920,"height":1080,"fps":30,"duration":4,"source":{},"layers":[
            {"key":"n","name":"N","kind":"text","text":"2,000,000","font":"DM Sans","style":"SemiBold","size":120,"position":[600,560],"fill":[1,1,1,1]}]}}),
    );
    let p = graphic_steps::plan_create(&f.session, &binding(&f.session), None, &s, "one_off").unwrap();
    let dim = &p["commands"][0]["params"]["scene"]["layers"][0];
    assert_eq!(dim["key"], "layout/dim");
    // The placed graphic records its layout (captions `avoid: "auto"` reads it off the timeline).
    assert_eq!(p["commands"][0]["params"]["scene"]["source"]["layout"], "center_modal");
    assert_eq!(dim["fill"], json!([10.0 / 255.0, 23.0 / 255.0, 34.0 / 255.0, 0.6]), "the kit's darkest color (navy)");
}

#[test]
fn a_map_draws_on_a_real_basemap_aligned_in_web_mercator() {
    let mut f = fixture();
    let image = f.root.join("basemap.png");
    image::RgbImage::from_fn(160, 90, |x, _| image::Rgb([20, (x % 255) as u8, 60])).save(&image).unwrap();
    // A 16:9 Web Mercator view around the equator.
    let n = (2.0 * (32f64.to_radians() * 9.0 / 32.0).exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees();
    let basemap = json!({"name":"test","style":"satellite","image":image,"bbox":[-16.0, -n, 16.0, n],"projection":"web-mercator","zoom":5.2,
        "source":"Test tiles","attribution":"Source: test imagery"});
    let base = json!({"brief":"two places","mode":"one_off","when":[{"seconds":2}],"layout":"full_screen","basemap":basemap,
        "places":[{"name":"A","lat":0.0,"lon":0.0},{"name":"B","lat":0.0,"lon":8.0}]});
    let context = request(&mut f.session, json!({"op":"graphic_create_context","settings":base}));
    assert!((context["context"]["map"]["positions_full_canvas"]["places"][1]["x"].as_f64().unwrap() - 1440.0).abs() < 1e-6, "{context}");
    let recipe = |layers: Value| {
        json!({"version":1,"note":"locator","scene":{"version":1,"width":1920,"height":1080,"fps":30,"duration":4,"source":{},"layers":layers},
            "map":{"marker":{"radius":12,"color":"#E8424F"},"labels":{"size":30,"color":"#FFFFFF"},"routes":[{"from":"A","to":"B"}]}})
    };
    let settings = decide(&mut f, &base, recipe(json!([])));
    let p = graphic_steps::plan_create(&f.session, &binding(&f.session), None, &settings, "one_off").unwrap();
    let layers = p["commands"][0]["params"]["scene"]["layers"].as_array().unwrap();
    assert_eq!(layers[0]["key"], "map-basemap", "the basemap is the bottom layer");
    assert_eq!(layers[0]["asset"], json!(image));
    let get = |k: &str| layers.iter().find(|l| l["key"] == k).unwrap_or_else(|| panic!("{k}"));
    let x = get("map-place/1")["position"][0].as_f64().unwrap();
    assert!((x - 1440.0).abs() < 1e-6, "{x}");
    assert_eq!(get("map-basemap/source")["text"], "Source: test imagery");
    let credit = graphic_helpers::layer_bounds(get("map-basemap/source")).unwrap();
    assert!(credit[1] + credit[3] > 918.0 && credit[1] + credit[3] <= 1080.0, "the credit sits at the bottom of the frame: {credit:?}");
    get("map-route/0");
    assert_eq!(p["stills"].as_array().unwrap().len(), 3, "the basemap decodes and renders");
    // An opaque plate over the map is refused: the map must stay visible.
    let hidden = decide(
        &mut f,
        &base,
        recipe(json!([{"key":"bg","name":"bg","kind":"rect","rect":[1920,1080],"position":[960,540],"fill":[232.0 / 255.0, 66.0 / 255.0, 79.0 / 255.0, 1]}])),
    );
    let (code, message) = graphic_steps::plan_create(&f.session, &binding(&f.session), None, &hidden, "one_off").unwrap_err();
    assert_eq!(code, "graphic_recipe");
    assert!(message.contains("covers the basemap"), "{message}");
    // No basemap: no map.
    let mut bare = base.clone();
    bare.as_object_mut().unwrap().remove("basemap");
    let bare = decide(&mut f, &bare, recipe(json!([])));
    assert!(graphic_steps::plan_create(&f.session, &binding(&f.session), None, &bare, "one_off").unwrap_err().1.contains("needs a basemap"));
}

#[test]
fn a_scrolling_sidebar_moves_the_list_up_at_each_change_inside_one_placement() {
    let mut f = fixture();
    let s = &mut f.session;
    let mut design = sidebar();
    design["slots"][1]["scroll"] = json!({"row":1,"ease_seconds":0.5});
    let saved = assembly_engine::workflow::show_library::save(s, &json!({"id":"sidebar","design":design})).unwrap();
    assembly_engine::workflow::show_library::approve(s, &json!({"design":"sidebar","version":saved["design"]["version"]})).unwrap();
    let settings = json!({"design":"sidebar","when":[{"seconds":1}],"duration":8,"slots":[{"name":"topics","items":["Opening","Founding Northwind","Next"]},
        {"name":"current","timed":[{"at":{"seconds":2},"row":1},{"at":{"quote":"I started Northwind"},"row":2}]}]});
    let p = graphic_steps::plan_place(s, &binding(s), None, None, &settings).unwrap();
    let imports: Vec<&Value> = p["commands"].as_array().unwrap().iter().filter(|c| c["id"] == "podcast.graphic.importScene").collect();
    assert_eq!(imports.len(), 1, "one placement");
    let scene = &imports[0]["params"]["scene"];
    let keys = |key: &str, path: &str| -> Vec<(f64, Value)> {
        layer(scene, key).unwrap()["keys"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|k| k["path"] == path)
            .map(|k| (k["time"].as_f64().unwrap(), k["value"].clone()))
            .collect()
    };
    // The change to row 2 at the quote (scene 4.933 s): the list moves up one row (76 px) over 0.5 s, eased.
    let t = 6.0 - 2.0 / 30.0 - 1.0;
    let near = |a: f64, b: f64| (a - b).abs() < 0.02;
    let pos = keys("row-2", "transform/position");
    assert_eq!(pos.len(), 2, "{pos:?}");
    assert!(near(pos[0].0, t) && pos[0].1 == json!([1486.0, 362.0, 0.0]), "{pos:?}");
    assert!(near(pos[1].0, t + 0.5) && pos[1].1 == json!([1486.0, 286.0, 0.0]), "{pos:?}");
    assert!(layer(scene, "row-2").unwrap()["keys"].as_array().unwrap().iter().any(|k| k["easing"]["in"]["speed"] == 0));
    assert_eq!(keys("row-3-fill", "transform/position")[1].1, json!([1682.0, 352.0, 0.0]), "upcoming rows follow");
    // The past row scrolls off the top: it fades out as it moves; the others stay visible.
    let fade = keys("row-1", "transform/opacity");
    assert!(near(fade[0].0, t) && fade[0].1 == json!(100.0) && fade[1].1 == json!(0.0), "{fade:?}");
    assert!(keys("row-2", "transform/opacity").iter().all(|k| k.1 == json!(100.0)));
    // The highlight still holds on the colors.
    assert!(!color_keys(scene, "row-2-fill").is_empty());
    // A scroll row outside the list is refused when the design is saved.
    let mut bad = sidebar();
    bad["slots"][1]["scroll"] = json!({"row":9});
    assert!(assembly_engine::workflow::show_library::save(s, &json!({"id":"sidebar-bad","design":bad})).is_err());
}

#[test]
fn a_full_screen_graphic_uses_the_whole_frame_and_a_corner_card_its_bottom_left_spot() {
    let mut f = fixture();
    let data = f.root.join("years.json");
    std::fs::write(&data, json!({"source":"Source: EIA","unit":"dollars","values":[{"label":"2010","value":1},{"label":"2011","value":3}]}).to_string())
        .unwrap();
    let base = json!({"brief":"years","mode":"one_off","data":data,"when":[{"seconds":2}],"layout":"full_screen"});
    let context = request(&mut f.session, json!({"op":"graphic_create_context","settings":base}));
    let full = context["context"]["layouts"].as_array().unwrap().iter().find(|l| l["layout"] == "full_screen").unwrap().clone();
    assert!(full["text_bottom"].is_null(), "no caption band: captions hide while a full-screen graphic is up");
    // A chart box down to y 950 is shortened: labels and the source line stay above the low caption strip (captions
    // sit low over a full-screen chart, product decision 2026-11-05).
    let recipe = |layers: Value| {
        json!({"version":1,"scene":{"version":1,"width":1920,"height":1080,"fps":30,"duration":5,"source":{},"layers":layers},
            "chart":{"kind":"bar","box":[200,150,1500,800],"colors":["#E8424F"],"axes":{"color":"#FFFFFF"},"source_line":{"color":"#FFFFFF"}}})
    };
    let s = decide(&mut f, &base, recipe(json!([])));
    let p = graphic_steps::plan_create(&f.session, &binding(&f.session), None, &s, "one_off").unwrap();
    let layers = p["commands"][0]["params"]["scene"]["layers"].as_array().unwrap();
    let expected = graphic_helpers::chart_layers(
        &json!({"kind":"bar","box":[200,150,1500,800],"colors":["#E8424F"],"axes":{"color":"#FFFFFF"},"source_line":{"color":"#FFFFFF"}}),
        &json!({"source":"Source: EIA","unit":"dollars","values":[{"label":"2010","value":1},{"label":"2011","value":3}]}),
        "DM Sans",
        1080.0,
    )
    .unwrap();
    let get = |k: &str| layers.iter().find(|l| l["key"] == k).unwrap().clone();
    assert_eq!(get("chart/0"), expected.iter().find(|l| l["key"] == "chart/0").unwrap().clone(), "the scene uses the chart layout");
    let source = graphic_helpers::layer_bounds(&get("chart/source")).unwrap();
    let strip = 1080.0 * assembly_engine::workflow::words::low_caption_top();
    assert!(source[1] + source[3] <= strip + 0.5 && source[1] + source[3] > strip - 40.0, "the source line sits just above the caption strip: {source:?}");
    // The recipe's own text near the bottom is fine too.
    let low = decide(
        &mut f,
        &base,
        recipe(
            json!([{"key":"note","name":"Note","kind":"text","text":"Note","font":"DM Sans","style":"SemiBold","size":40,"position":[200,1000],"fill":[1,1,1,1]}]),
        ),
    );
    graphic_steps::plan_create(&f.session, &binding(&f.session), None, &low, "one_off").unwrap();
    // A corner card stays in its bottom-left spot; its plate is compacted to its text (screen layout spec section 4).
    let mut corner = base.clone();
    corner["layout"] = json!("corner_card");
    let c = decide(
        &mut f,
        &corner,
        json!({"version":1,"scene":{"version":1,"width":1920,"height":1080,"fps":30,"duration":5,"source":{},"layers":[
        {"key":"plate","name":"Plate","kind":"rect","rect":[700,200],"position":[460,880],"fill":[1,1,1,1]},
        {"key":"t","name":"T","kind":"text","text":"WTI","font":"DM Sans","style":"SemiBold","size":40,"position":[140,960],"fill":[1,1,1,1]}]}}),
    );
    let p = graphic_steps::plan_create(&f.session, &binding(&f.session), None, &c, "one_off").unwrap();
    let plate = graphic_helpers::layer_bounds(&p["commands"][0]["params"]["scene"]["layers"][0]).unwrap();
    assert!((plate[0] - 110.0).abs() < 1e-6 && (plate[1] - 780.0).abs() < 1e-6 && plate[2] < 700.0, "compacted, not moved: {plate:?}");
}

/// The blur adjustment layers on the open sequence: (track index, track name, start, duration, blurriness).
fn blur_layers(s: &Session) -> Vec<(usize, String, i64, i64, f64)> {
    let q = s.active_sequence().unwrap();
    q.video_tracks
        .iter()
        .enumerate()
        .flat_map(|(k, t)| t.items.iter().map(move |it| (k, t, it)))
        .filter(|(_, _, it)| it.name == "Blur behind")
        .map(|(k, t, it)| (k, t.name.clone(), it.start.0, it.duration.0, it.effect("gaussian_blur").unwrap().f64_at("blurriness", assembly_time::Tick::ZERO)))
        .collect()
}
fn graphic_clips(s: &Session) -> Vec<(usize, i64, i64)> {
    let q = s.active_sequence().unwrap();
    q.video_tracks
        .iter()
        .enumerate()
        .flat_map(|(k, t)| t.items.iter().map(move |it| (k, it)))
        .filter(|(_, it)| s.project.podcast_graphics.contains_key(&it.item))
        .map(|(k, it)| (k, it.start.0, it.duration.0))
        .collect()
}
fn big_number() -> Value {
    json!({"version":1,"scene":{"version":1,"width":1920,"height":1080,"fps":30,"duration":4,"source":{},"layers":[
        {"key":"n","name":"N","kind":"text","text":"2,000,000","font":"DM Sans","style":"SemiBold","size":120,"position":[600,560],"fill":RED}]}})
}

#[test]
fn blur_behind_lays_one_blur_layer_under_the_graphic_and_a_rerun_replaces_it() {
    let mut f = fixture();
    let modal = json!({"brief":"one number","mode":"one_off","when":[{"seconds":2}],"layout":"center_modal","track":2,"blur_behind":30});
    let s = decide(&mut f, &modal, big_number());
    let p = graphic_steps::plan_create(&f.session, &binding(&f.session), None, &s, "one_off").unwrap();
    assert_eq!(p["blur_behind"], 30.0);
    let undo = f.session.history.undo.len();
    run_to_apply(&mut f.session, "graphic.create", s);
    assert_eq!(f.session.history.undo.len(), undo + 1, "one Undo");
    let g = graphic_clips(&f.session);
    let blur = blur_layers(&f.session);
    assert_eq!((g.len(), blur.len()), (1, 1));
    let ((gk, gs, gd), (bk, name, bs, bd, amount)) = (g[0], blur[0].clone());
    assert_eq!((bk + 1, name.as_str(), bs, bd, amount), (gk, "Blur behind", gs, gd, 30.0), "right under the graphic, same time");
    // A rerun (full screen: a visual, so under the center modal, a popup) replaces the blur instead of stacking a
    // second one.
    let full = json!({"brief":"one number","mode":"one_off","when":[{"seconds":2}],"layout":"full_screen","blur_behind":12});
    let s = decide(&mut f, &full, big_number());
    run_to_apply(&mut f.session, "graphic.create", s);
    let blur = blur_layers(&f.session);
    assert_eq!(blur.len(), 1, "{blur:?}");
    let low = graphic_clips(&f.session).into_iter().map(|g| g.0).min().unwrap();
    assert_eq!((blur[0].0 + 1, blur[0].4), (low, 12.0), "under the new graphic, the lower one");
    // A corner card keeps the speaker in view: no blur.
    let corner = json!({"brief":"x","mode":"one_off","when":[{"seconds":2}],"layout":"corner_card","blur_behind":20});
    let card = json!({"version":1,"scene":{"version":1,"width":1920,"height":1080,"fps":30,"duration":4,"source":{},"layers":[
        {"key":"t","name":"T","kind":"text","text":"WTI","font":"DM Sans","style":"SemiBold","size":40,"position":[120,800],"fill":[1,1,1,1]}]}});
    let s = decide(&mut f, &corner, card);
    assert_eq!(graphic_steps::plan_create(&f.session, &binding(&f.session), None, &s, "one_off").unwrap_err().0, "invalid_settings");
}

/// Shorts: graphics on a 1080x1920 sequence lay out in the vertical frame, and a full-screen title can leave its
/// backing transparent (a thumbnail title over the photo under it).
#[test]
fn graphics_lay_out_on_a_vertical_frame_and_a_full_screen_title_may_be_transparent() {
    let mut f = fixture();
    f.session.execute("podcast.frame.canvas", json!({"width":1080,"height":1920})).unwrap();
    let base = json!({"brief":"title","mode":"one_off","when":[{"seconds":2}],"layout":"full_screen"});
    let context = request(&mut f.session, json!({"op":"graphic_create_context","settings":base}));
    let c = &context["context"];
    assert_eq!((c["canvas"]["width"].as_u64(), c["canvas"]["height"].as_u64()), (Some(1080), Some(1920)));
    let layout = |l: &str| c["layouts"].as_array().unwrap().iter().find(|x| x["layout"] == l).unwrap().clone();
    assert_eq!(layout("full_screen")["region"], json!([0.0, 0.0, 1080.0, 1920.0]));
    assert!(layout("full_screen")["text_bottom"].is_null(), "no caption band: captions hide under a full-screen graphic");
    let modal = layout("center_modal")["region"].clone();
    assert!((modal[0].as_f64().unwrap() - 216.0).abs() < 1e-9 && (modal[2].as_f64().unwrap() - 648.0).abs() < 1e-9, "{modal}");
    // Only text, no backing rect: placed as is, nothing behind it is covered.
    let title = json!({"version":1,"scene":{"version":1,"width":1080,"height":1920,"fps":30,"duration":4,"source":{},"layers":[
        {"key":"title","name":"Title","kind":"text","text":"THE LAST EMPEROR","font":"DM Sans","style":"SemiBold","size":110,"position":[80,700],"fill":[1,1,1,1]}]}});
    let s = decide(&mut f, &base, title);
    let p = graphic_steps::plan_create(&f.session, &binding(&f.session), None, &s, "one_off").unwrap();
    let layers = p["commands"][0]["params"]["scene"]["layers"].as_array().unwrap();
    assert_eq!(layers.len(), 1, "no backing added: {layers:?}");
    run_to_apply(&mut f.session, "graphic.create", s);
    assert_eq!(graphic_clips(&f.session).len(), 1);
    // Full screen owns the whole vertical frame (low text is fine); a corner card stays in its vertical region
    // (y 864..1786).
    let low = json!({"version":1,"scene":{"version":1,"width":1080,"height":1920,"fps":30,"duration":4,"source":{},"layers":[
        {"key":"t","name":"T","kind":"text","text":"Low","font":"DM Sans","style":"SemiBold","size":60,"position":[80,1800],"fill":[1,1,1,1]}]}});
    let s = decide(&mut f, &base, low.clone());
    graphic_steps::plan_create(&f.session, &binding(&f.session), None, &s, "one_off").unwrap();
    let corner = json!({"brief":"x","mode":"one_off","when":[{"seconds":2}],"layout":"corner_card"});
    let s = decide(&mut f, &corner, low);
    let (code, message) = graphic_steps::plan_create(&f.session, &binding(&f.session), None, &s, "one_off").unwrap_err();
    assert_eq!(code, "graphic_recipe");
    assert!(message.contains("stays inside x 43..497, y 864..1786"), "{message}");
}

// ---- Timed maps and charts (Round B, 2026-11-04) ----

/// A 90 s episode about the Permian: words 0.3 s long, 0.4 s apart, from each sentence's start.
fn permian() -> Fixture {
    let sentences = [
        (5.0, "so the Permian basin in west Texas is where the oil comes from"),
        (15.0, "Midland sits right in the middle of it"),
        (25.0, "then pipelines carry the crude down to Houston on the coast"),
        (35.0, "about 5.4 million barrels a day move that way"),
        (50.0, "and that is why the Permian matters so much"),
        (70.0, "now let us talk about something else"),
    ];
    let mut spoken = vec![];
    for (t0, text) in sentences {
        for (i, w) in text.split_whitespace().enumerate() {
            let a = t0 + 0.4 * i as f64;
            spoken.push((w, a, a + 0.3));
        }
    }
    fixture_with(&spoken, 90)
}
fn timed_map(f: &Fixture) -> Value {
    let image = f.root.join("basemap.png");
    image::RgbImage::from_fn(160, 90, |x, _| image::Rgb([20, (x % 255) as u8, 60])).save(&image).unwrap();
    let n = (2.0 * (32f64.to_radians() * 9.0 / 32.0).exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees();
    let shapes = f.root.join("shapes.json");
    std::fs::write(
        &shapes,
        json!({"source":"Source: test pipelines","areas":[{"name":"Permian Basin","points":[[-2,-2],[2,-2],[2,2],[-2,2]]}],
            "lines":[{"name":"Permian Highway","kind":"pipeline","points":[[0,0],[8,0]]}],"labels":[{"name":"Gulf","lon":10,"lat":-3}]})
        .to_string(),
    )
    .unwrap();
    json!({"brief":"where Permian oil goes","mode":"one_off","timed":true,"when":[{"quote":"so the Permian basin"}],"layout":"full_screen","shapes":shapes,
        "basemap":{"image":image,"bbox":[-16.0, -n, 16.0, n],"projection":"web-mercator","attribution":"Source: test imagery"},
        "places":[{"name":"Midland","lat":0.0,"lon":0.0},{"name":"Houston","lat":0.0,"lon":8.0}]})
}
fn map_recipe(beats: Value) -> Value {
    json!({"version":1,"note":"Permian to Houston","layout":"full_screen",
        "scene":{"version":2,"width":1920,"height":1080,"fps":30,"duration":6,"source":{},"layers":[
            {"key":"title","name":"Title","kind":"text","text":"Permian oil","font":"DM Sans","style":"SemiBold","size":56,"position":[120,120],"fill":[1,1,1,1],
             "keys":[{"path":"transform/opacity","time":0,"value":0},{"path":"transform/opacity","time":0.5,"value":100},
                     {"path":"transform/opacity","time":5.5,"value":100},{"path":"transform/opacity","time":6,"value":0}]}]},
        "map":{"marker":{"radius":12,"color":"#E8424F"},"labels":{"size":30,"color":"#FFFFFF"},"routes":[{"from":"Midland","to":"Houston"}]},
        "beats":beats,"until":{"quote":"why the Permian matters so much"}})
}
fn permian_beats() -> Value {
    json!([{"quote":"the Permian basin in west Texas","do":"zoom","to":["Permian Basin","Houston"]},
        {"quote":"Midland sits right","do":"place","name":"Midland"},
        {"quote":"pipelines carry the crude","do":"line","name":"Permian Highway"},
        {"quote":"carry the crude down to Houston","do":"move","icon":"tanker","along":"Midland to Houston","seconds":4},
        {"quote":"about 5.4 million barrels","do":"stat","text":"5.4 million barrels a day","near":"Houston"}])
}

#[test]
fn a_timed_map_arrives_builds_and_leaves_with_a_beat_table() {
    let mut f = permian();
    let base = timed_map(&f);
    let context = request(&mut f.session, json!({"op":"graphic_create_context","settings":base}));
    let c = &context["context"];
    let lines = c["transcript"].as_array().unwrap();
    assert_eq!(lines[0]["text"], "so the Permian basin in west Texas is where the", "{c}");
    assert_eq!(lines[0]["at"], 5.0);
    assert_eq!(c["shapes"]["lines"][0]["name"], "Permian Highway");
    assert_eq!(c["shape_positions_full_canvas"]["lines"][0]["points"], json!([[960.0, 540.0], [1440.0, 540.0]]), "{c}");

    let settings = decide(&mut f, &base, map_recipe(permian_beats()));
    let s = &mut f.session;
    let p = graphic_steps::plan_create(s, &binding(s), None, &settings, "permian_map").unwrap();
    assert_eq!(p, graphic_steps::plan_create(s, &binding(s), None, &settings, "permian_map").unwrap(), "replay is deterministic");
    let beats = p["timed"]["beats"].as_array().unwrap();
    let rows: Vec<(&str, &str)> = beats.iter().map(|b| (b["quote"].as_str().unwrap(), b["do"].as_str().unwrap())).collect();
    assert_eq!(rows[0], ("the Permian basin in west Texas", "zoom"));
    assert_eq!(rows[4], ("about 5.4 million barrels", "stat"));
    assert!(beats.iter().all(|b| b["part"] == 1), "one part: no pause of more than 10 s with nothing drawn");
    // Placed the establish (the kit's in, 0.5 s) before the first beat (5.4 s less a two-frame handle), so the first
    // beat lands when it is said; up until the stat (35 s less the handle) is drawn (0.6 s) and read (3 s + 5 words / 6).
    let start = 5.4 - 2.0 / 30.0 - 0.5;
    assert!((p["placements"][0]["at_seconds"].as_f64().unwrap() - start).abs() < 1e-6, "{}", p["placements"]);
    let length = p["duration_seconds"].as_f64().unwrap();
    assert!((length - (35.0 - 2.0 / 30.0 - start + 0.6 + 3.0 + 5.0 / 6.0)).abs() < 1e-6, "{length}");
    assert_eq!(p["timed"]["parts"].as_array().unwrap().len(), 1);
    let scene = &p["commands"][0]["params"]["scene"];
    // Protected regions: In = the establish, Out = the exit.
    assert_eq!(scene["hold"], json!([0.5, length - 0.5]));
    assert_eq!(p["stills"].as_array().unwrap().len(), 5, "one still per beat");
    // Establish: the base (title, basemap, Houston's dot, which no beat draws) has opacity keys only at the
    // establish and the exit; the basemap is framed by the zoom from the start.
    let layers = scene["layers"].as_array().unwrap();
    let times = |l: &Value, path: &str| -> Vec<f64> {
        l["keys"].as_array().into_iter().flatten().filter(|k| k["path"] == path).map(|k| k["time"].as_f64().unwrap()).collect()
    };
    let layer = |k: &str| layers.iter().find(|l| l["key"] == k).cloned().unwrap_or_else(|| panic!("no layer {k}"));
    for k in ["title", "map-basemap", "map-place/1"] {
        assert_eq!(times(&layer(k), "transform/opacity"), [0.0, 0.5, length - 0.5, length], "{k}");
    }
    assert_eq!(times(&layer("map-basemap"), "transform/scale"), [0.0]);
    // Build: beats wait for the establish (Midland's dot pops in when "Midland" is said, 15 s less the handle).
    let midland = times(&layer("map-place/0"), "transform/scale");
    assert!((midland[0] - (15.0 - 2.0 / 30.0 - start)).abs() < 1e-6, "{midland:?}");
    // Settle: every layer leaves together: nothing between the exit start and the end, 0 at the end.
    for l in layers {
        let keys: Vec<(f64, f64)> = l["keys"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|k| k["path"] == "transform/opacity")
            .map(|k| (k["time"].as_f64().unwrap(), k["value"].as_f64().unwrap()))
            .collect();
        if l["key"] == "chart/reveal" {
            continue;
        }
        assert_eq!(keys.last().copied(), Some((length, 0.0)), "{}", l["key"]);
        assert!(keys.iter().all(|k| k.0 <= length - 0.5 + 1e-9 || k.0 >= length - 1e-9), "{}: nothing leaves on its own {keys:?}", l["key"]);
    }
    assert!(p["timed"]["clamped"].is_null());
    assert!(scene["layers"].as_array().unwrap().iter().all(|l| l["keys"].as_array().into_iter().flatten().all(|k| k["easing"].is_object())));
    // The beats keyed the map: the pipeline draws on, a tanker travels the route named "Midland to Houston".
    let layer = |k: &str| scene["layers"].as_array().unwrap().iter().find(|l| l["key"] == k).cloned();
    let line = layer("map-line/Permian Highway").expect("pipeline layer");
    assert!(line["keys"].as_array().unwrap().iter().any(|k| k["path"] == "paint/trimEnd"), "{line}");
    assert!(layer("map-icon/0").is_some_and(|l| !l["keys"].as_array().unwrap().is_empty()), "tanker on the route");

    // An ambiguous quote is a reason for the AI.
    let ambiguous = decide(&mut f, &base, map_recipe(json!([{"quote":"the Permian","do":"area","name":"Permian Basin"}])));
    let (code, message) = graphic_steps::plan_create(&f.session, &binding(&f.session), None, &ambiguous, "permian_map").unwrap_err();
    assert_eq!(code, "graphic_recipe");
    assert!(message.contains("beat 1: \"the Permian\" (start): ambiguous: spoken 2 times in range"), "{message}");
    // Timed settings: one when, no duration.
    for (k, v) in [("duration", json!(8)), ("when", json!([{"seconds":5},{"seconds":9}]))] {
        let mut bad = settings.clone();
        bad[k] = v;
        assert_eq!(graphic_steps::plan_create(&f.session, &binding(&f.session), None, &bad, "permian_map").unwrap_err().0, "invalid_settings", "{k}");
    }
    // A non-timed recipe may not carry beats.
    let mut plain = base.clone();
    plain.as_object_mut().unwrap().remove("timed");
    plain["duration"] = json!(6);
    let plain = decide(&mut f, &plain, map_recipe(permian_beats()));
    assert!(graphic_steps::plan_create(&f.session, &binding(&f.session), None, &plain, "permian_map").unwrap_err().1.contains("belong to a timed graphic"));
}

#[test]
fn a_timed_graphic_ends_where_another_full_screen_graphic_starts() {
    let mut f = permian();
    let data = f.root.join("years.json");
    std::fs::write(&data, json!({"source":"Source: EIA","unit":"dollars","values":[{"label":"2010","value":1},{"label":"2011","value":3}]}).to_string())
        .unwrap();
    let chart = decide(
        &mut f,
        &json!({"brief":"years","mode":"one_off","data":data,"when":[{"seconds":38}],"duration":5,"layout":"full_screen"}),
        json!({"version":1,"scene":{"version":1,"width":1920,"height":1080,"fps":30,"duration":5,"source":{},"layers":[]},
            "chart":{"kind":"bar","box":[200,160,900,640],"colors":["#E8424F"],"axes":{"color":"#FFFFFF"},"source_line":{"color":"#FFFFFF"}}}),
    );
    run_to_apply(&mut f.session, "graphic.create", chart);
    let base = timed_map(&f);
    let settings = decide(&mut f, &base, map_recipe(permian_beats()));
    let p = graphic_steps::plan_create(&f.session, &binding(&f.session), None, &settings, "permian_map").unwrap();
    let start = 5.4 - 2.0 / 30.0 - 0.5;
    assert!((p["duration_seconds"].as_f64().unwrap() - (38.0 - start)).abs() < 1e-6, "{}", p["duration_seconds"]);
    assert_eq!(p["timed"]["beats"].as_array().unwrap().len(), 5, "the stat at 35 s still has room before the exit");
    let note = p["timed"]["clamped"].as_str().unwrap();
    assert!(note.starts_with("Another full-screen graphic starts at 38.0 s, so this one ends there"), "{note}");
    assert!(p["summary"].as_str().unwrap().contains(note));
}

/// Screen layout spec section 4: a lower third gives way to the caption box (kit captions 42 px: box x 384..1536,
/// y 921..1026 on the full 1920x1080 frame).
#[test]
fn a_lower_third_is_compacted_clear_of_the_captions() {
    let mut f = fixture();
    approved_lower_third(&mut f.session);
    let s = &mut f.session;
    let z = assembly_engine::workflow::screen_layout::zones(s, s.active_sequence().unwrap());
    // The 600 px plate (x 100..700, y 840..960) would run under the captions; "Eric" needs about 106 px of it.
    let p =
        graphic_steps::plan_place(s, &binding(s), None, None, &json!({"design":"lower-third","slots":[{"name":"name","value":"Eric"}],"when":[{"seconds":1}]}))
            .unwrap();
    let scene = &p["commands"][0]["params"]["scene"];
    let plate = graphic_helpers::layer_bounds(&scene["layers"][0]).unwrap();
    assert!(plate[2] < 600.0 && (plate[0] - 100.0).abs() < 1e-6 && (plate[1] - 840.0).abs() < 1e-6, "compacted in place: {plate:?}");
    let [x, y, w, h] = graphic_helpers::scene_box(scene).unwrap();
    let c = z.caption_box;
    assert!(x + w <= c[0] || y + h <= c[1], "clear of the caption box {c:?}: {:?}", [x, y, w, h]);
    assert!(p["summary"].as_str().unwrap().contains("1 of 1 compacted") && p["summary"].as_str().unwrap().contains("Faces not checked"), "{}", p["summary"]);
    // A long name moves the lower third up out of the caption box's way instead.
    let p = graphic_steps::plan_place(
        s,
        &binding(s),
        None,
        None,
        &json!({"design":"lower-third","slots":[{"name":"name","value":"Eric Nielsen Founder"}],"when":[{"seconds":1}]}),
    )
    .unwrap();
    let [x, y, w, h] = graphic_helpers::scene_box(&p["commands"][0]["params"]["scene"]).unwrap();
    assert!((x + w <= c[0] || y + h <= c[1]) && x >= z.popup_area[0] - 1.0, "{:?}", [x, y, w, h]);
}

#[test]
fn a_popup_that_cannot_fit_is_reported_not_overlapped() {
    let mut f = fixture();
    approved_lower_third(&mut f.session);
    let s = &mut f.session;
    let kit = assembly_engine::workflow::show_library::kit_get(s, &json!({})).unwrap();
    let mut style = kit["style_kit"].clone();
    style["layout"] = json!({"popup_min_scale":1.0});
    assembly_engine::workflow::show_library::kit_set(s, &json!({"expected_revision":kit["revision"],"style_kit":style})).unwrap();
    let name = "A name far too long for any lower third on this frame";
    let (code, message) =
        graphic_steps::plan_place(s, &binding(s), None, None, &json!({"design":"lower-third","slots":[{"name":"name","value":name}],"when":[{"seconds":1}]}))
            .unwrap_err();
    assert_eq!(code, "popup_fit");
    assert!(message.contains("Lower third at 1.0 s does not fit") && message.contains("100 %"), "{message}");
}

/// Mean brightness (0..1) of the program at `seconds`, and the frame as a PNG in `$APPA_STILLS` (for a look) when set.
fn brightness(s: &Session, seconds: f64, name: &str) -> f64 {
    let seq = s.state.active_sequence.unwrap();
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let time = assembly_time::Tick::from_seconds_f64(seconds);
    let options = assembly_render::RenderOptions { scale: 0.25, captions: false, ..Default::default() };
    let image = assembly_render::render_sequence(&s.project, seq, time, options, &provider);
    let rgba = image.over_black_rgba8();
    if let Ok(dir) = std::env::var("APPA_STILLS") {
        let png = assembly_export::encode_png(rgba.clone(), image.w as u32, image.h as u32).unwrap();
        std::fs::write(PathBuf::from(dir).join(format!("{name}.png")), png).unwrap();
    }
    let sum: u64 = rgba.chunks(4).map(|p| u64::from(p[0]) + u64::from(p[1]) + u64::from(p[2])).sum();
    sum as f64 / (rgba.len() as f64 / 4.0 * 3.0 * 255.0)
}

#[test]
fn a_long_pause_splits_a_timed_map_into_two_parts_that_each_leave_whole() {
    let mut f = permian();
    let base = timed_map(&f);
    // Midland at 15 s, then nothing drawn until the stat at 35 s: two parts.
    let beats = json!([{"quote":"the Permian basin in west Texas","do":"zoom","to":["Permian Basin","Houston"]},
        {"quote":"Midland sits right","do":"place","name":"Midland"},
        {"quote":"about 5.4 million barrels","do":"stat","text":"5.4 million barrels a day","near":"Houston"}]);
    let settings = decide(&mut f, &base, map_recipe(beats));
    let p = graphic_steps::plan_create(&f.session, &binding(&f.session), None, &settings, "permian_map").unwrap();
    let parts = p["timed"]["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 2, "{parts:?}");
    let parts_of: Vec<i64> = p["timed"]["beats"].as_array().unwrap().iter().map(|b| b["part"].as_i64().unwrap()).collect();
    assert_eq!(parts_of, [1, 1, 2]);
    assert_eq!(p["placements"].as_array().unwrap().len(), 2);
    let (a, b) = (&parts[0], &parts[1]);
    let first = 5.4 - 2.0 / 30.0 - 0.5;
    let a_len = 15.0 - 2.0 / 30.0 - first + 0.6 + 3.0;
    assert!((a["seconds"].as_f64().unwrap() - a_len).abs() < 1e-6, "{a}");
    assert!((b["at_seconds"].as_f64().unwrap() - (35.0 - 2.0 / 30.0 - 0.5)).abs() < 1e-6, "{b}");
    assert!(b["seconds"].as_f64().unwrap() >= 5.0, "at least 5 s: {b}");
    // The second part re-enters with Midland already drawn: its dot is part of the base (one key, at full size).
    let scenes: Vec<&Value> =
        p["commands"].as_array().unwrap().iter().filter(|c| c["id"] == "podcast.graphic.importScene").map(|c| &c["params"]["scene"]).collect();
    assert_eq!(scenes.len(), 2);
    let dot = scenes[1]["layers"].as_array().unwrap().iter().find(|l| l["key"] == "map-place/0").unwrap();
    let scale: Vec<&Value> = dot["keys"].as_array().unwrap().iter().filter(|k| k["path"] == "transform/scale").collect();
    assert_eq!((scale.len(), scale[0]["time"].as_f64(), &scale[0]["value"]), (1, Some(0.0), &json!([100, 100, 100])));
    assert_eq!(scenes[1]["hold"], json!([0.5, b["seconds"].as_f64().unwrap() - 0.5]));

    // On the timeline: two graphics; around the first one's exit the whole map fades together and is gone at its end.
    run_to_apply(&mut f.session, "graphic.create", settings);
    assert_eq!(graphic_clips(&f.session).len(), 2);
    let a_start = a["at_seconds"].as_f64().unwrap();
    let up = brightness(&f.session, a_start + a_len - 0.6, "1-before-exit");
    let mid = brightness(&f.session, a_start + a_len - 0.25, "2-mid-exit");
    let last = brightness(&f.session, a_start + a_len - 1.0 / 30.0, "3-last-frame");
    let gone = brightness(&f.session, a_start + a_len + 0.2, "4-after");
    assert!(up > 0.02, "the map is up before the exit: {up}");
    assert!(mid < 0.8 * up && mid > 0.2 * up, "everything is halfway out: {mid} of {up}");
    assert!(last < 0.15 * up, "nothing stays up to the end on its own: {last} of {up}");
    assert!(gone < 0.01, "{gone}");
}

// ---- Big figures for shorts (History Shorts rule, restored 2026-11-05) ----

/// A vertical short: each figure appears in large red, its white label over it, when it is said; the speaker is
/// dimmed and blurred behind; the red is the kit's emphasis color, else #E53935, and an unspoken number is refused.
#[test]
fn big_figures_appear_in_red_when_said_over_a_dimmed_blurred_speaker() {
    let sentences = [
        (2.0, "in 1913 the empire was huge"),
        (6.0, "but only 4 percent could read"),
        (12.0, "by 1939 the number was 81 percent"),
        (30.0, "and that changed everything"),
    ];
    let mut spoken = vec![];
    for (t0, text) in sentences {
        for (i, w) in text.split_whitespace().enumerate() {
            let a = t0 + 0.4 * i as f64;
            spoken.push((w, a, a + 0.3));
        }
    }
    let mut f = fixture_with(&spoken, 40);
    f.session.execute("podcast.frame.canvas", json!({"width":1080,"height":1920})).unwrap();
    let settings = json!({"brief":"literacy then and now","mode":"one_off","timed":true,"when":[{"quote":"in 1913 the empire"}],"layout":"center_modal"});
    let recipe = |a: &str| {
        json!({"version":1,"layout":"center_modal","scene":{"version":2,"width":1080,"height":1920,"fps":30,"duration":6,"source":{},"layers":[]},
            "beats":[{"quote":"only 4 percent could read","do":"figure","value":a,"label":"could read in 1913"},
                     {"quote":"the number was 81 percent","do":"figure","value":"81%","label":"could read in 1939"}]})
    };
    let s = decide(&mut f, &settings, recipe("4%"));
    let p = graphic_steps::plan_create(&f.session, &binding(&f.session), None, &s, "figures").unwrap();
    assert_eq!((p["figure_color"].as_str(), p["blur_behind"].as_f64()), (Some("#E53935"), Some(30.0)), "{p}");
    let scene = &p["commands"][0]["params"]["scene"];
    assert!(layer(scene, "layout/dim").is_some(), "the speaker is dimmed");
    let (a, b) = (layer(scene, "figure/0").unwrap(), layer(scene, "figure/1").unwrap());
    let red = rgba("#E53935");
    assert_eq!((a["text"].as_str(), &a["fill"], &b["fill"]), (Some("4%"), &red, &red));
    assert_eq!(layer(scene, "figure/0/label").unwrap()["fill"], json!([1.0, 1.0, 1.0, 1.0]), "white label");
    assert!(a["size"].as_f64().unwrap() >= 150.0, "large: {}", a["size"]);
    assert!(a["position"][1].as_f64() < b["position"][1].as_f64(), "in the order they are said, top to bottom");
    // Each fades in (0.6 s) at its spoken moment: the part starts the kit's 0.5 s before the first figure ("only" at
    // 6.4 s, less the 2-frame lead), so the first lands right after the establish and the second 6.4 s later.
    let has = |k: &str, t: f64| opacity_times(scene, k).iter().any(|x| (x - t).abs() < 0.02);
    assert!(
        has("figure/0", 0.5) && has("figure/0", 1.1) && has("figure/1", 6.9) && has("figure/1", 7.5),
        "{:?} {:?}",
        opacity_times(scene, "figure/0"),
        opacity_times(scene, "figure/1")
    );
    // Read time after the last figure: at least 3 s before the exit.
    assert!(p["duration_seconds"].as_f64().unwrap() >= 7.5 + 3.0, "{}", p["duration_seconds"]);
    // A number nobody says is refused.
    let s = decide(&mut f, &settings, recipe("5%"));
    let err = graphic_steps::plan_create(&f.session, &binding(&f.session), None, &s, "figures").unwrap_err().1;
    assert!(err.contains("5 is not spoken"), "{err}");
    // A corner card cannot hold big figures.
    let mut corner = settings.clone();
    corner["layout"] = json!("corner_card");
    let s = decide(&mut f, &corner, recipe("4%"));
    assert!(graphic_steps::plan_create(&f.session, &binding(&f.session), None, &s, "figures").unwrap_err().1.contains("big figures take"));
    // The show's emphasis color wins over the default red.
    let revision = assembly_engine::workflow::show_library::kit_get(&mut f.session, &json!({})).unwrap()["revision"].clone();
    let mut kit = assembly_engine::workflow::show_library::kit_get(&mut f.session, &json!({})).unwrap()["style_kit"].clone();
    kit["colors"]["emphasis"] = json!("#D81B60");
    assembly_engine::workflow::show_library::kit_set(&mut f.session, &json!({"expected_revision":revision,"style_kit":kit})).unwrap();
    let s = decide(&mut f, &settings, recipe("4%"));
    let p = graphic_steps::plan_create(&f.session, &binding(&f.session), None, &s, "figures").unwrap();
    assert_eq!(p["figure_color"], "#D81B60");
    run_to_apply(&mut f.session, "graphic.create", s);
    assert_eq!(blur_layers(&f.session).len(), 1, "blurred behind");
}

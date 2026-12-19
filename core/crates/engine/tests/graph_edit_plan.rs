//! `edit.plan` (Plan the edit) on a saved short with a transcript: the AI file is a stub written here, as the webview
//! saves it on Decide. Checks (order, timing, density, figures, quotes), the missing-assets list, and Place media
//! `from_plan` placing rows with their motion and fit, refusing rows whose picture is not imported yet.
use assembly_engine::Session;
use assembly_engine::workflow::{edit_plan, graph_place, graph_runtime, node_registry};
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
const WORDS: &str = "In 1976 Venezuela nationalized oil. Then Hugo Chavez took power and the Orinoco Belt became the prize. \
    Why does that matter? Because reserves doubled to 300 billion barrels.";
/// 18 s vertical short; word i at 0.5 + 0.5 i s ("Hugo" 3.5, "Orinoco" 6.5, "Why" 9.0, "reserves" 11.5). Next to it:
/// wide.png (16:9), tall.png (9:16) and assets.json naming one picture already found.
fn fixture() -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-edit-plan-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&root).unwrap();
    let sheet =
        json!({"version":2,"episode":{"id":"p","title":"Short","durationSeconds":18,"sources":[{"id":"main","role":"audio","file":"voice.wav"}]},"edits":[]});
    std::fs::write(root.join("edits.json"), serde_json::to_vec(&sheet).unwrap()).unwrap();
    let words: Vec<Value> =
        WORDS.split_whitespace().enumerate().map(|(i, w)| json!({"word":w,"start":0.5 + 0.5 * i as f64,"end":0.85 + 0.5 * i as f64,"speaker":0})).collect();
    std::fs::write(root.join("transcript.json"), serde_json::to_vec(&json!({"words":words})).unwrap()).unwrap();
    std::fs::write(root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.1; 18 * 8000], 1, 8000)).unwrap();
    image::RgbaImage::from_pixel(16, 9, image::Rgba([0, 120, 255, 255])).save(root.join("wide.png")).unwrap();
    image::RgbaImage::from_pixel(9, 16, image::Rgba([255, 120, 0, 255])).save(root.join("tall.png")).unwrap();
    std::fs::write(root.join("assets.json"), r#"[{"name":"orinoco-map","description":"map of the Orinoco Belt","path":"tall.png"}]"#).unwrap();
    let mut s = Session::default();
    s.execute("podcast.episode.import", json!({"path":root})).unwrap();
    s.execute("file.saveAs", json!({"path":root.join("episode.assembly")})).unwrap();
    s.execute("podcast.frame.canvas", json!({"width":1080,"height":1920})).unwrap();
    Fixture { root, s }
}
fn request(s: &mut Session, p: Value) -> Value {
    graph_runtime::request(s, &p).unwrap()
}
fn binding(s: &Session) -> Value {
    json!({"sequence":s.state.active_sequence.unwrap().0})
}
fn base(f: &Fixture) -> Value {
    json!({"assets":f.root.join("assets.json")})
}
/// What the webview does on Decide: read the context, save the stub reply, set path + decided_for.
fn decide(f: &mut Fixture, reply: Value) -> Value {
    let mut settings = base(f);
    let context = request(&mut f.s, json!({"op":"words_context","settings":settings}));
    assert_eq!(context["ok"], true, "{context}");
    let path = f.root.join(format!("edit-plan-{}.json", NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::write(&path, serde_json::to_vec(&reply).unwrap()).unwrap();
    settings["path"] = json!(path);
    settings["decided_for"] = context["context"]["fingerprint"].clone();
    settings
}
fn asset(need: &str, kind: &str) -> Value {
    json!({"need":need,"search":need,"kind":kind})
}
fn good() -> Value {
    json!({"version":1,"rows":[
        {"quote":"In 1976 Venezuela","shows":"image","asset":asset("1976 photo of the Venezuelan oil nationalization ceremony","photo"),"motion":"slow_zoom_in","caption":"OIL NATIONALIZED","transition":"cut"},
        {"quote":"Hugo Chavez took power","shows":"portrait","asset":asset("portrait of Hugo Chavez","portrait"),"motion":"push_to_detail","transition":"cut"},
        {"quote":"Orinoco Belt became","shows":"image","asset":{"name":"orinoco-map","need":"map of the Orinoco Belt","search":"Orinoco Belt map","kind":"map"},"motion":"pan_left","transition":"zoom_blur"},
        {"quote":"Why does that matter","shows":"speaker","motion":"none","transition":"cut","note":"rhetorical question"},
        {"quote":"reserves doubled","shows":"figure","asset":asset("chart of Venezuelan proven reserves doubling to 300 billion barrels","chart"),"motion":"none","transition":"cut"}]})
}

#[test]
fn a_checked_plan_lists_rows_in_order_and_writes_the_missing_assets() {
    let mut f = fixture();
    let settings = base(&f);
    let context = request(&mut f.s, json!({"op":"words_context","settings":settings}));
    assert_eq!(context["context"]["assets"], json!([{"name":"orinoco-map","description":"map of the Orinoco Belt"}]));
    assert_eq!(context["context"]["plan_rules"]["images_per_minute"], 15.0);
    let settings = decide(&mut f, good());
    let b = binding(&f.s);
    let plan = edit_plan::plan(&f.s, &b, &settings).unwrap();
    let rows = plan["rows"].as_array().unwrap();
    assert_eq!(rows.iter().map(|r| r["id"].as_str().unwrap()).collect::<Vec<_>>(), ["r1", "r2", "r3", "r4", "r5"]);
    let starts: Vec<f64> = rows.iter().map(|r| r["start_seconds"].as_f64().unwrap()).collect();
    assert!(starts.windows(2).all(|w| w[0] < w[1]), "{starts:?}");
    assert!((rows[1]["start_seconds"].as_f64().unwrap() - 3.5).abs() < 0.2 && rows[0]["end_seconds"] == rows[1]["start_seconds"]);
    assert_eq!(rows[1]["when"], json!({"quote":"Hugo Chavez took power","occurrence":1}));
    assert_eq!(plan["table"][3], json!({"time":"0:08","quote":"Why does that matter?","shows":"speaker","asset":"Speaker","motion":"none","transition":"cut"}));
    // Missing: r1 and r2 (r3 is in the asset list, r4 is the speaker, the figure is drawn), written next to the decision.
    let missing = plan["missing_assets"].as_array().unwrap();
    assert_eq!(missing.iter().map(|m| m["name"].as_str().unwrap()).collect::<Vec<_>>(), ["r1", "r2"]);
    assert_eq!(missing[1]["need"], "portrait of Hugo Chavez");
    assert_eq!((missing[1]["kind"].as_str(), missing[1]["time"].as_str()), (Some("portrait"), Some("0:03")));
    let file: Value = serde_json::from_slice(&std::fs::read(plan["missing_assets_file"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(file["assets"], plan["missing_assets"]);
    assert!(plan["missing_assets_file"].as_str().unwrap().ends_with(".missing-assets.json"));
    // Soft: the Orinoco Belt is named without a portrait (a heuristic warning, not a rejection); Hugo Chavez has one.
    let warnings = plan["warnings"].to_string();
    assert!(warnings.contains("Orinoco Belt") && !warnings.contains("Hugo"), "{warnings}");
    let mut no_portrait = good();
    no_portrait["rows"][1]["shows"] = json!("image");
    no_portrait["rows"][1]["asset"] = asset("photo of the 1999 presidential inauguration in Caracas", "photo");
    let settings = decide(&mut f, no_portrait);
    let warnings = edit_plan::plan(&f.s, &b, &settings).unwrap()["warnings"].clone();
    assert!(warnings.as_array().unwrap().iter().any(|w| w.as_str().unwrap().starts_with("\"Hugo Chavez\" is named at 0:03")), "{warnings}");
}

#[test]
fn the_plan_is_rejected_with_reasons_for_order_timing_density_figures_and_quotes() {
    let mut f = fixture();
    let b = binding(&f.s);
    let mut rejected = |reply: Value, extra: Value| {
        let mut settings = decide(&mut f, reply);
        settings.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let (code, message) = edit_plan::plan(&f.s, &b, &settings).unwrap_err();
        assert_eq!(code, "decision_check", "{message}");
        message
    };
    let mut swapped = good();
    swapped["rows"].as_array_mut().unwrap().swap(1, 2);
    let m = rejected(swapped, json!({}));
    assert!(m.contains("row 3: \"Hugo Chavez took power\"") && m.contains("not spoken in range"), "{m}");
    let mut invented = good();
    invented["rows"][0]["quote"] = json!("In 1977 Venezuela");
    assert!(rejected(invented, json!({})).contains("row 1: \"In 1977 Venezuela\""));
    let mut long = good();
    long["rows"].as_array_mut().unwrap().remove(1);
    let m = rejected(long, json!({}));
    assert!(m.contains("row 1 (image) lasts 6.0 s; hold it 2 to 4 s"), "{m}");
    // A too-long row names the last words inside the limit, so Decide again has a concrete fix.
    assert!(m.contains("end it by \"Chavez\" (until \"Then Hugo Chavez\") and give the rest of the phrase its own row"), "{m}");
    assert!(rejected(good(), json!({"images_per_minute":30.0})).contains("4 picture rows over 18 s; show at least 8"));
    assert!(rejected(good(), json!({"max_figures":0})).contains("1 figure rows; use at most 0"));
    let mut vague = good();
    vague["rows"][0]["asset"] = asset("oil image", "photo");
    vague["rows"][1]["motion"] = json!("spin");
    vague["rows"][2]["asset"]["name"] = json!("not-found");
    let m = rejected(vague, json!({}));
    assert!(m.contains("too vague") && m.contains("motion \"spin\"") && m.contains("\"not-found\" is not in the asset list"), "{m}");
    let mut late = good();
    late["rows"].as_array_mut().unwrap().remove(0);
    assert!(rejected(late, json!({})).contains("the first row starts 3.4 s in"));
    // No decision yet.
    let undecided = json!({});
    assert_eq!(edit_plan::plan(&f.s, &b, &undecided).unwrap_err().0, "decision_required");
}

#[test]
fn place_media_from_the_plan_places_rows_with_motion_and_fit_and_refuses_missing_pictures() {
    let mut f = fixture();
    let settings = decide(&mut f, good());
    let b = binding(&f.s);
    let plan = edit_plan::plan(&f.s, &b, &settings).unwrap();
    let a = |n: &str| f.root.join(n).to_string_lossy().into_owned();
    let imported = f.s.execute("media.importApproved", json!({"paths":[a("tall.png"),a("wide.png"),a("tall.png")]})).unwrap();
    let ids = imported["items"].as_array().unwrap();
    // r1 by its row id (9:16, fills), r2 a portrait (framed, motion portrait), r3 by its asset name.
    let names = json!({"items":{"r1":ids[0],"r2":ids[1],"orinoco-map":ids[2]}});
    let items = edit_plan::place_settings(&f.s, &plan, Some(&names), &json!({"from_plan":true})).unwrap();
    let list = items["items"].as_array().unwrap();
    assert_eq!(list.len(), 3, "image and portrait rows only: {items}");
    assert_eq!(
        list.iter().map(|i| (i["name"].as_str().unwrap(), i["fit"].as_str().unwrap(), i["motion"].as_str().unwrap())).collect::<Vec<_>>(),
        [("r1", "fill", "slow_zoom_in"), ("r2", "framed", "portrait"), ("orinoco-map", "fill", "pan_left")]
    );
    // push_to_detail on an image row plays as slow_zoom_in.
    let mut detail = plan.clone();
    detail["rows"][0]["motion"] = json!("push_to_detail");
    let d = edit_plan::place_settings(&f.s, &detail, Some(&names), &json!({"from_plan":true})).unwrap();
    assert_eq!(d["items"][0]["motion"], "slow_zoom_in");
    let placed = graph_place::plan(&f.s, &b, Some(&names), &items, false).unwrap();
    let p = placed["placements"].as_array().unwrap();
    assert_eq!(p.len(), 3);
    for (placement, row) in p.iter().zip([&plan["rows"][0], &plan["rows"][1], &plan["rows"][2]]) {
        assert!((placement["start_seconds"].as_f64().unwrap() - row["start_seconds"].as_f64().unwrap()).abs() < 1e-6, "{placement}");
        assert!((placement["end_seconds"].as_f64().unwrap() - row["end_seconds"].as_f64().unwrap()).abs() < 0.05, "{placement}");
    }
    assert_eq!(p[1]["fit"], "framed");
    // r2 not gathered yet: refused by row, not skipped.
    let partial = json!({"items":{"r1":ids[0],"orinoco-map":ids[2]}});
    let err = edit_plan::place_settings(&f.s, &plan, Some(&partial), &json!({"from_plan":true})).unwrap_err();
    assert!(err.contains("1 plan rows have no imported picture") && err.contains("r2 at 0:03 (portrait of Hugo Chavez)"), "{err}");
}

#[test]
fn catalog_runtime_and_settings() {
    let node = node_registry::catalog().into_iter().find(|n| n.id == "edit.plan").unwrap();
    assert!(node.executable());
    assert_eq!(node_registry::contract("edit.plan").unwrap().ai_point, Some("path"));
    assert_eq!(node.outputs[0].kind, "edit-plan");
    let place = node_registry::catalog().into_iter().find(|n| n.id == "media.place").unwrap();
    assert!(place.inputs.iter().any(|p| p.name == "plan" && p.kind == "edit-plan" && !p.required));
    place.validate_settings(&json!({"from_plan":true})).unwrap();
    // Through the runner: project -> Plan the edit -> Place media from plan with nothing imported fails, naming the rows.
    let mut f = fixture();
    let settings = decide(&mut f, good());
    let n = |id: &str, kind: &str, settings: Value| json!({"id":id,"type":kind,"type_version":"1","settings":settings,"skills":[]});
    let e = |a: &str, ap: &str, b: &str, bp: &str| json!({"from":{"node":a,"port":ap},"to":{"node":b,"port":bp}});
    let graph = json!({"format":"appa.workflow","version":1,"id":"plan-graph","name":"Plan","nodes":[
        n("project","project.context",json!({})),n("plan","edit.plan",settings),n("place","media.place",json!({"from_plan":true})),
        n("review","review.native",json!({})),n("apply","native.apply",json!({}))],
        "edges":[e("project","project","plan","project"),e("project","project","place","project"),e("plan","plan","place","plan"),
            e("place","proposal","review","proposal"),e("review","reviewed","apply","reviewed")],
        "outputs":[{"name":"plan","node":"plan","port":"plan"},{"name":"result","node":"apply","port":"result"}]});
    let bound = request(&mut f.s, json!({"op":"inspect"}));
    let snap = request(
        &mut f.s,
        json!({"op":"start","run_id":"plan-1","expected_project_revision":bound["project_revision"],"binding":bound["binding"],"graph":graph}),
    );
    let states = &snap["snapshot"]["run"]["states"];
    assert_eq!(states["plan"]["status"], "Succeeded", "{snap}");
    let message = states["place"]["message"].as_str().unwrap_or("");
    assert!(message.contains("3 plan rows have no imported picture") && message.contains("r1 at 0:00"), "{snap}");
}

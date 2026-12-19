//! The AI's "start here" guides (`guide.editing`, `guide.motion`) and the filterable command catalogs
//! (`command.list`, `podcast.graphic.commands` with `area`, `query`, `compact`): token efficiency (docs/agents.md).
//! The agent guides name only listed commands; `guide.motion` (deprecated for agents, Chat's) may name deprecated ones.
use assembly_engine::Session;
use serde_json::{Value, json};

fn demo() -> Session {
    let mut s = Session::default();
    s.execute("file.openDemoProject", json!({})).unwrap();
    s
}
fn guide(s: &mut Session, id: &str) -> String {
    s.execute(id, json!({})).unwrap()["guide"].as_str().unwrap().to_string()
}
fn ids(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap().to_string()).collect()
}
/// Every command that runs, listed or deprecated, plus the layer commands.
fn all_ids(s: &mut Session) -> Vec<String> {
    let mut known: Vec<String> = assembly_engine::command_specs().iter().map(|c| c.id.to_string()).collect();
    known.extend(ids(&s.execute("podcast.graphic.commands", json!({})).unwrap()));
    known
}
/// The JSON lines of the guide's worked example (the ```json block).
fn example(text: &str) -> Vec<Value> {
    let block = text.split("```json").nth(1).unwrap().split("```").next().unwrap();
    let mut out = vec![];
    let mut buf = String::new();
    for line in block.lines() {
        buf.push_str(line);
        if let Ok(v) = serde_json::from_str::<Value>(&buf.replace("ITEM", "0").replace("MIDDLE_CLIP_ID", "0")) {
            out.push(v);
            buf.clear();
        }
    }
    out
}

/// Hidden from the agents' command list since the v2 cleanup but still run: the guides keep it as the way to change the
/// text of a made card (a replacement is an open call).
const HAND_EDIT: &[&str] = &["podcast.graphic.command"];

#[test]
fn guides_are_short_and_name_only_real_commands() {
    let mut s = demo();
    let listed = ids(&s.execute("command.list", json!({})).unwrap());
    let all = all_ids(&mut s);
    for id in ["guide.editing", "guide.motion", "code.guide"] {
        // guide.motion and code.guide also name graphic-layer operations (`effect.apply`, `prop.animate`)
        let known = if id == "guide.motion" || id == "code.guide" { &all } else { &listed };
        let text = guide(&mut s, id);
        // ~2.5k tokens at 4 chars a token
        assert!(text.len() <= 10_000, "{id} is {} bytes", text.len());
        // every `area.command` in backticks is a real command id (a renamed command fails here)
        for name in text.split('`').skip(1).step_by(2) {
            let head = name.split([' ', '{']).next().unwrap_or("");
            let looks_like_id = head.contains('.')
                && head.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')
                && head.chars().next().is_some_and(|c| c.is_ascii_lowercase());
            if looks_like_id && !head.ends_with(".png") && !head.contains("..") && !head.starts_with("target.") {
                assert!(known.iter().any(|k| k == head) || HAND_EDIT.contains(&head), "{id} names unknown command `{head}`");
            }
        }
    }
}

/// `guide.editing {topic}`: the job router and each job page (+ the shared basics) are one short first read,
/// naming only real commands.
#[test]
fn job_pages_are_short_and_name_only_real_commands() {
    let mut s = demo();
    let known = ids(&s.execute("command.list", json!({})).unwrap());
    let page = |s: &mut Session, t: &str| s.execute("guide.editing", json!({"topic": t})).unwrap()["guide"].as_str().unwrap().to_string();
    let router = page(&mut s, "jobs");
    assert!(router.len() <= 1_600, "router is {} bytes", router.len());
    for t in ["cut", "interview", "clips", "shorts", "narration", "revise", "looks", "graphics", "handcut"] {
        assert!(router.contains(&format!("`{t}`")) || t == "handcut", "router lists {t}");
        let text = page(&mut s, t);
        // ~900 tokens at 4 chars a token; looks carries the whole-clip captions script (captions-cost bench:
        // 0.76x Claude alone's tokens on the captions job with it), ~1.2k tokens, plus the one code + replay title
        // example agents design every title from (2026-11-30), ~1.5k tokens
        // graphics: the whole designed-graphics edit (build, one-line sound levels, the safe title example, the rebuild
        // script, the check) in one page so a trailer job reads nothing else (2026-11-30 token investigation)
        // shorts: the whole one-short job (plan, the one build script with the layout page and slots, the one look)
        // so a shorts job reads nothing else (V4 guide, 2026-12-04); all three grew by the plan-then-batch basics
        // (bundles 12-09: graphics 6.5k; the cap moved to 6.6k so the benched page text lands unchanged)
        // (landing combo-2 12-13: 3D-neutral's and round 2's graphics lines together = 6.75k; cap 6.8k, both benched texts kept)
        let max = if t == "looks" || t == "graphics" || t == "shorts" { 6_800 } else { 3_600 };
        assert!(text.len() <= max, "{t} page is {} bytes", text.len());
        for line in text.lines() {
            for word in line.split([' ', '`', '(', ')', ',']) {
                let head = word.split(['{', '=']).next().unwrap_or("");
                let looks_like_id = head.contains('.')
                    && head.len() > 3
                    && head.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')
                    && head.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                    && !head.ends_with('.')
                    && head.split('.').all(|p| !p.is_empty() && p.chars().next().is_some_and(|c| c.is_ascii_lowercase()));
                let file = [".mp4", ".mov", ".json", ".txt", ".wav", ".assembly", ".jsonl", ".png"]
                    .iter()
                    .any(|e| head.ends_with(e) || head.contains(&format!("{e}.")));
                // `assembly.` = the page script API (window.assembly.slots...), not a command
                if looks_like_id && !file && !["imp.", "cut.", "s1.", "s2.", "assembly."].iter().any(|p| head.starts_with(p)) {
                    assert!(known.iter().any(|k| k == head) || HAND_EDIT.contains(&head), "{t} names unknown command `{head}`");
                }
            }
        }
    }
    assert!(s.execute("guide.editing", json!({"topic": "nope"})).unwrap_err().to_string().contains("cut"));
}

#[test]
fn motion_worked_example_runs() {
    let mut s = demo();
    let lines = example(&guide(&mut s, "guide.motion"));
    let made = s.execute(lines[0]["id"].as_str().unwrap(), lines[0]["params"].clone()).unwrap();
    let mut p = lines[1]["params"].clone();
    p["item"] = made["item"].clone();
    let r = s.execute(lines[1]["id"].as_str().unwrap(), p).unwrap();
    assert_eq!(r["results"].as_array().unwrap().len(), 8, "{r}");
    let g = s.execute("assistant.inspectGraphic", json!({"id": made["clip"]})).unwrap();
    let layers = g["layers"].as_array().unwrap();
    assert!(layers.iter().any(|l| l["name"] == "Plate" && l["animations"][0]["count"] == 2), "{g}");
    assert!(layers.iter().all(|l| l["animations"][0]["keys"][0]["easing"] == "Bezier"), "eased: {g}");
    // the outline-only gotcha path
    s.execute(
        "podcast.graphic.command",
        json!({"item": made["item"], "commands": [{"id":"prop.set","params":{"layer":"Plate","path":"contents/group/contents/fill/opacity","value":0}}]}),
    )
    .unwrap();
}

#[test]
fn editing_worked_example_runs() {
    let mut s = demo();
    let mut outline = Value::Null;
    let hand = s.execute("guide.editing", json!({"topic": "handcut"})).unwrap()["guide"].as_str().unwrap().to_string();
    for line in example(&hand) {
        let id = line["id"].as_str().unwrap();
        let mut p = line["params"].clone();
        if id == "file.exportFrame" {
            continue;
        }
        if id == "timeline.select" {
            let mid = outline["clips"].as_array().unwrap().iter().find(|c| c["start"] == 12.0).unwrap()["id"].clone();
            p = json!({"clips": [mid]});
        }
        let r = s.execute(id, p).unwrap_or_else(|e| panic!("{id}: {e}"));
        if id == "assistant.timelineOutline" {
            outline = r;
        }
    }
    let after = s.execute("assistant.timelineOutline", json!({"from": 11, "to": 15})).unwrap();
    let starts: Vec<f64> = after["clips"].as_array().unwrap().iter().filter(|c| c["track"] == "V1").map(|c| c["start"].as_f64().unwrap()).collect();
    assert!(starts.contains(&12.0) && !starts.contains(&14.0), "gap closed: {after}");
}

#[test]
fn catalogs_filter_by_area_and_query_and_go_compact() {
    let mut s = demo();
    let all = s.execute("command.list", json!({})).unwrap();
    let full = all.to_string().len();
    let timeline = s.execute("command.list", json!({"area": "timeline", "compact": true})).unwrap();
    let rows = timeline.as_array().unwrap();
    assert!(rows.len() > 10 && rows.iter().all(|c| c["id"].as_str().unwrap().starts_with("timeline.")), "{timeline}");
    assert!(rows.iter().all(|c| c.as_object().unwrap().len() == 2 && c["params"].is_string()), "compact rows");
    // `area` is a whole id prefix: "trim" is not "trimTo..."; a dotted area narrows further
    assert!(ids(&s.execute("command.list", json!({"area": "trim"})).unwrap()).iter().all(|id| id.starts_with("trim.")));
    let razor = ids(&s.execute("command.list", json!({"query": "razor TIME"})).unwrap());
    assert!(razor.contains(&"timeline.razor".to_string()) && razor.len() < 10, "{razor:?}");
    // MCP's name `filter` works as `query`; a bad type or no match is an error naming the areas, never the full list
    assert_eq!(ids(&s.execute("command.list", json!({"filter": "razor TIME"})).unwrap()), razor);
    for bad in [json!({"query": "no-such-word-anywhere"}), json!({"area": "nope"})] {
        let e = s.execute("command.list", bad).unwrap_err().to_string();
        assert!(e.contains("areas:") && e.contains("timeline"), "{e}");
    }
    assert!(s.execute("podcast.graphic.commands", json!({"area": "nope"})).unwrap_err().to_string().contains("keys"));
    for bad in [json!({"area": 5}), json!({"compact": "true"}), json!({"filter": ["x"]})] {
        assert!(s.execute("command.list", bad.clone()).is_err(), "{bad}");
    }
    assert_eq!(s.execute("command.list", json!({"area": null, "compact": null})).unwrap(), all, "nulls (MCP) are unset");

    let motion = s.execute("podcast.graphic.commands", json!({})).unwrap();
    let keys = s.execute("podcast.graphic.commands", json!({"area": "keys", "compact": true})).unwrap();
    assert!(ids(&keys).iter().all(|id| id.starts_with("keys.")) && ids(&keys).contains(&"keys.easyEase".to_string()));
    let style = ids(&s.execute("podcast.graphic.commands", json!({"area": "layer.style"})).unwrap());
    assert!(style.contains(&"layer.style.dropShadow".to_string()) && !style.contains(&"layer.newText".to_string()));
    let compact = s.execute("podcast.graphic.commands", json!({"compact": true})).unwrap();
    assert_eq!(ids(&compact), ids(&motion), "compact keeps every command");
    // measured: printed with --nocapture
    let (ge, gm) = (guide(&mut s, "guide.editing").len(), guide(&mut s, "guide.motion").len());
    println!(
        "bytes: command.list {full} -> compact {} / area timeline compact {}; podcast.graphic.commands {} -> compact {} / area keys compact {}; guide.editing {ge}; guide.motion {gm}",
        s.execute("command.list", json!({"compact": true})).unwrap().to_string().len(),
        timeline.to_string().len(),
        motion.to_string().len(),
        compact.to_string().len(),
        keys.to_string().len(),
    );
}

/// `guide.motion {topic: "webpage"}`: short, names real commands, and its spec builds a graphic.
#[test]
fn motion_webpage_topic_is_short_and_its_spec_builds() {
    let mut s = demo();
    let text = s.execute("guide.motion", json!({"topic": "webpage"})).unwrap()["guide"].as_str().unwrap().to_string();
    assert!(text.len() <= 3_500, "webpage topic is {} bytes", text.len());
    let known = all_ids(&mut s);
    for name in text.split('`').skip(1).step_by(2) {
        let head = name.split([' ', '{']).next().unwrap_or("");
        if head.contains('.')
            && head.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')
            && head.chars().next().is_some_and(|c| c.is_ascii_lowercase())
            && !head.starts_with("ctx.")
            && !head.starts_with("location.")
        {
            assert!(known.iter().any(|k| k == head), "webpage topic names unknown command `{head}`");
        }
    }
    let spec: Value = serde_json::from_str(text.split("```json").nth(1).unwrap().split("```").next().unwrap()).unwrap();
    let r = s.execute("podcast.graphic.fromSpec", json!({"spec": spec})).unwrap();
    assert!(r["item"].is_u64(), "{r}");
    assert!(s.execute("guide.motion", json!({"topic": "nope"})).is_err());
}

/// `guide.motion {topic: "3d"}` (moved out of the main guide): short and names only real commands.
#[test]
fn motion_3d_topic_is_short_and_names_real_commands() {
    let mut s = demo();
    let text = s.execute("guide.motion", json!({"topic": "3d"})).unwrap()["guide"].as_str().unwrap().to_string();
    assert!(text.len() <= 3_000 && text.contains("layer.newCamera"), "3d topic is {} bytes", text.len());
    let known = all_ids(&mut s);
    for name in text.split('`').skip(1).step_by(2) {
        let head = name.split([' ', '{']).next().unwrap_or("");
        if head.contains('.') && head.chars().all(|c| c.is_ascii_alphanumeric() || c == '.') && head.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
            assert!(known.iter().any(|k| k == head), "3d topic names unknown command `{head}`");
        }
    }
}

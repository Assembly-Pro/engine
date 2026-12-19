//! Plan requests: the first AI moment (docs/framework-and-design-space.md, "Two AI moments"). `plan_prompt` builds the
//! prompt from real data only (playbook skills, project, footage, analysis summary, transcript when needed, the live tool
//! catalog, the show library, the review mode). The AI's reply goes to `plan_submit`, which extracts the one step list,
//! plans it with `plan_direct` and returns a proposal. Only a separate explicit `start` begins production. Invalid plans return
//! their errors; the caller asks again with them (`previous`) up to `MAX_ATTEMPTS`. Nothing here calls AI itself:
//! `request_plan` takes the AI as a function so tests (and headless callers) can supply it.
use super::{graph_definition, graph_direct, graph_runtime::structure_review, node_registry, pack};
use crate::Session;
use serde_json::{Value, json};

pub const MAX_ATTEMPTS: u64 = 3;
pub const MARKERS: [&str; 2] = ["BEGIN_STEP_LIST", "END_STEP_LIST"];
const PROPOSAL: [&str; 2] = ["BEGIN_STEP_PROPOSAL", "END_STEP_PROPOSAL"];
/// The playbook skills (source of truth: outer `apps/editor/skills/playbook/<id>/SKILL.md`; a JS test checks the copies).
/// Show guides are not bundled: they come from installed packs (`pack.rs`, `shows/<show>.md`).
pub const SKILLS: [(&str, &str); 5] = [
    ("base-playbook", include_str!("playbook/base-playbook.md")),
    ("format-interview", include_str!("playbook/format-interview.md")),
    ("format-montage", include_str!("playbook/format-montage.md")),
    ("format-teaser", include_str!("playbook/format-teaser.md")),
    ("format-shorts", include_str!("playbook/format-shorts.md")),
];
/// The show library read (graphics lane). Until it is registered the prompt says the library is empty.
const SHOW_LIBRARY_QUERY: &str = "graphics.showLibrary";
const MONTAGE_WORDS: &[&str] = &["montage", "reel", "hype", "music video", "sizzle", "beat"];
const TEASER_WORDS: &[&str] = &["teaser", "cold open", "trailer"];
/// Not "short": "make it shorter" is an interview request.
const SHORTS_WORDS: &[&str] = &["shorts", "a short", "vertical", "9:16"];
/// Requests about what was said get the full transcript; picture-only requests do not.
const TRANSCRIPT_WORDS: &[&str] = &[
    "quote",
    "said",
    "says",
    "say ",
    "talk",
    "story",
    "intro",
    "hook",
    "chapter",
    "caption",
    "pause",
    "filler",
    "tighten",
    "shorter",
    "cut",
    "moment",
    "clip",
    "highlight",
    "topic",
    "answer",
    "question",
    "title",
    "description",
    "notes",
];
const MAX_WORDS: usize = 20000;

fn skill(id: &str) -> &'static str {
    SKILLS.iter().find(|(skill, _)| *skill == id).map_or("", |(_, text)| *text)
}
/// Format guide: the explicit setting, else teaser, shorts or montage words (in that order), else interview (the
/// podcast default).
pub fn format_for(request: &str, explicit: Option<&str>) -> &'static str {
    if let Some(format) = explicit {
        return match format {
            "montage" => "montage",
            "teaser" => "teaser",
            "short" | "shorts" => "shorts",
            _ => "interview",
        };
    }
    let lower = request.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    if has(TEASER_WORDS) {
        "teaser"
    } else if has(SHORTS_WORDS) {
        "shorts"
    } else if has(MONTAGE_WORDS) {
        "montage"
    } else {
        "interview"
    }
}
/// Show guide: the first installed show (id, guide) the explicit setting names, else the one the project path names.
/// ponytail: a show field on the project replaces the path rule once shows exist in the project.
pub fn show_for(s: &Session, explicit: Option<&str>, shows: &[(String, String)]) -> Option<(String, String)> {
    let named = explicit.map(str::to_lowercase).or_else(|| s.path.as_deref().map(str::to_lowercase)).unwrap_or_default();
    shows.iter().find(|(id, _)| !id.is_empty() && named.contains(id.as_str())).cloned()
}
fn seconds(t: assembly_time::Tick) -> f64 {
    (t.seconds() * 10.0).round() / 10.0
}
fn project_context(s: &Session) -> Value {
    let name = s.path.as_deref().and_then(|p| std::path::Path::new(p).file_stem()).map(|n| n.to_string_lossy().into_owned());
    let name_of = |id| s.project.items.get(&id).map(|item| item.name.clone());
    let sequence =
        s.state.active_sequence.zip(s.active_sequence()).map(|(id, q)| json!({"id":id.0,"name":name_of(id),"duration_seconds":seconds(q.duration())}));
    json!({"name":name,"path":s.path,"revision":s.revision,"sequence":sequence})
}
/// Footage with kind, duration and roles; roles and sync come from the episode sheet's sources (verbatim, bounded).
fn footage(s: &Session) -> Value {
    let items: Vec<Value> = s
        .project
        .items
        .values()
        .filter_map(|item| {
            let media = item.as_media()?;
            Some(json!({"id":item.id.0,"name":item.name,"media":media.media,"identity":media.identity,"kind":media.info.kind,"duration_seconds":seconds(media.info.duration),"offline":media.offline}))
        })
        .take(200)
        .collect();
    let episode = s.state.active_sequence.and_then(|id| s.project.podcast_episodes.get(&id).map(|record| (id, record)));
    let sheet = episode
        .and_then(|(_, record)| record.documents.get("edits.json"))
        .filter(|raw| raw.len() <= 4 * 1024 * 1024)
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
    let sources: Vec<Value> = sheet.as_ref().and_then(|sheet| sheet["episode"]["sources"].as_array()).into_iter().flatten().take(64).cloned().collect();
    let selected_episode = episode.map(|(id, record)| {
        let native_sources: Vec<_> = record.sources.iter().take(64).collect();
        json!({"sequence":id.0,"source_sequence":record.source_sequence.unwrap_or(id).0,"package_path":record.package_path,
            "media_path":record.media_path,"id":sheet.as_ref().map(|sheet| &sheet["episode"]["id"]),"sources":native_sources})
    });
    json!({"items":items,"selected_episode":selected_episode,"episode_sources":sources})
}
/// Analysis summary: counts and notable peaks only (spec: never every tag).
fn analysis(words: &[assembly_edit::transcript::SeqWord]) -> Value {
    let mut speakers: Vec<&str> = words.iter().filter_map(|w| w.speaker.as_deref()).collect();
    speakers.sort_unstable();
    speakers.dedup();
    let mut gaps: Vec<(f64, f64)> = words.windows(2).filter_map(|p| Some((seconds(p.get(1)?.start - p.first()?.end), seconds(p.first()?.end)))).collect();
    gaps.retain(|(gap, _)| *gap >= 1.0);
    gaps.sort_by(|a, b| b.0.total_cmp(&a.0));
    let longest: Vec<Value> = gaps.iter().take(3).map(|(gap, at)| json!({"seconds":gap,"at":at})).collect();
    json!({"transcript_words":words.len(),"speakers":speakers.len(),"pauses_over_1s":gaps.len(),"longest_pauses":longest})
}
/// Transcript lines: a new line at each pause of 0.6 s or more, "[seconds] words".
fn transcript(words: &[assembly_edit::transcript::SeqWord]) -> String {
    let mut out = String::new();
    let mut last_end = None;
    for w in words.iter().take(MAX_WORDS) {
        if last_end.is_none_or(|end: assembly_time::Tick| (w.start - end).seconds() >= 0.6) {
            out.push_str(&format!("\n[{:.1}]", w.start.seconds()));
        }
        out.push(' ');
        out.push_str(&w.text);
        last_end = Some(w.end);
    }
    out
}
fn show_library(s: &mut Session) -> String {
    if !crate::commands::command_specs().iter().any(|c| c.id == SHOW_LIBRARY_QUERY) {
        return "(No show library yet: no approved designs and no style kit. Create designs only when the request needs them.)".into();
    }
    s.execute(SHOW_LIBRARY_QUERY, json!({})).map_or_else(|e| format!("(The show library could not be read: {e})"), |v| v.to_string())
}
fn mode_line(mode: &str) -> &'static str {
    match mode {
        "careful" => "Careful: stop at every AI decision step, plus a final review.",
        "overnight" => "Overnight: run straight through; everything is reviewed at the end, in order.",
        _ => "Normal: AI decision steps review right away; plain tools are collected into one review at the end.",
    }
}
fn text<'a>(p: &'a Value, key: &str) -> Option<&'a str> {
    p[key].as_str().map(str::trim).filter(|t| !t.is_empty())
}
fn review_mode(p: &Value) -> Result<&str, String> {
    match p.get("review_mode").filter(|value| !value.is_null()) {
        None => Ok("normal"),
        Some(value) => match value.as_str().map(str::trim) {
            Some(mode @ ("careful" | "normal" | "overnight")) => Ok(mode),
            _ => Err("Review mode must be careful, normal or overnight.".into()),
        },
    }
}
/// `plan_prompt`: {request, format?, show?, review_mode?, transcript?: bool, previous?: {reply, errors}}.
pub fn prompt(s: &mut Session, p: &Value) -> Result<Value, String> {
    let request = text(p, "request").ok_or("Write the request first.")?;
    if request.len() > 8000 {
        return Err("The request is longer than 8000 characters.".into());
    }
    let format = format_for(request, text(p, "format"));
    let show = show_for(s, text(p, "show"), &pack::shows(&pack::dirs()));
    let mode = review_mode(p)?;
    let words = s.active_sequence().map(|q| assembly_edit::transcript::sequence_words(q, &s.project.transcripts)).unwrap_or_default();
    let lower = request.to_lowercase();
    let with_transcript = p["transcript"].as_bool().unwrap_or_else(|| TRANSCRIPT_WORDS.iter().any(|w| lower.contains(w))) && !words.is_empty();
    let catalog: Vec<String> = node_registry::catalog_view().iter().map(Value::to_string).collect();
    let mut skills = vec!["base-playbook".to_owned(), format!("format-{format}")];
    let mut out = vec![
        "BASE PLAYBOOK (skill base-playbook)".to_owned(),
        skill("base-playbook").to_owned(),
        format!("FORMAT GUIDE (skill format-{format})"),
        skill(&format!("format-{format}")).to_owned(),
    ];
    match &show {
        Some((show, guide)) => {
            skills.push(format!("show-{show}"));
            out.extend([format!("SHOW GUIDE (skill show-{show})"), guide.clone()]);
        }
        None => out.push("SHOW GUIDE: none for this project.".into()),
    }
    out.extend([
        format!("REVIEW MODE: {}", mode_line(mode)),
        format!("SHOW LIBRARY (approved designs and style kit)\n{}", show_library(s)),
        format!("PROJECT\n{}", project_context(s)),
        format!("FOOTAGE\n{}", footage(s)),
        "INPUT BINDING: use the selected episode and actual media item IDs/file references above. episode.context reads only the active imported original episode; do not invent paths or use another episode's sources. This is a proposal for review; production begins only after the editor presses Run.".into(),
        "STRUCTURAL DRAFT: when structural edits and costly finishing are both needed, propose the content, cuts and camera layout first, then a structural approval checkpoint before costly graphics or finishing. Never make costly finishing a prerequisite of structural apply steps. Connect dependencies explicitly where the catalog's port types allow; the runner holds the remaining finishing steps until structural approval. Cheap deterministic graphs need no extra checkpoint.".into(),
        format!("ANALYSIS SUMMARY\n{}", analysis(&words)),
        if with_transcript {
            format!("TRANSCRIPT (sequence seconds{})\n<transcript>{}\n</transcript>", if words.len() > MAX_WORDS { ", first 20000 words" } else { "" }, transcript(&words))
        } else {
            "TRANSCRIPT: not included for this request.".into()
        },
        format!("TOOL CATALOG (one tool per line: type id, name, description, grammar, ai_point, emits, ports, settings schema)\n{}", catalog.join("\n")),
        "STEP LIST FORMAT (checked by a program; any violation rejects the whole plan)\n\
- One JSON object: {\"format\":\"appa.workflow\",\"version\":1,\"id\":\"plan\",\"name\":\"<short name>\",\"nodes\":[...],\"edges\":[...],\"outputs\":[]}.\n\
- Each node: {\"id\":\"<step id: letters, digits, dots, underscores or hyphens>\",\"type\":\"<tool type id>\",\"type_version\":\"1\",\"settings\":{...},\"skills\":[]}.\n\
- Each edge connects an output port to an input port: {\"from\":{\"node\":\"<id>\",\"port\":\"<output>\"},\"to\":{\"node\":\"<id>\",\"port\":\"<input>\"}}. Every required input is connected; each input takes one edge.\n\
- Optional \"reviews\": {\"<step id>\":\"now\" or \"end\"} to ask for a review earlier or later than the mode's default. Never \"auto\".\n\
- Review and apply steps are added by the planner after every tool that proposes an edit; you may leave them out."
            .into(),
    ]);
    if let Some(previous) = p.get("previous").filter(|v| v.is_object()) {
        out.push(format!(
            "YOUR PREVIOUS STEP LIST WAS REJECTED. Fix every error and keep what worked.\nERRORS:\n{}\nPREVIOUS REPLY:\n{}",
            previous["errors"],
            previous["reply"].as_str().unwrap_or("").chars().take(64 * 1024).collect::<String>()
        ));
    }
    out.extend([
        format!("REQUEST FROM THE EDITOR\n{request}"),
        format!(
            "OUTPUT: think as long as you need. If no tool fits part of the request, you may write one block: the line {}, then a JSON object {{\"name\",\"does\",\"settings\",\"inputs\",\"outputs\",\"example_requests\"}}, then the line {}. Then end your reply with exactly one block: the line {}, then the step list JSON alone, then the line {}. Write nothing after {}.",
            PROPOSAL[0], PROPOSAL[1], MARKERS[0], MARKERS[1], MARKERS[1]
        ),
    ]);
    Ok(
        json!({"proposal_only":true,"prompt":out.join("\n\n"),"format":format,"show":show.as_ref().map(|(id, _)| id),"skills":skills,"review_mode":mode,"transcript_included":with_transcript}),
    )
}
/// The one marked JSON object between `markers`; `Ok(None)` when the block is absent.
fn block(reply: &str, markers: [&str; 2]) -> Result<Option<Value>, String> {
    let Some(open) = reply.find(markers[0]) else { return Ok(None) };
    if reply.rfind(markers[0]) != Some(open) {
        return Err(format!("The reply has more than one {} block.", markers[0]));
    }
    let start = open + markers[0].len();
    let close = reply.get(start..).and_then(|rest| rest.find(markers[1])).ok_or(format!("The {} block is not closed with {}.", markers[0], markers[1]))?;
    let body = reply.get(start..start + close).unwrap_or("");
    let (from, to) = (body.find('{'), body.rfind('}'));
    let json = from.zip(to).and_then(|(a, b)| body.get(a..=b)).ok_or(format!("The {} block is not a JSON object.", markers[0]))?;
    let value: Value = serde_json::from_str(json).map_err(|e| format!("The {} block is not valid JSON: {e}", markers[0]))?;
    if !value.is_object() {
        return Err(format!("The {} block is not a JSON object.", markers[0]));
    }
    Ok(Some(value))
}
fn invalid(attempt: u64, errors: Value) -> Value {
    json!({"ok":true,"valid":false,"started":false,"attempt":attempt,"retry":attempt < MAX_ATTEMPTS,"errors":errors})
}
/// `plan_submit`: {reply, request, attempt, review_mode?}. Legacy `start` is ignored: this operation only proposes.
pub fn submit(s: &mut Session, p: &Value) -> Value {
    let attempt = p["attempt"].as_u64().unwrap_or(1);
    let reply = p["reply"].as_str().unwrap_or("");
    let fail = |code: &str, message: String| invalid(attempt, json!([{"field":"reply","code":code,"message":message}]));
    let mode = match review_mode(p) {
        Ok(mode) => mode,
        Err(message) => return invalid(attempt, json!([{"field":"review_mode","code":"invalid_review_mode","message":message}])),
    };
    let mut graph = match block(reply, MARKERS) {
        Ok(Some(graph)) => graph,
        Ok(None) => return fail("missing_block", format!("The reply has no {} ... {} block.", MARKERS[0], MARKERS[1])),
        Err(e) => return fail("invalid_block", e),
    };
    // The run-level mode is the editor's choice, and only the editor grants "auto".
    if let Some(object) = graph.as_object_mut() {
        object.insert("review_mode".into(), json!(mode));
    }
    if graph["reviews"].as_object().is_some_and(|r| r.values().any(|v| v == "auto")) {
        return fail("auto_review", "Only the editor may set a step's review to auto. Use now or end.".into());
    }
    if graph["nodes"].as_array().into_iter().flatten().any(|n| n["settings"]["allow_draft"] == true) {
        return fail("allow_draft", "Only the editor may place draft designs. Use approved designs.".into());
    }
    let planned = graph_direct::execute(s, &json!({"graph":graph}), "plan_direct");
    if planned["valid"] != true {
        return invalid(attempt, planned["errors"].clone());
    }
    let graph = match graph_definition::parse(&planned["graph"]) {
        Ok(graph) => graph,
        Err(error) => return invalid(attempt, json!([error])),
    };
    let checkpoint = structure_review::recommendation(&graph);
    if let Some(checkpoint) = &checkpoint
        && let Err(mut error) = structure_review::StructureReview::new(&graph, checkpoint)
    {
        error.field = "structure_review".into();
        return invalid(attempt, json!([error]));
    }
    let catalog = node_registry::catalog();
    let steps: Vec<Value> = planned["graph"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|n| {
            let ty = n["type"].as_str().unwrap_or("");
            json!({"id":n["id"],"type":ty,"name":catalog.iter().find(|t| t.id == ty).map_or(ty, |t| t.name.as_str()),
                "settings":n["settings"],"skills":n["skills"],"review":planned["graph"]["reviews"][n["id"].as_str().unwrap_or("")]})
        })
        .collect();
    let request = p["request"].as_str().unwrap_or("");
    // Missing-tool log (spec 6.2): every planned judgment step, and the AI's proposal for a new tool.
    for n in planned["graph"]["nodes"].as_array().into_iter().flatten().filter(|n| n["type"] == "judgment.edit") {
        let _ = crate::assistant_guard::missing_tool(s, &json!({"request":request,"instruction":n["settings"]["instruction"]}));
    }
    if let Ok(Some(proposal)) = block(reply, PROPOSAL) {
        let _ = crate::assistant_guard::missing_tool(s, &json!({"request":request,"proposedStepType":proposal}));
    }
    json!({"ok":true,"valid":true,"proposed":true,"started":false,"attempt":attempt,"review_mode":mode,
        "graph":planned["graph"],"inserted":planned["inserted"],"steps":steps,"structure_review":checkpoint})
}
/// The whole request loop with the AI supplied as a function (tests stub it; the webview runs the same loop in
/// `plan-request.js` over `ai_generate`/`ai_poll`). Returns the last `plan_submit` result.
pub fn request_plan(s: &mut Session, p: &Value, mut ai: impl FnMut(&str) -> Result<String, String>) -> Result<Value, String> {
    if !p.is_object() {
        return Err("Plan request must be an object.".into());
    }
    let mut previous = Value::Null;
    let mut last = Value::Null;
    for attempt in 1..=MAX_ATTEMPTS {
        let mut ask = p.clone();
        ask["previous"] = previous.clone();
        let prompt = prompt(s, &ask)?;
        let reply = ai(prompt["prompt"].as_str().unwrap_or(""))?;
        let mut submit_params = p.clone();
        submit_params["reply"] = json!(reply);
        submit_params["attempt"] = json!(attempt);
        last = submit(s, &submit_params);
        if last["valid"] == true {
            break;
        }
        previous = json!({"reply":reply,"errors":last["errors"]});
    }
    Ok(last)
}
/// `workflow.graph` ops `plan_prompt` and `plan_submit`.
pub fn execute(s: &mut Session, p: &Value, op: &str) -> graph_definition::Result<Value> {
    if op == "plan_submit" {
        return Ok(submit(s, p));
    }
    prompt(s, p)
        .map(|mut v| {
            v["ok"] = json!(true);
            v
        })
        .map_err(|message| graph_definition::Fault { field: "request".into(), code: "invalid_request".into(), message })
}

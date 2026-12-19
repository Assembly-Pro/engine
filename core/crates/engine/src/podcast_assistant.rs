//! One bounded command batch for the in-app assistant and external MCP clients.
use crate::{
    Result, Session,
    commands::{CommandSpec, always, bad},
};
use serde_json::{Value, json};
#[path = "assistant_inspection.rs"]
mod inspection;
#[path = "assistant_render.rs"]
mod render;
/// One rendered program frame (PNG, base64) of `s` at `time`, for proposal stills.
pub(crate) use render::frame as render_frame;
/// Before and after frames of one registry command run in an isolated copy of the session (the chat's preview card).
pub use render::preview_command;
#[path = "assistant_workflow.rs"]
mod workflow;
const APPLY: &str = "podcast.assistant.apply";
#[path = "assistant_capabilities.rs"]
mod capabilities;
/// The kind of every engine command, interface command and setting, generated from the action catalog.
#[path = "assistant_kinds.rs"]
pub mod kinds;
/// The assistant's read-only lookups as registry commands (`assistant.inspectGraphic` and friends).
#[path = "assistant_lookup.rs"]
pub mod lookup;
/// Risk class per command and the checks a run_command call passes before the approval gate.
#[path = "assistant_risk.rs"]
pub mod risk;
const ALLOWED: &[&str] = capabilities::PROJECT_EDITS;
/// Whether `id` is an audited project edit (judgment steps may only emit these).
pub(crate) fn project_edit(id: &str) -> bool {
    ALLOWED.contains(&crate::deprecated::alias(id).unwrap_or(id))
}
pub fn view_state(s: &Session) -> Value {
    let mut editor = json!(s.state);
    if let Some(object) = editor.as_object_mut() {
        object.remove("clipboard");
        object.remove("clipboard_markers");
    }
    json!({"projectEpoch":s.assistant_project_epoch,"editorState":editor,"session":s.assistant_session_id,"projectPath":s.path,"selection":s.state.selection.iter().map(|v|v.0).collect::<Vec<_>>(),"projectSelection":s.state.project_selection.iter().map(|v|v.0).collect::<Vec<_>>(),"playhead":s.playhead().0})
}
pub fn context(s: &mut Session, _: &Value) -> Result<Value> {
    let id = s.state.active_sequence.filter(|id| s.project.sequence(*id).is_some());
    let q = id.and_then(|id| s.project.sequence(id));
    let words = q.map(|q| assembly_edit::transcript::sequence_words(q, &s.project.transcripts)).unwrap_or_default();
    let transcript: Vec<_> = words.iter().take(20000).map(|w| json!({"text":w.text,"start":w.start.seconds(),"end":w.end.seconds()})).collect();
    let mut out = json!({"revision":s.revision,"state":view_state(s),"sequence":id.map(|id|id.0),"timeline":id.zip(q).map(|(id,q)|crate::commands::inspect_sequence(s,id,q)),
        "selection":s.state.selection.iter().map(|v|v.0).collect::<Vec<_>>(),"playheadSeconds":s.playhead().seconds(),"transcript":transcript,"transcriptTruncated":words.len()>20000,
        "ticksPerSecond":assembly_time::TICKS_PER_SECOND,
        "sceneFormat":{"note":"podcast.graphic.importScene accepts scene.version 1 and 2. Duration is seconds; placement time is ticks. Keys use time(seconds), or v2 frame(integer), never both. Use unique stable layer keys. Kinds: text, rect, path, image, group. RGBA channels are 0..1; opacity is 0..100. Layer position has two numbers; transform point/key values have three. Version 1 retains its existing parenting semantics. Version 2 uses parent-local coordinates and supports three_d, transform {position,anchor,scale,orientation,rotation,rotationX,rotationY,opacity}, text tracking and kerning(metrics,optical,or number), matte {layer:semanticKey,kind:alpha|alphaInverted|luma|lumaInverted}. V2 keys support transform position/anchor/scale/orientation/rotation/rotationX/rotationY/opacity and paint/fillColor,paint/fillOpacity. Key easing {in:{speed,influence},out:{speed,influence}} uses influence0.1..100percent; hold and easing are mutually exclusive. Inspect rendered textMetrics for actual font/fallback and glyph bounds rather than assuming a requested font is available.",
            "example":{"version":1,"width":640,"height":360,"fps":30,"duration":4,"source":{"prompt":"animated speaker lower third"},"layers":[
                {"key":"plate","name":"Plate","kind":"rect","rect":[380,96],"position":[320,270],"fill":[0.1,0.2,0.4,1],"keys":[{"path":"transform/opacity","time":0,"value":0},{"path":"transform/opacity","time":0.5,"value":100}]},
                {"key":"speaker","name":"Speaker","kind":"text","text":"Maya","font":"Inter","style":"Bold","size":34,"position":[160,270],"fill":[1,1,1,1]}]}},
        "commands":crate::command_specs().iter().filter(|c|ALLOWED.contains(&c.id)).map(|c|json!({"id":c.id,"params":c.params,"enabledNow":(c.enabled)(s).is_ok(),"disabledReason":(c.enabled)(s).err()})).collect::<Vec<_>>()});
    out["inspection"] = json!({"catalog":"podcast.assistant.catalog","inspect":"podcast.assistant.inspect","render":"podcast.assistant.render","query":"podcast.assistant.query",
        "note":"Context is an initial summary, not the whole project. Inspect any stable ID without selecting it. Page catalog and inspection results until nextOffset is null. Catalog visibility does not authorize proposal execution.",
        "scopes":["project","media","timeline","tracks","clips","transitions","effects","graphics","compositions","layers","groups","properties","keyframes","recipe","workflow"]});
    out["workflow"] = match workflow::inspect(s, &json!({})) {
        Ok(value) => value,
        Err(error) => json!({"available":false,"error":error.to_string()}),
    };
    out["workflowProposal"] = json!({"id":"workflow.authored","op":"configure","proposalAllowed":true,"exclusive":true,
        "restriction":"Change only existing cuts.suggest settings; preserve name, graph, skills and review. Include binding, run_id, expected_run_revision and expected_project_revision from workflow inspection.",
        "preview":"assistant_preview uses authoritative read-only preview_configure; user Apply is required",
        "reversal":"A fresh reviewed configure restores prior settings; native Undo never restores workflow approval."});
    out["workflowGraph"] = capabilities::graph_context(s);
    out["rawActions"] = json!({"limit":crate::assistant_guard::raw_action_limit(),"tiny":crate::assistant_guard::TINY_ACTIONS,
        "note":"A raw preview/apply batch may use only these tiny actions, up to the limit. Anything bigger is a workflow step; when no step fits, Edit with judgment."});
    out["nativeParameterSchemas"] = json!({"timeline.setTrack":crate::assistant_parameters::schema("timeline.setTrack")});
    out["projectItems"] = inspection::inspect(s, &json!({"scope":"project"}))?;
    out["graphics"] = inspection::inspect(s, &json!({"scope":"graphics"}))?;
    if id.is_some_and(|id| s.project.podcast_episodes.contains_key(&id)) {
        let episode = s.execute("podcast.episode.inspect", json!({}))?;
        out["episode"] = json!({"episode":episode["episode"],"cuts":episode["cuts"],"timeline":episode["timeline"]});
    }
    if crate::podcast_graphics::selected(s).is_some() {
        let graphic = s.execute("podcast.graphic.inspect", json!({}))?;
        // A saved composition includes renderer internals and the merge baseline.
        // The author needs semantic identities, source provenance, and editable values.
        let mut generation = graphic["generation"].clone();
        if generation["source"].to_string().len() > 64 * 1024 {
            generation["source"] = Value::Null;
            generation["sourceTruncated"] = json!(true);
        }
        if generation["recipe"].to_string().len() > 256 * 1024 {
            generation["recipe"] = Value::Null;
            generation["recipeTruncated"] = json!(true);
        }
        if generation["warnings"].to_string().len() > 16 * 1024 {
            generation["warnings"] = json!(["Generation warnings exceed the Assistant context limit"]);
        }
        let mut layers = graphic["layers"].clone();
        if layers.to_string().len() > 256 * 1024 {
            layers = json!(
                graphic["layers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|layer| json!({
                        "id":layer["id"],"name":layer["name"],"kind":layer["kind"],
                        "text":layer["text"].as_str().map(|text| text.chars().take(256).collect::<String>()),"position":layer["position"]
                    }))
                    .collect::<Vec<_>>()
            );
            generation["propertiesTruncated"] = json!(true);
        }
        out["graphic"] = json!({"item":graphic["item"],"comp":graphic["comp"],
            "width":graphic["width"],"height":graphic["height"],"fps":graphic["fps"],"duration":graphic["duration"],
            "generation":generation,"layers":layers});
        out["graphicCommands"] = s.execute("podcast.graphic.commands", json!({}))?;
    }
    Ok(out)
}
fn sequence_matches(s: &Session, p: &Value) -> bool {
    match s.state.active_sequence {
        Some(id) => p.get("sequence").and_then(Value::as_u64) == Some(id.0),
        None => p.get("sequence") == Some(&Value::Null),
    }
}
fn validate_request(s: &Session, p: &Value) -> Result<()> {
    if s.mixrec.active() || s.mcrec.active() {
        return Err(bad(APPLY, "stop live mixer or multicamera recording before previewing or applying chat edits"));
    }
    if p["state"] != view_state(s) || p["revision"].as_u64() != Some(s.revision) || !sequence_matches(s, p) {
        return Err(bad(APPLY, "project changed while Assembly Pro was thinking; send the request again"));
    }
    if p.to_string().len() > 1024 * 1024 {
        return Err(bad(APPLY, "assistant response exceeds 1 MiB"));
    }
    Ok(())
}
fn raw_batch(p: &Value) -> bool {
    !crate::assistant_graph::contains(p) && !workflow::contains(p)
}
/// User/MCP entry: raw batches pass the tiny-action guard, wait for any pending workflow review, and are logged.
fn apply(s: &mut Session, p: &Value) -> Result<Value> {
    if !raw_batch(p) {
        return apply_batch(s, p);
    }
    crate::assistant_guard::check(p)?;
    crate::assistant_guard::direct_edit_blocked(s)?;
    let out = apply_batch(s, p)?;
    crate::assistant_guard::record_raw(s, p);
    Ok(out)
}
/// Unguarded batch for fixed workflow steps and read-only renders; never route user or MCP input here.
#[doc(hidden)]
pub fn apply_batch(s: &mut Session, p: &Value) -> Result<Value> {
    validate_request(s, p)?;
    if crate::assistant_graph::contains(p) {
        return crate::assistant_graph::apply(s, p);
    }
    if workflow::contains(p) {
        return workflow::apply(s, p);
    }
    let list = p["commands"].as_array().filter(|v| v.len() <= 64).ok_or_else(|| bad(APPLY, "expected at most 64 commands"))?;
    if list.is_empty() {
        return Ok(json!({"applied":0}));
    }
    if p.to_string().len() > 1024 * 1024 {
        return Err(bad(APPLY, "assistant response exceeds 1 MiB"));
    }
    let mut prepared = vec![];
    for entry in list {
        let id = entry["id"].as_str().filter(|id| ALLOWED.contains(id)).ok_or_else(|| bad(APPLY, "assistant requested an unsupported command"))?;
        let params = if let Some(raw) = entry["params"].as_str() {
            serde_json::from_str(raw).map_err(|e| bad(APPLY, format!("invalid command parameters: {e}")))?
        } else {
            entry["params"].clone()
        };
        if !params.is_object() {
            return Err(bad(APPLY, "command parameters must be an object"));
        }
        if id == "podcast.graphic.importScene" {
            if params.get("item").is_some() && params.get("expectedRevision").and_then(Value::as_u64).is_none() {
                return Err(bad(APPLY, "graphic regeneration requires expectedRevision from assistant_context"));
            }
            if params["discardManualEdits"] == true {
                return Err(bad(APPLY, "assistant cannot discard manual graphic edits"));
            }
        }
        crate::assistant_parameters::validate_proposal(id, &params)?;
        crate::assistant_capabilities_edit::validate(id, &params)?;
        prepared.push((id, params));
    }
    let mut work = snapshot(s);
    let mut results = vec![];
    for (id, params) in prepared {
        let result = work.execute(id, params)?;
        // The editor keeps a broken expression (shown on the property); an Assistant proposal may not.
        if let Some(error) = result["results"].as_array().into_iter().flatten().find_map(|r| r["error"].as_str()) {
            return Err(bad(APPLY, format!("expression error: {error}")));
        }
        results.push(result);
    }
    // Publish only the successfully prepared native document/editor state. Services,
    // media caches, history and external journals are never speculative publications.
    s.edit("Chat edit", |project, state| {
        *project = (*work.project).clone();
        *state = work.state.clone();
        Ok(())
    })?;
    Ok(json!({"applied":results.len(),"results":results}))
}
/// An isolated copy of the session (project, editor state, forked media) for dry runs and previews.
pub(crate) fn snapshot_session(s: &Session) -> Session {
    snapshot(s)
}
// Validate against an isolated native session. No project/history changes reach the editor.
pub(super) fn snapshot(s: &Session) -> Session {
    let mut work = Session::new(s.services.clone());
    work.assistant_project_epoch = s.assistant_project_epoch;
    work.path = s.path.clone();
    work.assistant_session_id = s.assistant_session_id.clone();
    work.project = s.project.clone();
    work.state = s.state.clone();
    work.media = std::sync::Arc::new(s.media.fork_for_assistant());
    work.prefs = s.prefs.clone();
    work.data_dir = s.data_dir.clone();
    work.markers_enabled = s.markers_enabled;
    work.revision = s.revision;
    work
}
fn preview(s: &mut Session, p: &Value) -> Result<Value> {
    if raw_batch(p) {
        crate::assistant_guard::check(p)?;
    }
    preview_batch(s, p)
}
/// Unguarded preview for fixed workflow steps; never route user or MCP input here.
#[doc(hidden)]
pub fn preview_batch(s: &mut Session, p: &Value) -> Result<Value> {
    validate_request(s, p)?;
    if crate::assistant_graph::contains(p) {
        return crate::assistant_graph::preview(s, p);
    }
    if workflow::contains(p) {
        return workflow::preview(s, p);
    }
    let mut work = snapshot(s);
    let result = apply_batch(&mut work, p)?;
    let after = context(&mut work, &json!({}))?;
    Ok(json!({"applied":false,"validatedCommands":result["applied"],"results":result["results"],"after":after["timeline"],"afterGraphic":after["graphic"]}))
}
pub fn commands() -> Vec<CommandSpec> {
    let mut v = lookup::commands();
    v.extend([
        CommandSpec {
            id: "podcast.assistant.query",
            label: "Chat native read",
            menu: &[],
            shortcut: None,
            params: "{id:string,params:object} explicit vetted native reads only; returns {id,result}",
            enabled: always,
            run: capabilities::query,
            journal: false,
        },
        CommandSpec {
            id: "podcast.assistant.catalog",
            label: "Chat capability catalog",
            menu: &[],
            shortcut: None,
            params: "{query?:string<=256,offset?:u32,limit?:1..100} all native and wrapped motion commands; proposalAllowed is authoritative",
            enabled: always,
            run: inspection::catalog,
            journal: false,
        },
        CommandSpec {
            id: "podcast.assistant.inspect",
            label: "Chat focused inspection",
            menu: &[],
            shortcut: None,
            params: "{scope:project|media|timeline|tracks|clips|transitions|effects|graphics|compositions|layers|groups|properties|keyframes|recipe,sequence?:id,item?:id,comp?:id,layer?:id,path?:string,time?:i64,offset?:u32,limit?:1..100} item is clip id for clips/effects, transition id for transitions, source media id for media, project graphic id for motion scopes; recipe path is JSON pointer",
            enabled: always,
            run: inspection::inspect,
            journal: false,
        },
        CommandSpec {
            id: "podcast.assistant.render",
            label: "Chat frame comparison",
            menu: &[],
            shortcut: None,
            params: "{time:i64,width?:u32<=1280,height?:u32<=720,request?:{revision,sequence,state,commands}} native ticks; defaults 960x540; request renders before and after without applying",
            enabled: always,
            run: render::render,
            journal: false,
        },
        CommandSpec {
            id: "podcast.assistant.preview",
            label: "Preview assistant edits",
            menu: &[],
            shortcut: None,
            params: "{revision:u64,sequence:id|null,state:context.state,commands:[{id:string,params:object|string}]} validates without applying",
            enabled: always,
            run: preview,
            journal: false,
        },
        CommandSpec {
            id: "podcast.assistant.context",
            label: "Chat context",
            menu: &[],
            shortcut: None,
            params: "{}",
            enabled: always,
            run: context,
            journal: false,
        },
        CommandSpec {
            id: APPLY,
            label: "Apply assistant edits",
            menu: &[],
            shortcut: None,
            params: "{revision:u64,sequence:id|null,state:context.state,commands:[{id:string,params:object|string}],request?:string} one undo step; raw batches: at most a few tiny actions (default 5) (rename, label, enable, nudge/slide, track mute/solo/enable, select)",
            enabled: always,
            run: apply,
            journal: true,
        },
    ]);
    v
}

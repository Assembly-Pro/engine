//! The plan for the next review round, "the quiz" (Assembly Pro app design notes: review-vision-20261120.md step 3,
//! model `assembly_project::review_plan`).
//!
//! After Done reviewing, ONE structured AI request per round (`review.plan.request` builds it; the app sends it with
//! the user's AI connection) turns the round's notes and flags into items. `review.plan.set` reads the reply: every
//! command it proposes is checked (the Chat risk gate) and dry-run on an isolated copy before an item shows it; one
//! that fails stays visible with why and cannot run. The plan is kept on the sequence per round, so reopening the
//! quiz does not ask again. The user answers (`review.plan.answer`), previews an option on a copy
//! (`review.plan.preview`), and approves: [`PlanRun`] makes the next version in an isolated copy one item at a time
//! (the app steps it between frames so editing goes on), then merges the new version into the project without
//! touching what the user changed meanwhile, and records the changes on it.
//!
//! Words: item labels the app can write from data are templated here (the caption fix from its command, "You
//! said", the counts, the summary); the AI phrases the rest of an item (what, why, the question, option labels),
//! which the assistant may do. Rules are visible project settings (`review.rules.*`), made only on "Make it a rule".

use std::sync::Arc;

use assembly_project::{
    BinEntry, FlagState, ItemId, NoteSource, NoteStatus, NoteTarget, PlanItem, PlanKind, PlanOption, Project, Reach, Reply, ReviewFlag, ReviewPlan, ReviewRule,
    RevisionNote, RoundChange, RuleReach, Sequence,
};
use assembly_time::{TICKS_PER_SECOND, Tick};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, has_seq, str_p, u64_p};
use crate::{Result, Session};

const MAX_ITEMS: usize = 60;
const MAX_OPTIONS: usize = 3;
const MAX_TEXT: usize = 600;
const MAX_REPLY: usize = 512 * 1024;
const MAX_COST: u32 = 5_000;
/// How many times the same pick makes a rule offer.
pub const RULE_AFTER: usize = 3;
/// Ids a plan's version copy allocates start this far ahead, so ids the user allocates while it runs never collide.
const ID_GAP: u64 = 1 << 32;
/// Motion commands for a graphic's layers (inside `podcast.graphic.command`), offered when a note points at a graphic.
const GRAPHIC_COMMANDS: &[&str] = &[
    "layer.setText",
    "layer.transform",
    "layer.setTransform",
    "prop.set",
    "prop.addKey",
    "prop.animate",
    "keys.set",
    "keys.setEase",
    "keys.move",
    "keys.delete",
    "keys.easyEase",
    "keys.interpolation",
    "effect.apply",
    "layer.style.colorOverlay",
    "layer.style.gradientOverlay",
];
/// Room for each object's current properties in the request.
const MAX_PROPS: usize = 4000;

/// The commands a plan may use, shown to the AI with their params (each must also pass the risk gate).
const PLAN_COMMANDS: &[&str] = &[
    "captions.setText",
    "captions.setTimes",
    "captions.setStyle",
    "captions.setCaptionStyle",
    "captions.add",
    "captions.delete",
    "clip.enable",
    "clip.speedDuration",
    "timeline.move",
    "timeline.trim",
    "timeline.razor",
    "timeline.slip",
    "edit.clear",
    "edit.rippleDelete",
    "effects.apply",
    "effects.setParam",
    "effects.setKeyframe",
    "effects.addKeyframe",
    "effects.deleteKeyframes",
    "effects.setInterpolation",
    "graphics.make.title",
    "graphics.make.lowerThird",
    "graphics.make.photo",
    "podcast.graphic.update",
    "podcast.graphic.command",
];

fn clip_text(s: &str, max: usize) -> String {
    let t: String = s.trim().chars().take(max).collect();
    t.trim().to_string()
}

fn secs(t: Tick) -> f64 {
    (t.seconds() * 100.0).round() / 100.0
}

fn clock(t: Tick) -> String {
    let s = t.seconds().max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn active(s: &Session) -> Result<(ItemId, &Sequence)> {
    let id = s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?;
    Ok((id, s.project.sequence(id).ok_or(crate::EngineError::NoSequence)?))
}

/// The round a plan is for: the review session's, else the open sequence's.
pub fn round(s: &Session) -> u32 {
    let seq = s.state.active_sequence;
    if s.review.round > 0 && (s.review.sequence == seq || s.review.sequence.is_none()) {
        return s.review.round;
    }
    seq.map_or(1, |q| crate::review::round_of(s, q))
}

fn round_notes(q: &Sequence, round: u32) -> Vec<&RevisionNote> {
    q.notes.iter().filter(|n| n.round == Some(round) && n.is_open()).collect()
}

fn truncated(v: Value, max: usize) -> Value {
    let text = v.to_string();
    if text.len() <= max { v } else { json!(format!("{}...", text.chars().take(max).collect::<String>())) }
}

/// What a note points at, with its current properties.
fn target_json(s: &mut Session, t: &NoteTarget) -> Value {
    let Ok((_, q)) = active(s) else { return Value::Null };
    match t {
        NoteTarget::Caption { id, name } => {
            let c = q.caption_tracks.iter().flat_map(|tr| &tr.captions).find(|c| c.id.0 == *id);
            json!({"kind":"caption","id":id,"name":name,
                "acts_on":[{"id":"captions.setText","params":{"caption":id,"text":"..."}},{"id":"captions.delete","params":{"captions":[id]}}],"current":c.map(|c| truncated(json!({"text":c.text,"start_s":secs(c.start),"end_s":secs(c.end()),"speaker":c.speaker}), MAX_PROPS))})
        }
        NoteTarget::Clip { id, name } => {
            let found = q.find_item(assembly_project::ClipId(*id)).map(|(_, c)| c.clone());
            let Some(c) = found else { return json!({"kind":"clip","id":id,"name":name,"gone":true}) };
            let graphic = s.project.podcast_graphics.contains_key(&c.item);
            let effects: Vec<Value> = c.effects.iter().map(|e| serde_json::to_value(e).unwrap_or(Value::Null)).collect();
            let mut v = json!({"kind":"clip","id":id,"name":name,"start_s":secs(c.start),"end_s":secs(c.end()),"enabled":c.enabled,
                "acts_on":[{"id":"clip.enable","params":{"clips":[id]}},{"id":"edit.clear","params":{"clips":[id]}},{"id":"timeline.trim","params":{"clip":id,"edge":"out","mode":"ripple","cut":true,"deltaFrames":-12}}],
                "effects":truncated(json!(effects), MAX_PROPS)});
            if graphic {
                v["graphic_item"] = json!(c.item.0);
                v["graphic"] =
                    crate::podcast_assistant::lookup::lookup(s, "inspect_graphic", &json!({"id":id})).map_or(Value::Null, |g| truncated(g, MAX_PROPS));
            }
            v
        }
    }
}

fn note_json(s: &mut Session, n: &RevisionNote) -> Value {
    let target = n.target.as_ref().map(|t| target_json(s, t));
    json!({"id":n.id,"at_s":secs(n.start),"to_s":secs(n.end()),"whole_video":n.reach == Reach::Video,"source":n.source.name(),"text":n.text,
        "target":target,"drawn":n.mark.as_ref().map(|m| serde_json::to_value(m.shape).unwrap_or(Value::Null)),
        "moved_to":n.mark.as_ref().filter(|m| m.shape == assembly_project::Shape::Move).and_then(|m| m.points.get(1)),
        "attachments":n.attachments.iter().map(|a| json!({"kind":a.kind,"board":a.board,"frames":a.frames})).collect::<Vec<_>>(),
        "replies":n.replies.iter().map(|r| r.text.as_str()).collect::<Vec<_>>()})
}

/// The plan commands this build has, with their params.
fn catalog() -> Vec<Value> {
    let specs = crate::commands::command_specs();
    PLAN_COMMANDS
        .iter()
        .filter(|id| matches!(crate::podcast_assistant::risk::command_risk(id), "small" | "big"))
        .filter_map(|id| specs.iter().find(|c| c.id == *id))
        .map(|c| json!({"id":c.id,"what":c.label,"params":c.params}))
        .collect()
}

fn rules_json(p: &Project) -> Vec<Value> {
    p.review_rules
        .iter()
        .map(|r| json!({"id":r.id,"topic":r.topic,"choice":r.choice,"reach":r.reach.name(),"object_kind":r.object_kind,"edit":r.edit}))
        .collect()
}

const INSTRUCTIONS: &str = "You plan the next round of a video edit from the user's review. Return ONLY one JSON object, no prose:\n\
{\"items\":[{\"kind\":\"do|pick|ask|big\",\"note_ids\":[...],\"flag_ids\":[...],\"at_s\":seconds or null for the whole video,\
\"what\":\"what will change, short, plain\",\"why\":\"one short reason from the data\",\"topic\":\"what it is about, 2-4 words\",\
\"object_kind\":\"the kind of object, plural (Lower thirds)\",\"commands\":[{\"id\":\"...\",\"params\":{...}}],\"question\":\"...\",\
\"options\":[{\"label\":\"...\",\"tag\":\"one word for the kind of choice\",\"commands\":[...],\"cost_k\":n}],\"cost_k\":n}]}\n\
Rules:\n\
- do: a clear fix (spelling, a credit, a stated change). Give the commands that make it.\n\
- pick: a matter of taste (\"calmer\", \"more premium\", \"ocean blue\"). Exactly 3 options, each with its own commands.\n\
- ask: a vague note you cannot act on (\"this drags\"). A question and 2-3 options; give commands for an option when you can.\n\
- big: a structural change (reorder, cold open, redo). Two options: a rough cut only and a full redo, each with cost_k and commands when you can.\n\
- Every flag marked fix needs an item; a flag still open (the user did not look) gets an ask item with options \"Fix it\" (with commands) and \"Fine as is\" (no commands). Flags marked ok or fixed (a round already fixed them) get nothing. Flags with app_handles true get nothing from you: the app answers them from their facts.\n\
- Commands act on ids, never on a selection (nothing is selected when they run): every command that takes clips, clip, captions or caption must name them, with ids from the targets (their `acts_on` shows the exact shapes) and the outline. A command without them is refused.\n\
- Merge notes about the same thing into one item. Every note gets an item.\n\
- Commands: only ids from `commands`, params as their `params` say. podcast.graphic.* take `item` = the target's `graphic_item` (a project item id), never the clip id; a graphic's layers change through podcast.graphic.command with ids from `graphic_commands` (layer ids from target.graphic). Times in params are ticks (254016000000 per second); clip and caption ids come from the notes and the outline. Commands run on a copy of the sequence in order.\n\
- Follow the user's `rules`. cost_k = your estimate of thousands of tokens to do it. Plain words, no emojis, nothing cute.";

/// `review.plan.request {}`: the one request for the round (`prompt`), with whether a plan is already kept.
fn request(s: &mut Session, _: &Value) -> Result<Value> {
    let r = round(s);
    let (_, q) = active(s)?;
    let notes: Vec<RevisionNote> = round_notes(q, r).into_iter().cloned().collect();
    let flags = q.flags.clone();
    let cached = q.plans.iter().any(|p| p.round == r);
    let context = context_for(s, &notes, &flags, r)?;
    let prompt = format!("{INSTRUCTIONS}\n\n{}", serde_json::to_string_pretty(&context).unwrap_or_default());
    Ok(json!({"round":r,"cached":cached,"notes":notes.len(),"flags":flags.len(),"prompt":prompt}))
}

/// The request's data: the sequence, the notes and flags with their objects, the timeline around them, the rules
/// and the commands a plan may use.
fn context_for(s: &mut Session, notes: &[RevisionNote], flags: &[ReviewFlag], r: u32) -> Result<Value> {
    let (seq, q) = active(s)?;
    let name = s.project.item(seq).map(|it| it.name.clone()).unwrap_or_default();
    let (w, h, fps, dur) = (q.settings.width, q.settings.height, q.settings.frame_rate.as_f64(), secs(q.duration()));
    let notes_json: Vec<Value> = notes.iter().map(|n| note_json(s, n)).collect();
    let flags_json: Vec<Value> = flags
        .iter()
        .map(|f| {
            json!({"id":f.id,"at_s":secs(f.at),"kind":f.kind,"check":f.check,"reason":f.reason,"state":f.state.name(),
                "app_handles":app_handles(f),"on":f.on.as_ref().map(|t| target_json(s, t))})
        })
        .collect();
    // The timeline around each note and flag, with ids.
    let mut around: Vec<(f64, f64)> = notes.iter().map(|n| (secs(n.start) - 5.0, secs(n.end()) + 5.0)).collect();
    around.extend(flags.iter().map(|f| (secs(f.at) - 5.0, secs(f.at) + 5.0)));
    around.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut outline = Vec::new();
    for (from, to) in around.into_iter().take(20) {
        if let Ok(o) = crate::podcast_assistant::lookup::lookup(s, "timeline_outline", &json!({"from":from.max(0.0),"to":to})) {
            outline.push(truncated(o, MAX_PROPS));
        }
    }
    let mut context = json!({"sequence":{"name":name,"round":r,"width":w,"height":h,"fps":fps,"duration_s":dur},
        "notes":notes_json,"flags":flags_json,"outline":outline,"rules":rules_json(&s.project),"commands":catalog()});
    if context.to_string().contains("\"graphic_item\"") {
        context["graphic_commands"] = graphic_catalog(s);
    }
    Ok(context)
}

/// The motion commands for a graphic's layers, with their params.
fn graphic_catalog(s: &mut Session) -> Value {
    let motion = s.execute("podcast.graphic.commands", json!({})).unwrap_or(Value::Null);
    let rows: Vec<Value> = motion
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["id"].as_str().is_some_and(|id| GRAPHIC_COMMANDS.contains(&id)))
        .map(|c| json!({"id":c["id"],"params":c["params"]}))
        .collect();
    json!(rows)
}

const RETRY: &str = "Some changes you proposed for a video edit failed the app's check. Fix ONLY these. Return ONLY one JSON object, no prose:\n\
{\"items\":[{\"id\":\"<item id>\",\"commands\":[...] (a do item),\"options\":[{\"index\":<the failing option's index>,\"label\":\"...\",\"tag\":\"...\",\"commands\":[...],\"cost_k\":n}]}]}\n\
Each failing item and option carries the exact `error`; when it names candidate property paths, use one of them in full. The objects' current \
properties are in `targets`. Keep each option's meaning and label unless the error makes it impossible. Commands: only ids from `commands` \
(podcast.graphic.* take `item` = the target's `graphic_item`; layer changes go inside podcast.graphic.command with ids from `graphic_commands`). \
Times in params are ticks (254016000000 per second). Plain words, no emojis.";

/// A Do or a Pick/Ask option that failed the check and can be asked about again (Big options without a change are
/// left as they are: a full redo needs its own run).
fn failing(i: &PlanItem) -> Option<(bool, Vec<usize>)> {
    let do_fails = i.kind == PlanKind::Do && !i.problem.is_empty();
    let opts: Vec<usize> =
        if i.kind == PlanKind::Big { Vec::new() } else { i.options.iter().enumerate().filter(|(_, o)| !o.problem.is_empty()).map(|(k, _)| k).collect() };
    (do_fails || !opts.is_empty()).then_some((do_fails, opts))
}

/// `review.plan.retryRequest {}`: the one follow-up request for the round's plan, with only what failed the check,
/// the exact errors and the objects' properties; null when nothing failed or the plan was retried already.
fn retry_request(s: &mut Session, _: &Value) -> Result<Value> {
    let r = round(s);
    let (_, q) = active(s)?;
    let Some(plan) = plan_of(q, r).cloned() else { return Ok(json!({"prompt":Value::Null})) };
    if plan.retried || plan.approved_in.is_some() {
        return Ok(json!({"prompt":Value::Null,"retried":plan.retried}));
    }
    let notes = q.notes.clone();
    let mut items = Vec::new();
    let mut targets = Vec::new();
    for i in &plan.items {
        let Some((do_fails, opts)) = failing(i) else { continue };
        let mut v = json!({"id":i.id,"kind":i.kind.name(),"what":i.what,"topic":i.topic,"note_ids":i.note_ids,"at_s":secs(i.at)});
        if do_fails {
            v["commands"] = json!(i.commands);
            v["error"] = json!(i.problem);
        }
        v["failing_options"] =
            json!(opts.iter().filter_map(|k| i.options.get(*k).map(|o| json!({"index":k,"label":o.label,"tag":o.tag,"error":o.problem}))).collect::<Vec<_>>());
        items.push(v);
        for n in notes.iter().filter(|n| i.note_ids.contains(&n.id)) {
            if let Some(t) = n.target.as_ref() {
                targets.push(target_json(s, t));
            }
        }
    }
    if items.is_empty() {
        return Ok(json!({"prompt":Value::Null}));
    }
    targets.dedup();
    let mut context = json!({"failing":items,"targets":targets,"commands":catalog()});
    if context.to_string().contains("\"graphic_item\"") {
        context["graphic_commands"] = graphic_catalog(s);
    }
    let prompt = format!("{RETRY}\n\n{}", serde_json::to_string_pretty(&context).unwrap_or_default());
    Ok(json!({"prompt":prompt,"items":items.len()}))
}

/// `review.plan.retry {reply?, error?, cost?}`: merge the follow-up reply into the plan: a corrected Do or option
/// that now passes the check replaces the failing one; one that still fails keeps its (new) reason. Either way the
/// plan is marked retried (one retry per plan) and the retry's tokens count in its estimate.
fn retry(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "review.plan.retry";
    let r = round(s);
    let (_, q) = active(s)?;
    let mut plan = plan_of(q, r).cloned().ok_or_else(|| bad(CMD, "there is no plan for this round yet"))?;
    if plan.retried {
        return Err(bad(CMD, "this plan was retried already"));
    }
    let reply = match &p["reply"] {
        Value::String(t) if !t.trim().is_empty() => Some(parse_reply(t).map_err(|e| bad(CMD, e))?),
        v if v["items"].is_array() => Some(v.clone()),
        _ => None,
    };
    let mut fixed = 0usize;
    for fix in reply.as_ref().and_then(|v| v["items"].as_array()).map(Vec::as_slice).unwrap_or_default() {
        let Some(i) = plan.items.iter_mut().find(|i| fix["id"].as_str() == Some(i.id.as_str())) else { continue };
        let Some((do_fails, opts)) = failing(i) else { continue };
        if do_fails && let Some(raw) = fix["commands"].as_array() {
            match checked(s, raw) {
                Ok(c) if !c.is_empty() => {
                    i.commands = c;
                    i.problem.clear();
                    i.on = true;
                    if let Some(w) = templated_what(s, &i.commands) {
                        i.what = w;
                    }
                    fixed += 1;
                }
                Ok(_) => {}
                Err(e) => i.problem = e,
            }
        }
        for o in fix["options"].as_array().map(Vec::as_slice).unwrap_or_default() {
            let Some(k) = o["index"].as_u64().map(|k| k as usize).filter(|k| opts.contains(k)) else { continue };
            let raw = o["commands"].as_array().cloned().unwrap_or_default();
            let Some(old) = i.options.get_mut(k) else { continue };
            match checked(s, &raw) {
                Ok(c) if !c.is_empty() => {
                    let label = text_of(o, "label");
                    if !label.is_empty() {
                        old.label = label;
                    }
                    let tag = clip_text(&text_of(o, "tag").to_lowercase(), 40);
                    if !tag.is_empty() {
                        old.tag = tag;
                    }
                    if cost_of(o) > 0 {
                        old.cost = cost_of(o);
                    }
                    old.commands = c;
                    old.problem.clear();
                    fixed += 1;
                }
                Ok(_) => {}
                Err(e) => old.problem = e,
            }
        }
    }
    let still = plan.items.iter().filter(|i| failing(i).is_some()).count();
    plan.retried = true;
    plan.retry_cost = p["cost"].as_u64().map_or(0, |c| (c as u32).min(MAX_COST));
    let seq = s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?;
    let error = str_p(p, "error").map(str::to_string);
    // Only what the follow-up may change is copied in: answers given meanwhile stay.
    s.edit("Plan Checked Again", move |pr, _| {
        let q = pr.sequence_mut(seq).ok_or(crate::EngineError::NoSequence)?;
        if let Some(slot) = q.plans.iter_mut().find(|x| x.round == r) {
            for i in slot.items.iter_mut() {
                let Some(new) = plan.items.iter().find(|n| n.id == i.id) else { continue };
                if i.kind == PlanKind::Do && !i.problem.is_empty() && new.problem.is_empty() {
                    i.on = true;
                }
                i.commands = new.commands.clone();
                i.problem = new.problem.clone();
                i.what = new.what.clone();
                i.options = new.options.clone();
            }
            slot.retried = true;
            slot.retry_cost = plan.retry_cost;
        }
        Ok(())
    })?;
    let mut out = get(s, &json!({}))?;
    out["retry"] = json!({"fixed":fixed,"stillFailing":still,"error":error});
    Ok(out)
}

/// Thousands of tokens for a request of `prompt` and its `reply` (about 4 characters a token), at least 1.
pub fn tokens_k(prompt: &str, reply: &str) -> u32 {
    (((prompt.len() + reply.len()) / 4).div_ceil(1000)).clamp(1, MAX_COST as usize) as u32
}

/// The JSON object in a model reply (it may come wrapped in prose or a code fence).
pub fn parse_reply(reply: &str) -> std::result::Result<Value, String> {
    if reply.len() > MAX_REPLY {
        return Err("The plan reply is too long".into());
    }
    let (Some(a), Some(b)) = (reply.find('{'), reply.rfind('}')) else { return Err("The plan reply has no JSON object".into()) };
    let body = reply.get(a..=b).ok_or("The plan reply has no JSON object")?;
    let v: Value = serde_json::from_str(body).map_err(|e| format!("The plan reply is not valid JSON: {e}"))?;
    if !v["items"].is_array() {
        return Err("The plan reply has no `items` list".into());
    }
    Ok(v)
}

fn text_of(v: &Value, key: &str) -> String {
    v[key].as_str().map(|t| clip_text(t, MAX_TEXT)).unwrap_or_default()
}

fn cost_of(v: &Value) -> u32 {
    v["cost_k"].as_f64().or_else(|| v["cost"].as_f64()).filter(|c| c.is_finite() && *c >= 0.0).map_or(0, |c| (c.round() as u32).min(MAX_COST))
}

/// Check and dry-run `commands` on a copy: the commands as stored, or why they cannot run.
fn checked(s: &Session, raw: &[Value]) -> std::result::Result<Vec<Value>, String> {
    const CMD: &str = "review.plan.set";
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    for c in raw {
        if let Some(missing) = selection_param(c) {
            let id = c["id"].as_str().unwrap_or_default();
            return Err(format!("`{id}` needs `{missing}` (the ids it acts on); a plan never acts on the selection"));
        }
    }
    let commands = crate::revisions::check_commands(s, CMD, raw).map_err(|e| e.to_string())?;
    let mut work = crate::podcast_assistant::snapshot_session(s);
    crate::revisions::run_all(&mut work, &commands).map_err(|e| format!("It does not run: {e}"))?;
    Ok(commands.into_iter().map(|(id, params)| json!({"id":id,"params":params})).collect())
}

/// The id parameter a command falls back to the selection for (`"clips":[id]?`, `"clip":id?`, `"captions":[id]?`,
/// `"caption":id?` in its params) when `c` leaves it out. A plan runs on a copy with nothing selected, so such a
/// command would act on nothing (or fail): it must name its objects.
fn selection_param(c: &Value) -> Option<&'static str> {
    let id = c["id"].as_str()?;
    // A cut at a time across a track does not need a clip.
    if id == "timeline.razor" {
        return None;
    }
    let spec = crate::commands::command_specs().iter().find(|x| x.id == id)?;
    let params = c["params"].as_object();
    let given = |k: &str| params.is_some_and(|o| o.get(k).is_some_and(|v| !v.is_null()));
    [("clips", "\"clips\":[id]?"), ("clip", "\"clip\":id?"), ("captions", "\"captions\":[id]?"), ("caption", "\"caption\":id?")]
        .into_iter()
        .find(|(k, shape)| spec.params.contains(shape) && !given(k) && !(k.ends_with('s') && given(k.trim_end_matches('s'))))
        .map(|(k, _)| k)
}

/// Flags the app answers itself from their facts (no AI item): uncredited or restricted pictures and unsourced
/// numbers that the user has not settled.
fn app_handles(f: &ReviewFlag) -> bool {
    !f.state.is_settled() && matches!(f.facts.get("rule").map(String::as_str), Some("image" | "number"))
}

/// The credit line a picture's source record gives (`attribution`, else `author`), when it gives one.
fn credit_line(f: &ReviewFlag) -> Option<String> {
    let g = |k: &str| f.facts.get(k).map(|v| v.trim()).filter(|v| !v.is_empty());
    match (g("attribution"), g("author")) {
        (Some(a), _) => Some(clip_text(a, 200)),
        (None, Some(a)) => Some(clip_text(&format!("Photo: {a}{}", g("provider").map(|p| format!(" / {p}")).unwrap_or_default()), 200)),
        _ => None,
    }
}

/// The plan item for a flag the app answers itself ([`app_handles`]); every word is a fixed template over the
/// flag's stored check and facts. A picture with a credit line gets the credit as a caption on a "Credits" track
/// while it shows (a Do item when the user marked it Needs a fix, else a question with that as an option).
fn app_item(s: &Session, q: &Sequence, f: &ReviewFlag) -> PlanItem {
    let g = |k: &str| f.facts.get(k).map(String::as_str).unwrap_or("");
    let option = |label: &str, tag: &str, commands: Vec<Value>| PlanOption { label: label.into(), tag: tag.into(), commands, ..Default::default() };
    let mut item = PlanItem { kind: PlanKind::Ask, flag_ids: vec![f.id], at: f.at, why: f.reason.clone(), ..Default::default() };
    if g("rule") == "number" {
        let numbers = if g("numbers").is_empty() { f.check.clone() } else { g("numbers").to_string() };
        item.topic = "number source".into();
        item.object_kind = "Numbers".into();
        item.what = format!("Source for {numbers}");
        item.question = format!("Where is {numbers} from? Type the source to show, or keep it as is.");
        item.options = vec![option("Add a source line", "source", Vec::new()), option("Fine as is", "keep", Vec::new())];
        return item;
    }
    item.object_kind = "Photos".into();
    if g("credit") != "none" {
        // Credited, but its record limits its use.
        item.topic = "photo use".into();
        item.what = format!("{}: replace it or keep it", f.check);
        item.question = format!("{} is marked \u{201c}{}\u{201d}. What should happen?", f.check, g("usage"));
        item.options = vec![option("Replace the photo", "replace", Vec::new()), option("Fine as is", "keep", Vec::new())];
        return item;
    }
    item.topic = "photo credit".into();
    let shown = match &f.on {
        Some(NoteTarget::Clip { id, .. }) => q.find_item(assembly_project::ClipId(*id)).map(|(_, c)| (c.start, c.end())),
        _ => None,
    };
    let (start, end) = shown.unwrap_or((f.at, f.at + Tick::from_seconds_f64(4.0)));
    let add = credit_line(f).and_then(|line| {
        let secs = (end - start).seconds().clamp(1.0, 30.0);
        let raw = vec![json!({"id":"captions.add","params":{"trackName":"Credits","text":line,"time":start.0,"durationSeconds":secs}})];
        checked(s, &raw).ok().map(|c| (line, c))
    });
    match add {
        Some((line, commands)) if f.state == FlagState::Fix => {
            item.kind = PlanKind::Do;
            item.what = format!("Credit: add \u{201c}{line}\u{201d} while {} shows", f.check);
            item.commands = commands;
            item.on = true;
        }
        Some((line, commands)) => {
            item.what = format!("Credit: add \u{201c}{line}\u{201d} while {} shows", f.check);
            item.question = format!("{} has no credit on screen. Add \u{201c}{line}\u{201d}?", f.check);
            item.options = vec![option("Add the credit", "credit", commands), option("Fine as is", "keep", Vec::new())];
        }
        None => {
            item.what = format!("{}: no credit on screen", f.check);
            item.question = format!("{} has no credit on screen, and its record names none. What should happen?", f.check);
            item.options = vec![
                option("Add a credit", "credit", Vec::new()),
                option("Replace the photo", "replace", Vec::new()),
                option("Fine as is", "keep", Vec::new()),
            ];
        }
    }
    item
}

/// A Do item's label from its command, when the app can write it from data (the caption text change).
fn templated_what(s: &Session, commands: &[Value]) -> Option<String> {
    let [c] = commands else { return None };
    if c["id"] != "captions.setText" {
        return None;
    }
    let (_, q) = active(s).ok()?;
    let id = c["params"]["caption"].as_u64()?;
    let old = q.caption_tracks.iter().flat_map(|t| &t.captions).find(|x| x.id.0 == id)?;
    let new = c["params"]["text"].as_str()?;
    Some(format!("Caption: \u{201c}{}\u{201d} to \u{201c}{}\u{201d}", clip_text(&old.text, 80), clip_text(new, 80)))
}

/// Read a model reply into a plan for the round: items kept in order Do, Pick, Ask, Big; every command checked.
pub fn plan_from_reply(s: &Session, reply: &Value) -> Result<ReviewPlan> {
    const CMD: &str = "review.plan.set";
    let r = round(s);
    let (_, q) = active(s)?;
    let notes = round_notes(q, r);
    let mut items = items_from_reply(s, reply, &notes)?;
    items.extend(q.flags.iter().filter(|f| app_handles(f)).map(|f| app_item(s, q, f)));
    if items.is_empty() && !(notes.is_empty() && q.flags.is_empty()) {
        return Err(bad(CMD, "the plan reply has no usable items"));
    }
    items.sort_by_key(|i| (i.kind as u8, i.whole as u8 ^ 1, i.at));
    for (k, i) in items.iter_mut().enumerate() {
        i.id = format!("i{}", k + 1);
    }
    Ok(ReviewPlan { id: 0, round: r, made_at: crate::autosave::unix_now(), items, ..Default::default() })
}

/// The reply's items for `notes` (and the open sequence's flags), every command checked and dry-run, in reply order.
fn items_from_reply(s: &Session, reply: &Value, notes: &[&RevisionNote]) -> Result<Vec<PlanItem>> {
    let (_, q) = active(s)?;
    let duration = q.duration();
    let mut items = Vec::new();
    for (k, v) in reply["items"].as_array().map(Vec::as_slice).unwrap_or_default().iter().take(MAX_ITEMS).enumerate() {
        let Some(kind) = v["kind"].as_str().and_then(PlanKind::from_name) else { continue };
        let ids = |key: &str| -> Vec<u64> { v[key].as_array().map(|a| a.iter().filter_map(Value::as_u64).collect()).unwrap_or_default() };
        let note_ids: Vec<u64> = ids("note_ids").into_iter().filter(|id| notes.iter().any(|n| n.id == *id)).collect();
        let asked: Vec<u64> = ids("flag_ids");
        // A flag already settled (kept as is, or fixed by a round) gets no item of its own.
        // Flags the app answers itself are not the model's (app_item below).
        let flag_ids: Vec<u64> = asked.iter().copied().filter(|id| q.flags.iter().any(|f| f.id == *id && !f.state.is_settled() && !app_handles(f))).collect();
        if note_ids.is_empty() && flag_ids.is_empty() && !asked.is_empty() {
            continue;
        }
        let first = note_ids.first().and_then(|id| notes.iter().find(|n| n.id == *id));
        let whole = v["at_s"].is_null() && first.is_none_or(|n| n.reach == Reach::Video) && flag_ids.is_empty();
        let at = v["at_s"]
            .as_f64()
            .filter(|t| t.is_finite() && *t >= 0.0)
            .map(|t| Tick((t * TICKS_PER_SECOND as f64).min(i64::MAX as f64) as i64))
            .or_else(|| first.map(|n| n.start))
            .or_else(|| flag_ids.first().and_then(|id| q.flags.iter().find(|f| f.id == *id)).map(|f| f.at))
            .unwrap_or_default()
            .min(duration);
        let mut item = PlanItem {
            id: format!("i{}", k + 1),
            kind,
            note_ids,
            flag_ids,
            at,
            whole,
            what: text_of(v, "what"),
            why: text_of(v, "why"),
            question: text_of(v, "question"),
            topic: clip_text(&text_of(v, "topic").to_lowercase(), 60),
            object_kind: clip_text(&text_of(v, "object_kind"), 60),
            cost: cost_of(v),
            tier: Some(text_of(v, "tier").to_lowercase()).filter(|t| TIERS.contains(&t.as_str())).unwrap_or_default(),
            ..Default::default()
        };
        if kind == PlanKind::Do {
            let raw = v["commands"].as_array().cloned().unwrap_or_default();
            match checked(s, &raw) {
                Ok(c) if c.is_empty() => item.problem = "No change was attached to this item.".into(),
                Ok(c) => item.commands = c,
                Err(e) => item.problem = e,
            }
            if let Some(w) = templated_what(s, &item.commands) {
                item.what = w;
            }
            item.on = item.problem.is_empty();
        } else if kind == PlanKind::Big {
            // The app's two depths, costed from the structural request (review_bigchange.rs); the model's are not used.
            let (rough, full) = crate::review_bigchange::options(s, &big_note(q, &item));
            item.options = vec![rough, full];
        } else {
            for o in v["options"].as_array().map(Vec::as_slice).unwrap_or_default().iter().take(if kind == PlanKind::Big { 2 } else { MAX_OPTIONS }) {
                let label = match o {
                    Value::String(t) => clip_text(t, MAX_TEXT),
                    o => text_of(o, "label"),
                };
                if label.is_empty() {
                    continue;
                }
                let raw = o["commands"].as_array().cloned().unwrap_or_default();
                let mut opt = PlanOption {
                    label,
                    tag: clip_text(&text_of(o, "tag").to_lowercase(), 40),
                    cost: cost_of(o),
                    still: crate::review_note_visual::clean_still(&o["still"]),
                    heard: o["heard"]
                        .as_array()
                        .map(|h| h.iter().filter_map(Value::as_str).map(|t| clip_text(t, 120)).filter(|t| !t.is_empty()).take(4).collect())
                        .unwrap_or_default(),
                    removes: o["removes"] == true,
                    ..Default::default()
                };
                match checked(s, &raw) {
                    Ok(c) => opt.commands = c,
                    Err(e) => opt.problem = e,
                }
                // A taste or a structural option is a change: without one it cannot run (an answer may be words).
                if opt.commands.is_empty() && opt.problem.is_empty() && kind != PlanKind::Ask {
                    opt.problem = "No change was attached to this option.".into();
                }
                item.options.push(opt);
            }
        }
        if item.what.is_empty() {
            item.what = item.question.clone();
        }
        if item.what.is_empty() {
            continue;
        }
        items.push(item);
    }
    Ok(items)
}

/// `review.plan.set {reply}`: read the AI's reply (text or object) into the round's plan (replacing a kept one).
fn set(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "review.plan.set";
    let reply = match &p["reply"] {
        Value::String(t) => parse_reply(t).map_err(|e| bad(CMD, e))?,
        v if v["items"].is_array() => v.clone(),
        _ => return Err(bad(CMD, "need the model's `reply` (its text, or {items})")),
    };
    let mut plan = plan_from_reply(s, &reply)?;
    let r = plan.round;
    let seq = s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?;
    s.edit("Plan for the Next Round", move |p, _| {
        plan.id = p.alloc_id();
        let q = p.sequence_mut(seq).ok_or(crate::EngineError::NoSequence)?;
        q.plans.retain(|p| p.round != r);
        q.plans.push(plan);
        Ok(())
    })?;
    get(s, &json!({}))
}

fn plan_of(q: &Sequence, round: u32) -> Option<&ReviewPlan> {
    q.plans.iter().find(|p| p.round == round)
}

/// Thousands of tokens the plan will use as answered (unchecked Do items and unpicked Big items count nothing).
pub fn plan_cost(plan: &ReviewPlan) -> u32 {
    plan.items
        .iter()
        .map(|i| match i.kind {
            PlanKind::Do if !i.on => 0,
            PlanKind::Big => i.choice.and_then(|c| i.options.get(c)).map_or(0, |o| o.cost),
            PlanKind::Pick | PlanKind::Ask => i.choice.and_then(|c| i.options.get(c)).map_or(i.cost, |o| o.cost.max(i.cost)),
            PlanKind::Do => i.cost,
        })
        .fold(plan.retry_cost, u32::saturating_add)
}

pub fn needs(plan: &ReviewPlan) -> usize {
    plan.items.iter().filter(|i| i.needs_answer()).count()
}

/// The answered picks in every plan of the project, once each (a version copy keeps its plans): (plan, topic, tag,
/// label, object kind).
fn picks(p: &Project) -> Vec<(u64, String, String, String, String)> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for q in p.sequences().filter_map(|it| it.as_sequence()) {
        for plan in &q.plans {
            for i in plan.items.iter().filter(|i| i.kind == PlanKind::Pick && !i.topic.is_empty()) {
                let Some(o) = i.choice.and_then(|c| i.options.get(c)) else { continue };
                let tag = if o.tag.is_empty() { o.label.to_lowercase() } else { o.tag.clone() };
                if seen.insert((plan.id, i.id.clone())) {
                    out.push((plan.id, i.topic.clone(), tag, o.label.clone(), i.object_kind.clone()));
                }
            }
        }
    }
    out
}

/// A rule to offer: the same kind of pick on the same topic in at least [`RULE_AFTER`] reviews, this plan's pick among
/// them, no rule for the topic yet and not declined in this plan.
pub fn rule_offer(p: &Project, plan: &ReviewPlan) -> Option<Value> {
    let all = picks(p);
    for i in plan.items.iter().filter(|i| i.kind == PlanKind::Pick && !i.topic.is_empty()) {
        let Some(o) = i.choice.and_then(|c| i.options.get(c)) else { continue };
        let tag = if o.tag.is_empty() { o.label.to_lowercase() } else { o.tag.clone() };
        if p.review_rules.iter().any(|r| r.topic == i.topic) || plan.declined.contains(&i.topic) {
            continue;
        }
        let reviews: std::collections::HashSet<u64> = all.iter().filter(|x| x.1 == i.topic).map(|x| x.0).collect();
        let same = all.iter().filter(|x| x.1 == i.topic && x.2 == tag).count();
        if same >= RULE_AFTER {
            let kind = if i.object_kind.is_empty() { "Objects like this".to_string() } else { i.object_kind.clone() };
            return Some(json!({"item":i.id,"topic":i.topic,"tag":tag,"choice":o.label,"count":same,"reviews":reviews.len(),"objectKind":kind,
                "text":format!("You picked \u{201c}{}\u{201d} for {} in {same} of your last {} reviews. Make it a rule?", o.label, i.topic, reviews.len()),
                "reaches":[{"reach":"video","label":"This video only"},{"reach":"kind","label":format!("{kind} in this project")},
                    {"reach":"all","label":"All in this project"}]}));
        }
    }
    None
}

fn heard(n: &RevisionNote) -> Option<String> {
    let t = n.text.trim();
    if t.is_empty() {
        return None;
    }
    let lead = match n.source {
        NoteSource::Voice => "You said",
        NoteSource::Transcript => "From the transcript",
        _ => "You wrote",
    };
    Some(format!("{lead}: \u{201c}{}\u{201d}", clip_text(t, 240)))
}

fn item_json(q: &Sequence, i: &PlanItem) -> Value {
    let mut v = serde_json::to_value(i).unwrap_or(Value::Null);
    v["kind"] = json!(i.kind.name());
    v["seconds"] = json!(i.at.seconds());
    v["clock"] = json!(if i.whole { "All".to_string() } else { clock(i.at) });
    v["heard"] = json!(i.note_ids.iter().filter_map(|id| q.notes.iter().find(|n| n.id == *id)).filter_map(heard).collect::<Vec<_>>());
    // A flag's reason is stored data: it is the why when the AI gave none.
    if i.why.is_empty()
        && let Some(f) = i.flag_ids.first().and_then(|id| q.flags.iter().find(|f| f.id == *id))
    {
        v["why"] = json!(f.reason);
    }
    v["needs"] = json!(i.needs_answer());
    // What "None of these" opens: the first note's object.
    v["target"] = json!(i.note_ids.iter().filter_map(|id| q.notes.iter().find(|n| n.id == *id)?.target.as_ref()).next().map(|t| match t {
        NoteTarget::Clip { id, name } => json!({"kind":"clip","id":id,"name":name}),
        NoteTarget::Caption { id, name } => json!({"kind":"caption","id":id,"name":name}),
    }));
    v
}

/// `review.plan.get {}`: the round's plan for the quiz, with counts, what still needs the user, the cost, the
/// flags kept as they are, the rule to offer and the rules. `plan` is null until one is made.
fn get(s: &mut Session, _: &Value) -> Result<Value> {
    let r = round(s);
    let (_, q) = active(s)?;
    let notes = round_notes(q, r).len();
    let flags_fix = q.flags.iter().filter(|f| f.state == assembly_project::FlagState::Fix).count();
    let kept: Vec<Value> = q
        .flags
        .iter()
        .filter(|f| f.state.is_settled())
        .map(|f| json!({"id":f.id,"seconds":f.at.seconds(),"clock":clock(f.at),"check":f.check,"state":f.state.name(),"fixedIn":f.fixed_in}))
        .collect();
    let rules: Vec<Value> = s
        .project
        .review_rules
        .iter()
        .map(|r| {
            let reach = match r.reach {
                RuleReach::Video => format!("This video ({})", r.edit),
                RuleReach::Kind => format!("{} in this project", r.object_kind),
                RuleReach::All => "All in this project".into(),
            };
            json!({"id":r.id,"topic":r.topic,"choice":r.choice,"reach":r.reach.name(),"reachLabel":reach,"where":"Saved in this project file (review rules)"})
        })
        .collect();
    let Some(plan) = plan_of(q, r) else {
        return Ok(json!({"round":r,"next":r + 1,"plan":Value::Null,"notes":notes,"flagsFix":flags_fix,"kept":kept,"rules":rules}));
    };
    let count = |k: PlanKind| plan.items.iter().filter(|i| i.kind == k).count();
    let n = needs(plan);
    let summary = format!(
        "I went through your round {r} review: {notes} {}, {flags_fix} {} marked Needs a fix. Here's the plan for round {}. Check it, pick where it's taste, answer what I couldn't work out.",
        if notes == 1 { "note" } else { "notes" },
        if flags_fix == 1 { "flag" } else { "flags" },
        r + 1
    );
    Ok(json!({"round":r,"next":r + 1,"summary":summary,"notes":notes,"flagsFix":flags_fix,"kept":kept,"rules":rules,
        "plan":{"id":plan.id,"madeAt":plan.made_at,"approvedIn":plan.approved_in,"retried":plan.retried,"items":plan.items.iter().map(|i| item_json(q, i)).collect::<Vec<_>>()},
        "counts":{"do":count(PlanKind::Do),"pick":count(PlanKind::Pick),"ask":count(PlanKind::Ask),"big":count(PlanKind::Big),"needs":n},
        "cost":plan_cost(plan),"ruleOffer":rule_offer(&s.project, plan)}))
}

/// Change the round's plan (merged into one undo step with the answers before it).
fn edit_plan(s: &mut Session, f: impl FnOnce(&mut ReviewPlan) -> Result<()>) -> Result<()> {
    const CMD: &str = "review.plan.answer";
    let r = round(s);
    let seq = s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?;
    s.edit_merged("Answer the Plan", "review.plan.answer", move |p, _| {
        let q = p.sequence_mut(seq).ok_or(crate::EngineError::NoSequence)?;
        let plan = q.plans.iter_mut().find(|p| p.round == r).ok_or_else(|| bad(CMD, "there is no plan for this round yet"))?;
        if plan.approved_in.is_some() {
            return Err(bad(CMD, "this plan was approved already"));
        }
        f(plan)
    })
}

/// `review.plan.answer {item, on?, choice?: n|null, text?, byHand?}`: the user's answer to one item.
fn answer(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "review.plan.answer";
    let id = str_p(p, "item").ok_or_else(|| bad(CMD, "need the `item` id"))?.to_string();
    let p = p.clone();
    edit_plan(s, move |plan| {
        let i = plan.items.iter_mut().find(|i| i.id == id).ok_or_else(|| bad(CMD, format!("there is no item {id}")))?;
        if let Some(on) = p["on"].as_bool() {
            if on && !i.problem.is_empty() {
                return Err(bad(CMD, "this change cannot run"));
            }
            i.on = on;
        }
        match p.get("choice") {
            Some(Value::Null) => i.choice = None,
            Some(c) => {
                let c = c.as_u64().map(|c| c as usize).filter(|c| *c < i.options.len()).ok_or_else(|| bad(CMD, "no such option"))?;
                if let Some(o) = i.options.get(c).filter(|o| !o.problem.is_empty()) {
                    return Err(bad(CMD, format!("this option cannot run: {}", o.problem)));
                }
                i.choice = Some(c);
                i.by_hand = false;
            }
            None => {}
        }
        if let Some(t) = p["text"].as_str() {
            i.text = clip_text(t, MAX_TEXT * 2);
        }
        if let Some(b) = p["byHand"].as_bool() {
            i.by_hand = b;
            if b {
                i.choice = None;
            }
        }
        Ok(())
    })?;
    get(s, &json!({}))
}

fn item_commands(i: &PlanItem, option: Option<usize>) -> Vec<Value> {
    match (i.kind, option.or(i.choice)) {
        (PlanKind::Do, _) => i.commands.clone(),
        (_, Some(o)) => i.options.get(o).map(|o| o.commands.clone()).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// An isolated copy with one item's change (its option `option`, else its answer) made: where to look, and the copy.
pub fn preview_session(s: &Session, item: &str, option: Option<usize>) -> Result<(Tick, Session)> {
    const CMD: &str = "review.plan.preview";
    let r = round(s);
    let (_, q) = active(s)?;
    let plan = plan_of(q, r).ok_or_else(|| bad(CMD, "there is no plan for this round yet"))?;
    let i = plan.items.iter().find(|i| i.id == item).ok_or_else(|| bad(CMD, format!("there is no item {item}")))?;
    let raw = item_commands(i, option);
    let at = i.at;
    let commands = crate::revisions::check_commands(s, CMD, &raw)?;
    let mut work = crate::podcast_assistant::snapshot_session(s);
    crate::revisions::run_all(&mut work, &commands)?;
    work.state.playheads.insert(work.state.active_sequence.ok_or(crate::EngineError::NoSequence)?, at);
    Ok((at, work))
}

/// Frames a moving preview shows, and over how long (from the object's in-point).
pub const PREVIEW_FRAMES: usize = 5;
const PREVIEW_SPAN_SECS: f64 = 1.2;

/// When a preview of `item` looks, `frames` frames: one at the item, or several across the first 1.2 s of its
/// object (its in-point: where an entrance plays), so a motion change shows as motion.
pub fn preview_times(s: &Session, item: &str, frames: usize) -> Result<Vec<Tick>> {
    const CMD: &str = "review.plan.preview";
    let r = round(s);
    let (_, q) = active(s)?;
    let plan = plan_of(q, r).ok_or_else(|| bad(CMD, "there is no plan for this round yet"))?;
    let i = plan.items.iter().find(|i| i.id == item).ok_or_else(|| bad(CMD, format!("there is no item {item}")))?;
    let frames = frames.clamp(1, 12);
    if frames == 1 {
        return Ok(vec![i.at]);
    }
    let range =
        i.note_ids.iter().filter_map(|id| q.notes.iter().find(|n| n.id == *id)?.target.as_ref()).find_map(|t| crate::revisions::target_range(q, t)).or_else(
            || i.flag_ids.iter().filter_map(|id| q.flags.iter().find(|f| f.id == *id)?.on.as_ref()).find_map(|t| crate::revisions::target_range(q, t)),
        );
    let (from, to) = range.unwrap_or((i.at, q.duration()));
    let seq = s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?;
    let from = first_visible(s, seq, from, to);
    let step = Tick::from_seconds_f64(PREVIEW_SPAN_SECS).0 / (frames as i64 - 1);
    let last = Tick(to.0.saturating_sub(1)).max(from);
    Ok((0..frames as i64).map(|k| Tick(from.0.saturating_add(step.saturating_mul(k))).min(last).min(q.duration())).collect())
}

/// The first moment from `from` (before `to`, within the preview span) whose picture is not black: a shot that opens
/// on black or an object fading in from nothing would make the first preview tile black. Probed every other frame
/// on a tiny render; `from` when nothing shows.
pub(crate) fn first_visible(s: &Session, seq: ItemId, from: Tick, to: Tick) -> Tick {
    let Some(q) = s.project.sequence(seq) else { return from };
    let frame = q.settings.frame_rate.frame_duration().0.max(1);
    let end = to.0.min(from.0.saturating_add(Tick::from_seconds_f64(PREVIEW_SPAN_SECS).0));
    let scale = (32.0 / q.settings.width.max(1) as f32).min(1.0);
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let mut t = from.0;
    while t < end {
        let img = assembly_render::render_sequence(
            &s.project,
            seq,
            Tick(t),
            assembly_render::RenderOptions { scale, captions: true, ..Default::default() },
            &provider,
        );
        // Any pixel brighter than near-black.
        if img.over_black_rgba8().chunks_exact(4).any(|p| p.iter().take(3).any(|c| *c > 12)) {
            return Tick(t);
        }
        t = t.saturating_add(frame * 2);
    }
    from
}

fn dimension(p: &Value, key: &str, default: u32) -> u32 {
    p.get(key).and_then(Value::as_u64).filter(|v| (16..=1280).contains(v)).map_or(default, |v| v as u32)
}

/// `review.plan.preview {item, option?, width?, height?, frames?}`: the program frame at the item with its change made,
/// or `frames` frames across its object's entrance (`images`, `times`), from an isolated copy (PNG). Nothing changes.
fn preview(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "review.plan.preview";
    let item = str_p(p, "item").ok_or_else(|| bad(CMD, "need the `item` id"))?;
    let option = p["option"].as_u64().map(|o| o as usize);
    let (at, work) = preview_session(s, item, option)?;
    let (w, h) = (dimension(p, "width", 320), dimension(p, "height", 180));
    let times = preview_times(s, item, p["frames"].as_u64().map_or(1, |f| f as usize))?;
    let images = times.iter().map(|t| crate::podcast_assistant::render_frame(&work, *t, w, h, "after")).collect::<Result<Vec<_>>>()?;
    let first = images.first().cloned().unwrap_or(Value::Null);
    Ok(json!({"item":item,"option":option,"time":at.0,"image":first,"images":images,"times":times.iter().map(|t| t.0).collect::<Vec<_>>()}))
}

/// `review.rules.add {topic, choice, reach: video|kind|all, tag?, objectKind?}`: "Make it a rule".
fn rule_add(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "review.rules.add";
    let topic = str_p(p, "topic").map(|t| clip_text(t, 60)).filter(|t| !t.is_empty()).ok_or_else(|| bad(CMD, "need the `topic`"))?;
    let choice = str_p(p, "choice").map(|t| clip_text(t, MAX_TEXT)).filter(|t| !t.is_empty()).ok_or_else(|| bad(CMD, "need the `choice`"))?;
    let reach = str_p(p, "reach").and_then(RuleReach::from_name).ok_or_else(|| bad(CMD, "`reach` is video, kind or all"))?;
    let edit = s
        .state
        .active_sequence
        .and_then(|q| crate::revisions::version_of(s, q))
        .map(|(e, _)| e)
        .unwrap_or_else(|| s.state.active_sequence.and_then(|q| s.project.item(q)).map(|it| it.name.clone()).unwrap_or_default());
    let rule = ReviewRule {
        id: s.project.review_rules.iter().map(|r| r.id).max().unwrap_or(0).saturating_add(1),
        topic,
        choice,
        tag: str_p(p, "tag").map(|t| clip_text(t, 40)).unwrap_or_default(),
        reach,
        object_kind: str_p(p, "objectKind").map(|t| clip_text(t, 60)).unwrap_or_default(),
        edit: if reach == RuleReach::Video { edit } else { String::new() },
        made_at: crate::autosave::unix_now(),
    };
    let id = rule.id;
    s.edit("Make a Review Rule", move |p, _| {
        p.review_rules.retain(|r| r.topic != rule.topic || r.reach != rule.reach);
        p.review_rules.push(rule);
        Ok(())
    })?;
    Ok(json!({"rule":id}))
}

/// `review.rules.remove {id}`.
fn rule_remove(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "review.rules.remove";
    let id = u64_p(p, "id").ok_or_else(|| bad(CMD, "need the rule `id`"))?;
    if !s.project.review_rules.iter().any(|r| r.id == id) {
        return Err(bad(CMD, format!("there is no rule {id}")));
    }
    s.edit("Remove a Review Rule", move |p, _| {
        p.review_rules.retain(|r| r.id != id);
        Ok(())
    })?;
    Ok(json!({"removed":id}))
}

/// `review.rules.decline {topic}`: "Not now" for this plan's rule offer.
fn rule_decline(s: &mut Session, p: &Value) -> Result<Value> {
    let topic = str_p(p, "topic").ok_or_else(|| bad("review.rules.decline", "need the `topic`"))?.to_string();
    edit_plan(s, move |plan| {
        if !plan.declined.contains(&topic) {
            plan.declined.push(topic);
        }
        Ok(())
    })?;
    get(s, &json!({}))
}

/// One step of a running plan.
struct Step {
    label: String,
    note_ids: Vec<u64>,
    flag_ids: Vec<u64>,
    at: Tick,
    commands: Vec<Value>,
    /// "change", "byHand" or "answered" (with the words).
    kind: &'static str,
    words: String,
    /// For `appa.reviewChanges`: the quiz item, its kind, the option chosen, where its notes end.
    item: String,
    item_kind: &'static str,
    choice: Option<String>,
    end: Option<Tick>,
    /// The user answered "Fine as is": its flags are kept as is (state ok).
    keep: bool,
    /// A big change's structural request and reply (kind "big").
    big: Option<BigStep>,
}

/// An approved plan making the next version, one step at a time, in an isolated copy (`work`). The live session
/// is free meanwhile; [`PlanRun::finish`] merges the new version in.
pub struct PlanRun {
    work: Session,
    base: Arc<Project>,
    seq: ItemId,
    copy: ItemId,
    number: u32,
    next: u32,
    round: u32,
    plan: u64,
    steps: Vec<Step>,
    done: Vec<RoundChange>,
    at: usize,
    /// What a big change did part by part, in the new version's time: (its step, the change).
    extra: Vec<(usize, RoundChange, Option<Tick>)>,
    /// The workflow run linked to the sequence (a full redo's finishing steps).
    workflow: Option<String>,
    /// A big change lands as its own version beside the fixes ("restructure"): a copy of the fix version, made in
    /// `work` when the first big step comes (big items come last), with its version number and depth.
    restructure: Option<(ItemId, u32, &'static str)>,
}

impl PlanRun {
    /// Approve the round's plan: everything that needs an answer has one. Nothing changes yet.
    pub fn start(s: &Session) -> Result<PlanRun> {
        const CMD: &str = "review.plan.approve";
        let r = round(s);
        let (seq, q) = active(s)?;
        let plan = plan_of(q, r).ok_or_else(|| bad(CMD, "there is no plan for this round yet"))?;
        if plan.approved_in.is_some() {
            return Err(bad(CMD, "this plan was approved already"));
        }
        let left = needs(plan);
        if left > 0 {
            return Err(bad(CMD, format!("{left} left: pick or answer every item first")));
        }
        let mut steps = Vec::new();
        for i in &plan.items {
            let end = q.notes.iter().filter(|n| i.note_ids.contains(&n.id)).map(RevisionNote::end).max().filter(|e| *e > i.at);
            let choice = i.choice.and_then(|c| i.options.get(c)).map(|o| o.label.clone());
            let keep = i.choice.and_then(|c| i.options.get(c)).is_some_and(|o| o.tag == "keep" || o.label.trim().eq_ignore_ascii_case("fine as is"));
            let base = |label: String, kind: &'static str, commands: Vec<Value>, words: String| Step {
                label,
                note_ids: i.note_ids.clone(),
                flag_ids: i.flag_ids.clone(),
                at: i.at,
                commands,
                kind,
                words,
                item: i.id.clone(),
                item_kind: i.kind.name(),
                choice: choice.clone(),
                end,
                keep,
                big: None,
            };
            match i.kind {
                PlanKind::Do if i.on => steps.push(base(i.what.clone(), "change", i.commands.clone(), String::new())),
                PlanKind::Do => {}
                PlanKind::Big if !i.by_hand && big_mode(i).is_some() => {
                    let mut st = base(format!("{}: {}", big_topic(i), choice.clone().unwrap_or_default()), "big", Vec::new(), String::new());
                    st.big = big_mode(i).map(|(mode, estimate)| BigStep { mode, estimate, note: big_note(q, i), prompt: None, reply: None });
                    steps.push(st);
                }
                _ if i.by_hand => steps.push(base(format!("{}: set by hand", i.what), "byHand", Vec::new(), String::new())),
                _ => {
                    let opt = i.choice.and_then(|c| i.options.get(c));
                    let topic = answer_topic(q, i);
                    match opt {
                        Some(o) if !o.commands.is_empty() => steps.push(base(format!("{topic}: {}", o.label), "change", o.commands.clone(), i.text.clone())),
                        Some(o) => {
                            let words = if i.text.trim().is_empty() { o.label.clone() } else { format!("{} ({})", o.label, i.text.trim()) };
                            steps.push(base(format!("{topic}: {}", o.label), "answered", Vec::new(), words));
                        }
                        None => steps.push(base(format!("{topic}: your words"), "answered", Vec::new(), i.text.trim().to_string())),
                    }
                }
            }
        }
        let crate::revisions::VersionCopy { work, copy, number, next, .. } =
            crate::revisions::version_copy_with_gap(s, &format!("Round {}: {} changes", r + 1, steps.len()), ID_GAP)?;
        let workflow = crate::review_bigchange::workflow(s);
        Ok(PlanRun {
            work,
            base: s.project.clone(),
            seq,
            copy,
            number,
            next,
            round: r,
            plan: plan.id,
            steps,
            done: Vec::new(),
            at: 0,
            extra: Vec::new(),
            workflow,
            restructure: None,
        })
    }

    /// The round it makes (the new version's number).
    pub fn version(&self) -> u32 {
        self.next
    }
    pub fn round(&self) -> u32 {
        self.round
    }
    /// Every step's label, in order.
    pub fn labels(&self) -> Vec<String> {
        self.steps.iter().map(|s| s.label.clone()).collect()
    }
    /// Steps done so far.
    pub fn position(&self) -> usize {
        self.at
    }
    pub fn finished(&self) -> bool {
        self.at >= self.steps.len()
    }

    /// Run the next step on the copy. A step whose commands fail is recorded as failed and the rest go on (their
    /// commands ran on the copy in order, so an earlier change can stand in a later one's way).
    pub fn step(&mut self) {
        let Some(st) = self.steps.get(self.at) else { return };
        let (outcome, detail) = match st.kind {
            "change" => match crate::revisions::check_commands(&self.work, "review.plan.approve", &st.commands) {
                Ok(c) => {
                    // All or nothing per step: run on a copy of the copy, keep it when every command ran.
                    let mut trial = crate::podcast_assistant::snapshot_session(&self.work);
                    match crate::revisions::run_all(&mut trial, &c) {
                        Ok(()) => {
                            self.work.project = trial.project.clone();
                            ("changed", String::new())
                        }
                        Err(e) => ("failed", e.to_string()),
                    }
                }
                Err(e) => ("failed", e.to_string()),
            },
            "byHand" => ("byHand", String::new()),
            "big" => self.big_step(),
            _ => ("answered", st.words.clone()),
        };
        let Some(st) = self.steps.get(self.at) else { return };
        // A big change is the restructure version's (the fix version's number + 1).
        let version = if st.kind == "big" { self.next.saturating_add(1) } else { self.next };
        self.done.push(RoundChange {
            note_ids: st.note_ids.clone(),
            flag_ids: st.flag_ids.clone(),
            at: st.at,
            label: st.label.clone(),
            version,
            outcome: outcome.into(),
            detail,
        });
        self.at += 1;
    }

    /// Run whatever is left, then merge the new version into the live project: items, graphics and media it added
    /// come in; an existing item it changed comes in only when the user has not changed that item meanwhile. The
    /// new version opens as a tab beside the one under review (the active sequence stays). One undo step.
    pub fn finish(mut self, s: &mut Session) -> Result<Value> {
        while !self.finished() {
            self.step();
        }
        let (seq, copy, next) = (self.seq, self.copy, self.next);
        let mut work = (*self.work.project).clone();
        crate::revisions::own_graphics(&self.base, &mut work, copy, next);
        // The steps' times are the reviewed version's; the round screen reads them in the new version's ticks (a cut
        // earlier in the edit moves what follows). Mapped by the same footage moment (review_round::map_time).
        // A big change landed in the restructure version (its own sibling of the fix version): its times are that one's.
        let restr = self.restructure.map(|(id, v, _)| (id, v));
        let lands_in = |st: &Step| if st.kind == "big" { restr.map_or(copy, |r| r.0) } else { copy };
        let times: Vec<(Tick, Option<Tick>)> = self
            .steps
            .iter()
            .map(|st| match (self.base.sequence(seq), work.sequence(lands_in(st))) {
                (Some(old), Some(new)) => {
                    let at = crate::review_round::map_time(new, old, st.at);
                    (at, st.end.map(|e| crate::review_round::map_time(new, old, e).max(at)))
                }
                _ => (st.at, st.end),
            })
            .collect();
        for (c, (at, _)) in self.done.iter_mut().zip(&times) {
            c.at = *at;
        }
        let changed: Vec<(u64, u32)> = self.done.iter().filter(|c| c.outcome == "changed").flat_map(|c| c.note_ids.iter().map(|n| (*n, c.version))).collect();
        let answered: Vec<(Vec<u64>, String)> = self.done.iter().filter(|c| c.outcome == "answered").map(|c| (c.note_ids.clone(), c.detail.clone())).collect();
        let base = self.base.clone();
        let mut live = (*s.project).clone();
        let mut kept_yours = 0usize;
        for (id, it) in &work.items {
            match base.items.get(id) {
                None if !live.items.contains_key(id) => {
                    live.items.insert(*id, it.clone());
                    let bin = work.root.parent_of(*id).unwrap_or(work.root.id);
                    let after = work.root.find_bin(bin).and_then(|b| {
                        let k = b.children.iter().position(|e| matches!(e, BinEntry::Item(i) if i == id))?;
                        b.children.get(k.checked_sub(1)?).cloned()
                    });
                    let target = live.root.find_bin_mut(bin).map(|b| b.id).unwrap_or(live.root.id);
                    if let Some(b) = live.root.find_bin_mut(target) {
                        let k = after.and_then(|a| b.children.iter().position(|e| *e == a)).map_or(b.children.len(), |k| k + 1);
                        b.children.insert(k.min(b.children.len()), BinEntry::Item(*id));
                    }
                }
                Some(old) if old != it => {
                    if live.items.get(id) == Some(old) {
                        live.items.insert(*id, it.clone());
                    } else {
                        kept_yours += 1;
                    }
                }
                _ => {}
            }
        }
        for (id, g) in &work.podcast_graphics {
            match base.podcast_graphics.get(id) {
                None => {
                    live.podcast_graphics.entry(*id).or_insert_with(|| g.clone());
                }
                Some(old) if old != g && live.podcast_graphics.get(id) == Some(old) => {
                    live.podcast_graphics.insert(*id, g.clone());
                }
                _ => {}
            }
        }
        for (id, t) in &work.transcripts {
            if !base.transcripts.contains_key(id) {
                live.transcripts.entry(*id).or_insert_with(|| t.clone());
            }
        }
        for (id, g) in &work.source_graphics {
            if !base.source_graphics.contains_key(id) {
                live.source_graphics.entry(*id).or_insert_with(|| g.clone());
            }
        }
        live.next_id = live.next_id.max(work.next_id);
        // "Fine as is" is the user's judgment of the flag: kept as is in both versions.
        let kept: Vec<u64> = self.steps.iter().filter(|st| st.keep).flat_map(|st| st.flag_ids.clone()).collect();
        let mark = |q: &mut Sequence, approved: bool| {
            for f in q.flags.iter_mut().filter(|f| kept.contains(&f.id) && f.state != assembly_project::FlagState::Fixed) {
                f.state = assembly_project::FlagState::Ok;
            }
            for n in q.notes.iter_mut() {
                if let Some((_, v)) = changed.iter().find(|(id, _)| *id == n.id) {
                    n.status = NoteStatus::Applied;
                    n.applied_in = Some(*v);
                }
                for (ids, words) in &answered {
                    if ids.contains(&n.id) && !words.is_empty() {
                        n.replies.push(Reply { text: format!("Answer for round {next}: {words}") });
                    }
                }
            }
            if approved && let Some(p) = q.plans.iter_mut().find(|p| p.id == self.plan) {
                p.approved_in = Some(next);
            }
        };
        if let Some(q) = live.sequence_mut(seq) {
            mark(q, true);
        }
        let extra: Vec<RoundChange> = self.extra.iter().map(|(_, c, _)| c.clone()).collect();
        let fixed: Vec<u64> = self.done.iter().filter(|c| c.outcome == "changed" && c.version == next).flat_map(|c| c.flag_ids.clone()).collect();
        if let Some((rid, rv)) = restr
            && let Some(q) = live.sequence_mut(rid)
        {
            mark(q, false);
            q.changes = self.done.iter().filter(|c| c.version == rv).cloned().chain(extra).collect();
            // It is made from the fix version: the fixes are in it too.
            for f in q.flags.iter_mut().filter(|f| fixed.contains(&f.id)) {
                f.state = assembly_project::FlagState::Fixed;
                f.fixed_in = Some(next);
            }
        }
        if let Some(q) = live.sequence_mut(copy) {
            mark(q, true);
            q.changes = self.done.iter().filter(|c| c.version == next).cloned().collect();
            // A flag whose fix ran is resolved in the new version: the next review keeps it as is.
            for f in q.flags.iter_mut().filter(|f| fixed.contains(&f.id)) {
                f.state = assembly_project::FlagState::Fixed;
                f.fixed_in = Some(next);
            }
        }
        // The round screen's contract: what changed, on the new version's metadata.
        // Fixes on the fix version (from the reviewed one); the big change on the restructure (from the fix version).
        let listed = |big: bool, from: u32| -> Vec<Value> {
            let mut out: Vec<Value> = self
                .steps
                .iter()
                .zip(&self.done)
                .zip(&times)
                .filter(|((st, _), _)| (st.kind == "big") == big)
                .map(|((st, c), (at, end))| {
                    json!({"at":at.0,"end":end.map(|e| e.0),"label":st.label,"note_ids":st.note_ids,"item_id":st.item,"kind":st.item_kind,
                        "choice":st.choice,"from_version":from,"flag_ids":st.flag_ids,"outcome":c.outcome,"detail":c.detail})
                })
                .collect();
            if big {
                out.extend(self.extra.iter().filter_map(|(k, c, end)| {
                    let st = self.steps.get(*k)?;
                    Some(json!({"at":c.at.0,"end":end.map(|e| e.0),"label":c.label,"note_ids":c.note_ids,"item_id":st.item,"kind":st.item_kind,
                        "choice":st.choice,"from_version":from,"flag_ids":c.flag_ids,"outcome":c.outcome,"detail":c.detail}))
                }));
            }
            out
        };
        let (fixes, big) = (listed(false, self.number), listed(true, next));
        if let Some(it) = live.items.get_mut(&copy) {
            it.metadata.insert("appa.reviewChanges".into(), Value::Array(fixes).to_string());
        }
        if let Some((rid, _)) = restr
            && let Some(it) = live.items.get_mut(&rid)
        {
            it.metadata.insert("appa.reviewChanges".into(), Value::Array(big).to_string());
        }
        let changes = self.done.iter().filter(|c| c.version == next).count();
        let made = self.done.iter().filter(|c| c.outcome == "changed").count();
        let failed: Vec<Value> = self.done.iter().filter(|c| c.outcome == "failed").map(|c| json!({"label":c.label,"why":c.detail})).collect();
        let restructure = restr.map(|(rid, rv)| {
            json!({"sequence":rid.0,"version":rv,"name":live.item(rid).map(|it| it.name.clone()).unwrap_or_default(),
                "changes":self.done.iter().filter(|c| c.version == rv).count(),"ok":self.done.iter().any(|c| c.version == rv && c.outcome == "changed")})
        });
        s.edit(&format!("Round {next}"), |p, st| {
            *p = live;
            let at = st.playheads.get(&seq).copied().unwrap_or_default();
            for q in std::iter::once(copy).chain(restr.map(|r| r.0)) {
                if !st.open_sequences.contains(&q) {
                    st.open_sequences.push(q);
                }
                st.playheads.insert(q, at);
            }
            Ok(())
        })?;
        Ok(json!({"sequence":copy.0,"from":seq.0,"version":next,"parent":self.number,"changes":changes,"changed":made,"failed":failed,
            "keptYours":kept_yours,"restructure":restructure,"list":self.done.iter().map(|c| json!({"label":c.label,"outcome":c.outcome,"seconds":c.at.seconds(),"noteIds":c.note_ids})).collect::<Vec<_>>()}))
    }
}

/// The short name an answered item goes by in the round's changes and the header's steps ("<topic>: <answer>"): a
/// question reads "0:07 pacing" (where it is and its topic, else what its note points at), never the question
/// itself; a pick or a big change its topic, else what it is about.
fn answer_topic(q: &Sequence, i: &PlanItem) -> String {
    let bare = |t: &str| t.trim().trim_end_matches('?').trim().to_string();
    if i.kind != PlanKind::Ask {
        return if i.topic.is_empty() { bare(&i.what) } else { capitalized(&i.topic) };
    }
    let about = if !i.topic.is_empty() {
        i.topic.clone()
    } else if !i.what.is_empty() && bare(&i.what) != bare(&i.question) {
        bare(&i.what)
    } else {
        i.note_ids
            .iter()
            .filter_map(|id| q.notes.iter().find(|n| n.id == *id))
            .find_map(|n| n.target.as_ref().map(|t| t.name().to_string()))
            .unwrap_or_else(|| "this part".into())
    };
    if i.whole { capitalized(&about) } else { format!("{} {about}", clock(i.at)) }
}

// ---- Big changes (review_bigchange.rs): the structural request while the round runs, its parts as changes. ----

/// A big change's step: its depth ("rough" / "full"), the app's estimate (thousands of tokens), the note it answers,
/// and the structural request and reply once made.
struct BigStep {
    mode: &'static str,
    estimate: u32,
    note: Value,
    prompt: Option<String>,
    reply: Option<std::result::Result<String, String>>,
}

/// The depth a big item was answered with, and its estimate.
fn big_mode(i: &PlanItem) -> Option<(&'static str, u32)> {
    let o = i.choice.and_then(|c| i.options.get(c))?;
    match o.tag.as_str() {
        crate::review_bigchange::ROUGH => Some((crate::review_bigchange::ROUGH, o.cost)),
        crate::review_bigchange::FULL => Some((crate::review_bigchange::FULL, o.cost)),
        _ => None,
    }
}

fn big_topic(i: &PlanItem) -> String {
    if i.topic.is_empty() { i.what.clone() } else { capitalized(&i.topic) }
}

/// What the structural request says the user asked: the item and the words of its notes.
fn big_note(q: &Sequence, i: &PlanItem) -> Value {
    let heard: Vec<&str> = i.note_ids.iter().filter_map(|id| q.notes.iter().find(|n| n.id == *id)).map(|n| n.text.trim()).filter(|t| !t.is_empty()).collect();
    json!({"what":i.what,"why":i.why,"heard":heard,"answer":i.text})
}

impl PlanRun {
    fn current_big(&self) -> Option<&BigStep> {
        self.steps.get(self.at).and_then(|st| st.big.as_ref())
    }

    /// The structural request the running round needs now (a big change is next and was not asked yet), built from
    /// the new version as the steps before left it; the host sends it and answers with [`PlanRun::big_reply`].
    /// None when nothing is to be asked (a request that cannot be made is answered with why).
    pub fn big_request(&mut self) -> Option<String> {
        let note = self.current_big().filter(|b| b.prompt.is_none() && b.reply.is_none())?.note.clone();
        if let Err(e) = self.ensure_restructure() {
            if let Some(b) = self.steps.get_mut(self.at).and_then(|st| st.big.as_mut()) {
                b.reply = Some(Err(e));
            }
            return None;
        }
        let made = crate::review_bigchange::prompt(&self.work, &note);
        let b = self.steps.get_mut(self.at).and_then(|st| st.big.as_mut())?;
        match made {
            Ok((p, _)) => {
                b.prompt = Some(p.clone());
                Some(p)
            }
            Err(e) => {
                b.reply = Some(Err(e));
                None
            }
        }
    }

    /// The restructure version: a copy of the fix version (as the steps before left it) named "<edit> vN (restructure:
    /// rough cut)", child of the fix version; from now on the work goes there (the fix version keeps the fixes only).
    fn ensure_restructure(&mut self) -> std::result::Result<(), String> {
        if self.restructure.is_some() {
            return Ok(());
        }
        let mode = self.current_big().map_or(crate::review_bigchange::ROUGH, |b| b.mode);
        let depth = if mode == crate::review_bigchange::FULL { "full redo" } else { "rough cut" };
        let (copy, next) = (self.copy, self.next);
        let version = next.saturating_add(1);
        let edit = self.work.project.item(copy).and_then(|it| it.metadata.get("appa.edit").cloned()).unwrap_or_default();
        let made = self.work.edit("Restructure", |p, _| {
            let label = format!("Restructure: {depth}");
            let nid = crate::commands::duplicate_item(p, copy, &format!("{edit} v{version} (restructure: {depth})")).ok_or(crate::EngineError::NoSequence)?;
            if let Some(q) = p.sequence_mut(nid) {
                q.changes.clear();
            }
            let meta = p.item(copy).map(|it| it.metadata.clone()).unwrap_or_default();
            if let Some(c) = p.items.get_mut(&nid) {
                c.metadata = meta;
                for (k, v) in [
                    ("appa.version", version.to_string()),
                    ("appa.versionParent", next.to_string()),
                    ("appa.versionName", label.clone()),
                    ("appa.versionNote", label),
                    ("appa.setAside", String::new()),
                ] {
                    c.metadata.insert(k.into(), v);
                }
                c.metadata.remove(crate::review_round::CHANGES_KEY);
                c.metadata.remove("appa.option");
                c.metadata.remove("appa.optionPicked");
            }
            Ok(nid)
        });
        let nid = made.map_err(|e| e.to_string())?;
        self.work.state.active_sequence = Some(nid);
        self.restructure = Some((nid, version, mode));
        Ok(())
    }

    /// A structural request is out and its reply not in yet: the round waits (the user keeps editing).
    pub fn waiting(&self) -> bool {
        self.current_big().is_some_and(|b| b.prompt.is_some() && b.reply.is_none())
    }

    /// The reply to [`PlanRun::big_request`] (the reply text, or why the request failed).
    pub fn big_reply(&mut self, reply: std::result::Result<String, String>) {
        if let Some(b) = self.steps.get_mut(self.at).and_then(|st| st.big.as_mut()) {
            b.reply = Some(reply);
        }
    }

    /// What the round is doing now, for the header chip.
    pub fn current_label(&self) -> String {
        let Some(st) = self.steps.get(self.at) else { return "checking the new round".into() };
        match &st.big {
            Some(b) if b.reply.is_none() => format!("{}: asking for the new order", st.label),
            Some(_) => format!("{}: putting it in the new order", st.label),
            None => st.label.clone(),
        }
    }

    /// Run the current big step on the copy: the reply's parts become one `sequence.reorderRanges`, checked by the
    /// gate and run on a copy of the copy (all or nothing); each part, and what stayed or was set aside, is listed.
    fn big_step(&mut self) -> (&'static str, String) {
        const CMD: &str = "review.plan.approve";
        let k = self.at;
        if self.current_big().is_none() {
            return ("failed", "This change has no new order".into());
        }
        if let Err(e) = self.ensure_restructure() {
            return ("failed", e);
        }
        let Some(b) = self.current_big() else { return ("failed", "This change has no new order".into()) };
        let (mode, estimate, prompt) = (b.mode, b.estimate, b.prompt.clone().unwrap_or_default());
        let reply = match &b.reply {
            None => return ("failed", "The new order needs an AI request; approve it from the Review panel".into()),
            Some(Err(e)) => return ("failed", e.clone()),
            Some(Ok(r)) => r.clone(),
        };
        let used = tokens_k(&prompt, &reply);
        let tokens = format!("About {used}K tokens used (estimated {estimate}K)");
        let parts = match crate::review_bigchange::segments(&self.work, &reply) {
            Ok(p) => p,
            Err(e) => return ("failed", format!("{e}. {tokens}")),
        };
        let raw = vec![crate::review_bigchange::command(&parts)];
        let report = match crate::revisions::check_commands(&self.work, CMD, &raw) {
            Ok(c) => {
                let mut trial = crate::podcast_assistant::snapshot_session(&self.work);
                let mut out = Value::Null;
                for (id, params) in c {
                    match trial.execute(&id, params) {
                        Ok(v) => out = v,
                        Err(e) => return ("failed", format!("{e}. {tokens}")),
                    }
                }
                self.work.project = trial.project.clone();
                out
            }
            Err(e) => return ("failed", format!("{e}. {tokens}")),
        };
        let (notes, version) = (self.steps.get(k).map(|st| st.note_ids.clone()).unwrap_or_default(), self.next.saturating_add(1));
        let change = |label: String, at: i64, outcome: &str| RoundChange {
            note_ids: notes.clone(),
            flag_ids: Vec::new(),
            at: Tick(at),
            label,
            version,
            outcome: outcome.into(),
            detail: String::new(),
        };
        let mut extra = Vec::new();
        for (p, r) in parts.iter().zip(report["parts"].as_array().map(Vec::as_slice).unwrap_or_default()) {
            let at = r["at"].as_i64().unwrap_or(0);
            let why = if p.why.is_empty() { String::new() } else { format!(": {}", p.why) };
            extra
                .push((change(format!("Now at {}: {}-{}{why}", clock(Tick(at)), clock(p.from), clock(p.to)), at, "changed"), Some(Tick(at) + (p.to - p.from))));
        }
        for r in report["notUsed"].as_array().map(Vec::as_slice).unwrap_or_default() {
            let (from, to, at) = (r["from"].as_i64().unwrap_or(0), r["to"].as_i64().unwrap_or(0), r["at"].as_i64().unwrap_or(0));
            extra.push((
                change(format!("Not used, kept disabled at the end: {}-{}", clock(Tick(from)), clock(Tick(to))), at, "changed"),
                Some(Tick(at.saturating_add(to.saturating_sub(from)))),
            ));
        }
        for r in report["leftInPlace"].as_array().map(Vec::as_slice).unwrap_or_default() {
            let at = r["at"].as_i64().unwrap_or(0);
            extra.push((change(format!("Left in place: {} at {}", r["name"].as_str().unwrap_or_default(), clock(Tick(at))), at, "byHand"), None));
        }
        for r in report["setAside"].as_array().map(Vec::as_slice).unwrap_or_default() {
            let at = r["at"].as_i64().unwrap_or(0);
            extra.push((change(format!("Set aside, disabled at the end: {}", r["name"].as_str().unwrap_or_default()), at, "byHand"), None));
        }
        if mode == crate::review_bigchange::FULL {
            // ponytail: the linked workflow's finishing steps are not re-run on the version copy yet; listed for the user.
            let name = self.workflow.clone().unwrap_or_default();
            extra.push((change(format!("Run the workflow \u{201c}{name}\u{201d} again on this version for its graphics and captions"), 0, "byHand"), None));
        }
        self.extra.extend(extra.into_iter().map(|(c, end)| (k, c, end)));
        ("changed", format!("{} parts in a new order. {tokens}", parts.len()))
    }
}

fn capitalized(t: &str) -> String {
    let mut c = t.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

/// `review.plan.approve {}`: make the next version from the answered plan, all at once (the app steps it instead).
fn approve(s: &mut Session, _: &Value) -> Result<Value> {
    PlanRun::start(s)?.finish(s)
}

/// `review.plan.changes {}`: what the review round that made the open version changed.
fn changes(s: &mut Session, _: &Value) -> Result<Value> {
    let (_, q) = active(s)?;
    Ok(json!({"changes":q.changes.iter().map(|c| json!({"label":c.label,"outcome":c.outcome,"detail":c.detail,"seconds":c.at.seconds(),
        "noteIds":c.note_ids,"flagIds":c.flag_ids,"version":c.version})).collect::<Vec<_>>()}))
}

// ---- One note at a time (Chat, product decision 2026-11-28): a note sent from Chat gets its options at once, the user picks
// one, and the change lands in the open version as its own undo step. No round, no plan kept on the sequence.

const NOTE_INSTRUCTIONS: &str = "The user just left ONE note while watching a video edit (`notes` has it, with what they drew on). Answer it now. Return ONLY one JSON object, no prose:\n\
{\"items\":[{\"kind\":\"pick|ask\",\"tier\":\"fix|direction|version\",\"note_ids\":[<the note id>],\"at_s\":seconds,\"what\":\"what will change, an -ing phrase, short and plain (Swapping the photo)\",\
\"why\":\"your reply to the user, shown as your Chat message: one or two plain sentences on what you saw and how the options differ\",\"topic\":\"2-4 words\",\"object_kind\":\"plural kind (Photos)\",\"question\":\"...\",\
\"options\":[{\"label\":\"...\",\"tag\":\"one word\",\"commands\":[{\"id\":\"...\",\"params\":{...}}],\"heard\":[\"words this option makes heard\"],\"removes\":false,\"still\":{...only without commands, see below}}]}]}\n\
Rules:\n\
- Exactly one item. Decide how big the change is (`tier`):\n\
  fix: small and clear, with ONE right way to do it (he is cut off, move the title up, cut that pause). Give exactly ONE option, with its commands; the app applies it at once as one Undo step. When you are unsure, or more than one reading is plausible, it is not a fix.\n\
  direction: the user is unsure which way for this part, or asks to try or compare (clouds vs clear sky here, two ways to open). Give 2 or 3 options, the most literal reading first; the app lays them side by side on the timeline for that stretch.\n\
  version: a different whole take or a milestone (a new version, rebuild it, another cut of the whole thing). Give 1-3 options; the app makes a new version of the edit with the first.\n\
- Every option carries the commands that make it whenever the project's material can make it: the app shows each option as a preview made from its commands, so an option without them is only words. Work them out from the data (`camera`, the outline, the transcript, the target) rather than asking.\n\
- Be honest about the material: when the footage cannot do something (no shot of that person, no other camera), it is not an option. Say so plainly in `why` and, if you need the user, ask; an ask still gives at least one option with commands when one can be made.\n\
- `camera` (when the note's range shows camera footage) lists the dialogue camera's clips: who is `talking` during each and how each is `framing` the camera picture (crop in percent of the camera picture from each edge, motion anchor in camera pixels, position in sequence pixels, scale in percent). When a second picture is attached it is the WHOLE camera picture at that moment with a white box around what the program shows now: look there for who else is in the shot. To show someone who is in it, reframe the clips where they talk: effects.setParam on each clip (effect crop: left, top, right, bottom; effect motion: anchor, scale, position), copying the framing of a clip that already shows that person when there is one.\n\
- An option that truly has no commands (a question's answer, or the footage lacks it) gets a `still`, the picture that shows the idea: {\"show\":\"camera|program\",\"at_s\":seconds,\"box\":[x0,y0,x1,y1] (0..1 across and down the whole camera picture: the framing you mean),\"missing\":\"plain words when the footage does not have it (No shot of Nick at 0:17)\"}.\n\
- An option's `label` says what the user will SEE, in plain words a viewer would use, at most 12 words (Show Nick while he talks, Keep the wide shot of the table). Use people's names and shot names. A time is fine only as m:ss (0:15-0:20). Never put numbers from the data in a label: no percents, zoom or scale values, seconds, frames, ticks or ids. Those belong in the commands.\n\
- pick: the note is clear or a matter of taste. ask: the note is vague or needs the user; add one short question, and still give commands for every option that can be made.\n\
- `drawn` and `target` say what the user drew on; `moved_to` is where a Move drag ended (0..1 across, down).\n\
- Commands act on ids, never on a selection (nothing is selected when they run): every command that takes clips, clip, captions or caption must name them, with ids from the target (its `acts_on` shows the exact shapes) and the outline.\n\
- Commands: only ids from `commands`, params as their `params` say. podcast.graphic.* take `item` = the target's `graphic_item` (a project item id), never the clip id; a graphic's layers change through podcast.graphic.command with ids from `graphic_commands` (layer ids from target.graphic). Times in params are ticks (254016000000 per second). Commands run in order.\n\
- `looking_at` is what the user had selected or open when they sent it; `transcript` has the words with speakers around the note (or why there is none); when a picture is attached it is the program frame at the note, with the user's drawing on it in magenta.\n\
- The note was typed in Chat and may not ask for a change at all. A question (what is here, how do I...) that asks for no change: return {\"answer\":\"a short, plain answer from this data\"} instead of items. A job for the whole project or the app rather than a change to this part of the edit (new sequences or shorts, an export, a setting, a workspace, a plan for the whole video): return {\"chat\":true}.\n\
- `speech` is what is really SAID around the note, from the recording: each dialogue clip with its words (`i` = sequence word index, times in sequence seconds), the clips cut at the same frame (`cut_at_start_with`, `cut_at_end_with`), and what the recording says right before its start and right after its end (`recording_before_start`, `recording_after_end`: what trimming that edge out would add). Captions can read differently from what is said (they may have been corrected); trust `speech`.\n\
- Quoted words (`speech.quotes`): offer to extend a clip to include them only when its `recording_after_end` (or `recording_before_start`) really has them. When the recording does not have them there, say so plainly in `why` (He says \"the G\" and moves on; he never says \"GT3 RS\" there) and offer what can be done instead: make the caption match what is said, use a line where it IS said (`said_in_the_recording`, by slipping the clips there), or end the line earlier.\n\
- Let a line run on (or start earlier): ONE timeline.trim on the dialogue clip with \"mode\":\"ripple\",\"cut\":true and deltaFrames (edge out: positive = longer; edge in: negative = starts earlier), only as far as the recording has the words. `cut` moves the picture, the sound and the B-roll cut at that frame together and moves everything after with it, so nothing is left behind. Never trim picture and sound in separate commands, and never trim two clips at the same cut one by one: that leaves gaps.\n\
- Take words out: the same ripple trim with \"cut\":true (edge out: negative; edge in: positive) on the clip whose edge is at the words; it takes the span out on every sync-locked track, so B-roll and captions stay with the words. Set \"removes\":true on such an option. Never shorten with separate trims or edit.clear.\n\
- `heard`: the exact words an option is meant to make heard (from `speech`), e.g. [\"the GT3 RS\"]; empty when it is not about words.\n\
- The app makes every option on a copy and checks it before showing it: no gap left on the picture or dialogue, the `heard` words really heard and not cut mid-word, B-roll and captions still in line with the words, a plausible length change. An option that fails comes back to you once with why (`failed_check`).\n\
- Follow the user's `rules`. Plain words, no emojis, nothing cute.";

/// Added to a note's request when its first answer had options that failed the app's check.
const NOTE_RETRY: &str = "Your last answer to this note had options that failed the app's check: `failed_check` lists each with its commands and why. Answer the note again with the whole item in the same JSON: fix or replace the failing options (keep the ones that passed) and never offer one the material cannot make. Reach each failing option's result a DIFFERENT way, not the same commands again: cut on word boundaries from `speech` (whole words only), lengthen or move the B-roll, overlays and captions over any new moment (or let the speaker show there), or take a nearby clean pause. When no fix is possible, drop it and say why in `why`.";

const NOTE_CHOSEN: &str = "The user left ONE note while watching a video edit (`notes` has it) and picked how to answer it: `chosen`. Make exactly that. Return ONLY one JSON object, no prose:\n\
{\"items\":[{\"kind\":\"do\",\"note_ids\":[<the note id>],\"at_s\":seconds,\"what\":\"what changes, an -ing phrase\",\"commands\":[{\"id\":\"...\",\"params\":{...}}]}]}\n\
Rules: commands act on ids, never on a selection: every command that takes clips, clip, captions or caption names them (the target's `acts_on` shows the shapes). Only ids from `commands`, params as their `params` say; podcast.graphic.* take `item` = the target's `graphic_item`; layer changes go through podcast.graphic.command with ids from `graphic_commands`. Times in params are ticks (254016000000 per second). Plain words, no emojis.";

fn open_note(s: &Session, cmd: &str, p: &Value) -> Result<RevisionNote> {
    let id = u64_p(p, "note").ok_or_else(|| bad(cmd, "need the `note` id"))?;
    let (_, q) = active(s)?;
    q.notes.iter().find(|n| n.id == id).cloned().ok_or_else(|| bad(cmd, format!("there is no note {id} in the open sequence")))
}

/// `review.note.request {note, chosen?, looking?, frame?, retry?}`: the one AI request for a note (`prompt`): its options,
/// or with `chosen` (an option's label) the commands for that choice; with `retry` ([{label, commands, why}]) the
/// one follow-up after options failed the check. `looking` is Chat's "Looking at" line when it
/// was sent; with `frame` true the reply carries `image` {media_type, data}: the program frame at the note with the
/// drawing on it, for a connection that can see images (None when it cannot be rendered).
fn note_request(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "review.note.request";
    let n = open_note(s, CMD, p)?;
    let r = n.round.unwrap_or_default();
    let mut context = context_for(s, std::slice::from_ref(&n), &[], r)?;
    let chosen = str_p(p, "chosen").map(|c| clip_text(c, MAX_TEXT)).filter(|c| !c.is_empty());
    if let Some(c) = &chosen {
        context["chosen"] = json!(c);
    }
    if let Some(l) = str_p(p, "looking").map(|l| clip_text(l, MAX_TEXT)).filter(|l| !l.is_empty()) {
        context["looking_at"] = json!(l);
    }
    // Who says what around the note ("show Nick while he talks"): the transcript lookup, or why there is none.
    let (from, to) = ((secs(n.start) - 5.0).max(0.0), secs(n.end().max(n.start + Tick(TICKS_PER_SECOND))) + 5.0);
    let transcript = crate::podcast_assistant::lookup::lookup(s, "transcript", &json!({"from":from,"to":to.min(from + 60.0)}));
    // The dialogue camera in the note's range: who talks in each clip and how it is framed, so an option can
    // reframe onto someone who is in the camera picture (a "show the guest while he talks" note, 2026-11-28).
    let (start, end) = note_range(&n);
    let words = transcript.as_ref().ok().and_then(|t| t["words"].as_array()).cloned().unwrap_or_default();
    if let Ok((_, q)) = active(s) {
        let camera = crate::review_note_visual::camera_json(&s.project, q, start, end, &words);
        if !camera.is_null() {
            context["camera"] = truncated(camera, MAX_PROPS * 2);
        }
    }
    context["transcript"] = match transcript {
        Ok(t) => truncated(t, MAX_PROPS * 2),
        Err(e) => json!({"none":e}),
    };
    // What is really said around the note, and past each clip's edges (product decision 2026-11-30: a cold open cut mid-phrase).
    let speech = crate::review_note_check::speech_json(s, start, end, &crate::review_note_check::quotes(&n.text));
    if !speech.is_null() {
        context["speech"] = truncated(speech, MAX_PROPS * 3);
    }
    let retry = p["retry"].as_array().filter(|r| !r.is_empty()).cloned();
    if let Some(r) = &retry {
        context["failed_check"] = truncated(json!(r), MAX_PROPS);
    }
    let image = if p["frame"] == true { note_frame(s, &n) } else { None };
    // The whole camera picture with the current framing boxed, when the program shows only part of it.
    let camera_image = if p["frame"] == true {
        s.state.active_sequence.and_then(|seq| crate::review_note_visual::camera_image(s, seq, start, end, note_moment(s, &n)))
    } else {
        None
    };
    if let Some(c) = &camera_image
        && let Some(cam) = context.get_mut("camera")
        && cam.is_object()
    {
        cam["picture_at_s"] = c["at_s"].clone();
        cam["picture_clip"] = c["clip"].clone();
    }
    let rules = match (&chosen, &retry) {
        (Some(_), _) => NOTE_CHOSEN.to_string(),
        (None, Some(_)) => format!("{NOTE_INSTRUCTIONS}\n{NOTE_RETRY}"),
        (None, None) => NOTE_INSTRUCTIONS.to_string(),
    };
    let prompt = format!("{rules}\n\n{}", serde_json::to_string_pretty(&context).unwrap_or_default());
    Ok(json!({"note":n.id,"prompt":prompt,"image":image,"camera_image":camera_image}))
}

/// A note's range: its own, else a second from its start.
pub fn note_range(n: &RevisionNote) -> (Tick, Tick) {
    (n.start, if n.duration > Tick::ZERO { n.end() } else { n.start + Tick(TICKS_PER_SECOND) })
}

/// The moment a note is about: the playhead when it is inside the note's range (where the user was looking), else
/// the middle of the range.
pub fn note_moment(s: &Session, n: &RevisionNote) -> Tick {
    let (start, end) = note_range(n);
    let now = s.playhead();
    if start <= now && now < end { now } else { Tick(start.0.saturating_add(end.0.saturating_sub(start.0) / 2)) }
}

/// The longest side of the picture sent with a note.
const NOTE_FRAME: f32 = 768.0;

/// The program frame at a note (fitted in [`NOTE_FRAME`]) with its drawing burned in, as a PNG for the AI.
fn note_frame(s: &Session, n: &RevisionNote) -> Option<Value> {
    let seq = s.state.active_sequence?;
    let q = s.project.sequence(seq)?;
    let (w, h) = (q.settings.width, q.settings.height);
    if w == 0 || h == 0 {
        return None;
    }
    let scale = (NOTE_FRAME / w.max(h) as f32).min(1.0);
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let image =
        assembly_render::render_sequence(&s.project, seq, n.start, assembly_render::RenderOptions { scale, captions: true, ..Default::default() }, &provider);
    let (iw, ih) = (image.w, image.h);
    if iw == 0 || ih == 0 || iw > 4096 || ih > 4096 {
        return None;
    }
    let mut px = image.over_black_rgba8();
    if let Some(m) = &n.mark {
        burn_mark(&mut px, iw, ih, m);
    }
    let png = assembly_export::encode_png(px, iw as u32, ih as u32).ok()?;
    Some(json!({"media_type":"image/png","data":assembly_project::gtemplate::base64_encode(&png),"width":iw,"height":ih}))
}

/// Draw a note's mark (points 0..1 across and down) on an RGBA picture in magenta, a few pixels thick.
pub(crate) fn burn_mark(px: &mut [u8], w: usize, h: usize, m: &assembly_project::Mark) {
    use assembly_project::Shape;
    let thick = ((w.max(h) as f32) / 200.0).clamp(2.0, 6.0);
    let at = |p: &[f32; 2]| (p[0].clamp(0.0, 1.0) * w as f32, p[1].clamp(0.0, 1.0) * h as f32);
    let mut dot = |x: f32, y: f32, r: f32| {
        let (x0, x1) = ((x - r).floor().max(0.0) as usize, ((x + r).ceil().max(0.0) as usize).min(w));
        let (y0, y1) = ((y - r).floor().max(0.0) as usize, ((y + r).ceil().max(0.0) as usize).min(h));
        for yy in y0..y1 {
            for xx in x0..x1 {
                let (dx, dy) = (xx as f32 + 0.5 - x, yy as f32 + 0.5 - y);
                if dx * dx + dy * dy <= r * r
                    && let Some(c) = px.get_mut((yy * w + xx) * 4..(yy * w + xx) * 4 + 4)
                {
                    c.copy_from_slice(&[255, 0, 200, 255]);
                }
            }
        }
    };
    let line = |a: (f32, f32), b: (f32, f32), dot: &mut dyn FnMut(f32, f32, f32)| {
        let steps = ((b.0 - a.0).abs().max((b.1 - a.1).abs()) / (thick / 2.0)).ceil().clamp(1.0, 4096.0) as usize;
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            dot(a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, thick / 2.0);
        }
    };
    let pts: Vec<(f32, f32)> = m.points.iter().take(2048).map(at).collect();
    let (Some(&first), Some(&last)) = (pts.first(), pts.last()) else { return };
    match m.shape {
        Shape::Box => {
            let (a, b) = (first, last);
            for (p, q) in [((a.0, a.1), (b.0, a.1)), ((b.0, a.1), (b.0, b.1)), ((b.0, b.1), (a.0, b.1)), ((a.0, b.1), (a.0, a.1))] {
                line(p, q, &mut dot);
            }
        }
        Shape::Circle => {
            let (cx, cy, rx, ry) = ((first.0 + last.0) / 2.0, (first.1 + last.1) / 2.0, (last.0 - first.0).abs() / 2.0, (last.1 - first.1).abs() / 2.0);
            let ring: Vec<(f32, f32)> = (0..=96).map(|i| i as f32 / 96.0 * std::f32::consts::TAU).map(|a| (cx + rx * a.cos(), cy + ry * a.sin())).collect();
            for pair in ring.windows(2) {
                line(pair[0], pair[1], &mut dot);
            }
        }
        Shape::Text => dot(first.0, first.1, thick * 2.5),
        // Pen: the path as drawn; Arrow and Move: tail to head, with a dot at the head.
        _ => {
            for pair in pts.windows(2) {
                line(pair[0], pair[1], &mut dot);
            }
            if !matches!(m.shape, Shape::Pen) {
                dot(last.0, last.1, thick * 1.8);
            }
        }
    }
}

/// `review.note.options {note, reply}`: the AI's reply read into the note's one item (its options or its commands),
/// every command checked and dry-run on a copy. Nothing in the project changes.
fn note_options(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "review.note.options";
    let n = open_note(s, CMD, p)?;
    // A typed message that was not a change (NOTE_INSTRUCTIONS): a question's answer, or a job for Chat itself.
    if let Some(v) = p["reply"].as_str().and_then(not_a_change).or_else(|| not_a_change_value(&p["reply"])) {
        let mut out = v;
        out["note"] = json!(n.id);
        return Ok(out);
    }
    let reply = match &p["reply"] {
        Value::String(t) => parse_reply(t).map_err(|e| bad(CMD, e))?,
        v if v["items"].is_array() => v.clone(),
        _ => return Err(bad(CMD, "need the model's `reply` (its text, or {items})")),
    };
    let items = items_from_reply(s, &reply, &[&n])?;
    let mut item = items.into_iter().next().ok_or_else(|| bad(CMD, "the reply has no usable answer for this note"))?;
    // What the user reads says what they will see; numbers from the data stay in the commands (product decision 2026-11-28).
    item.what = plain_label(&item.what);
    // A clear fix can come back as one change (a Do item): it is the one option, checked like any other.
    if item.options.is_empty() && !item.commands.is_empty() {
        item.options.push(PlanOption { label: item.what.clone(), commands: item.commands.clone(), ..Default::default() });
    }
    for (k, o) in item.options.iter_mut().enumerate() {
        o.label = plain_label(&o.label);
        if o.label.is_empty() {
            o.label = format!("Option {}", option_letter(k));
        }
        // Made on a copy and checked (no gap, the words heard, still in sync) before it is offered.
        if o.problem.is_empty() && !o.commands.is_empty() {
            match note_check(s, &o.commands, &o.heard, o.removes) {
                Ok((commands, _)) => o.commands = commands,
                Err(why) => o.problem = why,
            }
        } else if !o.problem.is_empty() && !o.problem.starts_with(COULD_NOT) {
            o.problem = format!("{COULD_NOT}{}", o.problem.trim_start_matches("It does not run: "));
        }
    }
    item.tier = triage(&n.text, &item).to_string();
    Ok(json!({"note":n.id,"item":item}))
}

/// A Chat note's tiers (product decision 2026-11-30, vision point 2): a fix lands at once, a direction is compared, a version is
/// a new version of the edit.
pub const TIERS: [&str; 3] = ["fix", "direction", "version"];
/// Words that ask for a new version of the whole edit.
const VERSION_WORDS: &[&str] = &[
    "new version",
    "another version",
    "different version",
    "rebuild",
    "redo the whole",
    "another cut",
    "new cut",
    "different cut",
    "start over",
    "from scratch",
    "whole new",
];
/// Words that ask to try or compare ways.
const DIRECTION_WORDS: &[&str] = &[
    "try",
    "compare",
    "two ways",
    "three ways",
    "a few ways",
    "different ways",
    "options",
    "alternatives",
    "alternative",
    "either",
    "vs",
    "versus",
    "or maybe",
    "which is better",
];

/// `phrase` is in `text` as whole words.
fn has_words(text: &str, phrase: &str) -> bool {
    text.match_indices(phrase).any(|(i, _)| {
        let before = text.get(..i).and_then(|t| t.chars().next_back());
        let after = text.get(i + phrase.len()..).and_then(|t| t.chars().next());
        before.is_none_or(|c| !c.is_alphanumeric()) && after.is_none_or(|c| !c.is_alphanumeric())
    })
}

/// How big a note's change is: the AI's `tier` (decided in the same call that made the options), nudged where it is
/// obvious, cheapest first: the user's words ("new version / rebuild / another cut" = version; "try / compare / two
/// ways / options" = direction); else one clear option with commands that passed the check = fix; an AI "fix" with
/// more than one option (or one that cannot run) is not a fix; anything else unsure is a direction.
pub fn triage(said: &str, item: &PlanItem) -> &'static str {
    let t = said.to_lowercase().replace('\u{2019}', "'");
    if VERSION_WORDS.iter().any(|w| has_words(&t, w)) {
        return "version";
    }
    if DIRECTION_WORDS.iter().any(|w| has_words(&t, w)) {
        return "direction";
    }
    let usable = item.options.iter().filter(|o| !o.commands.is_empty() && o.problem.is_empty()).count();
    let one_clear = item.options.len() == 1 && usable == 1 && item.kind != PlanKind::Ask && item.question.trim().is_empty();
    match item.tier.as_str() {
        "version" => "version",
        _ if one_clear => "fix",
        _ => "direction",
    }
}

/// "A", "B", "C"... for option `k`.
pub fn option_letter(k: usize) -> char {
    char::from(b'A'.saturating_add(u8::try_from(k.min(25)).unwrap_or(25)))
}

/// A label with the internal numbers taken out ("Widen to wide shot used right after 52.5%" -> "Widen to wide
/// shot"): bare numbers, percents, seconds, scale factors and ids go, with the little word that led to them and any
/// words left dangling at the end. Times as m:ss (0:15, 0:15-0:20) stay.
pub fn plain_label(label: &str) -> String {
    const LEAD: &[&str] =
        &["at", "to", "by", "of", "from", "after", "before", "until", "around", "about", "near", "that", "id", "clip", "item", "#", "frame", "frames"];
    const DANGLING: &[&str] = &[
        "at", "to", "by", "of", "from", "after", "before", "until", "around", "about", "near", "for", "with", "use", "used", "using", "that", "this", "right",
        "the", "a", "an", "and", "or", "then", "id", "clip", "item", "frame", "frames", "seconds", "second", "sec", "secs", "percent", "zoom", "scale",
    ];
    let core = |w: &str| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '%' && c != '#').to_lowercase();
    let timecode = |w: &str| {
        let w = w.trim_matches(|c: char| !c.is_ascii_digit());
        !w.is_empty()
            && w.split(['-', '\u{2013}', '\u{2014}']).all(|t| {
                let mut parts = t.split(':');
                let (m, sec, rest) = (parts.next(), parts.next(), parts.next());
                matches!((m, sec, rest), (Some(m), Some(sec), None) if (1..=3).contains(&m.len()) && sec.len() == 2 && m.chars().chain(sec.chars()).all(|c| c.is_ascii_digit()))
            })
    };
    // A number with at most a unit glued on: 52.5%, 2.14, 88, 1.5x, 10s, 3f, #12.
    let number = |w: &str| {
        let w = w.trim_start_matches('#');
        let digits = w.trim_end_matches(['%', 'x', 's', 'f']);
        w.starts_with(|c: char| c.is_ascii_digit() || c == '.')
            && !digits.is_empty()
            && digits.chars().all(|c| c.is_ascii_digit() || c == '.' || c == ',')
            && digits.chars().any(|c| c.is_ascii_digit())
    };
    let mut kept: Vec<&str> = Vec::new();
    for w in label.split_whitespace() {
        let c = core(w);
        if !timecode(&c) && (number(&c) || c == "%") {
            if kept.last().is_some_and(|p| LEAD.contains(&core(p).as_str())) {
                kept.pop();
            }
            continue;
        }
        kept.push(w);
    }
    while let Some(last) = kept.last() {
        let c = core(last);
        if c.is_empty() || DANGLING.contains(&c.as_str()) {
            kept.pop();
        } else {
            break;
        }
    }
    let out = kept.join(" ");
    out.trim_end_matches([',', ';', ':', '-', '\u{2013}', '(']).trim().to_string()
}

/// Frames a note option's preview shows, and the longest side of each (pixels).
pub const NOTE_PREVIEW_FRAMES: usize = 10;
pub const NOTE_PREVIEW_SIZE: u32 = 320;

/// The trial copy for a note option's preview: `commands` (checked) run on an isolated copy of the session. Nothing
/// in `s` changes.
pub fn note_trial(s: &Session, commands: &[Value]) -> Result<Session> {
    const CMD: &str = "review.note.preview";
    if commands.is_empty() {
        return Err(bad(CMD, "this option has no change to preview"));
    }
    let commands = crate::revisions::check_commands(s, CMD, commands)?;
    let mut work = crate::podcast_assistant::snapshot_session(s);
    crate::revisions::run_all(&mut work, &commands)?;
    Ok(work)
}

/// An isolated copy of the session for a note's stills (worker thread): nothing in `s` changes.
pub fn note_copy(s: &Session) -> Session {
    crate::podcast_assistant::snapshot_session(s)
}

/// `frames` program frames (JPEG, {mimeType, data, time}) evenly across `from`..`to` of the trial copy's open
/// sequence, fitted in `size` pixels: the moving preview of one option. Slow (it renders): callers off the UI thread.
pub fn note_preview_frames(work: &Session, from: Tick, to: Tick, frames: usize, size: u32) -> Result<Vec<Value>> {
    const CMD: &str = "review.note.preview";
    let seq = work.state.active_sequence.ok_or(crate::EngineError::NoSequence)?;
    let q = work.project.sequence(seq).ok_or(crate::EngineError::NoSequence)?;
    let (w, h) = (q.settings.width, q.settings.height);
    if w == 0 || h == 0 {
        return Err(bad(CMD, "sequence dimensions must be nonzero"));
    }
    let frames = frames.clamp(1, 16);
    let to = to.min(q.duration()).max(from);
    let span = to.0.saturating_sub(from.0);
    let scale = (size.clamp(16, 1280) as f32 / w.max(h) as f32).min(1.0);
    let provider = work.media.provider(work.project.clone(), work.services.clone());
    let mut out = Vec::with_capacity(frames);
    for k in 0..frames {
        // The middle of each of `frames` equal slices, so neither end's cut shows.
        let off = (span as i128 * (2 * k as i128 + 1) / (2 * frames as i128)) as i64;
        let t = Tick(from.0.saturating_add(off));
        let image =
            assembly_render::render_sequence(&work.project, seq, t, assembly_render::RenderOptions { scale, captions: true, ..Default::default() }, &provider);
        if image.w == 0 || image.h == 0 || image.w > 4096 || image.h > 4096 {
            continue;
        }
        let jpg = assembly_export::encode_still(assembly_export::Format::JpegSequence, image.over_black_rgba8(), image.w as u32, image.h as u32)
            .map_err(|e| bad(CMD, format!("could not encode the preview: {e}")))?;
        out.push(json!({"mimeType":"image/jpeg","data":assembly_project::gtemplate::base64_encode(&jpg),"time":t.0,"width":image.w,"height":image.h}));
    }
    Ok(out)
}

/// `review.note.preview {note, commands, frames?, size?}`: an option's moving preview across the note's range, from
/// a trial copy with its commands made (`frames` JPEG frames). Nothing changes.
fn note_preview(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "review.note.preview";
    let n = open_note(s, CMD, p)?;
    let raw = p["commands"].as_array().cloned().unwrap_or_default();
    let work = note_trial(s, &raw)?;
    let end = if n.duration > Tick::ZERO { n.end() } else { n.start + Tick(TICKS_PER_SECOND) };
    let frames = p["frames"].as_u64().map_or(NOTE_PREVIEW_FRAMES, |f| f.min(16) as usize);
    let size = p["size"].as_u64().map_or(NOTE_PREVIEW_SIZE, |v| v.clamp(16, 1280) as u32);
    let images = note_preview_frames(&work, n.start, end, frames, size)?;
    Ok(json!({"note":n.id,"frames":images}))
}

/// `review.note.still {note, still?, size?}`: one picture for a note option without commands, or for the reply: per
/// `still` ({show: camera|program, at_s?, box?, missing?}) the whole camera picture with the proposed framing boxed,
/// else the program frame, at the note's moment. Nothing changes.
fn note_still(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "review.note.still";
    let n = open_note(s, CMD, p)?;
    let (start, end) = note_range(&n);
    let size = p["size"].as_u64().map_or(NOTE_PREVIEW_SIZE, |v| v.clamp(16, 1280) as u32);
    let hint = crate::review_note_visual::clean_still(&p["still"]);
    let frame = crate::review_note_visual::still(s, start, end, note_moment(s, &n), &hint, size)?;
    Ok(json!({"note":n.id,"frame":frame}))
}

/// A reply that is `{answer}` or `{chat: true}` instead of items: {answer} / {chat: true}, else None.
fn not_a_change(reply: &str) -> Option<Value> {
    let (a, b) = (reply.find('{')?, reply.rfind('}')?);
    not_a_change_value(&serde_json::from_str(reply.get(a..=b)?).ok()?)
}

fn not_a_change_value(v: &Value) -> Option<Value> {
    if v["items"].as_array().is_some_and(|i| !i.is_empty()) {
        return None;
    }
    if let Some(a) = v["answer"].as_str().map(|a| clip_text(a, 4000)).filter(|a| !a.is_empty()) {
        return Some(json!({"answer":a}));
    }
    (v["chat"] == true).then(|| json!({"chat":true}))
}

/// How a note option that failed starts ("Couldn't make this work: it leaves a gap on Speaker").
pub const COULD_NOT: &str = "Couldn't make this work: ";

/// A note option made on a trial copy and checked ([`crate::review_note_check::verify`]), repaired first when the
/// check finds a hole a ripple pulled open or a word cut in half ([`crate::review_note_check::repair`]): the commands
/// that pass (the option's own, then the repair's) and the trial, else why not ("Couldn't make this work: ...").
/// Nothing in `s` changes.
pub fn note_check(s: &Session, commands: &[Value], heard: &[String], removes: bool) -> std::result::Result<(Vec<Value>, Session), String> {
    let mut work = note_trial(s, commands).map_err(|e| format!("{COULD_NOT}{e}"))?;
    let extra = crate::review_note_check::repair(s, &mut work, heard, removes).map_err(|why| format!("{COULD_NOT}{why}"))?;
    let mut all = commands.to_vec();
    all.extend(extra);
    // The repair's own commands must be ones a note may make, and fit in one change.
    crate::revisions::check_commands(s, "review.note.options", &all).map_err(|e| format!("{COULD_NOT}{e}"))?;
    Ok((all, work))
}

/// `review.note.apply {note, commands, label, heard?, removes?, anyway?}`: make a note's change in the open version,
/// all or nothing, as ONE undo step named `label`, after the same check as its offer (skipped with `anyway`: the user
/// chose an option whose problem it showed); the note is marked applied in the same step.
fn note_apply(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "review.note.apply";
    let n = open_note(s, CMD, p)?;
    let raw = p["commands"].as_array().cloned().unwrap_or_default();
    if raw.is_empty() {
        return Err(bad(CMD, "there is no change to make"));
    }
    let label = str_p(p, "label").map(|l| clip_text(l, 80)).filter(|l| !l.is_empty()).unwrap_or_else(|| "Chat fix".into());
    let commands = crate::revisions::check_commands(s, CMD, &raw)?;
    let mut work = crate::podcast_assistant::snapshot_session(s);
    crate::revisions::run_all(&mut work, &commands).map_err(|e| bad(CMD, format!("it does not run on the edit as it is now: {e}")))?;
    let heard: Vec<String> = p["heard"].as_array().map(|h| h.iter().filter_map(Value::as_str).map(String::from).collect()).unwrap_or_default();
    // `anyway`: the user saw the problem on the option and chose it all the same (Use A anyway).
    if p["anyway"] != true {
        crate::review_note_check::verify(s, &work, &heard, p["removes"] == true).map_err(|why| bad(CMD, format!("{COULD_NOT}{why}")))?;
    }
    let (seq, _) = active(s)?;
    let mut project = (*work.project).clone();
    if let Some(note) = project.sequence_mut(seq).and_then(|q| q.notes.iter_mut().find(|x| x.id == n.id)) {
        note.status = NoteStatus::Applied;
    }
    // A fix (tier "fix") is no version: it joins the open version's fix history in the same undo step.
    if let Some(what) = str_p(p, "fix").map(|f| clip_text(f, 120)).filter(|f| !f.is_empty()) {
        record_fix(&mut project, seq, &what, &label, &p["range"]);
    }
    // Its own step: never merged into a gesture or the user's last edit.
    let gesture = s.history.gesture.take();
    s.history.merge_key = None;
    let done = s.edit(&label, move |p, _| {
        *p = project;
        Ok(())
    });
    s.history.gesture = gesture;
    done?;
    Ok(json!({"applied":true,"note":n.id,"label":label,"revision":s.revision}))
}

/// The open version's fix history (lanes contract 2026-11-30): `appa.fixes` on the sequence's metadata, a JSON list
/// of `{at, label, undo_step, range?}`, newest last. `at` = when it was applied (Unix ms), `label` = what changed in
/// plain words, `undo_step` = the Edit > Undo name of its step, `range` = [start, end] seconds where the edit changed.
pub const FIXES: &str = "appa.fixes";
/// Most fixes kept in one version's history (the oldest go first).
const MAX_FIXES: usize = 500;

fn record_fix(p: &mut assembly_project::Project, seq: ItemId, label: &str, step: &str, range: &Value) {
    let Some(it) = p.items.get_mut(&seq) else { return };
    let mut list: Vec<Value> = it.metadata.get(FIXES).and_then(|v| serde_json::from_str(v).ok()).unwrap_or_default();
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    let mut fix = json!({"at":at,"label":label,"undo_step":step});
    if let Some(r) = range.as_array().filter(|r| r.len() == 2 && r.iter().all(Value::is_number)) {
        fix["range"] = json!(r);
    }
    list.push(fix);
    let extra = list.len().saturating_sub(MAX_FIXES);
    list.drain(..extra);
    it.metadata.insert(FIXES.into(), Value::Array(list).to_string());
}

pub fn commands() -> Vec<CommandSpec> {
    let spec = |id: &'static str, label: &'static str, params: &'static str, run: fn(&mut Session, &Value) -> Result<Value>, journal: bool| CommandSpec {
        id,
        label,
        menu: &[],
        shortcut: None,
        params,
        enabled: if id == "review.plan.get" || id == "review.rules.list" { always } else { has_seq },
        run,
        journal,
    };
    vec![
        spec("review.plan.request", "Plan Request", "{} the one AI request for the round: {round, cached, prompt}", request, false),
        spec("review.plan.set", "Set the Plan", r#"{"reply":str|{"items":[...]}} the AI's reply; every command is checked and dry-run"#, set, true),
        spec(
            "review.plan.retryRequest",
            "Plan Retry Request",
            "{} the one follow-up request with what failed the check: {prompt|null, items}",
            retry_request,
            false,
        ),
        spec("review.plan.retry", "Retry the Plan", r#"{"reply":str?,"error":str?,"cost":n?} merge the follow-up reply; one per plan"#, retry, true),
        spec("review.plan.get", "Get the Plan", "{} the round's plan with counts, needs, cost, kept flags, rule offer, rules", get, false),
        spec("review.plan.answer", "Answer the Plan", r#"{"item":id,"on":bool?,"choice":n|null?,"text":str?,"byHand":bool?}"#, answer, true),
        spec(
            "review.plan.preview",
            "Preview a Plan Item",
            r#"{"item":id,"option":n?,"width":n?,"height":n?,"frames":n?} the frame (or frames across the entrance) with the change, from a copy"#,
            preview,
            false,
        ),
        spec("review.plan.approve", "Approve the Plan", "{} the next version from the answered plan", approve, true),
        spec("review.plan.changes", "Round Changes", "{} what the round that made the open version changed", changes, false),
        spec(
            "review.note.request",
            "Note Request",
            r#"{"note":id,"chosen":str?,"looking":str?,"frame":bool?,"retry":[{"label":str,"commands":[...],"why":str}]?} the one AI request for a note sent from Chat: {note, prompt, image?}"#,
            note_request,
            false,
        ),
        spec(
            "review.note.options",
            "Note Options",
            r#"{"note":id,"reply":str|{"items":[...]}} the reply as the note's item (commands checked and dry-run), or {answer} / {chat:true} when it was no change"#,
            note_options,
            false,
        ),
        spec(
            "review.note.preview",
            "Preview a Note Option",
            r#"{"note":id,"commands":[...],"frames":n?,"size":n?} an option's moving preview across the note's range, from a trial copy (JPEG frames)"#,
            note_preview,
            false,
        ),
        spec(
            "review.note.still",
            "Picture for a Note Option",
            r#"{"note":id,"still":{"show":"camera|program","at_s":n?,"box":[x0,y0,x1,y1]?,"missing":str?}?,"size":n?} a still for an option with no commands (the whole camera picture with the proposed framing, or the program frame) or for the reply (JPEG)"#,
            note_still,
            false,
        ),
        spec(
            "review.note.apply",
            "Apply a Note's Change",
            r#"{"note":id,"commands":[...],"label":str,"heard":[str]?,"removes":bool?,"anyway":bool?,"fix":str?,"range":[s,e]?} the change in the open version, one undo step, checked first (not with anyway: the user chose it despite its problem); with `fix` (what changed) it joins the version's fix history (appa.fixes)"#,
            note_apply,
            true,
        ),
        spec("review.rules.add", "Make a Review Rule", r#"{"topic":str,"choice":str,"reach":"video|kind|all","tag":str?,"objectKind":str?}"#, rule_add, true),
        spec("review.rules.remove", "Remove a Review Rule", r#"{"id":id}"#, rule_remove, true),
        spec("review.rules.decline", "Not Now for a Rule", r#"{"topic":str}"#, rule_decline, true),
        spec("review.rules.list", "Review Rules", "{}", |s, _| Ok(json!({"rules":rules_json(&s.project)})), false),
    ]
}

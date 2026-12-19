//! Review mode (Assembly Pro app design notes: review-vision-20261120.md): a review session on the open sequence
//! (`review.start` / `review.done` / `review.cancel` / `review.state`) and the AI flags stored on the sequence
//! (`review.flags.*`, `assembly_project::ReviewFlag`). Notes themselves are revision notes (`revision.*`); a note
//! written while a session runs gets its round.
//!
//! The round is the sequence's version number (`appa.version`), else 1. The session is app state, not saved with
//! the project. Voice notes come from the voice commands (`review.voice.*`, review_voice.rs): Done stops the take
//! and adds what `review.voice.notes` proposes as Voice notes ([`apply_voice`]; the host polls while it transcribes). Nothing here invents a flag or a note.

use assembly_project::{FlagState, ItemId, NoteTarget, ReviewFlag, Sequence};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, has_seq, str_p, u64_p};
use crate::{Result, Session};

const MAX_FLAGS: usize = 500;
const MAX_TEXT: usize = 2000;
const MAX_VOICE_NOTES: usize = 200;

/// The review session under way (or the last one, with how it ended).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReviewState {
    pub active: bool,
    pub round: u32,
    /// Unix seconds when it started.
    pub started_at: i64,
    pub sequence: Option<ItemId>,
    /// How the last session ended: "done" or "cancelled".
    pub finished: Option<&'static str>,
    /// The voice takes recorded in this session (their WAV paths, `review.voice.start` adds them). After Done they
    /// are the takes whose notes have not landed yet (still transcribing, no key, an error); empty once applied.
    pub takes: Vec<String>,
    /// After Done: what became of the voice notes (ready, transcribing, needsKey, error, empty; "" without voice).
    pub voice_status: String,
}

impl ReviewState {
    /// The round notes are written in, while a session runs.
    pub fn active_round(&self) -> Option<u32> {
        self.active.then_some(self.round)
    }
}

/// The round a review of `seq` is: its version number, else 1.
pub fn round_of(s: &Session, seq: ItemId) -> u32 {
    crate::revisions::version_of(s, seq).map_or(1, |(_, v)| v.max(1))
}

fn state_json(s: &Session) -> Value {
    let r = &s.review;
    let in_round = |round: u32| s.active_sequence().map_or(0, |q| q.notes.iter().filter(|n| n.round == Some(round)).count());
    json!({"active":r.active,"round":r.round,"startedAt":r.started_at,"sequence":r.sequence.map(|q| q.0),"finished":r.finished,
        "notes":in_round(r.round),"flags":s.active_sequence().map_or(0, |q| q.flags.len()),
        "voice":crate::commands::command_specs().iter().any(|c| c.id == "review.voice.start")})
}

fn start(s: &mut Session, _: &Value) -> Result<Value> {
    let seq = s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?;
    if !(s.review.active && s.review.sequence == Some(seq)) {
        s.review = ReviewState { active: true, round: round_of(s, seq), started_at: crate::autosave::unix_now(), sequence: Some(seq), ..Default::default() };
    }
    // The AI checks run by themselves once per version (review_checks.rs).
    let checks = crate::review_checks::on_review_start(s, seq);
    let mut out = state_json(s);
    out["checks"] = checks;
    Ok(out)
}

/// Done reviewing with a voice take: stop it and ask for the notes of this session's takes (`review.voice.notes`,
/// by path: never an earlier session's or a cancelled take). Ready (a cached transcript) are applied at once and the
/// takes are settled; otherwise they stay in [`ReviewState::takes`] and the host polls `review.voice.notes` with them
/// and calls [`apply_voice`]. Returns the notes' status: ready, transcribing, needsKey, error or empty ("" without
/// the voice commands).
fn finish_voice(s: &mut Session, seq: ItemId, round: u32) -> (String, Vec<u64>, Vec<u64>) {
    let has = |id: &str| crate::commands::command_specs().iter().any(|c| c.id == id);
    if !has("review.voice.notes") {
        return (String::new(), Vec::new(), Vec::new());
    }
    if s.review_voice.recording() {
        let _ = s.execute("review.voice.stop", json!({}));
    }
    if s.review.takes.is_empty() {
        return ("empty".into(), Vec::new(), Vec::new());
    }
    let found = s.execute("review.voice.notes", json!({"paths":s.review.takes})).unwrap_or(Value::Null);
    let status = found["status"].as_str().unwrap_or("error").to_string();
    let (added, changed) = if status == "ready" {
        let r = apply_voice(s, seq, round, &found);
        let takes = std::mem::take(&mut s.review.takes);
        crate::review_voice::settle(s, &takes, true);
        r
    } else {
        (Vec::new(), Vec::new())
    };
    (status, added, changed)
}

/// `at` as ticks: an integer is ticks, a fraction is seconds.
fn at_ticks(v: &Value) -> Option<Tick> {
    if let Some(t) = v.as_i64() {
        return Some(Tick(t.max(0)));
    }
    v.as_f64().filter(|f| f.is_finite() && *f >= 0.0).map(|secs| Tick((secs * assembly_time::TICKS_PER_SECOND as f64).min(i64::MAX as f64) as i64))
}

/// Apply what `review.voice.notes` proposed (status ready) to round `round` of `seq`: what was said near a drawn
/// note joins that note's words (`merges`; the note keeps its source), every other piece becomes a Voice note at the
/// moment the playhead showed when it was said. Returns (notes added, drawn notes that got words).
pub fn apply_voice(s: &mut Session, seq: ItemId, round: u32, found: &Value) -> (Vec<u64>, Vec<u64>) {
    let empty = Vec::new();
    let pieces = found["notes"].as_array().unwrap_or(&empty);
    // revision.add / revision.set act on the open sequence: the reviewed one, for the moment.
    let back = s.state.active_sequence;
    s.state.active_sequence = Some(seq);
    let before = s.project.clone();
    let mut joined = std::collections::HashSet::new();
    let mut changed = Vec::new();
    for m in found["merges"].as_array().unwrap_or(&empty).iter().filter(|m| m["sequence"].as_u64() == Some(seq.0)) {
        let (Some(id), Some(text)) = (m["mark_id"].as_u64(), m["text"].as_str().map(str::trim).filter(|t| !t.is_empty())) else { continue };
        if s.execute("revision.set", json!({"id":id,"text":text})).is_ok() {
            changed.push(id);
            joined.extend(m["notes"].as_array().into_iter().flatten().filter_map(Value::as_u64));
        }
    }
    let mut added = Vec::new();
    for (i, v) in pieces.iter().enumerate().take(MAX_VOICE_NOTES) {
        if joined.contains(&(i as u64)) || v["sequence"].as_u64().is_some_and(|q| q != seq.0) {
            continue;
        }
        let Some(text) = v["text"].as_str().map(str::trim).filter(|t| !t.is_empty()) else { continue };
        let mut p = json!({"text":text,"source":"voice","round":round});
        if let Some(at) = at_ticks(&v["at"]) {
            p["start"] = json!(at.0);
        }
        if let Some(d) = v["duration"].as_i64().filter(|d| *d > 0) {
            p["duration"] = json!(d);
        }
        if v["target"].is_object() {
            p["target"] = v["target"].clone();
        }
        // A target that is gone by now still keeps the words.
        let r = s.execute("revision.add", p.clone()).or_else(|_| {
            if let Some(o) = p.as_object_mut() {
                o.remove("target");
            }
            s.execute("revision.add", p)
        });
        if let Some(id) = r.ok().and_then(|r| r["note"].as_u64()) {
            added.push(id);
        }
    }
    s.state.active_sequence = back;
    // One undo step for all of it: the steps after the first one fold into it.
    if let Some(first) = s.history.undo.iter().rposition(|(_, p)| std::sync::Arc::ptr_eq(p, &before)) {
        s.history.undo.truncate(first + 1);
        if let Some(step) = s.history.undo.get_mut(first) {
            step.0 = "Add Voice Notes".into();
        }
    }
    (added, changed)
}

fn done(s: &mut Session, _: &Value) -> Result<Value> {
    if !s.review.active {
        return Err(bad("review.done", "no review is under way"));
    }
    let (seq, round) = (s.review.sequence.or(s.state.active_sequence), s.review.round);
    let (status, added, changed) = match seq {
        Some(q) => finish_voice(s, q, round),
        None => (String::new(), Vec::new(), Vec::new()),
    };
    s.review.active = false;
    s.review.finished = Some("done");
    s.review.voice_status = status.clone();
    let mut out = state_json(s);
    out["voiceNotes"] = json!(added);
    out["voiceJoined"] = json!(changed);
    out["voiceStatus"] = json!(status);
    Ok(out)
}

fn cancel(s: &mut Session, _: &Value) -> Result<Value> {
    if s.review.active && crate::commands::command_specs().iter().any(|c| c.id == "review.voice.stop") {
        if s.review_voice.recording() {
            let _ = s.execute("review.voice.stop", json!({}));
        }
        // No notes are made from a cancelled session's takes, now or later (their WAVs stay).
        let takes = std::mem::take(&mut s.review.takes);
        crate::review_voice::settle(s, &takes, false);
    }
    s.review.active = false;
    s.review.finished = Some("cancelled");
    Ok(state_json(s))
}

/// Where a flag's object is on the picture at the flag's time (frame space 0..1), when it is there.
fn bounds(s: &Session, q: &Sequence, f: &ReviewFlag) -> Option<[f32; 4]> {
    let on = f.on.as_ref()?;
    crate::revisions::objects_at(s, q, f.at).into_iter().find(|o| o.target == *on).map(|o| o.bounds)
}

fn flag_json(s: &Session, q: &Sequence, f: &ReviewFlag) -> Value {
    let mut v = serde_json::to_value(f).unwrap_or(Value::Null);
    v["seconds"] = json!(f.at.seconds());
    v["onLabel"] = json!(f.on.as_ref().map(NoteTarget::name));
    v["targetGone"] = json!(f.on.as_ref().is_some_and(|t| crate::revisions::target_range(q, t).is_none()));
    v["bounds"] = json!(bounds(s, q, f));
    v
}

fn list(s: &mut Session, _: &Value) -> Result<Value> {
    let q = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    let flags: Vec<Value> = q.flags.iter().map(|f| flag_json(s, q, f)).collect();
    let open = q.flags.iter().filter(|f| f.state == FlagState::Open).count();
    Ok(json!({"flags":flags,"open":open}))
}

fn text(cmd: &str, p: &Value, key: &str, required: bool) -> Result<String> {
    match p.get(key) {
        Some(Value::String(t)) if t.chars().count() <= MAX_TEXT && !(required && t.trim().is_empty()) => Ok(t.trim().to_string()),
        Some(Value::String(t)) if t.chars().count() > MAX_TEXT => Err(bad(cmd, format!("`{key}` is longer than {MAX_TEXT} characters"))),
        None | Some(Value::Null) if !required => Ok(String::new()),
        _ => Err(bad(cmd, format!("`{key}` must be text{}", if required { " (needed)" } else { "" }))),
    }
}

/// `review.flags.add {at, on?: {kind: clip|caption, id}, kind, check, reason?}`: a flag from a check step (or a test).
fn add(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "review.flags.add";
    let q = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    if q.flags.len() >= MAX_FLAGS {
        return Err(bad(CMD, format!("a sequence holds at most {MAX_FLAGS} flags")));
    }
    let at = at_ticks(&p["at"]).ok_or_else(|| bad(CMD, "need `at` (ticks, or seconds as a fraction)"))?.min(q.duration());
    let on = crate::revisions::target_p(CMD, q, &json!({"target": p.get("on").cloned().unwrap_or(Value::Null)}))?;
    let flag = ReviewFlag {
        id: q.flags.iter().map(|f| f.id).max().unwrap_or(0).saturating_add(1),
        at,
        on,
        kind: text(CMD, p, "kind", true)?,
        check: text(CMD, p, "check", true)?,
        reason: text(CMD, p, "reason", false)?,
        state: FlagState::Open,
        ..Default::default()
    };
    let id = flag.id;
    s.edit_sequence("Add Flag", move |q, _, _| {
        q.flags.push(flag);
        Ok(())
    })?;
    Ok(json!({"flag":id}))
}

/// `review.flags.set {id, state: open|fix|ok}`: the user's "Needs a fix" / "Fine as is".
fn set(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "review.flags.set";
    let id = u64_p(p, "id").ok_or_else(|| bad(CMD, "need the flag `id`"))?;
    // `fixed` is the round's to set, when it applies the fix.
    let state = str_p(p, "state").and_then(FlagState::from_name).filter(|s| *s != FlagState::Fixed).ok_or_else(|| bad(CMD, "`state` is open, fix or ok"))?;
    let q = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    if !q.flags.iter().any(|f| f.id == id) {
        return Err(bad(CMD, format!("there is no flag {id}")));
    }
    s.edit_sequence(
        match state {
            FlagState::Fix => "Flag Needs a Fix",
            FlagState::Ok => "Flag Fine as Is",
            FlagState::Open | FlagState::Fixed => "Reopen Flag",
        },
        move |q, _, _| {
            if let Some(f) = q.flags.iter_mut().find(|f| f.id == id) {
                f.state = state;
                f.fixed_in = None;
            }
            Ok(())
        },
    )?;
    Ok(json!({"flag":id,"state":state.name()}))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec { id: "review.start", label: "Start Review", menu: &[], shortcut: None, params: "{}", enabled: has_seq, run: start, journal: true },
        CommandSpec {
            id: "review.done",
            label: "Done Reviewing",
            menu: &[],
            shortcut: None,
            params: "{} (adds the voice notes, ends the session; notes stay)",
            enabled: always,
            run: done,
            journal: true,
        },
        CommandSpec { id: "review.cancel", label: "Cancel Review", menu: &[], shortcut: None, params: "{}", enabled: always, run: cancel, journal: true },
        CommandSpec {
            id: "review.state",
            label: "Review State",
            menu: &[],
            shortcut: None,
            params: "{}",
            enabled: always,
            run: |s, _| Ok(state_json(s)),
            journal: false,
        },
        CommandSpec { id: "review.flags.list", label: "List AI Flags", menu: &[], shortcut: None, params: "{}", enabled: always, run: list, journal: false },
        CommandSpec {
            id: "review.flags.add",
            label: "Add AI Flag",
            menu: &[],
            shortcut: None,
            params: r#"{"at":ticks (or seconds as a fraction),"on":{"kind":"clip|caption","id":id}?,"kind":str,"check":str,"reason":str?}"#,
            enabled: has_seq,
            run: add,
            journal: true,
        },
        CommandSpec {
            id: "review.flags.set",
            label: "Mark AI Flag",
            menu: &[],
            shortcut: None,
            params: r#"{"id":id,"state":"open|fix|ok"}"#,
            enabled: has_seq,
            run: set,
            journal: true,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo() -> Session {
        let mut s = Session::default();
        s.open_test_fixture().unwrap();
        s
    }

    #[test]
    fn a_session_has_the_version_round_and_notes_written_in_it_carry_it() {
        let mut s = demo();
        assert_eq!(s.execute("review.state", json!({})).unwrap()["active"], false);
        let st = s.execute("review.start", json!({})).unwrap();
        assert_eq!((st["active"].as_bool(), st["round"].as_u64()), (Some(true), Some(1)), "not a version yet: round 1");
        let id = s.execute("revision.add", json!({"text":"Tighter","source":"typed"})).unwrap()["note"].as_u64().unwrap();
        let sketch = s
            .execute("revision.add", json!({"source":"sketch","attachments":[{"kind":"sketch","path":"review/s1.png","board":"whiteboard"}]}))
            .unwrap()["added"]
            .clone();
        assert_eq!(
            (sketch["source"].as_str(), sketch["round"].as_u64(), sketch["attachments"][0]["board"].as_str()),
            (Some("sketch"), Some(1), Some("whiteboard"))
        );
        assert!(s.execute("revision.add", json!({"source":"shouted"})).is_err());
        assert!(s.execute("revision.add", json!({"attachments":[{"kind":"sketch","path":" "}]})).is_err());
        assert_eq!(s.execute("review.state", json!({})).unwrap()["notes"], 2);
        let done = s.execute("review.done", json!({})).unwrap();
        assert_eq!((done["active"].as_bool(), done["finished"].as_str()), (Some(false), Some("done")));
        let n = s.active_sequence().unwrap().notes.iter().find(|n| n.id == id).cloned().unwrap();
        assert_eq!((n.round, n.text.as_str()), (Some(1), "Tighter"), "notes stay after Done");
        assert!(s.execute("review.done", json!({})).is_err(), "nothing under way");
        // Outside a session a note has no round.
        let later = s.execute("revision.add", json!({"text":"Later"})).unwrap()["added"].clone();
        assert!(later.get("round").is_none_or(Value::is_null));

        // A version: the round is its number; Cancel ends without a "done".
        let seq = s.state.active_sequence.unwrap();
        s.edit("v4", |p, _| {
            let it = p.items.get_mut(&seq).unwrap();
            it.metadata.insert("appa.edit".into(), "Ep".into());
            it.metadata.insert("appa.version".into(), "4".into());
            Ok(())
        })
        .unwrap();
        assert_eq!(s.execute("review.start", json!({})).unwrap()["round"], 4);
        assert_eq!(s.execute("review.cancel", json!({})).unwrap()["finished"], "cancelled");
        assert!(!s.review.active);
    }

    #[test]
    fn flags_are_added_listed_and_marked_by_the_user() {
        let mut s = demo();
        let t = s.playhead();
        let clip = {
            let q = s.active_sequence().unwrap();
            q.video_tracks.iter().rev().find_map(|tr| tr.item_at(t)).unwrap().id.0
        };
        let undo = s.history.undo.len();
        let r = s
            .execute(
                "review.flags.add",
                json!({"at":t.0,"on":{"kind":"clip","id":clip},"kind":"Image","check":"Photo: refinery","reason":"Wikimedia photo with no credit on screen."}),
            )
            .unwrap();
        let id = r["flag"].as_u64().unwrap();
        assert_eq!(s.history.undo.len(), undo + 1);
        s.execute("review.flags.add", json!({"at":1.5,"kind":"Number","check":"Map label"})).unwrap();
        let list = s.execute("review.flags.list", json!({})).unwrap();
        let flags = list["flags"].as_array().unwrap();
        assert_eq!((flags.len(), list["open"].as_u64()), (2, Some(2)));
        assert_eq!((flags[0]["kind"].as_str(), flags[0]["state"].as_str(), flags[0]["on"]["kind"].as_str()), (Some("Image"), Some("open"), Some("clip")));
        assert!(flags[0]["bounds"].is_array(), "the clip is on the picture at the flag: its box outlines it");
        assert_eq!(flags[1]["at"].as_i64(), Some(assembly_time::TICKS_PER_SECOND * 3 / 2), "a fraction is seconds");
        s.execute("review.flags.set", json!({"id":id,"state":"fix"})).unwrap();
        assert_eq!(s.active_sequence().unwrap().flags[0].state, FlagState::Fix);
        assert!(s.execute("review.flags.set", json!({"id":id,"state":"maybe"})).is_err());
        assert!(s.execute("review.flags.set", json!({"id":99,"state":"ok"})).is_err());
        assert!(s.execute("review.flags.add", json!({"at":0,"kind":"","check":"x"})).is_err(), "kind is needed");
        assert!(s.execute("review.flags.add", json!({"at":0,"kind":"Name","check":"x","on":{"kind":"clip","id":999_999}})).is_err());
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(s.active_sequence().unwrap().flags[0].state, FlagState::Open);
    }

    #[test]
    fn voice_pieces_become_voice_notes_and_words_said_at_a_drawing_join_it() {
        let mut s = demo();
        let seq = s.state.active_sequence.unwrap();
        s.execute("review.start", json!({})).unwrap();
        let drawn =
            s.execute("revision.add", json!({"mark":{"shape":"circle","points":[[0.1,0.1],[0.3,0.3]]},"text":"Title"})).unwrap()["note"].as_u64().unwrap();
        s.execute("review.done", json!({})).unwrap();
        let t = assembly_time::TICKS_PER_SECOND;
        let found = json!({"status":"ready","notes":[
            {"at":2 * t,"text":"bigger","sequence":seq.0,"mark_id":drawn},
            {"at":5 * t,"duration":t,"text":"Cut this pause.","sequence":seq.0},
            {"at":1,"text":"other sequence","sequence":seq.0 + 999}],
            "merges":[{"mark_id":drawn,"sequence":seq.0,"notes":[0],"text":"Title bigger"}]});
        let (added, joined) = apply_voice(&mut s, seq, 1, &found);
        assert_eq!((added.len(), joined), (1, vec![drawn]));
        let q = s.active_sequence().unwrap();
        let d = q.notes.iter().find(|n| n.id == drawn).unwrap();
        assert_eq!((d.text.as_str(), d.source), ("Title bigger", assembly_project::NoteSource::Typed), "the drawing keeps its source");
        let v = q.notes.iter().find(|n| n.id == added[0]).unwrap();
        assert_eq!(
            (v.text.as_str(), v.source, v.round, v.start, v.duration),
            ("Cut this pause.", assembly_project::NoteSource::Voice, Some(1), Tick(5 * t), Tick(t))
        );
    }
}

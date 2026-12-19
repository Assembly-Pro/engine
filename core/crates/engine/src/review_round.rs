//! Review mode, step 5 "New round" (Assembly Pro app design notes: review-vision-20261120.md): a round is a version
//! of the edit (`appa.version`); the plan that made it writes what changed on it as `appa.reviewChanges` (a JSON array
//! of `{at, end, label, note_ids, item_id, kind, choice, from_version}`, times in ticks of this version). This module
//! reads those changes (`review.round.changes`, `review.round.open`), renders two rounds at the same moment for
//! Compare (`review.round.compare`, [`compare_frames`]), and makes the next round from per-change picks
//! (`review.round.mix`): a copy of the round with some changes taken back from an earlier round.
//!
//! Taking a change back from round K (an earlier version in this round's line):
//! - **Objects** (same timing in both rounds, other properties differ): each differing clip, caption or transition
//!   near the change is replaced by round K's copy (ids are kept across versions, so they match by id).
//! - **A stretch of time** (cuts, trims, added or removed shots): the stretch the change covers is replaced by round
//!   K's stretch on every track, and what follows moves by the difference in length. The stretch grows to whole
//!   objects that differ; something that runs across its edge must line up in both rounds (or be the same in both).
//! - Anything else (a big change, an object that runs across the edge differently, two changes sharing one stretch)
//!   is not offered; the reason says why, from a fixed template.
//!
//! Compare maps a moment of this round to the earlier one by the shortest clip under the playhead (same clip id: the
//! same footage moment), else by the nearest unchanged object before it, else the same time.

use std::collections::{BTreeSet, HashSet};

use assembly_project::{Caption, ItemId, Project, Sequence, TrackItem, Transition};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, has_seq};
use crate::{EngineError, Result, Session};

/// The metadata key the plan writes the round's changes under (on the new version's sequence).
pub const CHANGES_KEY: &str = "appa.reviewChanges";
const MAX_CHANGES: usize = 500;
const MAX_LABEL: usize = 300;
/// Rounds offered per change: this one and the two before it.
const KEEP_DEPTH: usize = 3;
const KINDS: [&str; 4] = ["do", "pick", "ask", "big"];

/// One change of a round, as the plan wrote it.
#[derive(Clone, Debug, PartialEq)]
pub struct RoundChange {
    pub at: Tick,
    pub end: Option<Tick>,
    pub label: String,
    pub note_ids: Vec<u64>,
    /// The plan item it came from (a number or text, kept as given).
    pub item_id: Value,
    /// do | pick | ask | big
    pub kind: String,
    pub choice: Option<String>,
    pub from_version: Option<u32>,
    /// Set on a mixed round: the round this part was taken back from.
    pub kept_from: Option<u32>,
}

impl RoundChange {
    fn window(&self) -> (Tick, Tick) {
        (self.at, self.end.unwrap_or(self.at).max(self.at))
    }

    fn to_json(&self) -> Value {
        let mut v = json!({"at":self.at.0,"end":self.end.map(|e| e.0),"label":self.label,"note_ids":self.note_ids,"item_id":self.item_id,
            "kind":self.kind,"choice":self.choice,"from_version":self.from_version});
        if let Some(k) = self.kept_from {
            v["kept_from"] = json!(k);
        }
        v
    }
}

/// An `item_id` as a comparable key (`3` and `"3"` are the same item).
fn item_key(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().to_string(),
        other => other.to_string(),
    }
}

fn mmss(t: Tick) -> String {
    let s = t.seconds().max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// The changes stored on a sequence, and how many entries were skipped as unreadable. Missing metadata is no
/// changes; text that is not a JSON array counts as one skipped entry.
pub fn parse_changes(raw: Option<&str>) -> (Vec<RoundChange>, usize) {
    let Some(raw) = raw.map(str::trim).filter(|r| !r.is_empty()) else { return (Vec::new(), 0) };
    let Ok(Value::Array(list)) = serde_json::from_str::<Value>(raw) else { return (Vec::new(), 1) };
    let mut out = Vec::new();
    let mut skipped = 0;
    for v in list.iter().take(MAX_CHANGES) {
        match parse_one(v) {
            Some(c) => out.push(c),
            None => skipped += 1,
        }
    }
    skipped += list.len().saturating_sub(MAX_CHANGES);
    out.sort_by_key(|c| c.at);
    (out, skipped)
}

fn tick_of(v: &Value) -> Option<Tick> {
    v.as_i64().or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f.round() as i64)).filter(|t| *t >= 0).map(Tick)
}

fn parse_one(v: &Value) -> Option<RoundChange> {
    let o = v.as_object()?;
    let at = tick_of(o.get("at")?)?;
    let end = o.get("end").and_then(tick_of).filter(|e| *e >= at);
    let label: String = o.get("label").and_then(Value::as_str).unwrap_or_default().trim().chars().take(MAX_LABEL).collect();
    let kind = o.get("kind").and_then(Value::as_str).filter(|k| KINDS.contains(k)).unwrap_or("do").to_string();
    let item_id = o.get("item_id").filter(|v| v.is_u64() || v.is_i64() || v.is_string()).cloned().unwrap_or(Value::Null);
    let choice = match o.get("choice") {
        Some(Value::String(s)) => Some(s.chars().take(MAX_LABEL).collect()),
        Some(n @ Value::Number(_)) => Some(n.to_string()),
        _ => None,
    };
    let version = |k: &str| o.get(k).and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok());
    Some(RoundChange {
        at,
        end,
        label: if label.is_empty() { format!("Change at {}", mmss(at)) } else { label },
        note_ids: o.get("note_ids").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).collect()).unwrap_or_default(),
        item_id,
        kind,
        choice,
        from_version: version("from_version"),
        kept_from: version("kept_from"),
    })
}

/// The changes on sequence `seq`.
pub fn changes_of(p: &Project, seq: ItemId) -> (Vec<RoundChange>, usize) {
    parse_changes(p.item(seq).and_then(|it| it.metadata.get(CHANGES_KEY)).map(String::as_str))
}

// ---- versions

fn version_of(p: &Project, seq: ItemId) -> Option<(String, u32)> {
    let it = p.item(seq)?;
    p.sequence(seq)?;
    let edit = it.metadata.get("appa.edit").filter(|e| !e.trim().is_empty())?.clone();
    Some((edit, it.metadata.get("appa.version")?.parse().ok()?))
}

fn find_version(p: &Project, edit: &str, n: u32) -> Option<ItemId> {
    p.sequences()
        .find(|it| it.metadata.get("appa.edit").map(String::as_str) == Some(edit) && it.metadata.get("appa.version").and_then(|v| v.parse().ok()) == Some(n))
        .map(|it| it.id)
}

/// `seq` and the versions it came from (parent, grandparent...), at most `depth`.
fn lineage(p: &Project, seq: ItemId, depth: usize) -> Vec<(u32, ItemId)> {
    let Some((edit, n)) = version_of(p, seq) else { return Vec::new() };
    let mut out = vec![(n, seq)];
    let mut cur = seq;
    while out.len() < depth {
        let Some(parent) = p.item(cur).and_then(|it| it.metadata.get("appa.versionParent")).and_then(|v| v.parse::<u32>().ok()) else { break };
        let Some(pid) = find_version(p, &edit, parent).filter(|id| out.iter().all(|(_, s)| s != id)) else { break };
        out.push((parent, pid));
        cur = pid;
    }
    out
}

fn sequence_p(s: &Session, cmd: &str, p: &Value, key: &str) -> Result<ItemId> {
    let id = match p.get(key).filter(|v| !v.is_null()) {
        None => s.state.active_sequence.ok_or(EngineError::NoSequence)?,
        Some(v) => ItemId(v.as_u64().ok_or_else(|| bad(cmd, format!("`{key}` must be a sequence id")))?),
    };
    s.project.sequence(id).ok_or_else(|| bad(cmd, format!("{} is not a sequence", id.0)))?;
    Ok(id)
}

// ---- spans: clips, captions and transitions alike

trait Span: Clone + PartialEq {
    fn key(&self) -> u64;
    fn start(&self) -> Tick;
    fn len(&self) -> Tick;
    fn set_start(&mut self, t: Tick);
    fn name(&self) -> String;
    fn end(&self) -> Tick {
        self.start() + self.len()
    }
}

impl Span for TrackItem {
    fn key(&self) -> u64 {
        self.id.0
    }
    fn start(&self) -> Tick {
        self.start
    }
    fn len(&self) -> Tick {
        self.duration
    }
    fn set_start(&mut self, t: Tick) {
        self.start = t;
    }
    fn name(&self) -> String {
        if self.name.trim().is_empty() { "A clip".into() } else { self.name.clone() }
    }
}

impl Span for Caption {
    fn key(&self) -> u64 {
        self.id.0
    }
    fn start(&self) -> Tick {
        self.start
    }
    fn len(&self) -> Tick {
        self.duration
    }
    fn set_start(&mut self, t: Tick) {
        self.start = t;
    }
    fn name(&self) -> String {
        let words: String = self.text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(30).collect();
        format!("Caption \u{201c}{words}\u{201d}")
    }
}

impl Span for Transition {
    fn key(&self) -> u64 {
        self.id.0
    }
    fn start(&self) -> Tick {
        self.start
    }
    fn len(&self) -> Tick {
        self.duration
    }
    fn set_start(&mut self, t: Tick) {
        self.start = t;
    }
    fn name(&self) -> String {
        "A transition".into()
    }
}

/// The same object apart from where it starts.
fn same_but_start<T: Span>(a: &T, b: &T) -> bool {
    let mut a = a.clone();
    a.set_start(b.start());
    a == *b
}

/// Calls `f` on every pair of matching lanes (by kind and position) of two sequences; false when their tracks differ.
fn lanes_match(a: &Sequence, b: &Sequence) -> bool {
    a.video_tracks.len() == b.video_tracks.len() && a.audio_tracks.len() == b.audio_tracks.len() && a.caption_tracks.len() == b.caption_tracks.len()
}

/// A visitor over the matching lanes of two sequences (read-only).
trait LaneVisitor {
    fn lane<T: Span>(&mut self, a: &[T], b: &[T]);
}

fn visit(a: &Sequence, b: &Sequence, v: &mut impl LaneVisitor) {
    for (ta, tb) in a.all_tracks().zip(b.all_tracks()) {
        v.lane(&ta.items, &tb.items);
        v.lane(&ta.transitions, &tb.transitions);
    }
    for (ta, tb) in a.caption_tracks.iter().zip(&b.caption_tracks) {
        v.lane(&ta.captions, &tb.captions);
    }
}

// ---- compare: the earlier round's moment for this round's moment

/// The time in `a` (an earlier round) that shows what `b` shows at `t`: the same footage moment of the shortest
/// video clip under the playhead that `a` also has (by id; the shot, not a background under the whole video), else
/// `t` moved by the offset of the nearest unchanged object before it, else `t`. Clamped to `a`'s length.
pub fn map_time(a: &Sequence, b: &Sequence, t: Tick) -> Tick {
    let len = a.duration();
    let clamp = |x: i64| Tick(x.clamp(0, len.0.max(0)));
    let shot = b
        .video_tracks
        .iter()
        .filter_map(|tb| tb.item_at(t))
        .filter_map(|x| a.video_tracks.iter().find_map(|ta| ta.item(x.id)).map(|y| (x, y)))
        .min_by_key(|(x, _)| x.duration);
    if let Some((x, y)) = shot {
        let speed = |c: &TrackItem| if c.speed.is_finite() && c.speed.abs() > 1e-6 { c.speed.abs() } else { 1.0 };
        let source = x.source_in.0 as f64 + (t.0 - x.start.0) as f64 * speed(x);
        let at = y.start.0 as f64 + (source - y.source_in.0 as f64) / speed(y);
        let at = (at.round() as i64).clamp(y.start.0, (y.end().0 - 1).max(y.start.0));
        return clamp(at);
    }
    clamp(t.0 + anchor_before(a, b, t).unwrap_or(0))
}

/// Offset (a - b) of the unchanged object (same in both apart from its start) that ends last at or before `t`.
fn anchor_before(a: &Sequence, b: &Sequence, t: Tick) -> Option<i64> {
    struct V {
        t: Tick,
        best: Option<(Tick, i64)>,
    }
    impl LaneVisitor for V {
        fn lane<T: Span>(&mut self, a: &[T], b: &[T]) {
            for x in b.iter().filter(|x| x.end() <= self.t && x.len() > Tick::ZERO) {
                if let Some(y) = a.iter().find(|y| y.key() == x.key()).filter(|y| same_but_start(*y, x))
                    && self.best.is_none_or(|(e, _)| x.end() > e)
                {
                    self.best = Some((x.end(), y.start().0 - x.start().0));
                }
            }
        }
    }
    if !lanes_match(a, b) {
        return None;
    }
    let mut v = V { t, best: None };
    visit(a, b, &mut v);
    v.best.map(|(_, off)| off)
}

/// Offset (a - b) of the unchanged object that starts first at or after `t`.
fn anchor_after(a: &Sequence, b: &Sequence, t: Tick) -> Option<i64> {
    struct V {
        t: Tick,
        best: Option<(Tick, i64)>,
    }
    impl LaneVisitor for V {
        fn lane<T: Span>(&mut self, a: &[T], b: &[T]) {
            for x in b.iter().filter(|x| x.start() >= self.t && x.len() > Tick::ZERO) {
                if let Some(y) = a.iter().find(|y| y.key() == x.key()).filter(|y| same_but_start(*y, x))
                    && self.best.is_none_or(|(s, _)| x.start() < s)
                {
                    self.best = Some((x.start(), y.start().0 - x.start().0));
                }
            }
        }
    }
    if !lanes_match(a, b) {
        return None;
    }
    let mut v = V { t, best: None };
    visit(a, b, &mut v);
    v.best.map(|(_, off)| off)
}

fn render(s: &Session, seq: ItemId, at: Tick, w: u32, h: u32) -> Result<assembly_render::Image> {
    let q = s.project.sequence(seq).ok_or(EngineError::NoSequence)?;
    let scale = (w as f32 / q.settings.width.max(1) as f32).min(h as f32 / q.settings.height.max(1) as f32).min(1.0);
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    Ok(assembly_render::render_sequence(&s.project, seq, at, assembly_render::RenderOptions { scale, captions: true, ..Default::default() }, &provider))
}

/// Two rounds at the same moment for Compare: round `a` at the mapped time and round `b` at `at`, fitted in `w` x
/// `h`. Read-only (nothing in the session changes). Returns (a picture, b picture, the time used in `a`).
pub fn compare_frames(s: &Session, a: ItemId, b: ItemId, at: Tick, w: u32, h: u32) -> Result<(assembly_render::Image, assembly_render::Image, Tick)> {
    let (qa, qb) = (s.project.sequence(a).ok_or(EngineError::NoSequence)?, s.project.sequence(b).ok_or(EngineError::NoSequence)?);
    let a_at = map_time(qa, qb, at);
    Ok((render(s, a, a_at, w, h)?, render(s, b, at, w, h)?, a_at))
}

/// Two versions at the same time on one clock (the versions Compare: both play side by side), fitted in `w` x `h`.
/// A version shorter than `at` shows its picture past its end (empty). Read-only.
pub fn frames_at(s: &Session, a: ItemId, b: ItemId, at: Tick, w: u32, h: u32) -> Result<(assembly_render::Image, assembly_render::Image)> {
    Ok((render(s, a, at, w, h)?, render(s, b, at, w, h)?))
}

// ---- taking a change back from an earlier round

/// How one change comes back from an earlier round.
#[derive(Clone, Debug, PartialEq)]
enum Plan {
    /// These objects (by id) take the earlier round's copy, at their place in this round.
    Objects(BTreeSet<u64>),
    /// This round's stretch `b0..b1` becomes the earlier round's `a0..a1`.
    Stretch { b0: Tick, b1: Tick, a0: Tick, a1: Tick },
}

/// Ids of objects in `b` that differ from `a` (missing there, or different apart from the start), with their span
/// and whether `a` has them at the same length.
fn differing(a: &Sequence, b: &Sequence) -> Vec<(u64, Tick, Tick, Option<i64>)> {
    struct V(Vec<(u64, Tick, Tick, Option<i64>)>);
    impl LaneVisitor for V {
        fn lane<T: Span>(&mut self, a: &[T], b: &[T]) {
            for x in b {
                match a.iter().find(|y| y.key() == x.key()) {
                    Some(y) if same_but_start(y, x) => {}
                    // Same length: a property change; the offset says where it sits in `a`.
                    Some(y) if y.len() == x.len() => self.0.push((x.key(), x.start(), x.end(), Some(y.start().0 - x.start().0))),
                    _ => self.0.push((x.key(), x.start(), x.end(), None)),
                }
            }
        }
    }
    let mut v = V(Vec::new());
    visit(a, b, &mut v);
    v.0
}

/// Objects only in `a` (removed by this round), with their span in `a`.
fn only_in_a(a: &Sequence, b: &Sequence) -> Vec<(u64, Tick, Tick)> {
    struct V(Vec<(u64, Tick, Tick)>);
    impl LaneVisitor for V {
        fn lane<T: Span>(&mut self, a: &[T], b: &[T]) {
            let keys: HashSet<u64> = b.iter().map(Span::key).collect();
            self.0.extend(a.iter().filter(|y| !keys.contains(&y.key())).map(|y| (y.key(), y.start(), y.end())));
        }
    }
    let mut v = V(Vec::new());
    visit(a, b, &mut v);
    v.0
}

fn touches(s: Tick, e: Tick, w0: Tick, w1: Tick) -> bool {
    s <= w1 && e >= w0
}

/// Work out how change `ci` of `changes` comes back from `a`, or why it cannot (a fixed-template reason).
fn plan(a: &Sequence, b: &Sequence, changes: &[RoundChange], ci: usize, round: u32, from: u32) -> std::result::Result<Plan, String> {
    let c = changes.get(ci).ok_or_else(|| format!("Round {round} has no such change."))?;
    if c.kind == "big" {
        return Err(format!("A big change reaches the whole video. Open round {from} to go back to it."));
    }
    if !lanes_match(a, b) {
        return Err(format!("Round {from} has a different set of tracks."));
    }
    let (w0, w1) = c.window();
    let diff = differing(a, b);
    let off0 = anchor_before(a, b, w0).unwrap_or(0);
    let off1 = anchor_after(a, b, w1).unwrap_or(a.duration().0 - b.duration().0);
    // An object near several changes belongs to the one it starts closest to.
    let mine = |s: Tick, e: Tick| {
        let dist = |k: &RoundChange| {
            let (k0, k1) = k.window();
            if touches(s, e, k0, k1) { Some((s.0 - k0.0).abs()) } else { None }
        };
        let own = dist(c);
        own.is_some() && changes.iter().enumerate().all(|(j, k)| j == ci || dist(k).is_none_or(|d| own.is_some_and(|o| o <= d)))
    };
    let near: Vec<_> = diff.iter().filter(|d| mine(d.1, d.2)).collect();
    let removed: Vec<_> = only_in_a(a, b).into_iter().filter(|r| touches(r.1, r.2, w0 + Tick(off0), w1 + Tick(off1))).collect();
    // Objects: same length, same place (the timing around them did not change).
    if removed.is_empty() && off0 == off1 && !near.is_empty() && near.iter().all(|d| d.3 == Some(off0)) {
        return Ok(Plan::Objects(near.iter().map(|d| d.0).collect()));
    }
    if near.is_empty() && removed.is_empty() && off0 == off1 {
        return Err(format!("Round {from} looks the same here."));
    }
    // A stretch of time: grow it to whole objects that differ. Objects that reach in from one side (or sit inside)
    // join; one that holds the whole stretch (a music bed) joins only while nothing that differs is inside yet, and
    // then the shortest such object (the trimmed shot, not the bed under it). The earlier round's stretch reaches as
    // far as its own objects that differ (a clip trimmed without a ripple is longer there): this round's stretch
    // grows by the same amount, and both are worked out again.
    let a_diff = differing(b, a);
    let (mut b0, mut b1) = (w0, w1);
    let (mut a0, mut a1) = (w0, w1);
    for _ in 0..16 {
        for _ in 0..64 {
            let holds = |d: &&(u64, Tick, Tick, Option<i64>)| d.1 <= b0 && d.2 >= b1;
            let near: Vec<_> = diff.iter().filter(|d| touches(d.1, d.2, b0, b1)).collect();
            let partial: Vec<_> = near.iter().filter(|d| !holds(d)).collect();
            let grown = if !partial.is_empty() {
                partial.iter().fold((b0, b1), |(s, e), d| (s.min(d.1), e.max(d.2)))
            } else if !near.iter().any(|d| d.1 >= b0 && d.2 <= b1) {
                match near.iter().map(|d| d.2.0 - d.1.0).min() {
                    Some(len) => near.iter().filter(|d| d.2.0 - d.1.0 == len).fold((b0, b1), |(s, e), d| (s.min(d.1), e.max(d.2))),
                    None => (b0, b1),
                }
            } else {
                (b0, b1)
            };
            if grown == (b0, b1) {
                break;
            }
            (b0, b1) = grown;
        }
        (a0, a1) = (b0 + Tick(anchor_before(a, b, b0).unwrap_or(0)), b1 + Tick(anchor_after(a, b, b1).unwrap_or(a.duration().0 - b.duration().0)));
        // (one that holds the whole stretch, like a bed under it, is left to the edge check)
        let one_edge = |d: &&(u64, Tick, Tick, Option<i64>)| !(d.1 < a0 && d.2 > a1);
        let before = a_diff.iter().filter(one_edge).filter(|d| d.1 < a0 && d.2 > a0).map(|d| a0.0 - d.1.0).max().unwrap_or(0);
        let after = a_diff.iter().filter(one_edge).filter(|d| d.1 < a1 && d.2 > a1).map(|d| d.2.0 - a1.0).max().unwrap_or(0);
        if before == 0 && after == 0 {
            break;
        }
        (b0, b1) = (Tick((b0.0 - before).max(0)), b1 + Tick(after));
    }
    if a1 < a0 || a0 < Tick::ZERO {
        return Err(format!("Round {from} has this part in another order."));
    }
    // Another change inside the same stretch would come back with it.
    if let Some(other) = changes.iter().enumerate().find(|(j, k)| {
        *j != ci && k.kind != "big" && {
            let (k0, k1) = k.window();
            k0 < b1 && (k1 > b0 || k0 >= b0)
        }
    }) {
        return Err(format!("It shares its place with the change at {}, so it can't be picked on its own.", mmss(other.1.at)));
    }
    let stretch = Plan::Stretch { b0, b1, a0, a1 };
    // Dry run: every object across an edge must line up.
    let mut dry = b.clone();
    apply_plan(&mut dry, a, &stretch).map_err(|name| format!("{name} runs across the edge of this change differently in round {round}."))?;
    Ok(stretch)
}

/// Replace one lane's stretch (see [`Plan::Stretch`]). Err names the object that does not fit.
fn replace_lane<T: Span>(b: &[T], a: &[T], (b0, b1, a0, a1): (Tick, Tick, Tick, Tick)) -> std::result::Result<Vec<T>, String> {
    let delta = Tick((a1.0 - a0.0) - (b1.0 - b0.0));
    let into_b = |t: Tick| Tick(t.0 - a0.0 + b0.0);
    let mut out: Vec<T> = Vec::new();
    let mut used: HashSet<u64> = HashSet::new();
    for x in b {
        let (s, e) = (x.start(), x.end());
        if e <= b0 && s < b0 || (e <= b0 && x.len() == Tick::ZERO && s < b1) {
            out.push(x.clone());
        } else if s >= b1 {
            let mut x = x.clone();
            x.set_start(s + delta);
            out.push(x);
        } else if s >= b0 && e <= b1 {
            // inside: replaced by the earlier round's stretch
        } else {
            let y = a.iter().find(|y| y.key() == x.key()).ok_or_else(|| x.name())?;
            used.insert(x.key());
            if same_but_start(y, x) {
                // The same in both rounds: this round's copy stays (after the stretch when it starts inside it).
                let mut x = x.clone();
                if s >= b0 {
                    x.set_start(s + delta);
                }
                out.push(x);
                continue;
            }
            let lines_up = (s >= b0 || into_b(y.start()) == s) && (e <= b1 || into_b(y.end()) == e + delta);
            if !lines_up {
                return Err(x.name());
            }
            let mut y = y.clone();
            y.set_start(into_b(y.start()));
            out.push(y);
        }
    }
    for y in a.iter().filter(|y| !used.contains(&y.key())) {
        let (s, e) = (y.start(), y.end());
        let inside = s >= a0 && e <= a1 && (s < a1 || (y.len() == Tick::ZERO && s == a0));
        let across = (s < a0 && e > a0) || (s < a1 && e > a1);
        if across {
            return Err(y.name());
        }
        if inside {
            if out.iter().any(|x| x.key() == y.key()) {
                return Err(y.name());
            }
            let mut y = y.clone();
            y.set_start(into_b(s));
            out.push(y);
        }
    }
    out.sort_by_key(Span::start);
    Ok(out)
}

/// Run a plan on `b` (a copy of this round), taking objects from `a`. Err names an object that does not fit.
fn apply_plan(b: &mut Sequence, a: &Sequence, plan: &Plan) -> std::result::Result<(), String> {
    match plan {
        Plan::Objects(ids) => {
            fn swap<T: Span>(b: &mut [T], a: &[T], ids: &BTreeSet<u64>) {
                for x in b.iter_mut().filter(|x| ids.contains(&x.key())) {
                    if let Some(y) = a.iter().find(|y| y.key() == x.key()) {
                        let at = x.start();
                        *x = y.clone();
                        x.set_start(at);
                    }
                }
            }
            for (tb, ta) in b.video_tracks.iter_mut().chain(b.audio_tracks.iter_mut()).zip(a.all_tracks()) {
                swap(&mut tb.items, &ta.items, ids);
                swap(&mut tb.transitions, &ta.transitions, ids);
            }
            for (tb, ta) in b.caption_tracks.iter_mut().zip(&a.caption_tracks) {
                swap(&mut tb.captions, &ta.captions, ids);
            }
        }
        Plan::Stretch { b0, b1, a0, a1 } => {
            let r = (*b0, *b1, *a0, *a1);
            for (tb, ta) in b.video_tracks.iter_mut().chain(b.audio_tracks.iter_mut()).zip(a.all_tracks()) {
                tb.items = replace_lane(&tb.items, &ta.items, r)?;
                tb.transitions = replace_lane(&tb.transitions, &ta.transitions, r)?;
            }
            for (tb, ta) in b.caption_tracks.iter_mut().zip(&a.caption_tracks) {
                tb.captions = replace_lane(&tb.captions, &ta.captions, r)?;
            }
            let delta = Tick((a1.0 - a0.0) - (b1.0 - b0.0));
            for m in b.markers.iter_mut().filter(|m| m.start >= *b1) {
                m.start += delta;
            }
        }
    }
    Ok(())
}

/// For each change: the rounds it can be kept from (this one first), each `{version, ok, reason?}`.
fn options(p: &Project, seq: ItemId, changes: &[RoundChange]) -> Vec<Vec<Value>> {
    let line = lineage(p, seq, KEEP_DEPTH);
    let Some(b) = p.sequence(seq) else { return Vec::new() };
    let round = line.first().map_or(1, |l| l.0);
    (0..changes.len())
        .map(|ci| {
            line.iter()
                .map(|(v, id)| {
                    if *id == seq {
                        return json!({"version":v,"ok":true});
                    }
                    match p.sequence(*id).map(|a| plan(a, b, changes, ci, round, *v)) {
                        Some(Ok(_)) => json!({"version":v,"ok":true}),
                        Some(Err(reason)) => json!({"version":v,"ok":false,"reason":reason}),
                        None => json!({"version":v,"ok":false,"reason":format!("Round {v} is missing.")}),
                    }
                })
                .collect()
        })
        .collect()
}

fn change_json(c: &RoundChange, index: usize, keep: Option<&Vec<Value>>) -> Value {
    let mut v = c.to_json();
    v["index"] = json!(index);
    v["seconds"] = json!(c.at.seconds());
    v["endSeconds"] = json!(c.end.map(Tick::seconds));
    if let Some(k) = keep {
        v["keep"] = json!(k);
    }
    v
}

/// `review.round.changes {sequence?}`: the round's changes as stored, plus how many entries could not be read.
fn changes_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    let seq = sequence_p(s, "review.round.changes", p, "sequence")?;
    let (list, skipped) = changes_of(&s.project, seq);
    Ok(json!({"sequence":seq.0,"changes":list.iter().enumerate().map(|(i, c)| change_json(c, i, None)).collect::<Vec<_>>(),"skipped":skipped}))
}

/// The round screen's data for `seq`: the rounds of its edit (newest first), its changes with the rounds each can be
/// kept from, and the round to compare with (the one it was made from).
pub fn round_info(p: &Project, seq: ItemId) -> Option<Value> {
    let (edit, n) = version_of(p, seq)?;
    let (list, skipped) = changes_of(p, seq);
    let keep = options(p, seq, &list);
    let line = lineage(p, seq, usize::MAX);
    let mut rounds: Vec<Value> = p
        .sequences()
        .filter(|it| it.metadata.get("appa.edit") == Some(&edit))
        .filter_map(|it| {
            let v: u32 = it.metadata.get("appa.version")?.parse().ok()?;
            let q = it.as_sequence()?;
            let (ch, _) = parse_changes(it.metadata.get(CHANGES_KEY).map(String::as_str));
            let notes: Vec<_> = q.notes.iter().filter(|x| x.round == Some(v)).collect();
            let drawings = notes.iter().filter(|x| x.mark.is_some() || !x.attachments.is_empty()).count();
            let flags = q.flags.iter().filter(|f| f.state != assembly_project::FlagState::Open).count();
            let summary = if it.id == seq {
                format!("{} {} from your review", ch.len(), if ch.len() == 1 { "change" } else { "changes" })
            } else if !notes.is_empty() {
                format!(
                    "Your review: {} {}, {} {}, {} {}",
                    notes.len(),
                    plural(notes.len(), "note"),
                    drawings,
                    plural(drawings, "drawing"),
                    flags,
                    plural(flags, "flag")
                )
            } else {
                it.metadata.get("appa.versionNote").filter(|n| !n.trim().is_empty()).cloned().unwrap_or_else(|| it.name.clone())
            };
            Some(json!({"version":v,"sequence":it.id.0,"name":it.metadata.get("appa.versionName").cloned().unwrap_or_else(|| it.name.clone()),
                "summary":summary,"parent":it.metadata.get("appa.versionParent").and_then(|x| x.parse::<u32>().ok()),
                "changes":ch.len(),"inLine":line.iter().any(|l| l.1 == it.id),"current":it.id == seq}))
        })
        .collect();
    rounds.sort_by_key(|r| std::cmp::Reverse(r["version"].as_u64()));
    let compare = line.get(1).map(|l| l.0);
    Some(json!({"sequence":seq.0,"edit":edit,"round":n,"compareWith":compare,"rounds":rounds,"skipped":skipped,
        "changes":list.iter().enumerate().map(|(i, c)| change_json(c, i, keep.get(i))).collect::<Vec<_>>()}))
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 { word.to_string() } else { format!("{word}s") }
}

/// `review.round.open {sequence?}`: [`round_info`] (read-only; the app shows it).
fn open_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "review.round.open";
    let seq = sequence_p(s, CMD, p, "sequence")?;
    round_info(&s.project, seq).ok_or_else(|| bad(CMD, "this sequence is not a version of an edit, so it has no rounds"))
}

/// `review.round.compare {a, b?, at?, width?, height?, png?}`: the times Compare shows for round `a` (sequence id)
/// beside `b` (default the open one) at `at` (ticks in `b`, default its playhead); with `png: true` also both
/// pictures as PNG data URLs. Read-only.
fn compare_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "review.round.compare";
    let a = ItemId(p.get("a").and_then(Value::as_u64).ok_or_else(|| bad(CMD, "need `a`, the earlier round's sequence id"))?);
    s.project.sequence(a).ok_or_else(|| bad(CMD, format!("{} is not a sequence", a.0)))?;
    let b = sequence_p(s, CMD, p, "b")?;
    let at = p.get("at").and_then(tick_of).unwrap_or_else(|| s.state.playheads.get(&b).copied().unwrap_or_default());
    let dim = |k: &str, d: u32| p.get(k).and_then(Value::as_u64).map_or(d, |v| v.clamp(16, 1920) as u32);
    let (w, h) = (dim("width", 640), dim("height", 360));
    let mut out = json!({"a":a.0,"b":b.0,"at":at.0});
    if p["png"] == true {
        let (ia, ib, a_at) = compare_frames(s, a, b, at, w, h)?;
        let png = |img: assembly_render::Image| -> Result<String> {
            let bytes = assembly_export::encode_still(assembly_export::Format::PngSequence, img.over_black_rgba8(), img.w as u32, img.h as u32)
                .map_err(|e| EngineError::Other(e.to_string()))?;
            Ok(format!("data:image/png;base64,{}", assembly_project::gtemplate::base64_encode(&bytes)))
        };
        out["aAt"] = json!(a_at.0);
        out["aPng"] = json!(png(ia)?);
        out["bPng"] = json!(png(ib)?);
    } else {
        let (qa, qb) = (s.project.sequence(a).ok_or(EngineError::NoSequence)?, s.project.sequence(b).ok_or(EngineError::NoSequence)?);
        out["aAt"] = json!(map_time(qa, qb, at).0);
    }
    Ok(out)
}

/// `review.round.mix {sequence?, keep: [{item_id, version}]}`: the next round, made from this one with the listed
/// changes taken back from the earlier round named (one of the two before it). The round itself stays as it is;
/// the new one is a version (parent: this round) whose `appa.reviewChanges` lists the parts taken back, and it
/// opens in place of this one. One undo step.
fn mix_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "review.round.mix";
    let seq = sequence_p(s, CMD, p, "sequence")?;
    let (edit, n) = version_of(&s.project, seq).ok_or_else(|| bad(CMD, "this sequence is not a version of an edit"))?;
    let (changes, _) = changes_of(&s.project, seq);
    let line = lineage(&s.project, seq, KEEP_DEPTH);
    let keep = p.get("keep").and_then(Value::as_array).ok_or_else(|| bad(CMD, "need `keep`: [{item_id, version}]"))?;
    // (change index, round, its sequence)
    let mut picks: Vec<(usize, u32, ItemId)> = Vec::new();
    for k in keep {
        let key = item_key(k.get("item_id").unwrap_or(&Value::Null));
        let ci = changes.iter().position(|c| item_key(&c.item_id) == key).ok_or_else(|| bad(CMD, format!("round {n} has no change for item {key}")))?;
        let v = k.get("version").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok()).ok_or_else(|| bad(CMD, "each pick needs a `version`"))?;
        let (_, from) = line.iter().find(|l| l.0 == v).copied().ok_or_else(|| bad(CMD, format!("round {v} is not one of the rounds this one came from")))?;
        if from != seq && !picks.iter().any(|p| p.0 == ci) {
            picks.push((ci, v, from));
        }
    }
    if picks.is_empty() {
        return Err(bad(CMD, format!("every part is already from round {n}")));
    }
    let b = s.project.sequence(seq).ok_or(EngineError::NoSequence)?.clone();
    let mut plans = Vec::new();
    for (ci, v, from) in &picks {
        let a = s.project.sequence(*from).ok_or(EngineError::NoSequence)?;
        let c = changes.get(*ci).ok_or(EngineError::NoSequence)?;
        let pl = plan(a, &b, &changes, *ci, n, *v).map_err(|reason| bad(CMD, format!("{}: {reason}", c.label)))?;
        plans.push((c.clone(), *v, *from, pl));
    }
    // Latest first, so a stretch never moves the place of one still to come.
    plans.sort_by_key(|x| std::cmp::Reverse(x.0.at));
    let mut mixed = b.clone();
    let mut done: Vec<(Tick, Tick, i64, RoundChange)> = Vec::new();
    for (c, v, from, pl) in &plans {
        let a = s.project.sequence(*from).ok_or(EngineError::NoSequence)?;
        apply_plan(&mut mixed, a, pl).map_err(|name| bad(CMD, format!("{}: {name} does not fit back", c.label)))?;
        let (start, end, delta) = match pl {
            Plan::Objects(_) => (c.at, c.end.unwrap_or(c.at), 0),
            Plan::Stretch { b0, b1, a0, a1 } => (*b0, *b0 + (*a1 - *a0), (a1.0 - a0.0) - (b1.0 - b0.0)),
        };
        let mut rc = c.clone();
        rc.label = format!("{} (from round {v})", c.label);
        rc.from_version = Some(n);
        rc.kept_from = Some(*v);
        done.push((start, end, delta, rc));
    }
    // Places in the new round: each part moves by the stretches taken back before it.
    done.sort_by_key(|d| d.0);
    let mut shift = 0i64;
    let mut recorded = Vec::new();
    for (start, end, delta, mut rc) in done {
        rc.at = Tick(start.0 + shift);
        rc.end = (end > start).then_some(Tick(end.0 + shift));
        shift += delta;
        recorded.push(rc.to_json());
    }
    let next = s
        .project
        .sequences()
        .filter(|it| it.metadata.get("appa.edit") == Some(&edit))
        .filter_map(|it| it.metadata.get("appa.version")?.parse::<u32>().ok())
        .max()
        .unwrap_or(n)
        .max(n)
        .saturating_add(1);
    let mut rounds: Vec<u32> = picks.iter().map(|p| p.1).collect();
    rounds.sort_unstable();
    rounds.dedup();
    let others = rounds.iter().map(|r| r.to_string()).collect::<Vec<_>>().join(" and ");
    let label = format!("Round {next}: round {n} with {} {} from round {others}", picks.len(), plural(picks.len(), "part"));
    let base = s.project.item(seq).map(|it| it.name.clone()).unwrap_or_default();
    let changes_json = serde_json::to_string(&recorded).unwrap_or_else(|_| "[]".into());
    let copy = s.edit("Make Round", |pr, st| {
        let meta = pr.item(seq).map(|it| it.metadata.clone()).unwrap_or_default();
        let name = format!("{} v{next}", base.trim_end_matches(&format!(" v{n}")));
        let nid = crate::commands::duplicate_item(pr, seq, &name).ok_or(EngineError::NoSequence)?;
        if let Some(it) = pr.items.get_mut(&nid) {
            it.metadata = meta;
            for (k, v) in [
                ("appa.edit", edit.clone()),
                ("appa.version", next.to_string()),
                ("appa.versionParent", n.to_string()),
                ("appa.versionName", label.clone()),
                ("appa.versionNote", label.clone()),
                ("appa.setAside", String::new()),
                (CHANGES_KEY, changes_json.clone()),
            ] {
                it.metadata.insert(k.into(), v);
            }
        }
        if let Some(q) = pr.sequence_mut(nid) {
            let notes = std::mem::take(&mut q.notes);
            let flags = std::mem::take(&mut q.flags);
            *q = mixed.clone();
            q.notes = notes;
            q.flags = flags;
            // Like any new version: it records its own round's changes, not its parent's (revisions.rs version_copy).
            q.changes.clear();
            for t in q.all_tracks_mut() {
                t.sort();
            }
        }
        for open in st.open_sequences.iter_mut().filter(|o| **o == seq) {
            *open = nid;
        }
        if !st.open_sequences.contains(&nid) {
            st.open_sequences.push(nid);
        }
        st.active_sequence = Some(nid);
        let at = st.playheads.get(&seq).copied().unwrap_or_default();
        st.playheads.insert(nid, at);
        st.selection.clear();
        Ok(nid)
    })?;
    Ok(json!({"sequence":copy.0,"from":seq.0,"edit":edit,"version":next,"parent":n,"changes":recorded}))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "review.round.open",
            label: "Open Round",
            menu: &[],
            shortcut: None,
            params: r#"{"sequence":id? (default the open one)} -> rounds, changes with the rounds each can be kept from"#,
            enabled: always,
            run: open_cmd,
            journal: false,
        },
        CommandSpec {
            id: "review.round.changes",
            label: "Round Changes",
            menu: &[],
            shortcut: None,
            params: r#"{"sequence":id?}"#,
            enabled: always,
            run: changes_cmd,
            journal: false,
        },
        CommandSpec {
            id: "review.round.compare",
            label: "Compare Rounds",
            menu: &[],
            shortcut: None,
            params: r#"{"a":id (earlier round),"b":id? (default the open one),"at":ticks? (in b),"width":int?,"height":int?,"png":bool?}"#,
            enabled: always,
            run: compare_cmd,
            journal: false,
        },
        CommandSpec {
            id: "review.round.mix",
            label: "Make Round from Picks",
            menu: &[],
            shortcut: None,
            params: r#"{"sequence":id?,"keep":[{"item_id":id,"version":int}]}"#,
            enabled: has_seq,
            run: mix_cmd,
            journal: true,
        },
    ]
}

#[cfg(test)]
#[path = "review_round_tests.rs"]
mod tests;

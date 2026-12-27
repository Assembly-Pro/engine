//! Versions of one edit, and the commands that tidy them (the version card's menu and Chat use the same ones).
//! A sequence is a version when its metadata names an edit (`appa.edit`) and a number (`appa.version`); the stage,
//! short name, what-changed line, parent and "set aside" flag live beside them, so they save with the project.
//! Sequences without those fields (untagged sequences, older step copies) are not versions. The map and the drawer
//! are ui-egui `panels/edit_versions.rs`.
//!
//! Options: alternatives made from the same version for you to choose between (three looks for one cut). Each is a
//! version of its own (its own `appa.version` number, so review rounds and Chat keep working), tagged with a letter
//! (`appa.option`, "A".."Z") and the same parent. They share one shown number ("v2 A", "v2 B", "v2 C"), and the next
//! version after them is "v3". Make this the main version (`appa.optionPicked` = "1") keeps one and hides the others; its tab
//! then reads "v2".
//!
//! Commands (each one undo step; `version` is the real number, as `version.open.<n>` takes it, default the open one):
//! `editVersion.rename`, `editVersion.hide`, `editVersion.show`, `editVersion.duplicate`, `editVersion.addOption`,
//! `editVersion.makeMain` and `editVersion.options` (a set of options made from one version, each optionally with its
//! own edits, "give me 3 looks").

use assembly_project::{ItemId, Project};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, has_seq, str_p};
use crate::{Result, Session};

pub const STAGES: [&str; 3] = ["Rough cut", "Graphics", "Final touches"];
/// Most options one `editVersion.options` call makes.
const MAX_OPTIONS: usize = 8;
/// Longest version name.
const MAX_NAME: usize = 120;

#[derive(Clone, Debug, PartialEq)]
pub struct Version {
    pub seq: ItemId,
    pub number: u32,
    pub stage: String,
    pub name: String,
    pub note: String,
    pub parent: Option<u32>,
    pub set_aside: bool,
    /// The option letter ("A".."Z"), empty when the version is not one of a set of options.
    pub option: String,
    /// This option was picked from its set.
    pub picked: bool,
    /// What the map, the drawer and Chat call it: "v3", or "v2 B" for an option.
    pub label: String,
    /// What its timeline tab calls it: the label, or "v2" for the picked option.
    pub tab: String,
    /// "milestone" (a main card on the map) or "direction" (a real alternative that branches from its milestone).
    /// From `appa.tier`; without it, options are directions and every other version is a milestone.
    pub tier: String,
}

impl Version {
    /// The versions this option shares its shown number with (itself included); empty when it is not an option.
    pub fn set<'a>(&self, vs: &'a [Version]) -> Vec<&'a Version> {
        if self.option.is_empty() {
            return Vec::new();
        }
        vs.iter().filter(|x| !x.option.is_empty() && x.parent == self.parent).collect()
    }
}

/// The shown numbers: each version keeps its own number, except that a set of options (same parent, each with a
/// letter) shares the first one's, and every version after a set moves down by the set's extra members. Without
/// options every version shows its own number (gaps included), as before.
pub fn number_labels(vs: &mut [Version]) {
    let mut extra = 0u32;
    let mut sets: Vec<(Option<u32>, u32)> = Vec::new();
    for v in vs.iter_mut() {
        let n = match sets.iter().find(|(p, _)| !v.option.is_empty() && *p == v.parent) {
            Some((_, n)) => {
                extra = extra.saturating_add(1);
                *n
            }
            None => {
                let n = v.number.saturating_sub(extra).max(1);
                if !v.option.is_empty() {
                    sets.push((v.parent, n));
                }
                n
            }
        };
        v.label = if v.option.is_empty() { format!("v{n}") } else { format!("v{n} {}", v.option) };
        v.tab = if v.picked { format!("v{n}") } else { v.label.clone() };
    }
}

/// The version's tier (`appa.tier`): a milestone (rough cut done, captions done, a new run) or a direction (a real
/// alternative to compare). Small fixes are not versions: they are listed in `appa.fixes` on the open version.
pub const TIER: &str = "appa.tier";
pub const MILESTONE: &str = "milestone";
pub const DIRECTION: &str = "direction";
/// The fixes applied to a version since it was made (lane contract 2026-11-30): a JSON list of
/// `{at, label, undo_step}`, newest last. `at` is where on the timeline the fix is (seconds).
pub const FIXES: &str = "appa.fixes";
/// The stretch an option or direction was made for, "start-end" in seconds: opening it jumps there.
pub const RANGE: &str = "appa.range";

/// One fix in a version's history.
#[derive(Clone, Debug, PartialEq)]
pub struct Fix {
    /// Where on the timeline (seconds), when known.
    pub at: Option<f64>,
    pub label: String,
}

/// The fixes applied to `seq` since it was made (`appa.fixes`), oldest first. A damaged list reads as none.
pub fn fixes(p: &Project, seq: ItemId) -> Vec<Fix> {
    let Some(raw) = p.item(seq).and_then(|it| it.metadata.get(FIXES)) else { return Vec::new() };
    let list: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
    let num = |v: &Value| v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).filter(|x: &f64| x.is_finite() && *x >= 0.0);
    list.iter()
        .map(|f| {
            // Timeline position: the note's range start (review_plan::record_fix writes `at` as Unix ms, `range` as
            // [start, end] seconds); older/hand lists may give `start`/`time`, or a small `at` in seconds.
            let at = f["range"].get(0).and_then(num).or_else(|| num(&f["start"])).or_else(|| num(&f["time"])).or_else(|| num(&f["at"]).filter(|x| *x < 1.0e9));
            let label = f["label"].as_str().or_else(|| f.as_str()).unwrap_or("Fix").trim().to_string();
            Fix { at, label: if label.is_empty() { "Fix".into() } else { label } }
        })
        .collect()
}

/// The stretch `seq` was made for (`appa.range`, "start-end" seconds), if any.
pub fn range_of(p: &Project, seq: ItemId) -> Option<(f64, f64)> {
    let raw = p.item(seq)?.metadata.get(RANGE)?;
    let (a, b) = raw.split_once('-')?;
    let (a, b): (f64, f64) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
    (a.is_finite() && b.is_finite() && a >= 0.0 && b >= a).then_some((a, b))
}

/// `range` params ({start, end} seconds, or `start` / `end` at the top level) as `appa.range`'s text.
fn range_param(p: &Value) -> Option<String> {
    let r = p.get("range").unwrap_or(p);
    let (a, b) = (r.get("start")?.as_f64()?, r.get("end")?.as_f64()?);
    (a.is_finite() && b.is_finite() && a >= 0.0 && b > a).then(|| format!("{a:.3}-{b:.3}"))
}

/// The edit a sequence is a version of.
pub fn edit_of(p: &Project, seq: ItemId) -> Option<String> {
    let it = p.item(seq)?;
    p.sequence(seq)?;
    it.metadata.get("appa.version")?.parse::<u32>().ok()?;
    it.metadata.get("appa.edit").filter(|e| !e.trim().is_empty()).cloned()
}

/// Every version of `edit`, oldest first.
pub fn versions(p: &Project, edit: &str) -> Vec<Version> {
    let mut out: Vec<Version> = p
        .items
        .values()
        .filter(|it| p.sequence(it.id).is_some() && it.metadata.get("appa.edit").map(String::as_str) == Some(edit))
        .filter_map(|it| {
            let m = &it.metadata;
            let text = |k: &str| m.get(k).cloned().unwrap_or_default();
            Some(Version {
                seq: it.id,
                number: m.get("appa.version")?.parse().ok()?,
                stage: text("appa.stage"),
                name: m.get("appa.versionName").cloned().unwrap_or_else(|| it.name.clone()),
                note: text("appa.versionNote"),
                parent: m.get("appa.versionParent").and_then(|v| v.parse().ok()),
                set_aside: m.get("appa.setAside").is_some_and(|v| v == "1"),
                option: m
                    .get("appa.option")
                    .map(|o| o.trim().to_ascii_uppercase())
                    .filter(|o| o.len() == 1 && o.chars().all(|c| c.is_ascii_uppercase()))
                    .unwrap_or_default(),
                picked: m.get("appa.optionPicked").is_some_and(|v| v == "1"),
                label: String::new(),
                tab: String::new(),
                tier: match m.get(TIER).map(String::as_str) {
                    Some(t @ (MILESTONE | DIRECTION)) => t.to_string(),
                    _ if m.get("appa.option").is_some_and(|o| !o.trim().is_empty()) => DIRECTION.into(),
                    _ => MILESTONE.into(),
                },
            })
        })
        .collect();
    out.sort_by_key(|v| v.number);
    number_labels(&mut out);
    out
}

/// What Review calls round `n` of the open sequence's edit: the version's label without the "v" ("4", or "10 B" for
/// an option), so a round matches its version on the map. A round still being made (`n` past every version) counts
/// on from the last shown number. Without options this is `n`.
pub fn round_name(p: &Project, active: Option<ItemId>, n: u32) -> String {
    let Some(edit) = active.and_then(|id| edit_of(p, id)) else { return n.to_string() };
    let vs = versions(p, &edit);
    if let Some(v) = vs.iter().find(|v| v.number == n) {
        return v.label.trim_start_matches('v').to_string();
    }
    match vs.last() {
        Some(last) if n > last.number => {
            let shown: u32 = last.label.trim_start_matches('v').split(' ').next().and_then(|x| x.parse().ok()).unwrap_or(last.number);
            shown.saturating_add(n - last.number).to_string()
        }
        _ => n.to_string(),
    }
}

/// Version `seq` with its labels ("v3", "v2 B"), None when it is not a version.
pub fn version_of(p: &Project, seq: ItemId) -> Option<Version> {
    let edit = edit_of(p, seq)?;
    versions(p, &edit).into_iter().find(|v| v.seq == seq)
}

/// Every edit in the project, by name.
pub fn edits(p: &Project) -> Vec<String> {
    let mut out: Vec<String> = p.items.keys().filter_map(|id| edit_of(p, *id)).collect();
    out.sort();
    out.dedup();
    out
}

/// The number the next version of `edit` takes: one past the highest.
pub fn next_number(p: &Project, edit: &str) -> u32 {
    versions(p, edit).iter().map(|v| v.number).max().unwrap_or(0).saturating_add(1)
}

/// What a new version is: its number, parent, stage, name, note and option letter.
pub struct NewVersion<'a> {
    pub edit: &'a str,
    pub number: u32,
    pub parent: Option<u32>,
    pub stage: &'a str,
    pub name: &'a str,
    pub note: &'a str,
    pub option: &'a str,
}

/// Tag `seq` as a new version: its version fields are replaced (any other `appa.*` field it copied, such as a
/// review round's changes or a workflow's identity, is dropped) and its project name becomes "<edit> <label>"
/// ("Demo v11 A"). The round changes recorded on the sequence belong to the version it came from, so they go.
pub fn tag_new(p: &mut Project, seq: ItemId, v: &NewVersion) {
    if let Some(it) = p.items.get_mut(&seq) {
        it.metadata.retain(|k, _| !k.starts_with("appa."));
        for (k, val) in [
            ("appa.edit", v.edit.to_string()),
            ("appa.version", v.number.to_string()),
            ("appa.versionParent", v.parent.map(|n| n.to_string()).unwrap_or_default()),
            ("appa.stage", v.stage.to_string()),
            ("appa.versionName", v.name.to_string()),
            ("appa.versionNote", v.note.to_string()),
            ("appa.option", v.option.to_string()),
        ] {
            if !val.is_empty() {
                it.metadata.insert(k.into(), val);
            }
        }
    }
    if let Some(q) = p.sequence_mut(seq) {
        q.changes.clear();
    }
    let label = version_of(p, seq).map(|x| x.label).unwrap_or_else(|| format!("v{}", v.number));
    if let Some(it) = p.items.get_mut(&seq) {
        it.name = format!("{} {label}", v.edit);
    }
}

/// The version the drawer's "Compared with" list picked for `seq` (its number), saved with the project.
const COMPARED_WITH: &str = "appa.comparedWith";

/// The version number picked in `seq`'s "Compared with" list, if any. The drawer falls back to the version it was
/// made from when that number is no longer another version of the edit (deleted, or the version itself).
pub fn compared_with(p: &Project, seq: ItemId) -> Option<u32> {
    p.item(seq)?.metadata.get(COMPARED_WITH)?.parse().ok()
}

/// Save the "Compared with" pick (`None` clears it). A view choice, not an edit: no undo step, but the project is
/// changed so it saves. A new version does not inherit it (`tag_new` drops every `appa.*` field).
pub fn set_compared_with(s: &mut Session, seq: ItemId, number: Option<u32>) {
    if compared_with(&s.project, seq) == number {
        return;
    }
    let Some(it) = std::sync::Arc::make_mut(&mut s.project).items.get_mut(&seq) else { return };
    match number {
        Some(n) => it.metadata.insert(COMPARED_WITH.into(), n.to_string()),
        None => it.metadata.remove(COMPARED_WITH),
    };
    s.bump();
}

/// In the editor state: the tab that shows `from` shows `to` instead (one tab per edit), and `to` is the open one.
pub fn swap_tab(st: &mut crate::EditorState, from: ItemId, to: ItemId) {
    st.open_sequences.retain(|id| *id != to);
    match st.open_sequences.iter().position(|id| *id == from) {
        Some(i) => st.open_sequences[i] = to,
        None => st.open_sequences.push(to),
    }
    st.active_sequence = Some(to);
}

/// The open sequence's edit, its versions and the one `version` names (default: the open one).
fn target(s: &Session, cmd: &str, p: &Value) -> Result<(String, Vec<Version>, Version)> {
    let open = s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?;
    let edit = edit_of(&s.project, open).ok_or_else(|| bad(cmd, "the open sequence is not a version of an edit"))?;
    let vs = versions(&s.project, &edit);
    let v = match p.get("version").filter(|v| !v.is_null()) {
        None => vs.iter().find(|v| v.seq == open).cloned(),
        Some(n) => {
            let n = n.as_u64().or_else(|| n.as_str().and_then(|t| t.trim().trim_start_matches(['v', 'V']).parse().ok()));
            let n = n.and_then(|n| u32::try_from(n).ok()).ok_or_else(|| bad(cmd, "`version` is a version number, as version.open.<n> takes it"))?;
            vs.iter().find(|v| v.number == n).cloned()
        }
    }
    .ok_or_else(|| bad(cmd, format!("{edit} has no such version")))?;
    Ok((edit, vs, v))
}

pub(crate) fn label_of(p: &Project, seq: ItemId) -> String {
    version_of(p, seq).map(|v| v.label).unwrap_or_default()
}

/// `editVersion.rename {version?, name}`.
fn rename(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "editVersion.rename";
    let (edit, _, v) = target(s, CMD, p)?;
    let name = str_p(p, "name").map(str::trim).filter(|n| !n.is_empty()).ok_or_else(|| bad(CMD, "need a `name`"))?;
    if name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(bad(CMD, format!("a version name is at most {MAX_NAME} characters on one line")));
    }
    let out = json!({"edit":edit,"version":v.number,"label":v.label,"from":v.name,"name":name,"unchanged":v.name == name});
    if v.name != name {
        s.edit("Rename Version", |pr, _| {
            let it = pr.items.get_mut(&v.seq).ok_or(crate::EngineError::NoSequence)?;
            it.metadata.insert("appa.versionName".into(), name.to_string());
            Ok(())
        })?;
    }
    Ok(out)
}

/// `editVersion.hide` / `editVersion.show {version?}`: dim a dead end on the map, or bring it back. Nothing is deleted.
fn set_hidden(s: &mut Session, p: &Value, hide: bool) -> Result<Value> {
    let cmd = if hide { "editVersion.hide" } else { "editVersion.show" };
    let (edit, _, v) = target(s, cmd, p)?;
    let out = json!({"edit":edit,"version":v.number,"label":v.label,"hidden":hide,"unchanged":v.set_aside == hide});
    if v.set_aside != hide {
        s.edit(if hide { "Hide Version" } else { "Show Version" }, |pr, _| {
            let it = pr.items.get_mut(&v.seq).ok_or(crate::EngineError::NoSequence)?;
            if hide {
                it.metadata.insert("appa.setAside".into(), "1".into());
            } else {
                it.metadata.remove("appa.setAside");
            }
            Ok(())
        })?;
    }
    Ok(out)
}

/// A copy of version `v` tagged as `new`; returns the copy.
fn copy_version(pr: &mut Project, v: &Version, new: &NewVersion) -> Result<ItemId> {
    let copy = crate::commands::duplicate_item(pr, v.seq, &v.name).ok_or(crate::EngineError::NoSequence)?;
    tag_new(pr, copy, new);
    Ok(copy)
}

/// `editVersion.duplicate {version?}`: a copy as the newest version, made from this one (a new direction to try).
/// Made from an option, it is the next version, not another option.
/// `tier` ("milestone" / "direction") tags the copy; "Make this a milestone" passes "milestone" (the fixes so far stay
/// in the history of the version it was made from; the copy starts with none). `name` names the copy.
fn duplicate(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "editVersion.duplicate";
    let (edit, _, v) = target(s, CMD, p)?;
    let tier = tier_param(CMD, p)?;
    let next = next_number(&s.project, &edit);
    let name = name_param(CMD, p)?.unwrap_or_else(|| format!("Copy of {}", v.name));
    let new = NewVersion { edit: &edit, number: next, parent: Some(v.number), stage: &v.stage, name: &name, note: "", option: "" };
    let label = if tier == Some(MILESTONE) { "Make a Milestone" } else { "Duplicate Version" };
    let copy = s.edit(label, |pr, _| {
        let copy = copy_version(pr, &v, &new)?;
        if let (Some(t), Some(it)) = (tier, pr.items.get_mut(&copy)) {
            it.metadata.insert(TIER.into(), t.into());
        }
        Ok(copy)
    })?;
    Ok(json!({"edit":edit,"version":next,"label":label_of(&s.project, copy),"from":v.number,"fromLabel":v.label,"sequence":copy.0,"tier":tier}))
}

/// The optional `name` param of a new version.
fn name_param(cmd: &str, p: &Value) -> Result<Option<String>> {
    match str_p(p, "name").map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) if n.chars().count() > MAX_NAME || n.chars().any(char::is_control) => {
            Err(bad(cmd, format!("a version name is at most {MAX_NAME} characters on one line")))
        }
        n => Ok(n.map(str::to_string)),
    }
}

/// The optional `tier` param: "milestone" or "direction".
fn tier_param(cmd: &str, p: &Value) -> Result<Option<&'static str>> {
    match str_p(p, "tier").map(|t| t.trim().to_ascii_lowercase()) {
        None => Ok(None),
        Some(t) if t == MILESTONE => Ok(Some(MILESTONE)),
        Some(t) if t == DIRECTION => Ok(Some(DIRECTION)),
        Some(_) => Err(bad(cmd, "`tier` is \"milestone\" or \"direction\"")),
    }
}

/// `editVersion.setTier {version?, tier}`: mark a version as a milestone (a main card on the map) or a direction (an
/// alternative that branches from its milestone). One undo step.
fn set_tier(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "editVersion.setTier";
    let (edit, _, v) = target(s, CMD, p)?;
    let tier = tier_param(CMD, p)?.ok_or_else(|| bad(CMD, "need a `tier`: \"milestone\" or \"direction\""))?;
    let out = json!({"edit":edit,"version":v.number,"label":v.label,"tier":tier,"unchanged":v.tier == tier});
    if v.tier != tier {
        s.edit(if tier == MILESTONE { "Mark as Milestone" } else { "Mark as Direction" }, |pr, _| {
            let it = pr.items.get_mut(&v.seq).ok_or(crate::EngineError::NoSequence)?;
            it.metadata.insert(TIER.into(), tier.into());
            Ok(())
        })?;
    }
    Ok(out)
}

/// `editVersion.addOption {version?, name?}`: another option beside this version: a copy made from the same version,
/// with the next free letter. A version that is not an option yet becomes option A.
fn add_option(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "editVersion.addOption";
    let (edit, vs, v) = target(s, CMD, p)?;
    let used: Vec<String> = if v.option.is_empty() { vec!["A".into()] } else { v.set(&vs).iter().map(|x| x.option.clone()).collect() };
    let letter = ('A'..='Z').map(String::from).find(|l| !used.contains(l)).ok_or_else(|| bad(CMD, "this set already has 26 options"))?;
    let next = next_number(&s.project, &edit);
    let name = name_param(CMD, p)?.unwrap_or_else(|| format!("{} (option {letter})", v.name));
    let new = NewVersion { edit: &edit, number: next, parent: v.parent, stage: &v.stage, name: &name, note: "", option: &letter };
    let first = v.option.is_empty();
    let range = range_param(p);
    let copy = s.edit("Add an Option", |pr, _| {
        if first && let Some(it) = pr.items.get_mut(&v.seq) {
            it.metadata.insert("appa.option".into(), "A".into());
        }
        let copy = copy_version(pr, &v, &new)?;
        if let (Some(r), Some(it)) = (&range, pr.items.get_mut(&copy)) {
            it.metadata.insert(RANGE.into(), r.clone());
        }
        Ok(copy)
    })?;
    Ok(
        json!({"edit":edit,"version":next,"label":label_of(&s.project, copy),"from":v.number,"fromLabel":label_of(&s.project, v.seq),"letter":letter,"sequence":copy.0}),
    )
}

/// `editVersion.makeMain {version?}`: pick an option from its set. It is shown and marked picked; the other options
/// are hidden (never deleted; Show brings one back).
fn make_main(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "editVersion.makeMain";
    let (edit, vs, v) = target(s, CMD, p)?;
    if v.option.is_empty() {
        return Err(bad(CMD, format!("{} is not one of a set of options", v.label)));
    }
    let set: Vec<(ItemId, bool, String)> = v.set(&vs).iter().map(|x| (x.seq, x.seq == v.seq, x.label.clone())).collect();
    let others: Vec<String> = set.iter().filter(|x| !x.1).map(|x| x.2.clone()).collect();
    let out = json!({"edit":edit,"version":v.number,"label":v.label,"tab":format!("v{}", v.label.trim_start_matches('v').split(' ').next().unwrap_or("")),"hidden":others,"unchanged":v.picked});
    s.edit("Make This the Main Version", |pr, _| {
        for (seq, chosen, _) in &set {
            if let Some(it) = pr.item_mut(*seq) {
                if *chosen {
                    it.metadata.insert("appa.optionPicked".into(), "1".into());
                    it.metadata.remove("appa.setAside");
                    // Chat's option picked here is no longer waiting for Apply / Cancel
                    it.metadata.remove(crate::chat_option::FOR);
                } else {
                    it.metadata.remove("appa.optionPicked");
                    it.metadata.insert("appa.setAside".into(), "1".into());
                }
            }
        }
        // what was made for Chat's option now belongs to the main version
        crate::chat_option::tidy_made(pr, v.seq);
        Ok(())
    })?;
    Ok(out)
}

/// `editVersion.options {version?, count? | options: [{name?, note?, lines?: [["command.id", {params}], ...]}]}`:
/// several alternatives made from one version, as ONE set of options (same parent, letters A, B, C, after any letters
/// the set has already), never versions in a row. Each option's `lines` (edits Chat may make, checked like
/// `edit.apply`'s) run on that option's copy only; a graphic they change becomes that option's own copy, so the
/// version it was made from and the other options keep their look. One undo step.
fn options(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "editVersion.options";
    let (edit, vs, v) = target(s, CMD, p)?;
    let specs: Vec<Value> = match (p.get("options").and_then(Value::as_array), crate::commands::u64_p(p, "count")) {
        (Some(list), _) => list.clone(),
        (None, Some(n)) => (0..n.min(MAX_OPTIONS as u64 + 1)).map(|_| json!({})).collect(),
        (None, None) => return Err(bad(CMD, "need `options` (one entry per look) or `count`")),
    };
    if specs.is_empty() || specs.len() > MAX_OPTIONS {
        return Err(bad(CMD, format!("make 1 to {MAX_OPTIONS} options at a time")));
    }
    // The set these options join: the options already made from this version.
    let used: Vec<String> = vs.iter().filter(|x| !x.option.is_empty() && x.parent == Some(v.number)).map(|x| x.option.clone()).collect();
    let letters: Vec<String> = ('A'..='Z').map(String::from).filter(|l| !used.contains(l)).take(specs.len()).collect();
    if letters.len() < specs.len() {
        return Err(bad(CMD, "a set has at most 26 options"));
    }
    // Every line is checked on the version it is made from (its clip ids are the copy's too).
    let mut probe = crate::podcast_assistant::snapshot_session(s);
    probe.state.active_sequence = Some(v.seq);
    let mut planned = Vec::new();
    for (i, spec) in specs.iter().enumerate() {
        let text = |k: &str| str_p(spec, k).map(str::trim).unwrap_or("").to_string();
        let (name, note) = (text("name"), text("note"));
        if name.chars().count() > MAX_NAME || note.chars().count() > 4 * MAX_NAME {
            return Err(bad(CMD, format!("option {}: a name is at most {MAX_NAME} characters", i + 1)));
        }
        let mut commands = Vec::new();
        for (n, l) in spec["lines"].as_array().into_iter().flatten().enumerate() {
            let (id, params) =
                crate::edit_apply::line(l).ok_or_else(|| bad(CMD, format!("option {} line {}: expected [\"command.id\", {{params}}]", i + 1, n + 1)))?;
            if id.starts_with("editVersion.") || id == crate::edit_apply::APPLY {
                return Err(bad(CMD, format!("option {} line {}: `{id}` cannot be part of an option's edits", i + 1, n + 1)));
            }
            commands.push(json!({"id":id,"params":params}));
        }
        let checked = crate::revisions::check_commands(&probe, CMD, &commands)?;
        planned.push((name, note, checked, range_param(spec).or_else(|| range_param(p))));
    }
    let first = next_number(&s.project, &edit);
    let mut work = crate::podcast_assistant::snapshot_session(s);
    let mut made = Vec::new();
    for (i, ((name, note, commands, range), letter)) in planned.iter().zip(&letters).enumerate() {
        let number = first.saturating_add(i as u32);
        let name = if name.is_empty() { format!("{} (option {letter})", v.name) } else { name.clone() };
        let new = NewVersion { edit: &edit, number, parent: Some(v.number), stage: &v.stage, name: &name, note, option: letter };
        let copy = work.edit("Make Options", |pr, _| {
            let copy = copy_version(pr, &v, &new)?;
            if let (Some(r), Some(it)) = (range, pr.items.get_mut(&copy)) {
                it.metadata.insert(RANGE.into(), r.clone());
            }
            Ok(copy)
        })?;
        if !commands.is_empty() {
            let base = work.project.clone();
            work.state.active_sequence = Some(copy);
            crate::revisions::run_all(&mut work, commands).map_err(|e| bad(CMD, format!("option {letter}: an edit did not run: {e}")))?;
            let mut project = (*work.project).clone();
            crate::revisions::own_graphics(&base, &mut project, copy, number);
            work.edit("Make Options", |pr, _| {
                *pr = project;
                Ok(())
            })?;
        }
        made.push((copy, number, name));
    }
    let project = (*work.project).clone();
    s.edit("Make Options", |pr, _| {
        *pr = project;
        Ok(())
    })?;
    let list: Vec<Value> =
        made.iter().map(|(copy, number, name)| json!({"version":number,"label":label_of(&s.project, *copy),"name":name,"sequence":copy.0})).collect();
    Ok(json!({"edit":edit,"from":v.number,"fromLabel":v.label,"options":list}))
}

pub fn commands() -> Vec<CommandSpec> {
    macro_rules! spec {
        ($id:literal, $label:literal, $params:literal, $run:expr) => {
            CommandSpec { id: $id, label: $label, menu: &[], shortcut: None, params: $params, enabled: has_seq, run: $run, journal: true }
        };
    }
    vec![
        spec!("editVersion.rename", "Rename Version", r#"{"version":int? (default: the open one),"name":str}"#, rename),
        spec!("editVersion.hide", "Hide Version", r#"{"version":int?}"#, |s, p| set_hidden(s, p, true)),
        spec!("editVersion.show", "Show Hidden Version", r#"{"version":int?}"#, |s, p| set_hidden(s, p, false)),
        spec!(
            "editVersion.duplicate",
            "Duplicate Version",
            r#"{"version":int?,"tier":"milestone"|"direction"? (a milestone = a stable point; small fixes are not versions),"name":str?}"#,
            duplicate
        ),
        spec!("editVersion.setTier", "Mark Version as Milestone or Direction", r#"{"version":int?,"tier":"milestone"|"direction"}"#, set_tier),
        spec!(
            "editVersion.addOption",
            "Add an Option",
            r#"{"version":int?,"name":str?,"range":{"start":sec,"end":sec}? (the stretch it was made for)}"#,
            add_option
        ),
        spec!("editVersion.makeMain", "Make This the Main Version", r#"{"version":int? (an option)}"#, make_main),
        spec!(
            "editVersion.options",
            "Make Options",
            r#"{"version":int? (made from; default the open one),"options":[{"name":str?,"note":str?,"lines":[["command.id",{params}]]?,"range":{"start":sec,"end":sec}?}] (one per look, at most 8) | "count":int,"range":{"start":sec,"end":sec}? (the stretch they were made for; opening one jumps there)}"#,
            options
        ),
    ]
}

#[cfg(test)]
#[path = "edit_versions_tests.rs"]
mod tests;

//! Mix and match versions of one edit (prototype, the simplest case): a new version with one version's picture cut
//! (V1 and the sound under it, plus its captions) and another version's graphics (every video track above V1).
//! Design: Assembly Pro app design notes: mix-and-match-design-20261127.md.
//!
//! The new version is the next version of the edit, made from the version whose cut it uses (`appa.versionParent`),
//! and its note lists the recipe. Graphics keep their times. A graphic that runs past the end of the new cut, or now
//! sits over a different shot than in the version it came from, is named in the note; nothing is dropped. One undo
//! step. ui-egui `edit_versions.rs` reads the same `appa.*` fields and offers this as a card's "Mix with…".

use assembly_project::{ClipId, ItemId, Project, Sequence, TrackId, TrackItem};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, str_p, u64_p};
use crate::{Result, Session};

const CMD: &str = "version.mix";
/// At most this many graphics are named in the note per list; the rest are counted.
const NAMED: usize = 12;

/// A version of an edit: (edit, number, label). The label is "v<number>", or "v<number> <letter>" for an option,
/// unless the caller passes the label it shows (the map's "v10 C").
fn version(p: &Project, seq: ItemId, label: Option<String>) -> Result<(String, u32, String)> {
    let it = p.item(seq).filter(|_| p.sequence(seq).is_some()).ok_or_else(|| bad(CMD, format!("{} is not a sequence", seq.0)))?;
    let edit = it.metadata.get("appa.edit").filter(|e| !e.trim().is_empty()).cloned();
    let number = it.metadata.get("appa.version").and_then(|v| v.parse::<u32>().ok());
    let (Some(edit), Some(number)) = (edit, number) else {
        return Err(bad(CMD, format!("\u{201c}{}\u{201d} is not a version of an edit", it.name)));
    };
    let option = it.metadata.get("appa.option").map(|o| o.trim().to_ascii_uppercase()).filter(|o| o.len() == 1).unwrap_or_default();
    let fallback = if option.is_empty() { format!("v{number}") } else { format!("v{number} {option}") };
    let label = label.map(|l| l.trim().chars().take(40).collect::<String>()).filter(|l| !l.is_empty()).unwrap_or(fallback);
    Ok((edit, number, label))
}

/// The end of the picture cut: the last frame of V1 or of the sound.
fn cut_end(q: &Sequence) -> Tick {
    q.video_tracks.first().into_iter().chain(&q.audio_tracks).flat_map(|t| &t.items).map(end).max().unwrap_or(Tick::ZERO)
}

fn end(c: &TrackItem) -> Tick {
    Tick(c.start.0.saturating_add(c.duration.0))
}

/// What is under time `t` on V1: the footage and where in it (None for a gap). The source time is exact for
/// normal-speed shots; a speed-changed shot counts by its footage only.
fn shot_at(q: &Sequence, t: Tick) -> Option<(ItemId, Option<Tick>)> {
    let c = q.video_tracks.first()?.items.iter().find(|c| c.enabled && c.start <= t && t < end(c))?;
    let at = (c.speed == 1.0 && !c.reverse).then(|| Tick(c.source_in.0.saturating_add(t.0.saturating_sub(c.start.0))));
    Some((c.item, at))
}

/// The same shot: the same footage, and (when both are known) within a second of the same moment in it.
fn same_shot(a: Option<(ItemId, Option<Tick>)>, b: Option<(ItemId, Option<Tick>)>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some((x, Some(tx))), Some((y, Some(ty)))) => x == y && (tx.0.saturating_sub(ty.0)).unsigned_abs() <= assembly_time::TICKS_PER_SECOND.unsigned_abs(),
        (Some((x, _)), Some((y, _))) => x == y,
        _ => false,
    }
}

fn mmss(t: Tick) -> String {
    let s = t.0.max(0) / assembly_time::TICKS_PER_SECOND;
    format!("{}:{:02}", s / 60, s % 60)
}

fn names(list: &[String]) -> String {
    let mut out = list.iter().take(NAMED).cloned().collect::<Vec<_>>().join(", ");
    if list.len() > NAMED {
        out.push_str(&format!(" and {} more", list.len() - NAMED));
    }
    out
}

/// `version.mix {cut, graphics, cutLabel?, graphicsLabel?}`.
fn mix(s: &mut Session, p: &Value) -> Result<Value> {
    let cut = ItemId(u64_p(p, "cut").ok_or_else(|| bad(CMD, "need `cut`: the version whose picture cut to use"))?);
    let graphics = ItemId(u64_p(p, "graphics").ok_or_else(|| bad(CMD, "need `graphics`: the version whose graphics to use"))?);
    if cut == graphics {
        return Err(bad(CMD, "pick two different versions"));
    }
    let (edit, number, cut_label) = version(&s.project, cut, str_p(p, "cutLabel").map(str::to_owned))?;
    let (g_edit, g_number, g_label) = version(&s.project, graphics, str_p(p, "graphicsLabel").map(str::to_owned))?;
    if g_edit != edit {
        return Err(bad(CMD, format!("{g_label} is a version of \u{201c}{g_edit}\u{201d}, not of \u{201c}{edit}\u{201d}")));
    }
    let next = s
        .project
        .items
        .values()
        .filter(|it| it.metadata.get("appa.edit") == Some(&edit) && it.as_sequence().is_some())
        .filter_map(|it| it.metadata.get("appa.version")?.parse::<u32>().ok())
        .max()
        .unwrap_or(number)
        .saturating_add(1);
    let name = format!("{cut_label} cut + {g_label} graphics");
    let made = s.edit("Mix Versions", |pr, _| {
        let a = pr.sequence(cut).cloned().ok_or_else(|| bad(CMD, "the cut's version is gone"))?;
        let b = pr.sequence(graphics).cloned().ok_or_else(|| bad(CMD, "the graphics' version is gone"))?;
        let meta = pr.item(cut).map(|it| it.metadata.clone()).unwrap_or_default();
        let copy = crate::commands::duplicate_item(pr, cut, &format!("{edit} \u{2014} {name}")).ok_or_else(|| bad(CMD, "could not copy the cut"))?;
        // B's graphics tracks with new ids, so they never share an id, link or group with A's shots and sound
        let mut tracks = b.video_tracks.iter().skip(1).cloned().collect::<Vec<_>>();
        for t in &mut tracks {
            t.id = TrackId(pr.alloc_id());
            let mut ids = Vec::new();
            for c in &mut t.items {
                let new = ClipId(pr.alloc_id());
                ids.push((c.id, new));
                c.id = new;
                c.link = None;
                c.group = None;
            }
            for tr in &mut t.transitions {
                tr.id = assembly_project::TransitionId(pr.alloc_id());
                let map = |c: Option<ClipId>| c.and_then(|c| ids.iter().find(|(old, _)| *old == c).map(|(_, n)| *n));
                (tr.from, tr.to) = (map(tr.from), map(tr.to));
            }
        }
        let len = cut_end(&a);
        let (mut past, mut moved) = (Vec::new(), Vec::new());
        for c in tracks.iter().flat_map(|t| &t.items) {
            if end(c) > len {
                past.push(format!("{} ({})", c.name, mmss(c.start)));
            } else if !same_shot(shot_at(&a, c.start), shot_at(&b, c.start)) {
                moved.push(format!("{} ({})", c.name, mmss(c.start)));
            }
        }
        let count = tracks.iter().map(|t| t.items.len()).sum::<usize>();
        let q = pr.sequence_mut(copy).ok_or_else(|| bad(CMD, "could not copy the cut"))?;
        q.video_tracks.truncate(1);
        q.video_tracks.extend(tracks);
        q.changes.clear();
        // timeline stacks only point at clips; forget the ones that left with A's graphics
        let kept: Vec<ClipId> = q.all_tracks().flat_map(|t| t.items.iter().map(|c| c.id)).collect();
        for st in &mut q.stacks {
            st.children.retain(|m| !matches!(m, assembly_project::StackMember::Clip(c) if !kept.contains(c)));
        }
        let mut note = format!("Mix: the cut from {cut_label}, the graphics from {g_label} ({count} graphics, same times).");
        if count == 0 {
            note.push_str(&format!(" {g_label} has no graphics."));
        }
        if !past.is_empty() {
            note.push_str(&format!(" Check: {} run past the end of the cut ({}): {}.", past.len(), mmss(len), names(&past)));
        }
        if !moved.is_empty() {
            note.push_str(&format!(" Check: {} now sit over a different shot than in {g_label}: {}.", moved.len(), names(&moved)));
        }
        let it = pr.items.get_mut(&copy).ok_or_else(|| bad(CMD, "could not copy the cut"))?;
        it.metadata = meta;
        for k in ["appa.option", "appa.optionPicked", "appa.setAside", crate::review_round::CHANGES_KEY] {
            it.metadata.remove(k);
        }
        for (k, v) in [
            ("appa.edit", edit.clone()),
            ("appa.version", next.to_string()),
            ("appa.versionParent", number.to_string()),
            ("appa.versionName", name.clone()),
            ("appa.versionNote", note.clone()),
            ("appa.versionGoal", format!("Use the cut from {cut_label} with the graphics from {g_label}")),
            ("appa.mixCut", number.to_string()),
            ("appa.mixGraphics", g_number.to_string()),
        ] {
            it.metadata.insert(k.into(), v);
        }
        Ok((copy, count, past, moved, note))
    })?;
    let (copy, count, past, moved, note) = made;
    Ok(json!({"sequence":copy.0,"edit":edit,"version":next,"parent":number,"name":name,"note":note,"graphics":count,"pastEnd":past,"overDifferentShot":moved}))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "Mix Versions",
        menu: &[],
        shortcut: None,
        params: r#"{"cut":item (the version whose picture cut, sound and captions to use),"graphics":item (the version whose graphics tracks, above V1, to use),"cutLabel":str?,"graphicsLabel":str? (how the version map names them, for the note)}"#,
        enabled: always,
        run: mix,
        journal: true,
    }]
}

//! Chat's option (2026-11-27, lane 2).
//!
//! **Chat's option.** With Approval at "each" or "big", Chat's timeline changes do not land on the version the user is
//! on. The first one makes a side option of it ([`ensure`]): the user's version becomes option "A" of a set and Chat's
//! copy the next letter, with the same clip ids (a duplicate keeps them), so "this clip" means the same clip in both.
//! Chat's commands run on the option ([`run_in`]: the active sequence is swapped to it for the call and put back), so
//! the user's timeline, playhead and selection never move while they keep editing. A graphic Chat changes that
//! another sequence also uses is copied for the option first, so the user's version keeps its look.
//! [`apply`] (one undo step) puts Chat's changes into the user's version and removes the option, combining what the
//! user changed meanwhile clip by clip ([`merge`]; where both changed the same thing Chat's wins and is reported);
//! when they cannot be combined it makes the option the main version instead (the user's version stays, hidden).
//! [`cancel`] (one undo step) removes the option and what was made only for it.
//!
//! Version metadata is ui-egui `panels/edit_versions.rs`'s (`appa.edit`, `appa.version`, `appa.versionParent`,
//! `appa.option`, `appa.optionPicked`, `appa.setAside`); this module adds [`FOR`], [`TAGGED`] and [`MADE`].
//!
//! Chat's version commands (rename, hide, show, duplicate, add an option, make this the main version, a set of looks) are
//! `edit_versions.rs`'s `editVersion.*` (versions lane, 2026-11-27); this module keeps only Chat's option.
use crate::commands::bad;
use crate::{EngineError, Result, Session};
use assembly_project::{ItemId, Project, Sequence};
use serde_json::{Map, Value, json};
use std::sync::Arc;

/// On Chat's option: the item id of the version it was made from (the user's).
pub const FOR: &str = "appa.chatFor";
/// On the user's version: Chat's option gave it its letter "A" (taken off again on Apply / Cancel).
pub const TAGGED: &str = "appa.chatTagged";
/// On a project item made only for Chat's option (a graphic copy, a new graphic): the option's item id.
pub const MADE: &str = "appa.chatMade";

const CMD: &str = "version";

fn tag<'a>(p: &'a Project, id: ItemId, key: &str) -> Option<&'a str> {
    p.item(id)?.metadata.get(key).map(String::as_str)
}

fn number(p: &Project, id: ItemId) -> Option<u32> {
    tag(p, id, "appa.version")?.parse().ok()
}

/// The edit a sequence is a version of (ui-egui `edit_versions::edit_of`).
pub fn edit_of(p: &Project, id: ItemId) -> Option<String> {
    p.sequence(id)?;
    number(p, id)?;
    tag(p, id, "appa.edit").filter(|e| !e.trim().is_empty()).map(str::to_owned)
}

fn letter(p: &Project, id: ItemId) -> String {
    tag(p, id, "appa.option").map(|o| o.trim().to_ascii_uppercase()).filter(|o| o.len() == 1 && o.chars().all(|c| c.is_ascii_uppercase())).unwrap_or_default()
}

fn parent(p: &Project, id: ItemId) -> Option<u32> {
    tag(p, id, "appa.versionParent")?.parse().ok()
}

/// Every version of `edit`.
fn members(p: &Project, edit: &str) -> Vec<ItemId> {
    p.items
        .values()
        .filter(|it| p.sequence(it.id).is_some() && it.metadata.get("appa.edit").map(String::as_str) == Some(edit))
        .map(|it| it.id)
        .filter(|id| number(p, *id).is_some())
        .collect()
}

fn next_number(p: &Project, edit: &str) -> u32 {
    members(p, edit).into_iter().filter_map(|id| number(p, id)).max().unwrap_or(0).saturating_add(1)
}

/// The first free option letter among the versions of `edit` made from `from` (the same parent).
fn free_letter(p: &Project, edit: &str, from: Option<u32>, taken: &[String]) -> Option<String> {
    let used: Vec<String> = members(p, edit).into_iter().filter(|id| parent(p, *id) == from).map(|id| letter(p, id)).filter(|l| !l.is_empty()).collect();
    ('A'..='Z').map(String::from).find(|l| !used.contains(l) && !taken.contains(l))
}

fn set(p: &mut Project, id: ItemId, fields: &[(&str, Option<String>)]) {
    if let Some(it) = p.item_mut(id) {
        for (k, v) in fields {
            match v {
                Some(v) => it.metadata.insert((*k).to_owned(), v.clone()),
                None => it.metadata.remove(*k),
            };
        }
    }
}

/// Makes `id` a version when it is not one yet: v1 of an edit named after it. Returns (edit, number).
fn as_version(p: &mut Project, id: ItemId) -> Result<(String, u32)> {
    if let (Some(edit), Some(n)) = (edit_of(p, id), number(p, id)) {
        return Ok((edit, n));
    }
    let name = p.item(id).map(|it| it.name.clone()).ok_or(EngineError::NoSequence)?;
    set(p, id, &[("appa.edit", Some(name.clone())), ("appa.version", Some("1".into()))]);
    Ok((name, 1))
}

/// A copy of version `from` as version `next` of `edit` (same clip ids), named `name`, with `fields` on top of the
/// copied metadata. Never a set member, picked or hidden unless `fields` say so.
fn copy_version(p: &mut Project, from: ItemId, edit: &str, next: u32, name: &str, fields: &[(&str, Option<String>)]) -> Result<ItemId> {
    let meta = p.item(from).map(|it| it.metadata.clone()).ok_or(EngineError::NoSequence)?;
    let id = crate::commands::duplicate_item(p, from, name).ok_or(EngineError::NoSequence)?;
    if let Some(it) = p.item_mut(id) {
        it.metadata = meta;
    }
    let base: [(&str, Option<String>); 9] = [
        ("appa.edit", Some(edit.to_owned())),
        ("appa.version", Some(next.to_string())),
        ("appa.versionNote", Some(String::new())),
        ("appa.setAside", None),
        ("appa.option", None),
        ("appa.optionPicked", None),
        (FOR, None),
        (TAGGED, None),
        (MADE, None),
    ];
    set(p, id, &base);
    set(p, id, fields);
    Ok(id)
}

// ---------------------------------------------------------------- Chat's option

/// Chat's option waiting for Apply or Cancel on version `main`.
pub fn pending(p: &Project, main: ItemId) -> Option<ItemId> {
    p.items
        .values()
        .filter(|it| p.sequence(it.id).is_some() && it.metadata.get("appa.optionPicked").is_none_or(|v| v != "1"))
        .find(|it| it.metadata.get(FOR).and_then(|v| v.parse::<u64>().ok()) == Some(main.0))
        .map(|it| it.id)
}

/// The version Chat's option `option` was made from, while it waits.
pub fn main_of(p: &Project, option: ItemId) -> Option<ItemId> {
    if tag(p, option, "appa.optionPicked") == Some("1") {
        return None;
    }
    let main = ItemId(tag(p, option, FOR)?.parse().ok()?);
    p.sequence(main)?;
    Some(main)
}

/// Chat's option on `main`, made now when there is none (one undo step "Chat's option"). A sequence that is not a
/// version yet becomes v1 of an edit named after it; a version that is not an option yet becomes option A.
pub fn ensure(s: &mut Session, main: ItemId) -> Result<ItemId> {
    if let Some(option) = pending(&s.project, main) {
        return Ok(option);
    }
    s.edit("Chat's option", |p, _| {
        p.sequence(main).ok_or(EngineError::NoSequence)?;
        let (edit, _) = as_version(p, main)?;
        let from = parent(p, main);
        let mine = letter(p, main);
        let taken = if mine.is_empty() { vec!["A".to_owned()] } else { Vec::new() };
        let l = free_letter(p, &edit, from, &taken).ok_or_else(|| bad(CMD, "this set already has 26 options; pick one first"))?;
        if mine.is_empty() {
            set(p, main, &[("appa.option", Some("A".into())), (TAGGED, Some("1".into()))]);
        }
        let next = next_number(p, &edit);
        let name = p.item(main).map(|it| format!("{} (Chat)", it.name)).unwrap_or_default();
        copy_version(
            p,
            main,
            &edit,
            next,
            &name,
            &[
                ("appa.versionParent", from.map(|n| n.to_string())),
                ("appa.versionName", Some("Chat's changes".into())),
                ("appa.option", Some(l)),
                (FOR, Some(main.0.to_string())),
            ],
        )
    })
}

/// Runs `f` with `option` as the active sequence (its playhead at the user's), then puts the user's sequence,
/// playhead and selection back. Graphics `f` changed that another sequence uses are copied for the option, and new
/// items are marked as made for it (one more undo step when there are any).
pub fn run_in<R>(s: &mut Session, option: ItemId, f: impl FnOnce(&mut Session) -> R) -> R {
    let before = s.project.clone();
    let (main, selection) = (s.state.active_sequence, s.state.selection.clone());
    if let Some(at) = main.and_then(|m| s.state.playheads.get(&m).copied()) {
        s.state.playheads.insert(option, at);
    }
    s.state.active_sequence = Some(option);
    let out = f(s);
    s.state.active_sequence = main.filter(|m| s.project.sequence(*m).is_some());
    s.state.selection = selection;
    own_copies(s, &before, option);
    out
}

fn uses(q: &Sequence, item: ItemId) -> bool {
    q.all_tracks().flat_map(|t| t.items.iter()).any(|c| c.item == item)
}

fn used_except(p: &Project, item: ItemId, except: ItemId) -> bool {
    p.items.values().filter(|it| it.id != except).filter_map(|it| it.as_sequence()).any(|q| uses(q, item))
}

/// See [`run_in`].
fn own_copies(s: &mut Session, before: &Arc<Project>, option: ItemId) {
    if Arc::ptr_eq(&s.project, before) {
        return;
    }
    let p = &s.project;
    let made: Vec<ItemId> = p.items.keys().copied().filter(|id| !before.items.contains_key(id) && p.sequence(*id).is_none()).collect();
    let changed = |id: &ItemId| {
        p.podcast_graphics.get(id) != before.podcast_graphics.get(id)
            || p.source_graphics.get(id) != before.source_graphics.get(id)
            || p.sequence(*id).is_none() && p.item(*id) != before.item(*id)
    };
    let touched: Vec<ItemId> =
        p.items.keys().copied().filter(|id| *id != option && before.items.contains_key(id) && changed(id) && used_except(before, *id, option)).collect();
    if made.is_empty() && touched.is_empty() {
        return;
    }
    let mark = Some(option.0.to_string());
    let _ = s.edit("Chat's option", |p, _| {
        for id in made {
            set(p, id, &[(MADE, mark.clone())]);
        }
        for id in touched {
            let name = p.item(id).map(|it| format!("{} (Chat)", it.name)).unwrap_or_default();
            let Some(own) = crate::commands::duplicate_item(p, id, &name) else { continue };
            if let Some(shared) = p.source_graphics.get(&id).cloned() {
                p.source_graphics.insert(own, shared);
            }
            let meta = p.item(id).map(|it| it.metadata.clone()).unwrap_or_default();
            if let Some(it) = p.item_mut(own) {
                it.metadata = meta;
            }
            set(p, own, &[(MADE, mark.clone())]);
            // the user's version keeps the graphic as it was
            if let Some(old) = before.item(id).cloned() {
                p.items.insert(id, old);
            }
            match before.podcast_graphics.get(&id) {
                Some(g) => p.podcast_graphics.insert(id, g.clone()),
                None => p.podcast_graphics.remove(&id),
            };
            match before.source_graphics.get(&id) {
                Some(g) => p.source_graphics.insert(id, g.clone()),
                None => p.source_graphics.remove(&id),
            };
            if let Some(q) = p.sequence_mut(option) {
                for c in q.all_tracks_mut().flat_map(|t| t.items.iter_mut()).filter(|c| c.item == id) {
                    c.item = own;
                }
            }
        }
        Ok(())
    });
}

/// Three-way merge of JSON values: what `user` and `chat` each changed from `base`. Arrays of objects with unique
/// ids (tracks, clips, markers) merge element by element; where both changed the same value differently, Chat's
/// wins and the nearest named object (a clip, a track) is reported in `conflicts`. None = removed.
fn three(base: Option<&Value>, user: Option<&Value>, chat: Option<&Value>, name: &str, conflicts: &mut Vec<String>) -> Option<Value> {
    if user == base {
        return chat.cloned();
    }
    if chat == base || user == chat {
        return user.cloned();
    }
    match (base, user, chat) {
        (Some(Value::Object(b)), Some(Value::Object(u)), Some(Value::Object(c))) => {
            let here = c.get("name").or(u.get("name")).and_then(Value::as_str).filter(|n| !n.is_empty()).unwrap_or(name).to_owned();
            let mut keys: Vec<&String> = c.keys().chain(u.keys()).chain(b.keys()).collect();
            keys.sort();
            keys.dedup();
            let mut out = Map::new();
            for k in keys {
                if let Some(v) = three(b.get(k), u.get(k), c.get(k), &here, conflicts) {
                    out.insert(k.clone(), v);
                }
            }
            Some(Value::Object(out))
        }
        (Some(Value::Array(b)), Some(Value::Array(u)), Some(Value::Array(c))) if [b, u, c].iter().all(|a| keyed(a)) => {
            let find = |a: &'_ [Value], id: Option<&Value>| a.iter().find(|x| x.get("id") == id).cloned();
            let mut out = Vec::new();
            for cv in c {
                let id = cv.get("id");
                if let Some(v) = three(find(b, id).as_ref(), find(u, id).as_ref(), Some(cv), name, conflicts) {
                    out.push(v);
                }
            }
            for uv in u.iter().filter(|uv| find(c, uv.get("id")).is_none()) {
                if let Some(v) = three(find(b, uv.get("id")).as_ref(), Some(uv), None, name, conflicts) {
                    out.push(v);
                }
            }
            Some(Value::Array(out))
        }
        _ => {
            conflicts.push(name.to_owned());
            chat.cloned()
        }
    }
}

/// Every element is an object with an id, and the ids are unique.
fn keyed(a: &[Value]) -> bool {
    let ids: Vec<&Value> = a.iter().filter_map(|v| v.get("id").filter(|id| !id.is_null())).collect();
    ids.len() == a.len() && ids.iter().enumerate().all(|(i, id)| !ids.iter().skip(i + 1).any(|other| other == id))
}

/// The user's timeline (`user`, changed since `base`) combined with Chat's (`chat`, made from `base`): every change
/// either made, and Chat's where both changed the same thing (`conflicts` names those clips or tracks). Err when they
/// cannot be combined (clips would overlap on a track).
pub fn merge(base: &Sequence, user: &Sequence, chat: &Sequence) -> std::result::Result<(Sequence, Vec<String>), String> {
    if user == base {
        return Ok((chat.clone(), Vec::new()));
    }
    if chat == base {
        return Ok((user.clone(), Vec::new()));
    }
    let value = |q: &Sequence| serde_json::to_value(q).map_err(|e| e.to_string());
    let (b, u, c) = (value(base)?, value(user)?, value(chat)?);
    let mut conflicts = Vec::new();
    let merged = three(Some(&b), Some(&u), Some(&c), "the timeline", &mut conflicts).ok_or("nothing is left of the timeline")?;
    let mut q: Sequence = serde_json::from_value(merged).map_err(|e| format!("the two timelines do not fit together ({e})"))?;
    for t in q.video_tracks.iter_mut().chain(q.audio_tracks.iter_mut()) {
        t.sort();
        if t.items.iter().zip(t.items.iter().skip(1)).any(|(a, b)| a.end() > b.start) {
            return Err(format!("clips would overlap on {}", t.name));
        }
    }
    conflicts.sort();
    conflicts.dedup();
    Ok((q, conflicts))
}

/// Opens `to` in the tab that shows `from`.
fn swap_tab(st: &mut crate::EditorState, from: ItemId, to: ItemId) {
    st.open_sequences.retain(|id| *id != to);
    match st.open_sequences.iter().position(|id| *id == from) {
        Some(i) => {
            if let Some(slot) = st.open_sequences.get_mut(i) {
                *slot = to;
            }
        }
        None => st.open_sequences.push(to),
    }
    if st.active_sequence == Some(from) {
        st.active_sequence = Some(to);
        st.selection.clear();
    }
    if let Some(at) = st.playheads.get(&from).copied() {
        st.playheads.entry(to).or_insert(at);
    }
}

fn remove_item(p: &mut Project, id: ItemId) {
    p.items.remove(&id);
    p.root.remove_item(id);
    p.podcast_graphics.remove(&id);
    p.source_graphics.remove(&id);
    p.podcast_episodes.remove(&id);
    if p.last_active_sequence == Some(id) {
        p.last_active_sequence = None;
    }
}

/// Items made for `option`: kept (unmarked) when a sequence uses them, removed otherwise.
pub(crate) fn tidy_made(p: &mut Project, option: ItemId) {
    let mark = option.0.to_string();
    let made: Vec<ItemId> = p.items.values().filter(|it| it.metadata.get(MADE) == Some(&mark)).map(|it| it.id).collect();
    for id in made {
        if p.items.values().filter_map(|it| it.as_sequence()).any(|q| uses(q, id)) {
            set(p, id, &[(MADE, None)]);
        } else {
            remove_item(p, id);
        }
    }
}

fn untag(p: &mut Project, main: ItemId) {
    if tag(p, main, TAGGED) == Some("1") {
        set(p, main, &[("appa.option", None), (TAGGED, None)]);
    }
}

/// What Apply would do: `userChanged` (the user edited their version since Chat's option was made; null when unknown),
/// `combine` (the two can be combined) and `conflicts` (clips both changed: Chat's version of those wins), or `why`
/// they cannot be combined (Apply then makes Chat's option the main version).
pub fn status(p: &Project, option: ItemId, base: Option<&Sequence>) -> Result<Value> {
    let main = main_of(p, option).ok_or_else(|| bad(CMD, "this option is no longer waiting"))?;
    let (user, chat) = (p.sequence(main).ok_or(EngineError::NoSequence)?, p.sequence(option).ok_or(EngineError::NoSequence)?);
    let chat_changed = base.map(|b| b != chat);
    Ok(match base.map(|b| merge(b, user, chat)) {
        Some(Ok((_, conflicts))) => {
            json!({"main":main.0,"option":option.0,"userChanged":base.map(|b| b != user),"chatChanged":chat_changed,"combine":true,"conflicts":conflicts})
        }
        Some(Err(why)) => json!({"main":main.0,"option":option.0,"userChanged":true,"chatChanged":chat_changed,"combine":false,"conflicts":[],"why":why}),
        None => json!({"main":main.0,"option":option.0,"userChanged":null,"combine":false,"conflicts":[],"why":"Chat made it before the app was last opened"}),
    })
}

/// Apply Chat's option (one undo step). Combinable ([`status`]): Chat's changes and the user's land in the user's
/// version, the option goes away and the version is no longer option A. Otherwise the option becomes the main version
/// (picked, the rest of its set hidden) and its tab replaces the user's.
pub fn apply(s: &mut Session, option: ItemId, base: Option<&Sequence>) -> Result<Value> {
    let main = main_of(&s.project, option).ok_or_else(|| bad(CMD, "this option is no longer waiting"))?;
    let (user, chat) = (s.project.sequence(main).ok_or(EngineError::NoSequence)?, s.project.sequence(option).ok_or(EngineError::NoSequence)?);
    let combined = base.map(|b| (merge(b, user, chat), b != user));
    match combined {
        Some((Ok((q, conflicts)), user_changed)) => s.edit("Apply Chat's changes", |p, st| {
            *p.sequence_mut(main).ok_or(EngineError::NoSequence)? = q;
            remove_item(p, option);
            untag(p, main);
            tidy_made(p, option);
            swap_tab(st, option, main);
            Ok(json!({"applied":true,"combined":user_changed,"conflicts":conflicts,"sequence":main.0}))
        }),
        other => {
            let why = match other {
                Some((Err(why), _)) => why,
                _ => "Chat made it before the app was last opened".to_owned(),
            };
            s.edit("Make This the Main Version", |p, st| {
                pick_in(p, option)?;
                set(p, main, &[(TAGGED, None)]);
                tidy_made(p, option);
                swap_tab(st, main, option);
                Ok(json!({"applied":true,"picked":true,"why":why,"sequence":option.0,"hidden":main.0}))
            })
        }
    }
}

/// Cancel Chat's option (one undo step): it and what was made only for it are removed; the user's version is no
/// longer option A.
pub fn cancel(s: &mut Session, option: ItemId) -> Result<Value> {
    let main = main_of(&s.project, option).ok_or_else(|| bad(CMD, "this option is no longer waiting"))?;
    s.edit("Cancel Chat's changes", |p, st| {
        remove_item(p, option);
        untag(p, main);
        tidy_made(p, option);
        swap_tab(st, option, main);
        Ok(json!({"cancelled":true,"sequence":main.0}))
    })
}

/// The program frame of the user's version (`before`) and of Chat's option (`after`) at `time`.
pub fn frames(s: &mut Session, main: ItemId, option: ItemId, time: assembly_time::Tick, width: u32, height: u32) -> Result<Value> {
    let keep = s.state.active_sequence;
    s.state.active_sequence = Some(main);
    let before = crate::podcast_assistant::render_frame(s, time, width, height, "before");
    s.state.active_sequence = Some(option);
    let after = crate::podcast_assistant::render_frame(s, time, width, height, "after");
    s.state.active_sequence = keep;
    Ok(json!({"time":time.seconds(),"before":before?,"after":after?}))
}

/// Picks `option` from its set: picked and shown, the other options hidden and not picked.
fn pick_in(p: &mut Project, option: ItemId) -> Result<()> {
    let edit = edit_of(p, option).ok_or(EngineError::NoSequence)?;
    if letter(p, option).is_empty() {
        return Err(bad(CMD, "that version is not one of a set of options"));
    }
    let from = parent(p, option);
    let set_members: Vec<ItemId> = members(p, &edit).into_iter().filter(|id| parent(p, *id) == from && !letter(p, *id).is_empty()).collect();
    for id in set_members {
        if id == option {
            set(p, id, &[("appa.optionPicked", Some("1".into())), ("appa.setAside", None), (FOR, None)]);
        } else {
            set(p, id, &[("appa.optionPicked", None), ("appa.setAside", Some("1".into()))]);
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "chat_option_tests.rs"]
mod tests;

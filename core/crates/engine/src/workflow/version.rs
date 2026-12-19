//! Sequence versions (editability rule 3): a workflow run never alters a sequence it did not make. Its first change
//! to an existing sequence goes to a copy; later steps of the same run keep working on that copy. Steps that build a
//! new sequence from the bound one (cuts.apply, multicam.build) make the run's version the same way.
//!
//! When the run starts from a version of an edit (`appa.edit` + `appa.version`, engine `edit_versions.rs`), the copy
//! is that edit's next version (`tag`): next number, parent = the version the run started from, stage from the step's
//! kind, name = the workflow's name, note = the steps that changed it, and it takes the started-from version's tab.
//! A run on a sequence that is not a version yet starts an edit named after it (2026-11-27): the sequence becomes v1
//! and the run's copy v2 (parent 1). An episode import's untouched recording ("<title> — Source") stays untagged, as
//! raw sources do: the run's copy is v1 of the edit "<title>" and the recording keeps its own tab.
use crate::Session;
use assembly_project::{ItemId, ItemKind, Project};
use serde_json::Value;
use std::collections::BTreeSet;

/// "Ep12 interview v2" -> ("Ep12 interview", 2). A name without a suffix is version 1.
pub(super) fn split(name: &str) -> (&str, u32) {
    match name.rsplit_once(" v") {
        Some((base, n)) if (1..=4).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()) => (base, n.parse().unwrap_or(1)),
        _ => (name, 1),
    }
}

/// The name an episode import gives the untouched recording ("<title> — Source").
const SOURCE_SUFFIX: &str = " — Source";

/// The next free version name for a sequence made from `source`, counted over every sequence in the project. Edits
/// of an imported episode's untouched recording are "<title> — Edit v01", v02 ..., not versions of "Source".
pub fn next_name(project: &Project, source: ItemId) -> String {
    let name = project.item(source).map_or("Sequence", |item| item.name.as_str());
    let (base, _) = split(name);
    let (base, first) = match base.strip_suffix(SOURCE_SUFFIX) {
        Some(title) => (format!("{title} — Edit"), 0),
        None => (base.to_owned(), 1),
    };
    let top = project.sequences().map(|item| split(&item.name)).filter(|(b, _)| *b == base).map(|(_, n)| n).max().unwrap_or(first);
    format!("{base} v{:02}", top.saturating_add(1))
}

/// Before an apply: a step bound to a sequence this run already versioned works on the version instead.
/// `results` are the results of the run's landed steps.
pub(super) fn redirect<'a>(project: &Project, results: impl Iterator<Item = &'a Value>, source: &mut Value) {
    for r in results {
        if r["previous_version"].is_u64()
            && r["previous_version"] == source["binding"]["sequence"]
            && let Some(id) = r["sequence"].as_u64()
            && project.sequence(ItemId(id)).is_some()
        {
            source["binding"]["sequence"] = id.into();
            return;
        }
    }
}

/// After an apply, before it lands: when the step changed an existing sequence the run did not make (`own`: the
/// sequences of the run's earlier results), move the change to a new version, put the original back and point the
/// result at the version. `before` is the project as it is now, without the step.
pub(super) fn fork(before: &Project, work: &mut Session, result: &mut Value, own: &BTreeSet<u64>) {
    let Some(t) = result["sequence"].as_u64().filter(|t| !own.contains(t)).map(ItemId) else { return };
    let (Some(original), Some(item), Some(edited)) = (before.sequence(t), before.item(t), work.project.sequence(t)) else { return };
    if edited == original {
        return;
    }
    let edited = edited.clone();
    let name = next_name(&work.project, t);
    let bin = before.root.parent_of(t);
    let project = std::sync::Arc::make_mut(&mut work.project);
    let Some(slot) = project.sequence_mut(t) else { return };
    *slot = original.clone();
    let id = project.add_item(&name, item.label, ItemKind::Sequence(assembly_project::SharedSequence::new(edited)), bin);
    // The version is the same episode: steps that read its transcript and analysis keep working on it.
    if let Some(record) = project.podcast_episodes.get(&t).cloned() {
        project.podcast_episodes.insert(id, record);
    }
    work.state.active_sequence = Some(id);
    work.state.open_sequences.push(id);
    result["sequence"] = id.0.into();
    result["previous_version"] = t.0.into();
}

/// The version-map stage of a run: the latest stage any of its steps' kinds (node registry categories) belongs to.
/// Cuts and structure are "Rough cut", graphics and text "Graphics", sound, picture and checks "Final touches".
pub(super) fn stage_of<'a>(categories: impl Iterator<Item = &'a str>) -> &'static str {
    let rank = |c: &str| match c {
        "Audio" | "Picture" | "Quality" => 2,
        "Graphics" | "Text" | "Poppins" | "Content" => 1,
        _ => 0,
    };
    match categories.map(rank).max().unwrap_or(0) {
        2 => "Final touches",
        1 => "Graphics",
        _ => "Rough cut",
    }
}

/// After [`fork`] (or a step that built a new sequence from the bound one and named it in `previous_version`): when
/// the run's new sequence was made from a version of an edit, tag it as that edit's next version (`run`: the
/// workflow's name; `step`: the step's kind name; `stage`: [`stage_of`] the run's steps) and give it the tab of the
/// version it was made from (one tab per edit). A later step of the same run that changes the run's version adds its
/// name to the version's note. An untagged source becomes v1 of a new edit named after it (an episode's untouched
/// recording stays untagged and the copy is v1; see the module docs).
pub(super) fn tag(before: &Project, work: &mut Session, result: &Value, run: &str, step: &str, stage: &str) {
    let Some(new) = result["sequence"].as_u64().map(ItemId) else { return };
    let project = std::sync::Arc::make_mut(&mut work.project);
    if before.sequence(new).is_some() {
        // the run's own version, changed again: the note lists every step that changed it
        let edited = before.sequence(new) != project.sequence(new);
        let theirs = before.item(new).is_some_and(|it| it.metadata.get(RUN_KEY).is_some_and(|r| r == run));
        if edited
            && theirs
            && let Some(it) = project.items.get_mut(&new)
        {
            let note = it.metadata.get("appa.versionNote").cloned().unwrap_or_default();
            if !note.split(", ").any(|s| s == step) {
                it.metadata.insert("appa.versionNote".into(), if note.is_empty() { step.to_string() } else { format!("{note}, {step}") });
            }
        }
        return;
    }
    let Some(from) = result["previous_version"].as_u64().map(ItemId) else { return };
    if project.sequence(new).is_none() {
        return;
    }
    let (edit, parent, raw) = match (crate::edit_versions::version_of(before, from), crate::edit_versions::edit_of(before, from)) {
        (Some(source), Some(edit)) => (edit, Some(source.number), false),
        _ => {
            let Some(name) = before.item(from).map(|it| it.name.clone()) else { return };
            match name.strip_suffix(SOURCE_SUFFIX) {
                Some(title) => (title.to_owned(), None, true),
                None => {
                    // the plain sequence becomes v1 of an edit named after it (in this step's Undo)
                    let first = crate::edit_versions::next_number(project, &name);
                    if let Some(it) = project.items.get_mut(&from) {
                        it.metadata.insert("appa.edit".into(), name.clone());
                        it.metadata.insert("appa.version".into(), first.to_string());
                    }
                    (name, Some(first), false)
                }
            }
        }
    };
    let number = crate::edit_versions::next_number(project, &edit);
    let name = if run.trim().is_empty() { step } else { run.trim() };
    let v = crate::edit_versions::NewVersion { edit: &edit, number, parent, stage, name, note: step, option: "" };
    crate::edit_versions::tag_new(project, new, &v);
    if let Some(it) = project.items.get_mut(&new) {
        it.metadata.insert(RUN_KEY.into(), run.to_string());
    }
    if raw {
        // the recording is not part of the edit: its tab stays, and the edit's v1 opens beside it
        if !work.state.open_sequences.contains(&new) {
            work.state.open_sequences.push(new);
        }
        work.state.active_sequence = Some(new);
    } else {
        crate::edit_versions::swap_tab(&mut work.state, from, new);
    }
}

/// The workflow a run-made version came from, so a later step of a run of the same workflow adds to its note.
const RUN_KEY: &str = "appa.versionWorkflow";

#[cfg(test)]
mod tests {
    use super::split;

    #[test]
    fn edits_of_an_episode_source_are_named_edit_versions() {
        use assembly_project::{Project, SequenceSettings};
        let mut p = Project::default();
        let source = p.new_sequence("Northwind 138 — Source", SequenceSettings::default(), 1, 1, None);
        assert_eq!(super::next_name(&p, source), "Northwind 138 — Edit v01");
        let edit = p.new_sequence("Northwind 138 — Edit v01", SequenceSettings::default(), 1, 1, None);
        assert_eq!(super::next_name(&p, source), "Northwind 138 — Edit v02");
        assert_eq!(super::next_name(&p, edit), "Northwind 138 — Edit v02");
        let other = p.new_sequence("Ep12 interview v2", SequenceSettings::default(), 1, 1, None);
        assert_eq!(super::next_name(&p, other), "Ep12 interview v03");
    }

    #[test]
    fn version_suffix_parses_only_a_short_number() {
        assert_eq!(split("Ep12 interview v2"), ("Ep12 interview", 2));
        assert_eq!(split("Ep12 interview v03"), ("Ep12 interview", 3));
        assert_eq!(split("Ep12 interview"), ("Ep12 interview", 1));
        assert_eq!(split("Talk v2b"), ("Talk v2b", 1));
        assert_eq!(split("Talk v"), ("Talk v", 1));
    }
}

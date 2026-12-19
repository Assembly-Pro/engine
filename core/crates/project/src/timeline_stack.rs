//! Organizational timeline stacks. Clips keep their original tracks, timing and sources.

use std::collections::{BTreeMap, BTreeSet};

use assembly_time::Tick;
use serde::{Deserialize, Serialize};

use crate::{ClipId, Label, Sequence};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum StackMember {
    Clip(ClipId),
    Stack(u64),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct TimelineStack {
    pub id: u64,
    pub name: String,
    pub label: Label,
    pub children: Vec<StackMember>,
}

impl Sequence {
    pub fn stack(&self, id: u64) -> Option<&TimelineStack> {
        self.stacks.iter().find(|stack| stack.id == id)
    }

    pub fn stack_parent(&self, id: u64) -> Option<u64> {
        self.stack_member_parent(StackMember::Stack(id))
    }

    pub fn stack_member_parent(&self, member: StackMember) -> Option<u64> {
        self.stacks.iter().find(|stack| stack.children.contains(&member)).map(|stack| stack.id)
    }

    /// Iterative, seen-set traversal also tolerates cyclic or dangling metadata from damaged files.
    pub fn stack_descendant_clips(&self, id: u64) -> Vec<ClipId> {
        let stacks: BTreeMap<_, _> = self.stacks.iter().map(|stack| (stack.id, stack)).collect();
        let clips: BTreeSet<_> = self.all_tracks().flat_map(|track| track.items.iter().map(|item| item.id)).collect();
        let mut pending = vec![StackMember::Stack(id)];
        let mut seen = BTreeSet::new();
        let mut result = Vec::new();
        while let Some(member) = pending.pop() {
            if !seen.insert(member) {
                continue;
            }
            match member {
                StackMember::Clip(clip) if clips.contains(&clip) => result.push(clip),
                StackMember::Stack(stack) => {
                    if let Some(stack) = stacks.get(&stack) {
                        pending.extend(stack.children.iter().rev().copied());
                    }
                }
                _ => {}
            }
        }
        result
    }

    pub fn stack_bounds(&self, id: u64) -> Option<(Tick, Tick)> {
        let mut bounds: Option<(Tick, Tick)> = None;
        for clip in self.stack_descendant_clips(id) {
            if let Some((_, item)) = self.find_item(clip) {
                let end = Tick(item.start.0.checked_add(item.duration.0)?);
                bounds = Some(bounds.map_or((item.start, end), |(start, last)| (start.min(item.start), last.max(end))));
            }
        }
        bounds
    }

    /// Validate a forest: every member has at most one parent and all references resolve.
    pub fn check_stacks(&self) -> Result<(), String> {
        let mut ids = BTreeSet::new();
        for stack in &self.stacks {
            if !ids.insert(stack.id) {
                return Err(format!("duplicate stack {}", stack.id));
            }
        }
        let clips: BTreeSet<_> = self.all_tracks().flat_map(|track| track.items.iter().map(|item| item.id)).collect();
        let mut members = BTreeSet::new();
        let mut parents = BTreeMap::new();
        for stack in &self.stacks {
            for member in &stack.children {
                if !members.insert(*member) {
                    return Err("a stack member occurs more than once".into());
                }
                match member {
                    StackMember::Clip(clip) if !clips.contains(clip) => return Err(format!("missing stack clip {}", clip.0)),
                    StackMember::Stack(child) => {
                        if !ids.contains(child) {
                            return Err(format!("missing child stack {child}"));
                        }
                        parents.insert(*child, stack.id);
                    }
                    _ => {}
                }
            }
        }
        let mut finished = BTreeSet::new();
        for id in ids {
            let mut path = BTreeSet::new();
            let mut current = Some(id);
            while let Some(id) = current {
                if finished.contains(&id) {
                    break;
                }
                if !path.insert(id) {
                    return Err("timeline stacks contain a cycle".into());
                }
                current = parents.get(&id).copied();
            }
            finished.extend(path);
        }
        Ok(())
    }

    /// New fragments inherit the original clip's direct organizational parent.
    pub fn inherit_stack_fragments(&mut self, lineage: &[(ClipId, ClipId)]) {
        if self.stacks.is_empty() {
            return;
        }
        let mut members: BTreeSet<_> = self.stacks.iter().flat_map(|stack| stack.children.iter().copied()).collect();
        for (parent, child) in lineage.iter().rev() {
            let child = StackMember::Clip(*child);
            if members.contains(&child) {
                continue;
            }
            for stack in &mut self.stacks {
                if let Some(index) = stack.children.iter().position(|member| *member == StackMember::Clip(*parent)) {
                    stack.children.insert(index.saturating_add(1), child);
                    members.insert(child);
                    break;
                }
            }
        }
    }

    /// Clip deletion drops dangling memberships and then empty stacks, without touching clips.
    pub fn prune_stacks(&mut self) {
        if self.stacks.is_empty() {
            return;
        }
        let clips: BTreeSet<_> = self.all_tracks().flat_map(|track| track.items.iter().map(|item| item.id)).collect();
        loop {
            let ids: BTreeSet<_> = self.stacks.iter().map(|stack| stack.id).collect();
            for stack in &mut self.stacks {
                stack.children.retain(|member| match member {
                    StackMember::Clip(clip) => clips.contains(clip),
                    StackMember::Stack(id) => ids.contains(id),
                });
            }
            let previous = self.stacks.len();
            self.stacks.retain(|stack| !stack.children.is_empty());
            if previous == self.stacks.len() {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ItemId, Project, SequenceSettings, TrackItem};
    use serde_json::json;

    fn sequence() -> Sequence {
        let mut project = Project::default();
        let id = project.new_sequence("Stacks", SequenceSettings::default(), 1, 0, None);
        let mut seq = project.sequence(id).unwrap().clone();
        for (id, start) in [(100, 10), (101, 200)] {
            let item: TrackItem = serde_json::from_value(json!({"id":id,"item":ItemId(1),"name":"Clip","label":"Blue","start":start,"duration":100,"source_in":7,"speed":1.0,"enabled":true,"effects":[]})).unwrap();
            seq.video_tracks[0].items.push(item);
        }
        seq
    }

    fn stack(id: u64, children: Vec<StackMember>) -> TimelineStack {
        TimelineStack { id, name: format!("Stack {id}"), label: Label::Blue, children }
    }

    #[test]
    fn old_sequences_default_to_no_stacks() {
        let mut value = serde_json::to_value(sequence()).unwrap();
        value.as_object_mut().unwrap().remove("stacks");
        let seq: Sequence = serde_json::from_value(value).unwrap();
        assert!(seq.stacks.is_empty());
        assert_eq!(serde_json::to_value(StackMember::Stack(123)).unwrap(), json!({"kind":"stack","id":123}));
    }

    #[test]
    fn nested_traversal_and_bounds_keep_original_timing() {
        let mut seq = sequence();
        seq.stacks = vec![stack(1, vec![StackMember::Clip(ClipId(100))]), stack(2, vec![StackMember::Stack(1), StackMember::Clip(ClipId(101))])];
        seq.check_stacks().unwrap();
        assert_eq!(seq.stack_parent(1), Some(2));
        assert_eq!(seq.stack_parent(2), None);
        assert_eq!(seq.stack_descendant_clips(2), vec![ClipId(100), ClipId(101)]);
        assert_eq!(seq.stack_bounds(2), Some((Tick(10), Tick(300))));
        assert_eq!(seq.stack_bounds(999), None);
    }

    #[test]
    fn malicious_cycles_duplicates_and_missing_members_are_bounded() {
        let mut seq = sequence();
        seq.stacks =
            vec![stack(1, vec![StackMember::Stack(2), StackMember::Clip(ClipId(100))]), stack(2, vec![StackMember::Stack(1), StackMember::Clip(ClipId(999))])];
        assert!(seq.check_stacks().is_err());
        assert_eq!(seq.stack_descendant_clips(1), vec![ClipId(100)]);
        assert_eq!(seq.stack_bounds(1), Some((Tick(10), Tick(110))));
        seq.stacks = vec![stack(1, vec![StackMember::Clip(ClipId(100)), StackMember::Clip(ClipId(100))])];
        assert!(seq.check_stacks().is_err());
        seq.stacks = vec![stack(1, vec![StackMember::Stack(999)])];
        assert!(seq.check_stacks().is_err());
        seq.stacks = vec![stack(1, vec![]), stack(1, vec![])];
        assert!(seq.check_stacks().is_err());
    }

    #[test]
    fn deep_hierarchies_do_not_recurse_and_deleted_clips_prune_empty_ancestors() {
        let mut seq = sequence();
        seq.stacks.push(stack(0, vec![StackMember::Clip(ClipId(100))]));
        for id in 1..2000 {
            seq.stacks.push(stack(id, vec![StackMember::Stack(id - 1)]));
        }
        seq.check_stacks().unwrap();
        assert_eq!(seq.stack_descendant_clips(1999), vec![ClipId(100)]);
        seq.video_tracks[0].items.clear();
        seq.prune_stacks();
        assert!(seq.stacks.is_empty());
    }
}

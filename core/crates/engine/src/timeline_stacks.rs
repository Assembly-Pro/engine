//! Undoable organizational stack commands. No render nesting or clip source changes.

use std::collections::BTreeSet;

use assembly_project::{ClipId, Label, Sequence, StackMember, TimelineStack, TrackId};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::commands::bad;
use crate::{Result, Session};

fn ids(p: &Value, key: &str, cmd: &str) -> Result<Option<Vec<u64>>> {
    let Some(value) = p.get(key) else { return Ok(None) };
    let values = value.as_array().ok_or_else(|| bad(cmd, format!("`{key}` must be an array of IDs")))?;
    values
        .iter()
        .map(|value| value.as_u64().ok_or_else(|| bad(cmd, format!("`{key}` must contain unsigned integer IDs"))))
        .collect::<Result<Vec<_>>>()
        .map(Some)
}

fn stack_id(p: &Value, cmd: &str) -> Result<u64> {
    p.get("stack").and_then(Value::as_u64).ok_or_else(|| bad(cmd, "need unsigned integer `stack`"))
}

fn name(p: &Value, cmd: &str) -> Result<Option<String>> {
    let Some(value) = p.get("name") else { return Ok(None) };
    let value = value.as_str().ok_or_else(|| bad(cmd, "`name` must be text"))?.trim();
    if value.is_empty() || value.chars().count() > 256 {
        return Err(bad(cmd, "`name` must contain 1–256 characters"));
    }
    Ok(Some(value.to_string()))
}

fn label(p: &Value, cmd: &str) -> Result<Option<Label>> {
    p.get("label").map(|value| serde_json::from_value(value.clone()).map_err(|_| bad(cmd, "`label` must be a label color name"))).transpose()
}

fn valid(q: &Sequence, cmd: &str) -> Result<()> {
    q.check_stacks().map_err(|error| bad(cmd, error))
}

pub fn create(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "stack.create";
    let clips = ids(p, "clips", CMD)?.unwrap_or_else(|| s.state.selection.iter().map(|clip| clip.0).collect());
    let stacks = ids(p, "stacks", CMD)?.unwrap_or_default();
    let tracks = ids(p, "tracks", CMD)?.unwrap_or_default();
    let name = name(p, CMD)?.unwrap_or_else(|| "Stack".into());
    let label = label(p, CMD)?.unwrap_or(Label::Cerulean);
    let id = s.edit_sequence("Create Stack", |q, ctx, _| {
        valid(q, CMD)?;
        let mut members: Vec<_> = clips.into_iter().map(|id| StackMember::Clip(ClipId(id))).chain(stacks.into_iter().map(StackMember::Stack)).collect();
        let mut seen_tracks = BTreeSet::new();
        for track in tracks {
            if !seen_tracks.insert(track) {
                return Err(bad(CMD, "duplicate track"));
            }
            let track = q.track(TrackId(track)).ok_or_else(|| bad(CMD, "track does not exist"))?;
            members.extend(track.items.iter().map(|item| StackMember::Clip(item.id)));
        }
        if members.is_empty() {
            return Err(bad(CMD, "select at least one clip or stack"));
        }
        let mut seen = BTreeSet::new();
        let parent = q.stack_member_parent(members.first().copied().ok_or_else(|| bad(CMD, "empty stack"))?);
        for member in &members {
            if !seen.insert(*member) {
                return Err(bad(CMD, "duplicate stack member"));
            }
            let exists = match member {
                StackMember::Clip(clip) => q.find_item(*clip).is_some(),
                StackMember::Stack(stack) => q.stack(*stack).is_some(),
            };
            if !exists {
                return Err(bad(CMD, "stack member does not exist"));
            }
            if q.stack_member_parent(*member) != parent {
                return Err(bad(CMD, "choose direct members of the same parent stack"));
            }
        }
        // Unlike the legacy allocator, this rejects hostile exhausted IDs before incrementing.
        let id = *ctx.next_id;
        if q.stack(id).is_some() {
            return Err(bad(CMD, "stack ID is already in use"));
        }
        *ctx.next_id = id.checked_add(1).ok_or_else(|| bad(CMD, "project IDs are exhausted"))?;
        if let Some(parent) = parent {
            let parent = q.stacks.iter_mut().find(|stack| stack.id == parent).ok_or_else(|| bad(CMD, "parent does not exist"))?;
            let mut inserted = false;
            let mut children = Vec::new();
            for child in &parent.children {
                if seen.contains(child) {
                    if !inserted {
                        children.push(StackMember::Stack(id));
                        inserted = true;
                    }
                } else {
                    children.push(*child);
                }
            }
            parent.children = children;
        }
        q.stacks.push(TimelineStack { id, name, label, children: members });
        valid(q, CMD)?;
        Ok(id)
    })?;
    Ok(json!({"stack": id}))
}

pub fn unstack(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "stack.unstack";
    let id = stack_id(p, CMD)?;
    s.edit_sequence("Unstack", |q, _, _| {
        valid(q, CMD)?;
        let children = q.stack(id).ok_or_else(|| bad(CMD, "stack does not exist"))?.children.clone();
        for stack in &mut q.stacks {
            if let Some(index) = stack.children.iter().position(|member| *member == StackMember::Stack(id)) {
                stack.children.splice(index..index.saturating_add(1), children.iter().copied());
            }
        }
        q.stacks.retain(|stack| stack.id != id);
        Ok(())
    })?;
    Ok(Value::Null)
}

pub fn move_stack(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "stack.move";
    let id = stack_id(p, CMD)?;
    let delta = p.get("delta").and_then(Value::as_i64).ok_or_else(|| bad(CMD, "need signed integer `delta` in ticks"))?;
    s.edit_sequence("Move Stack", |q, _, _| {
        valid(q, CMD)?;
        q.stack(id).ok_or_else(|| bad(CMD, "stack does not exist"))?;
        let descendants: BTreeSet<_> = q.stack_descendant_clips(id).into_iter().collect();
        for track in q.all_tracks_mut() {
            if track.locked && track.items.iter().any(|item| descendants.contains(&item.id)) {
                return Err(bad(CMD, "a stack member is on a locked track"));
            }
            for transition in &mut track.transitions {
                let endpoints: Vec<_> = [transition.from, transition.to].into_iter().flatten().collect();
                if endpoints.iter().any(|clip| descendants.contains(clip)) {
                    if !endpoints.iter().all(|clip| descendants.contains(clip)) {
                        return Err(bad(CMD, "a transition connects the stack to an outside clip"));
                    }
                    let start = transition
                        .start
                        .0
                        .checked_add(delta)
                        .filter(|start| *start >= 0)
                        .ok_or_else(|| bad(CMD, "transition would move before zero or overflow"))?;
                    start.checked_add(transition.duration.0).ok_or_else(|| bad(CMD, "transition end would overflow"))?;
                    transition.start = Tick(start);
                }
            }
            for item in &mut track.items {
                if descendants.contains(&item.id) {
                    let start = item
                        .start
                        .0
                        .checked_add(delta)
                        .filter(|start| *start >= 0)
                        .ok_or_else(|| bad(CMD, "move would place a clip before zero or overflow"))?;
                    start.checked_add(item.duration.0).ok_or_else(|| bad(CMD, "clip end would overflow"))?;
                    item.start = Tick(start);
                }
            }
            track.sort();
        }
        Ok(())
    })?;
    Ok(Value::Null)
}

pub fn rename(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "stack.rename";
    let id = stack_id(p, CMD)?;
    let name = name(p, CMD)?.ok_or_else(|| bad(CMD, "need `name`"))?;
    s.edit_sequence("Rename Stack", |q, _, _| {
        let stack = q.stacks.iter_mut().find(|stack| stack.id == id).ok_or_else(|| bad(CMD, "stack does not exist"))?;
        stack.name = name;
        Ok(())
    })?;
    Ok(Value::Null)
}

pub fn set_label(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "stack.label";
    let id = stack_id(p, CMD)?;
    let label = label(p, CMD)?.ok_or_else(|| bad(CMD, "need `label`"))?;
    s.edit_sequence("Label Stack", |q, _, _| {
        let stack = q.stacks.iter_mut().find(|stack| stack.id == id).ok_or_else(|| bad(CMD, "stack does not exist"))?;
        stack.label = label;
        Ok(())
    })?;
    Ok(Value::Null)
}

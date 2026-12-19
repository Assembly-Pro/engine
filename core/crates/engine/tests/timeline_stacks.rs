use assembly_engine::Session;
use assembly_project::{ClipId, Label, StackMember, TrackItem, Transition, TransitionId};
use assembly_time::Tick;
use serde_json::{Value, json};
use std::sync::Arc;

fn fixture() -> (Session, Vec<ClipId>) {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Stacks","video":2,"audio":1})).unwrap();
    let source = s.execute("file.newColorMatte", json!({})).unwrap()["item"].as_u64().unwrap();
    let clips = s.edit_sequence("Fixture", |q, ctx, _| {
        let mut clips = vec![];
        for (track, start) in [(0, 10), (0, 300), (1, 80)] {
            let id = ClipId(ctx.alloc());
            let item: TrackItem = serde_json::from_value(json!({"id":id,"item":source,"name":"Clip","label":"Blue","start":start,"duration":100,"source_in":7,"speed":1.0,"enabled":true,"effects":[]})).unwrap();
            q.video_tracks[track].items.push(item);
            clips.push(id);
        }
        let id = ClipId(ctx.alloc());
        let mut audio = q.video_tracks[0].items[0].clone();
        audio.id = id;
        audio.gain_db = -3.5;
        audio.effects = vec![assembly_project::find_effect("volume").unwrap().instance()];
        q.video_tracks[0].items[0].link = Some(5000);
        audio.link = Some(5000);
        q.audio_tracks[0].items.push(audio);
        clips.push(id);
        Ok(clips)
    }).unwrap();
    (s, clips)
}

fn create(s: &mut Session, p: Value) -> u64 {
    s.execute("stack.create", p).unwrap()["stack"].as_u64().unwrap()
}

fn payload(s: &Session) -> Vec<TrackItem> {
    s.active_sequence().unwrap().all_tracks().flat_map(|track| track.items.clone()).collect()
}

fn unchanged_error(s: &mut Session, cmd: &str, p: Value) {
    let project = s.project.clone();
    let history = s.history.undo.len();
    assert!(s.execute(cmd, p).is_err(), "{cmd} must reject malformed input");
    assert_eq!(s.project, project);
    assert_eq!(s.history.undo.len(), history);
}

#[test]
fn exact_selection_never_collects_linked_partners_or_targeted_tracks() {
    let (mut s, clips) = fixture();
    let before = payload(&s);
    s.state.selection = vec![clips[0]];
    let stack = create(&mut s, json!({"name":"Picture","label":"Teal"}));
    assert_eq!(s.active_sequence().unwrap().stack_descendant_clips(stack), vec![clips[0]]);
    assert_eq!(payload(&s), before);
    assert_eq!(s.active_sequence().unwrap().stack(stack).unwrap().label, Label::Teal);
    s.undo().unwrap();
    assert!(s.active_sequence().unwrap().stacks.is_empty());
    s.redo().unwrap();
    assert_eq!(s.active_sequence().unwrap().stack_descendant_clips(stack), vec![clips[0]]);
    s.state.selection.clear();
    unchanged_error(&mut s, "stack.create", json!({}));
    let track = s.active_sequence().unwrap().video_tracks[1].id;
    let track_stack = create(&mut s, json!({"clips":[],"tracks":[track]}));
    assert_eq!(s.active_sequence().unwrap().stack_descendant_clips(track_stack), vec![clips[2]]);
    assert_eq!(payload(&s), before);
}

#[test]
fn nested_create_unstack_and_save_reopen_preserve_payloads() {
    let (mut s, clips) = fixture();
    let before = payload(&s);
    let inner = create(&mut s, json!({"clips":[clips[0],clips[2]]}));
    let outer = create(&mut s, json!({"clips":[clips[1]],"stacks":[inner]}));
    let child = create(&mut s, json!({"clips":[clips[0]],"name":"Nested child"}));
    assert_eq!(s.active_sequence().unwrap().stack_parent(child), Some(inner));
    assert_eq!(s.active_sequence().unwrap().stack_parent(inner), Some(outer));
    s.execute("stack.rename", json!({"stack":outer,"name":"Episode"})).unwrap();
    s.execute("stack.label", json!({"stack":outer,"label":"Mango"})).unwrap();
    let loaded = assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap();
    let seq = loaded.project.sequence(s.state.active_sequence.unwrap()).unwrap();
    assert_eq!(seq, s.active_sequence().unwrap());
    assert_eq!(seq.stack(outer).unwrap().name, "Episode");
    assert_eq!(seq.stack(outer).unwrap().label, Label::Mango);
    s.execute("stack.unstack", json!({"stack":inner})).unwrap();
    assert!(s.active_sequence().unwrap().stack(inner).is_none());
    assert_eq!(s.active_sequence().unwrap().stack_parent(child), Some(outer));
    assert_eq!(s.active_sequence().unwrap().stack_member_parent(StackMember::Clip(clips[2])), Some(outer));
    assert_eq!(payload(&s), before);
    s.undo().unwrap();
    assert_eq!(s.active_sequence().unwrap().stack_parent(child), Some(inner));
    s.redo().unwrap();
    s.execute("stack.unstack", json!({"stack":outer})).unwrap();
    assert_eq!(s.active_sequence().unwrap().stack_parent(child), None);
    assert!(s.active_sequence().unwrap().stack(child).is_some());
    assert_eq!(payload(&s), before);
}

#[test]
fn moving_nested_stack_shifts_every_descendant_exactly_once() {
    let (mut s, clips) = fixture();
    let inner = create(&mut s, json!({"clips":[clips[0],clips[2]]}));
    let outer = create(&mut s, json!({"clips":[clips[3]],"stacks":[inner]}));
    let before = payload(&s);
    s.execute("stack.move", json!({"stack":outer,"delta":37})).unwrap();
    for old in &before {
        let (_, new) = s.active_sequence().unwrap().find_item(old.id).unwrap();
        let mut expected = old.clone();
        if old.id != clips[1] {
            expected.start += Tick(37);
        }
        assert_eq!(new, &expected);
    }
    s.undo().unwrap();
    assert_eq!(payload(&s), before);
    s.redo().unwrap();
    unchanged_error(&mut s, "stack.move", json!({"stack":outer,"delta":i64::MAX}));
    unchanged_error(&mut s, "stack.move", json!({"stack":outer,"delta":-1000}));
    // First picture clip would collide with the unorganized second clip.
    unchanged_error(&mut s, "stack.move", json!({"stack":outer,"delta":220}));
    Arc::make_mut(&mut s.project).sequence_mut(s.state.active_sequence.unwrap()).unwrap().audio_tracks[0].locked = true;
    unchanged_error(&mut s, "stack.move", json!({"stack":outer,"delta":1}));
}

#[test]
fn malformed_commands_and_cross_parent_groups_leave_project_untouched() {
    let (mut s, clips) = fixture();
    for params in [
        json!({"clips":[clips[0],clips[0]]}),
        json!({"clips":[999999]}),
        json!({"clips":"all"}),
        json!({"clips":[-1]}),
        json!({"clips":[0.5]}),
        json!({"tracks":[999]}),
        json!({"name":""}),
        json!({"name":123}),
        json!({"label":"Invalid"}),
    ] {
        unchanged_error(&mut s, "stack.create", params);
    }
    let stack = create(&mut s, json!({"clips":[clips[0]]}));
    unchanged_error(&mut s, "stack.create", json!({"clips":[clips[0],clips[1]]}));
    unchanged_error(&mut s, "stack.create", json!({"clips":[clips[0]],"stacks":[stack]}));
    for cmd in ["stack.unstack", "stack.rename", "stack.label", "stack.move"] {
        for id in [json!(-1), json!(0.5), json!(999999), json!(null)] {
            unchanged_error(&mut s, cmd, json!({"stack":id,"name":"Name","label":"Blue","delta":1}));
        }
    }
    unchanged_error(&mut s, "stack.rename", json!({"stack":stack,"name":""}));
    unchanged_error(&mut s, "stack.label", json!({"stack":stack,"label":42}));
    unchanged_error(&mut s, "stack.move", json!({"stack":stack,"delta":1.5}));
    Arc::make_mut(&mut s.project).next_id = u64::MAX;
    unchanged_error(&mut s, "stack.create", json!({"clips":[clips[1]]}));
}

#[test]
fn deleting_clips_prunes_memberships_and_undo_restores_them() {
    let (mut s, clips) = fixture();
    let inner = create(&mut s, json!({"clips":[clips[0]]}));
    let outer = create(&mut s, json!({"clips":[],"stacks":[inner]}));
    s.edit_sequence("Delete clip", |q, _, _| {
        q.video_tracks[0].items.retain(|item| item.id != clips[0]);
        Ok(())
    })
    .unwrap();
    assert!(s.active_sequence().unwrap().stacks.is_empty());
    s.undo().unwrap();
    assert_eq!(s.active_sequence().unwrap().stack_descendant_clips(outer), vec![clips[0]]);
}

#[test]
fn contained_transitions_move_and_outside_transitions_reject_atomically() {
    let (mut s, clips) = fixture();
    s.edit_sequence("Fixture transition", |q, _, _| {
        q.video_tracks[0].transitions.push(Transition {
            id: TransitionId(10000),
            effect: assembly_project::find_effect("cross_dissolve").unwrap().instance(),
            start: Tick(100),
            duration: Tick(20),
            from: Some(clips[0]),
            to: Some(clips[1]),
            align: Default::default(),
            reverse: false,
        });
        Ok(())
    })
    .unwrap();
    let stack = create(&mut s, json!({"clips":[clips[0]]}));
    unchanged_error(&mut s, "stack.move", json!({"stack":stack,"delta":5}));
    let outer = create(&mut s, json!({"clips":[clips[1]],"stacks":[stack]}));
    s.execute("stack.move", json!({"stack":outer,"delta":5})).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks[0].transitions[0].start, Tick(105));
}

#[test]
fn razor_keeps_both_fragments_in_original_stack() {
    let (mut s, clips) = fixture();
    let stack = create(&mut s, json!({"clips":[clips[0]]}));
    s.execute("sequence.addEdit", json!({"time":50})).unwrap();
    let seq = s.active_sequence().unwrap();
    let descendants = seq.stack_descendant_clips(stack);
    assert_eq!(descendants.len(), 2);
    assert_eq!(descendants[0], clips[0]);
    assert_eq!(seq.find_item(descendants[0]).unwrap().1.duration, Tick(40));
    assert_eq!(seq.find_item(descendants[1]).unwrap().1.start, Tick(50));
    assert_eq!(seq.stack_bounds(stack), Some((Tick(10), Tick(110))));
    s.undo().unwrap();
    assert_eq!(s.active_sequence().unwrap().stack_descendant_clips(stack), vec![clips[0]]);
}

//! Several keyframes at once in Effect Controls (the reference editor): delete a keyframe selection in one
//! undo step, copy it, and paste it at the playhead (the earliest copied keyframe lands on the
//! playhead, the rest keep their spacing) onto the same effect parameters of the selected clip.
//!
//! A key is `{"effect": index|id, "mask": n?, "param": id, "mediaTime": ticks}` on the clip given
//! by `clip`. [`delete_keys`] is also what `effects.deleteKeyframe {mediaTime|mediaTimes}` runs, so
//! both public ids share one implementation.

use assembly_project::{ClipId, Interpolation, Keyframe, Param, ParamValue, TrackItem};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, clip_p, has_seq, str_p, u64_p};
use crate::{Result, Session};

type Run = fn(&mut Session, &Value) -> Result<Value>;

fn spec(id: &'static str, label: &'static str, params: &'static str, run: Run) -> CommandSpec {
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled: has_seq, run, journal: true }
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        spec("effects.deleteKeyframes", "Delete Keyframes", r#"{"clip":id,"keys":[{"effect":index|str,"mask":n?,"param":str,"mediaTime":ticks}]}"#, delete),
        spec(
            "effects.moveKeyframes",
            "Move Keyframes",
            r#"{"clip":id,"keys":[{"effect":index|str,"mask":n?,"param":str,"mediaTime":ticks}],"dt":ticks}"#,
            move_keys,
        ),
        spec(
            "effects.speedKeyframe",
            "Speed Keyframe Gesture",
            r#"{"clip":id,"mediaTime":ticks,"gesture":"freeze"|"reverse"|"ramp","length":ticks}"#,
            speed_keyframe,
        ),
        spec("effects.stabilizerAnalyze", "Analyze (Stabilizer)", "{}", stabilizer_analyze),
        spec("effects.stabilizerCancel", "Cancel (Stabilizer)", "{}", stabilizer_cancel),
        spec("effects.copyKeyframes", "Copy Keyframes", r#"{"clip":id,"keys":[{"effect":index,"param":str,"mediaTime":ticks}]}"#, copy),
        spec("effects.pasteKeyframes", "Paste Keyframes", r#"{"clip":id?}"#, paste),
    ]
}

/// One keyframe: (effect index or id, mask index for a mask property, param id, media time).
pub(crate) type Key = (Value, Option<u64>, String, Tick);

/// Every well-formed key.
fn keys(p: &Value) -> Vec<Key> {
    p.get("keys")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|k| Some((k.get("effect")?.clone(), u64_p(k, "mask"), str_p(k, "param")?.to_string(), Tick(k.get("mediaTime")?.as_i64()?))))
                .collect()
        })
        .unwrap_or_default()
}

fn effect_index(it: &TrackItem, e: &Value) -> Option<usize> {
    match e {
        Value::Number(n) => n.as_u64().map(|i| i as usize).filter(|i| *i < it.effects.len()),
        Value::String(id) => it.effects.iter().position(|x| &x.effect == id),
        _ => None,
    }
}

/// The parameter a key points at (an unknown effect or param is an error).
fn key_param<'a>(it: &'a mut TrackItem, e: &Value, mask: Option<u64>, pid: &str) -> Result<&'a mut assembly_project::Param> {
    let inst = effect_index(it, e).and_then(|i| it.effects.get_mut(i)).ok_or_else(|| bad("keyframe", "no such effect"))?;
    match mask {
        Some(m) => inst.masks.get_mut(m as usize).and_then(|m| m.param_mut(pid)),
        None => inst.params.get_mut(pid),
    }
    .ok_or_else(|| bad("keyframe", "no such param"))
}

/// Delete keyframes in one undo step (`label`); an unknown effect or param refuses the whole edit.
pub(crate) fn delete_keys(s: &mut Session, c: ClipId, ks: &[Key], label: &str) -> Result<usize> {
    s.edit_sequence(label, |q, _, _| {
        let (_, it) = q.find_item_mut(c).ok_or(assembly_edit::EditError::NoItem(c))?;
        let mut n = 0;
        for (e, mask, pid, t) in ks {
            if key_param(it, e, *mask, pid)?.remove_keyframe_at(*t) {
                n += 1;
            }
        }
        Ok(n)
    })
}

/// Move a keyframe selection (any parameters of one clip) by `dt` in one undo step, kept inside
/// the clip; a moved key landing on another replaces it (Effect Controls group drag).
fn move_keys(s: &mut Session, p: &Value) -> Result<Value> {
    let c = clip_p(p, "clip").ok_or_else(|| bad("effects.moveKeyframes", "need `clip`"))?;
    let ks = keys(p);
    if ks.is_empty() {
        return Err(bad("effects.moveKeyframes", "need `keys`"));
    }
    let dt = Tick(p.get("dt").and_then(Value::as_i64).ok_or_else(|| bad("effects.moveKeyframes", "need `dt`"))?);
    // one shift per parameter, so keys moving onto each other's old places don't collide
    let mut groups: Vec<(Value, Option<u64>, String, Vec<Tick>)> = Vec::new();
    for (e, mask, pid, t) in ks {
        match groups.iter_mut().find(|g| g.0 == e && g.1 == mask && g.2 == pid) {
            Some(g) => g.3.push(t),
            None => groups.push((e, mask, pid, vec![t])),
        }
    }
    s.edit_sequence("Move Keyframes", |q, _, _| {
        let (_, it) = q.find_item_mut(c).ok_or(assembly_edit::EditError::NoItem(c))?;
        let span = (it.source_in, it.source_out() - Tick(1));
        for (e, mask, pid, ts) in &groups {
            key_param(it, e, *mask, pid)?.shift_keyframes(ts, dt, 0.0, (f64::MIN, f64::MAX), span);
        }
        Ok(())
    })?;
    Ok(Value::Null)
}

fn delete(s: &mut Session, p: &Value) -> Result<Value> {
    let c = clip_p(p, "clip").ok_or_else(|| bad("effects.deleteKeyframes", "need `clip`"))?;
    let ks = keys(p);
    if ks.is_empty() {
        return Err(bad("effects.deleteKeyframes", "need `keys`"));
    }
    let n = delete_keys(s, c, &ks, "Delete Keyframes")?;
    Ok(json!({"deleted": n}))
}

fn copy(s: &mut Session, p: &Value) -> Result<Value> {
    let c = clip_p(p, "clip").ok_or_else(|| bad("effects.copyKeyframes", "need `clip`"))?;
    let (_, it) = s.active_sequence().and_then(|q| q.find_item(c)).ok_or(assembly_edit::EditError::NoItem(c))?;
    let mut out: Vec<(String, String, Keyframe)> = Vec::new();
    // ponytail: mask-property keys are not copied (Effect Controls copies effect params only)
    for (e, _, pid, t) in keys(p).into_iter().filter(|k| k.1.is_none()) {
        if let Some(inst) = effect_index(it, &e).and_then(|i| it.effects.get(i))
            && let Some(k) = inst.params.get(&pid).and_then(|prm| prm.keyframes.iter().find(|k| k.time == t))
        {
            out.push((inst.effect.clone(), pid, k.clone()));
        }
    }
    let Some(t0) = out.iter().map(|k| k.2.time).min() else { return Err(bad("effects.copyKeyframes", "no keyframes to copy")) };
    for k in &mut out {
        k.2.time -= t0;
    }
    let n = out.len();
    s.state.keyframe_clipboard = out;
    // the newer copy wins Cmd+V in Effect Controls
    s.state.effect_clipboard = None;
    Ok(json!({"keyframes": n}))
}

fn paste(s: &mut Session, p: &Value) -> Result<Value> {
    if s.state.keyframe_clipboard.is_empty() {
        return Err(bad("effects.pasteKeyframes", "no copied keyframes"));
    }
    let c = clip_p(p, "clip").or_else(|| s.state.selection.first().copied()).ok_or_else(|| bad("effects.pasteKeyframes", "select a clip first"))?;
    let ks = s.state.keyframe_clipboard.clone();
    let ph = s.playhead();
    let n = s.edit_sequence("Paste Keyframes", |q, _, _| {
        let (_, it) = q.find_item_mut(c).ok_or(assembly_edit::EditError::NoItem(c))?;
        Ok(paste_into(it, &ks, ph))
    })?;
    if n == 0 {
        return Err(bad("effects.pasteKeyframes", "the clip has none of the copied parameters"));
    }
    Ok(json!({"keyframes": n}))
}

fn paste_into(it: &mut TrackItem, ks: &[(String, String, Keyframe)], ph: Tick) -> usize {
    let at = it.source_time_at(ph.clamp(it.start, it.end() - Tick(1)));
    let mut n = 0;
    for (eid, pid, k) in ks {
        let Some(prm) = it.effects.iter_mut().find(|e| &e.effect == eid).and_then(|e| e.params.get_mut(pid)) else { continue };
        if std::mem::discriminant(&prm.value) != std::mem::discriminant(&k.value) {
            continue;
        }
        let mut k = k.clone();
        k.time = at + k.time;
        // pasting onto a static parameter turns its animation on
        match prm.keyframes.binary_search_by_key(&k.time, |x| x.time) {
            Ok(i) => prm.keyframes[i] = k,
            Err(i) => prm.keyframes.insert(i, k),
        }
        n += 1;
    }
    n
}

/// Freeze / reverse / ramp on a clip's speed keyframe: the frames before it stay, the frames after
/// follow the gesture, the clip gets longer, and each gesture is one undo step.
/// Stabilizer ▸ Analyze: analyse again (also after Cancel); frames refresh.
fn stabilizer_analyze(s: &mut Session, _: &Value) -> Result<Value> {
    assembly_render::vfx::reanalyze_stabilizer();
    // the saved analyses too (they are saved again when the new ones finish)
    if !s.project.stabilizer.is_empty() {
        std::sync::Arc::make_mut(&mut s.project).stabilizer.clear();
    }
    s.bump_view();
    Ok(Value::Null)
}

/// Stabilizer ▸ Cancel: stop the running analysis; the clip shows unstabilized until Analyze.
fn stabilizer_cancel(s: &mut Session, _: &Value) -> Result<Value> {
    let cancelled = assembly_render::vfx::cancel_stabilizer_analysis();
    s.bump_view();
    Ok(json!({"cancelled": cancelled}))
}

#[cfg(test)]
pub(crate) fn assert_speed_gestures(s: &mut Session, c: ClipId) {
    let it = |s: &Session| s.active_sequence().unwrap().find_item(c).unwrap().1.clone();
    let rate = s.active_sequence().unwrap().settings.frame_rate;
    let fd = rate.frame_duration().0;
    let a = it(s);
    let m0 = a.source_in + Tick(((rate.tick_of(12).0) as f64 * a.speed.abs()).round() as i64);
    s.execute("effects.addKeyframe", json!({"clip": c.0, "effect": "time_remap", "param": "speed", "mediaTime": m0.0})).unwrap();
    let base = it(s);
    let frames = |x: &TrackItem| -> Vec<i64> { (0..x.duration.0 / fd).map(|f| x.frame_time_at(x.start + rate.tick_of(f)).0 / fd).collect() };
    let old = frames(&base);
    let d0 = old.len() as i64;
    let before = s.project.clone();
    let gesture = |s: &mut Session, g: &str, len: i64| {
        s.execute("effects.speedKeyframe", json!({"clip": c.0, "mediaTime": m0.0, "gesture": g, "length": rate.tick_of(len).0})).unwrap();
        frames(&it(s))
    };
    // freeze 6 frames at frame 12
    let undo = s.history.undo.len();
    let f = gesture(s, "freeze", 6);
    assert_eq!(s.history.undo.len(), undo + 1);
    assert!(f.len() as i64 >= d0 + 5, "longer: {d0} -> {}", f.len());
    for (i, v) in f.iter().enumerate() {
        let i = i as i64;
        let want = if i < 12 {
            old[i as usize]
        } else if i < 18 {
            old[12]
        } else {
            old[(i - 6).min(d0 - 1) as usize]
        };
        assert!((v - want).abs() <= 1, "freeze frame {i}: {v} vs {want}");
    }
    s.undo().unwrap();
    assert_eq!(s.project, before);
    // reverse 4 frames: back to frame 8, forward to 12 again, then on
    let f = gesture(s, "reverse", 4);
    assert!(f.len() as i64 >= d0 + 7, "longer: {d0} -> {}", f.len());
    for (i, v) in f.iter().enumerate() {
        let i = i as i64;
        let want = if i < 12 {
            old[i as usize]
        } else if i < 16 {
            old[(24 - i) as usize]
        } else {
            old[(i - 8).min(d0 - 1) as usize]
        };
        assert!((v - want).abs() <= 1, "reverse frame {i}: {v} vs {want}");
    }
    s.undo().unwrap();
    assert_eq!(s.project, before);
    // ramp: 100 % before the keyframe, 200 % after; dragging the right half 6 frames ramps it
    s.execute("effects.setKeyframe", json!({"clip": c.0, "effect": "time_remap", "param": "speed", "mediaTime": m0.0, "value": 200.0})).unwrap();
    s.execute("effects.addKeyframe", json!({"clip": c.0, "effect": "time_remap", "param": "speed", "mediaTime": base.source_in.0})).unwrap();
    s.execute("effects.setKeyframe", json!({"clip": c.0, "effect": "time_remap", "param": "speed", "mediaTime": base.source_in.0, "value": 100.0})).unwrap();
    s.execute(
        "effects.setInterpolation",
        json!({"clip": c.0, "effect": "time_remap", "param": "speed", "mediaTime": base.source_in.0, "interpolation": "hold"}),
    )
    .unwrap();
    let step = frames(&it(s));
    let f = gesture(s, "ramp", 6);
    assert_eq!(f[..12], step[..12], "before the ramp: unchanged");
    assert!((f[18] - f[12] - 9).abs() <= 1, "ramp averages 150 %: {} -> {}", f[12], f[18]);
    assert!(f.len() >= step.len(), "the ramp is slower than the step: {} vs {}", f.len(), step.len());
    // hostile params refuse without an edit
    let n = s.history.undo.len();
    for p in [
        json!({"clip": c.0, "mediaTime": m0.0 + 1, "gesture": "freeze", "length": fd}),
        json!({"clip": c.0, "mediaTime": m0.0, "gesture": "spin", "length": fd}),
        json!({"clip": c.0, "mediaTime": m0.0, "gesture": "freeze", "length": 0}),
        json!({"clip": c.0, "mediaTime": m0.0, "gesture": "freeze", "length": -fd}),
    ] {
        assert!(s.execute("effects.speedKeyframe", p.clone()).is_err(), "{p}");
    }
    assert_eq!(s.history.undo.len(), n);
}

/// The reference editor's Time Remapping speed-keyframe drags on the clip's Speed rubber band, at the speed
/// keyframe at `mediaTime`, over `length` of clip time (the clip refits its length afterwards):
/// - `freeze` (Cmd+Option-drag): the frame at the keyframe holds for `length`, then playback
///   continues as before (later keys move right by `length`);
/// - `reverse` (Cmd-drag): plays backwards for `length`, then forwards for `length` back to the
///   keyframe's frame, then continues (later keys move right by twice `length`);
/// - `ramp` (drag a keyframe half, FX-053): the speed change at the keyframe becomes a ramp over
///   `length` (positive = the right half moves right, negative = the left half moves left).
fn speed_keyframe(s: &mut Session, p: &Value) -> Result<Value> {
    const ID: &str = "effects.speedKeyframe";
    let c = clip_p(p, "clip").ok_or_else(|| bad(ID, "need `clip`"))?;
    let m = Tick(p.get("mediaTime").and_then(Value::as_i64).ok_or_else(|| bad(ID, "need `mediaTime`"))?);
    let len = p.get("length").and_then(Value::as_i64).filter(|l| *l != 0).ok_or_else(|| bad(ID, "need a non-zero `length`"))?;
    let gesture = str_p(p, "gesture").unwrap_or("").to_string();
    s.edit_sequence("Speed Keyframe", |q, _, _| {
        let (_, it) = q.find_item_mut(c).ok_or(assembly_edit::EditError::NoItem(c))?;
        // clip time -> media time (keys sit at linear media time)
        let len = Tick((len as f64 * it.speed.abs()).round() as i64);
        let clip_in = it.source_in;
        let prm = it.effect_mut("time_remap").and_then(|e| e.params.get_mut("speed")).ok_or_else(|| bad(ID, "the clip has no Time Remapping"))?;
        speed_gesture(prm, m, &gesture, len, clip_in).map_err(|e| bad(ID, e))
    })?;
    Ok(Value::Null)
}

/// The keyframe edit behind `effects.speedKeyframe` (`len` in media ticks).
fn speed_gesture(p: &mut Param, m: Tick, gesture: &str, len: Tick, clip_in: Tick) -> std::result::Result<(), &'static str> {
    let i = p.keyframes.binary_search_by_key(&m, |k| k.time).map_err(|_| "no speed keyframe there")?;
    let va = p.keyframes.get(i).and_then(|k| k.value.as_f64()).ok_or("not a speed keyframe")?;
    let before = m - Tick(1);
    let vb = if m > clip_in { p.f64_at(before) } else { va };
    let key = |t: Tick, v: f64, interp: Interpolation| Keyframe { interp, ..Keyframe::new(t, ParamValue::Float(v)) };
    let put = |p: &mut Param, k: Keyframe| {
        let at = p.keyframes.partition_point(|x| x.time < k.time);
        p.keyframes.retain(|x| x.time != k.time);
        p.keyframes.insert(at.min(p.keyframes.len()), k);
    };
    let shift = |p: &mut Param, by: Tick| {
        for k in p.keyframes.iter_mut().filter(|k| k.time >= m) {
            k.time = Tick(k.time.0.saturating_add(by.0));
        }
    };
    match gesture {
        "freeze" | "reverse" => {
            if len <= Tick::ZERO {
                return Err("freeze and reverse drag to the right");
            }
            // the speed up to the keyframe stays what it was (a ramp into it would now end at 0)
            if m > clip_in && p.keyframes.get(i.wrapping_sub(1)).is_none_or(|k| k.interp != Interpolation::Hold) {
                put(p, key(before, vb, Interpolation::Hold));
            }
            if gesture == "freeze" {
                shift(p, len);
                put(p, key(m, 0.0, Interpolation::Hold));
            } else {
                shift(p, Tick(len.0.saturating_mul(2)));
                put(p, key(m, -va, Interpolation::Hold));
                put(p, key(m + len, va, Interpolation::Hold));
            }
        }
        "ramp" => {
            // stays between the neighbouring keyframes
            if len > Tick::ZERO {
                let next = p.keyframes.get(i + 1).map(|k| k.time - Tick(1)).unwrap_or(Tick(i64::MAX));
                let to = Tick(m.0.saturating_add(len.0)).min(next);
                if let Some(k) = p.keyframes.get_mut(i).filter(|_| to > m) {
                    k.time = to;
                    put(p, key(m, vb, Interpolation::Linear));
                }
            } else {
                let prev = i.checked_sub(1).and_then(|j| p.keyframes.get(j)).map(|k| k.time + Tick(1)).unwrap_or(clip_in);
                let from = Tick(m.0.saturating_add(len.0)).max(prev);
                if from < m {
                    put(p, key(from, vb, Interpolation::Linear));
                }
            }
        }
        _ => return Err("`gesture` is freeze, reverse or ramp"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_copy_paste_keyframes() {
        let mut s = Session::default();
        s.execute("file.openDemoProject", json!({})).unwrap();
        let q = s.active_sequence().unwrap();
        let (a, b) = (q.video_tracks[0].items[1].clone(), q.video_tracks[0].items[2].clone());
        let motion = a.effects.iter().position(|e| e.effect == "motion").unwrap();
        let sec = 254_016_000_000_i64;
        // three Scale keyframes on clip a, one second apart
        for (i, v) in [50.0, 80.0, 120.0].into_iter().enumerate() {
            s.execute("playhead.set", json!({"time": a.start.0 + i as i64 * sec})).unwrap();
            if i == 0 {
                s.execute("effects.toggleAnimation", json!({"clip": a.id.0, "effect": "motion", "param": "scale"})).unwrap();
            }
            s.execute("effects.setParam", json!({"clip": a.id.0, "effect": "motion", "param": "scale", "value": v})).unwrap();
        }
        let scale = |s: &Session, c: ClipId| s.active_sequence().unwrap().find_item(c).unwrap().1.effect("motion").unwrap().params["scale"].clone();
        let kt: Vec<i64> = scale(&s, a.id).keyframes.iter().map(|k| k.time.0).collect();
        assert_eq!(kt.len(), 3);
        let key = |t: i64| json!({"effect": motion, "param": "scale", "mediaTime": t});
        // copy the last two, paste onto clip b at its start + 0.5 s: spacing kept
        assert!(s.execute("effects.pasteKeyframes", json!({"clip": b.id.0})).is_err(), "nothing copied yet");
        s.execute("effects.copyKeyframes", json!({"clip": a.id.0, "keys": [key(kt[1]), key(kt[2])]})).unwrap();
        s.execute("playhead.set", json!({"time": b.start.0 + sec / 2})).unwrap();
        s.execute("effects.pasteKeyframes", json!({"clip": b.id.0})).unwrap();
        let kb = scale(&s, b.id).keyframes;
        assert_eq!(kb.len(), 2);
        assert_eq!((kb[1].time - kb[0].time).0, kt[2] - kt[1], "spacing kept");
        assert_eq!(kb[0].time, b.source_time_at(s.playhead()), "first key on the playhead");
        assert_eq!(kb[1].value, assembly_project::ParamValue::Float(120.0));
        // copying clips afterwards clears the copied keyframes (the newer copy wins Cmd+V)
        s.execute("timeline.select", json!({"clips": [b.id.0]})).unwrap();
        s.execute("edit.copy", json!({})).unwrap();
        assert!(s.state.keyframe_clipboard.is_empty(), "clip copy clears copied keyframes");
        // delete two of a's keys in one undo step
        let undo = s.history.undo.len();
        s.execute("effects.deleteKeyframes", json!({"clip": a.id.0, "keys": [key(kt[0]), key(kt[2])]})).unwrap();
        assert_eq!(scale(&s, a.id).keyframes.len(), 1);
        assert_eq!(s.history.undo.len(), undo + 1);
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(scale(&s, a.id).keyframes.len(), 3);
        assert!(s.execute("effects.deleteKeyframes", json!({"clip": a.id.0, "keys": []})).is_err());
        // both public ids run `delete_keys`: effect by id, an unknown param refuses the whole edit
        let named = |t: i64, p: &str| json!({"effect": "motion", "param": p, "mediaTime": t});
        assert!(s.execute("effects.deleteKeyframes", json!({"clip": a.id.0, "keys": [named(kt[0], "scale"), named(kt[1], "nope")]})).is_err());
        assert_eq!(scale(&s, a.id).keyframes.len(), 3, "nothing deleted");
        s.execute("effects.deleteKeyframes", json!({"clip": a.id.0, "keys": [named(kt[0], "scale")]})).unwrap();
        s.execute("effects.deleteKeyframe", json!({"clip": a.id.0, "effect": "motion", "param": "scale", "mediaTimes": [kt[1]]})).unwrap();
        s.execute("effects.deleteKeyframe", json!({"clip": a.id.0, "effect": "motion", "param": "scale", "mediaTime": kt[2]})).unwrap();
        assert!(scale(&s, a.id).keyframes.is_empty());
        assert!(s.execute("effects.deleteKeyframe", json!({"clip": a.id.0, "effect": "motion", "param": "scale"})).is_err(), "need a time");
        assert!(s.execute("effects.deleteKeyframe", json!({"clip": a.id.0, "effect": "nope", "param": "scale", "mediaTime": 0})).is_err());
    }

    #[test]
    fn speed_keyframe_freeze_reverse_ramp() {
        let mut s = Session::default();
        s.execute("file.openDemoProject", json!({})).unwrap();
        let c = s.active_sequence().unwrap().video_tracks[0].items.iter().max_by_key(|i| i.start).unwrap().id;
        super::assert_speed_gestures(&mut s, c);
    }

    #[test]
    fn stabilizer_analyze_and_cancel_refresh_frames_without_an_edit() {
        let mut s = Session::default();
        s.execute("file.openDemoProject", json!({})).unwrap();
        let (rev, undo) = (s.revision, s.history.undo.len());
        s.execute("effects.stabilizerAnalyze", json!({})).unwrap();
        assert!(s.revision > rev, "frames refresh");
        assert_eq!(s.execute("effects.stabilizerCancel", json!({})).unwrap(), json!({"cancelled": false}), "nothing running");
        assert_eq!(s.history.undo.len(), undo, "not an edit");
    }

    #[test]
    fn move_keyframes_across_params_in_one_undo() {
        let mut s = Session::default();
        s.execute("file.openDemoProject", json!({})).unwrap();
        let a = s.active_sequence().unwrap().video_tracks[0].items[1].clone();
        let sec = 254_016_000_000_i64;
        for (param, value) in [("scale", 50.0), ("rotation", 10.0)] {
            for i in 0..2 {
                s.execute("playhead.set", json!({"time": a.start.0 + i * sec})).unwrap();
                if i == 0 {
                    s.execute("effects.toggleAnimation", json!({"clip": a.id.0, "effect": "motion", "param": param})).unwrap();
                }
                s.execute("effects.setParam", json!({"clip": a.id.0, "effect": "motion", "param": param, "value": value + i as f64})).unwrap();
            }
        }
        let times = |s: &Session, p: &str| -> Vec<i64> {
            s.active_sequence().unwrap().find_item(a.id).unwrap().1.effect("motion").unwrap().params[p].keyframes.iter().map(|k| k.time.0).collect()
        };
        let (sc, ro) = (times(&s, "scale"), times(&s, "rotation"));
        let key = |p: &str, t: i64| json!({"effect": "motion", "param": p, "mediaTime": t});
        let undo = s.history.undo.len();
        // both scale keys (the first lands where the second was) and the second rotation key
        s.execute("effects.moveKeyframes", json!({"clip": a.id.0, "keys": [key("scale", sc[0]), key("scale", sc[1]), key("rotation", ro[1])], "dt": sec}))
            .unwrap();
        assert_eq!(times(&s, "scale"), vec![sc[0] + sec, sc[1] + sec], "no collision between moving keys");
        assert_eq!(times(&s, "rotation"), vec![ro[0], ro[1] + sec]);
        assert_eq!(s.history.undo.len(), undo + 1);
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(times(&s, "scale"), sc);
        assert!(s.execute("effects.moveKeyframes", json!({"clip": a.id.0, "keys": [key("nope", sc[0])], "dt": 1})).is_err());
        assert!(s.execute("effects.moveKeyframes", json!({"clip": a.id.0, "keys": [key("scale", sc[0])]})).is_err(), "need dt");
    }
}

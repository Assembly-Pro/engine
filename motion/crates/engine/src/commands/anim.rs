//! Keyframe clipboard, selection, nudging, direct key/ease edits (Graph Editor handles) and key
//! inspection for the Keyframe Velocity / Keyframe Interpolation dialogs.

use assembly_motion_keyframe::{Ease, Interp, Keyframe, key_at, retime_roving, side_ease};
use assembly_motion_project::{LayerId, Property, Uid};
use assembly_motion_time::Tick;
use serde_json::{Value, json};

use super::prop::prop_ref;
use super::{CommandSpec, bad, comp_id, f_p, has_comp, has_keys, layers_p, merge_p, str_p, time_p};
use crate::{EngineError, KeyClip, KeyRef, Result, Session, cmd, query};

fn has_key_clip(s: &Session) -> std::result::Result<(), String> {
    has_comp(s)?;
    if s.state.key_clipboard.is_empty() { Err("no keyframes have been copied".into()) } else { Ok(()) }
}

/// Copy the selected keyframes (Edit ▸ Copy with keys selected).
fn copy(s: &mut Session, _: &Value) -> Result<Value> {
    let comp = s.active_comp().ok_or(EngineError::NoComp)?;
    let mut groups: std::collections::BTreeMap<(LayerId, Uid), Vec<Tick>> = Default::default();
    for k in &s.state.selected_keys {
        groups.entry((k.layer, k.prop)).or_default().push(k.time);
    }
    // Earliest selected key in comp time: pasted keys keep their offsets from it.
    let mut earliest: Option<Tick> = None;
    for ((lid, _), times) in &groups {
        if let Some(l) = comp.layer(*lid) {
            for t in times {
                let ct = l.comp_time(*t);
                earliest = Some(earliest.map_or(ct, |e: Tick| e.min(ct)));
            }
        }
    }
    let earliest = earliest.ok_or_else(|| bad("keys.copy", "select keyframes first"))?;
    let mut clip = vec![];
    for ((lid, uid), times) in groups {
        let Some(l) = comp.layer(lid) else { continue };
        let Some(pr) = l.props.find(uid) else { continue };
        let Some(path) = l.props.match_path_of(uid) else { continue };
        let mut keys: Vec<Keyframe> = pr.keys.iter().filter(|k| times.contains(&k.time)).cloned().collect();
        for k in &mut keys {
            k.time = l.comp_time(k.time) - earliest;
        }
        clip.push(KeyClip { layer: lid, path, keys });
    }
    let n: usize = clip.iter().map(|c| c.keys.len()).sum();
    s.state.key_clipboard = clip;
    s.state.clip_is_keys = true;
    s.state.clip_is_values = false;
    Ok(json!(n))
}

/// Edit ▸ Copy with Mask Path / shape Path properties selected (and no keys): their values at the
/// CTI go on the keyframe clipboard as one key each at 0 (the reference motion graphics app copies a path's current value; it
/// pastes into mask paths, shape paths, or onto a layer as a new mask). False (nothing copied)
/// unless every selected property is a path.
pub(crate) fn copy_path_values(s: &mut Session) -> bool {
    let Some(comp) = s.active_comp() else { return false };
    let t = time_p(s, &Value::Null, Some(comp));
    let mut clip = vec![];
    for (lid, uid) in &s.state.selected_props {
        let Some(l) = comp.layer(*lid) else { return false };
        let Some(pr) = l.props.find(*uid) else { return false };
        if !matches!(pr.value, assembly_motion_keyframe::Value::Path(_)) {
            return false;
        }
        let Some(path) = l.props.match_path_of(*uid) else { return false };
        clip.push(KeyClip { layer: *lid, path, keys: vec![Keyframe::new(Tick::ZERO, pr.value_at(l.layer_time(t)))] });
    }
    if clip.is_empty() {
        return false;
    }
    s.state.clipboard.clear();
    s.state.effect_clipboard.clear();
    s.state.link_clipboard = None;
    s.state.key_clipboard = clip;
    s.state.clip_is_keys = true;
    s.state.clip_is_values = true;
    true
}

/// Values of the same kind (and dimensionality) can receive each other's keys.
fn compatible(a: &Property, b: &assembly_motion_keyframe::Value) -> bool {
    a.value.kind_name() == b.kind_name() && a.value.components().len() == b.components().len()
}

/// Paste copied keyframes at the current time into the target layers' properties.
fn paste(s: &mut Session, p: &Value) -> Result<Value> {
    let clip = s.state.key_clipboard.clone();
    let values = s.state.clip_is_values;
    if clip.is_empty() {
        return Err(bad("keys.paste", "no keyframes have been copied"));
    }
    let cid = comp_id(s, p)?;
    let comp = s.project.comp(cid).ok_or(EngineError::NoComp)?;
    let t = exact_tick(p, "timeTicks", "keys.paste")?.unwrap_or_else(|| time_p(s, p, Some(comp)));
    let (_, mut targets) = layers_p(s, p)?;
    if targets.is_empty() {
        targets = clip.iter().map(|c| c.layer).collect();
        targets.dedup();
    }
    let explicit = match (p.get("prop").and_then(Value::as_u64), str_p(p, "path"), targets.first().and_then(|l| comp.layer(*l))) {
        (Some(u), _, _) => Some(u),
        (None, Some(path), Some(l)) => Some(l.props.resolve_prop(path).map_err(|e| bad("keys.paste", e))?.uid),
        _ => None,
    };
    // Keys copied from several layers, pasted onto as many layers: the first copied layer's keys
    // go to the first target and so on (else every target gets every copied property).
    let mut sources: Vec<LayerId> = clip.iter().map(|c| c.layer).collect();
    sources.dedup();
    let paired = sources.len() > 1 && sources.len() == targets.len();
    // (layer, prop uid, clip index)
    let mut plan: Vec<(LayerId, Uid, usize)> = vec![];
    for (ti, lid) in targets.iter().enumerate() {
        let Some(l) = comp.layer(*lid) else { continue };
        for (ci, c) in clip.iter().enumerate() {
            if paired && sources.get(ti) != Some(&c.layer) {
                continue;
            }
            let Some(sample) = c.keys.first().map(|k| &k.value) else { continue };
            let selected = || s.state.selected_props.iter().filter(|(sl, _)| sl == lid).filter_map(|(_, u)| l.props.find(*u)).find(|pr| compatible(pr, sample));
            let target = if values {
                // Copied path values go only where asked (else they become new masks); several
                // copied paths always become masks.
                if clip.len() == 1 { explicit.and_then(|u| l.props.find(u)).or_else(selected) } else { None }
            } else if clip.len() == 1 {
                explicit.and_then(|u| l.props.find(u)).or_else(selected).or_else(|| l.props.prop(&c.path))
            } else {
                l.props.prop(&c.path)
            };
            if let Some(pr) = target.filter(|pr| compatible(pr, sample) && !pr.static_only) {
                plan.push((*lid, pr.uid, ci));
            }
        }
    }
    // A copied path pasted into Position (or another spatial property) becomes a motion path.
    if plan.is_empty()
        && let [c] = clip.as_slice()
        && let Some(assembly_motion_keyframe::Value::Path(path)) = c.keys.first().map(|k| &k.value)
    {
        let spatial = |pr: &&Property| pr.spatial && matches!(pr.value, assembly_motion_keyframe::Value::Vec2(_) | assembly_motion_keyframe::Value::Vec3(_));
        let target = targets.iter().find_map(|lid| {
            let l = comp.layer(*lid)?;
            let sel = || s.state.selected_props.iter().filter(|(sl, _)| sl == lid).filter_map(|(_, u)| l.props.find(*u)).find(spatial);
            explicit.and_then(|u| l.props.find(u)).filter(spatial).or_else(sel).map(|pr| (*lid, pr.uid))
        });
        if let Some((lid, uid)) = target {
            let dur = f_p(p, "duration").filter(|d| d.is_finite() && *d > 0.0).unwrap_or(2.0);
            return paste_path_as_motion(s, cid, lid, uid, path.clone(), t, Tick::from_seconds_f64(dur));
        }
    }
    if plan.is_empty() && values {
        return paste_paths_as_masks(s, cid, &targets, &clip);
    }
    if plan.is_empty() {
        return Err(bad("keys.paste", "no compatible property to paste into (select a property of the same type)"));
    }
    s.edit("Paste Keyframes", None, |proj, st| {
        let comp = proj.comp_mut(cid).ok_or(EngineError::NoComp)?;
        let mut sel = vec![];
        for (lid, uid, ci) in &plan {
            let Some(l) = comp.layer_mut(*lid) else { continue };
            let times: Vec<Tick> = clip[*ci].keys.iter().map(|k| l.layer_time(t + k.time)).collect();
            let Some(pr) = l.props.find_mut(*uid) else { continue };
            // A copied value sets an unanimated property (an animated one gets a key at the CTI).
            if values && pr.keys.is_empty() {
                if let Some(v) = pr.value.coerce_json(&clip[*ci].keys[0].value.to_json()) {
                    pr.value = v;
                }
                continue;
            }
            let spatial = pr.spatial;
            for (k, lt) in pasted_eases(&clip[*ci].keys, spatial).into_iter().zip(times) {
                let mut k = k;
                k.time = lt;
                if let Some(v) = pr.value.coerce_json(&k.value.to_json()) {
                    k.value = v;
                }
                if pr.hold_only {
                    k = k.hold();
                }
                match pr.keys.binary_search_by(|x| x.time.cmp(&k.time)) {
                    Ok(i) => pr.keys[i] = k,
                    Err(i) => pr.keys.insert(i, k),
                }
                sel.push(KeyRef { layer: *lid, prop: *uid, time: lt });
            }
            retime_roving(&mut pr.keys, pr.spatial);
        }
        st.selected_keys = sel;
        Ok(json!(st.selected_keys.len()))
    })
}

/// The speeds the reference motion graphics app gives pasted keys (the reference motion graphics app 22.6, `ae_kfops_oracle` copy-paste /
/// paste-multi-scale / paste-all-scale): the last copied key's outgoing speed is 0; on
/// multi-dimensional, non-spatial values the first copied key's incoming speed is 0 and a
/// dimension that does not change across a copied segment has 0 speed on both its sides.
/// Influences, interpolation and scalar incoming speeds are kept.
fn pasted_eases(keys: &[Keyframe], spatial: bool) -> Vec<Keyframe> {
    let mut out = keys.to_vec();
    let n = out.len();
    let multi = !spatial && keys.first().is_some_and(|k| k.value.components().len() > 1);
    for i in 0..n {
        if i + 1 == n {
            out[i].out_ease.iter_mut().for_each(|e| e.speed = 0.0);
        }
        if !multi {
            continue;
        }
        if i == 0 {
            out[i].in_ease.iter_mut().for_each(|e| e.speed = 0.0);
        }
        let here = keys[i].value.components();
        for (j, other) in [(i.checked_sub(1), false), (Some(i + 1).filter(|&j| j < n), true)] {
            let Some(o) = j.and_then(|j| keys.get(j)).map(|k| k.value.components()) else { continue };
            let side = if other { &mut out[i].out_ease } else { &mut out[i].in_ease };
            for (d, e) in side.iter_mut().enumerate() {
                if here.get(d).is_some_and(|a| o.get(d) == Some(a)) {
                    e.speed = 0.0;
                }
            }
        }
    }
    out
}

/// A mask or shape path pasted into a spatial property (the reference motion graphics app "Create a motion path from a mask,
/// shape or paint path"; docs-based): one key per vertex (a closed path returns to its first
/// vertex), the path's tangents as spatial tangents, spanning `dur` (the reference motion graphics app's default is 2 seconds)
/// from the paste time. The keys between the first and last rove, so the speed is constant
/// along the path. Vertices are used as the property's values as they are (no space change).
fn paste_path_as_motion(
    s: &mut Session,
    cid: assembly_motion_project::ItemId,
    lid: LayerId,
    uid: Uid,
    path: assembly_motion_keyframe::ShapePath,
    t: Tick,
    dur: Tick,
) -> Result<Value> {
    let n = path.vertices.len();
    if n < 2 {
        return Err(bad("keys.paste", "the copied path needs two or more vertices to become a motion path"));
    }
    let mut idx: Vec<usize> = (0..n).collect();
    if path.closed {
        idx.push(0);
    }
    s.edit("Paste", None, |proj, st| {
        let comp = proj.comp_mut(cid).ok_or(EngineError::NoComp)?;
        let l = comp.layer_mut(lid).ok_or(EngineError::NoComp)?;
        let (t0, t1) = (l.layer_time(t), l.layer_time(t + dur));
        let pr = l.props.find_mut(uid).ok_or_else(|| bad("keys.paste", "no property"))?;
        let z = pr.value.components().get(2).copied().unwrap_or(0.0);
        let last = idx.len() - 1;
        let mut keys = vec![];
        for (j, &i) in idx.iter().enumerate() {
            let (Some(v), Some(ti), Some(to)) = (path.vertices.get(i), path.in_tangents.get(i), path.out_tangents.get(i)) else { continue };
            // Times are placeholders between the ends; roving retimes them by path length.
            let time = Tick(t0.0 + ((t1.0 - t0.0) as f64 * j as f64 / last as f64) as i64);
            let mut k = Keyframe::new(time, pr.value.with_components(&[v[0], v[1], z]));
            k.in_interp = Interp::Linear;
            k.out_interp = Interp::Linear;
            k.spatial_auto = false;
            k.spatial_in = [ti[0], ti[1], 0.0];
            k.spatial_out = [to[0], to[1], 0.0];
            k.roving = j != 0 && j != last;
            keys.push(k);
        }
        // The pasted span replaces the keys it covers.
        pr.keys.retain(|k| k.time < t0 || k.time > t1);
        for k in keys {
            match pr.keys.binary_search_by(|x| x.time.cmp(&k.time)) {
                Ok(i) => pr.keys[i] = k,
                Err(i) => pr.keys.insert(i, k),
            }
        }
        retime_roving(&mut pr.keys, pr.spatial);
        st.selected_keys = pr.keys.iter().filter(|k| k.time >= t0 && k.time <= t1).map(|k| KeyRef { layer: lid, prop: uid, time: k.time }).collect();
        Ok(json!({"layer": lid.0, "prop": uid, "keys": st.selected_keys.len()}))
    })
}

/// Paste copied path values onto layers with no path property selected: each becomes a new
/// Add mask (the reference motion graphics app pastes a copied Mask Path or shape Path onto a layer as a new mask).
fn paste_paths_as_masks(s: &mut Session, cid: assembly_motion_project::ItemId, targets: &[LayerId], clip: &[KeyClip]) -> Result<Value> {
    let paths: Vec<assembly_motion_keyframe::ShapePath> = clip
        .iter()
        .filter_map(|c| match c.keys.first().map(|k| &k.value) {
            Some(assembly_motion_keyframe::Value::Path(p)) => Some(p.clone()),
            _ => None,
        })
        .collect();
    let cycle = s.prefs.appearance.cycle_mask_colors;
    s.edit("Paste", None, |proj, st| {
        let mut next = proj.next_id;
        let comp = proj.comp_mut(cid).ok_or(EngineError::NoComp)?;
        let mut made = vec![];
        for lid in targets {
            let Some(l) = comp.layer_mut(*lid) else { continue };
            let Some(masks) = l.props.sub_mut("masks") else { continue };
            for path in &paths {
                let k = masks.children.len();
                let g = assembly_motion_project::build::mask(
                    &mut assembly_motion_project::build::Ids(&mut next),
                    &format!("Mask {}", k + 1),
                    path.clone(),
                    assembly_motion_project::MaskMode::Add,
                    crate::prefs::mask_color(cycle, k),
                );
                made.push(json!({"layer": lid.0, "mask": g.uid}));
                masks.children.push(g.into());
            }
        }
        proj.next_id = next;
        if made.is_empty() {
            return Err(bad("keys.paste", "select a layer that can have masks, or a path property, to paste the path into"));
        }
        st.selected_keys.clear();
        Ok(json!({"masks": made}))
    })
}

/// Select every keyframe of the selected properties, or of the given / selected layers.
fn select_all(s: &mut Session, p: &Value) -> Result<Value> {
    let (cid, mut layers) = layers_p(s, p)?;
    let comp = s.project.comp(cid).ok_or(EngineError::NoComp)?;
    let mut sel = vec![];
    if let Some(visible) = super::visible_p(p) {
        // Ctrl+Alt+A in the Timeline: every key it shows (its revealed properties).
        for (lid, uid) in visible {
            if let Some(pr) = comp.layer(lid).and_then(|l| l.props.find(uid)) {
                sel.extend(pr.keys.iter().map(|k| KeyRef { layer: lid, prop: uid, time: k.time }));
            }
        }
    } else if p.get("layers").is_none() && p.get("layer").is_none() && !s.state.selected_props.is_empty() {
        for (lid, uid) in &s.state.selected_props {
            if let Some(pr) = comp.layer(*lid).and_then(|l| l.props.find(*uid)) {
                sel.extend(pr.keys.iter().map(|k| KeyRef { layer: *lid, prop: *uid, time: k.time }));
            }
        }
    } else {
        if layers.is_empty() {
            layers = comp.layers.iter().map(|l| l.id).collect();
        }
        for l in comp.layers.iter().filter(|l| layers.contains(&l.id)) {
            l.props.walk("", &mut |_, pr| sel.extend(pr.keys.iter().map(|k| KeyRef { layer: l.id, prop: pr.uid, time: k.time })));
        }
    }
    // Keys of locked layers can't be selected.
    sel.retain(|k| comp.layer(k.layer).is_some_and(|l| !l.switches.locked));
    s.state.selected_keys = sel;
    Ok(json!(s.state.selected_keys.len()))
}

/// The keyframe context menu's Select Equal / Previous / Following Keyframes: in every property
/// with a selected key, its keys with the same value as a selected one / before the first
/// selected one / after the last selected one (the selected keys stay selected).
fn select_related(s: &mut Session, which: &str) -> Result<Value> {
    let comp = s.active_comp().ok_or(EngineError::NoComp)?;
    let mut sel = s.state.selected_keys.clone();
    let mut props: Vec<(LayerId, Uid)> = sel.iter().map(|k| (k.layer, k.prop)).collect();
    props.sort();
    props.dedup();
    for (lid, uid) in props {
        let Some(pr) = comp.layer(lid).and_then(|l| l.props.find(uid)) else { continue };
        let picked: Vec<&Keyframe> = pr.keys.iter().filter(|k| sel.iter().any(|r| r.layer == lid && r.prop == uid && r.time == k.time)).collect();
        let (Some(first), Some(last)) = (picked.iter().map(|k| k.time).min(), picked.iter().map(|k| k.time).max()) else { continue };
        for k in &pr.keys {
            let hit = match which {
                "equal" => picked.iter().any(|p| p.value == k.value),
                "previous" => k.time < first,
                _ => k.time > last,
            };
            let r = KeyRef { layer: lid, prop: uid, time: k.time };
            if hit && !sel.contains(&r) {
                sel.push(r);
            }
        }
    }
    s.state.selected_keys = sel;
    Ok(json!(s.state.selected_keys.len()))
}

/// Move the selected keys by whole frames (Alt+→ / Alt+←, Shift for 10 frames).
fn nudge(s: &mut Session, p: &Value) -> Result<Value> {
    let frames = p.get("frames").and_then(Value::as_i64).ok_or_else(|| bad("keys.nudge", "missing `frames`"))?;
    let comp = s.active_comp().ok_or(EngineError::NoComp)?;
    let d = Tick(comp.frame_duration().0.saturating_mul(frames));
    super::prop::shift_keys(s, "Nudge Keyframes", merge_p(p), d)
}

/// Tick parameters preserve source precision for the embedded graph editor.
fn exact_tick(p: &Value, key: &str, command: &str) -> Result<Option<Tick>> {
    p.get(key).map(|v| v.as_i64().map(Tick).ok_or_else(|| bad(command, format!("`{key}` must be integer ticks")))).transpose()
}

/// Edit one key directly: move it in time and/or set its value (Graph Editor drags).
fn set_key(s: &mut Session, p: &Value) -> Result<Value> {
    let (cid, lid, uid) = prop_ref(s, p, "keys.set")?;
    let t = match exact_tick(p, "timeTicks", "keys.set")? {
        Some(t) => t,
        None => Tick::from_seconds_f64(f_p(p, "time").ok_or_else(|| bad("keys.set", "missing `time` (layer time of the key)"))?),
    };
    let exact_new_t = exact_tick(p, "newTimeTicks", "keys.set")?;
    let new_t = exact_new_t.or_else(|| f_p(p, "newTime").map(Tick::from_seconds_f64));
    let value = p.get("value").cloned();
    let fr = s.project.comp(cid).map(|c| c.frame_rate);
    s.edit("Edit Keyframe", merge_p(p), |proj, st| {
        let l = super::layer_mut(proj, cid, lid)?;
        let pr = l.props.find_mut(uid).ok_or_else(|| bad("keys.set", "no property"))?;
        let i = nearest_key(&pr.keys, t).ok_or_else(|| bad("keys.set", "the property has no keyframes"))?;
        let old_t = pr.keys[i].time;
        if let Some(v) = &value {
            let nv = pr.keys[i].value.coerce_json(v).ok_or_else(|| bad("keys.set", format!("can't use {v} here")))?;
            pr.keys[i].value = nv;
        }
        let mut nt = old_t;
        if let Some(n) = new_t {
            nt = if exact_new_t.is_some() { n } else { fr.map(|r| r.snap_nearest(n)).unwrap_or(n) };
            // Keys can't pass their neighbours or share a time.
            let lo = if i > 0 { pr.keys[i - 1].time.0.saturating_add(1) } else { i64::MIN };
            let hi = if i + 1 < pr.keys.len() { pr.keys[i + 1].time.0.saturating_sub(1) } else { i64::MAX };
            nt = Tick(nt.0.clamp(lo, hi));
            pr.keys[i].time = nt;
        }
        retime_roving(&mut pr.keys, pr.spatial);
        let nt = pr.keys.get(i).map(|k| k.time).unwrap_or(nt);
        for k in st.selected_keys.iter_mut().filter(|k| k.layer == lid && k.prop == uid && k.time == old_t) {
            k.time = nt;
        }
        Ok(json!({"time": nt.seconds()}))
    })
}

fn nearest_key(keys: &[Keyframe], t: Tick) -> Option<usize> {
    if let Some(i) = key_at(keys, t) {
        return Some(i);
    }
    keys.iter().enumerate().min_by_key(|(_, k)| (i128::from(k.time.0) - i128::from(t.0)).abs()).map(|(i, _)| i)
}

/// Set one side's temporal ease of a key (Graph Editor handle drags, scripting).
fn set_ease(s: &mut Session, p: &Value) -> Result<Value> {
    let (cid, lid, uid) = prop_ref(s, p, "keys.setEase")?;
    let t = match exact_tick(p, "timeTicks", "keys.setEase")? {
        Some(t) => t,
        None => Tick::from_seconds_f64(f_p(p, "time").ok_or_else(|| bad("keys.setEase", "missing `time`"))?),
    };
    let out = match str_p(p, "side") {
        Some("in") => false,
        Some("out") => true,
        _ => return Err(bad("keys.setEase", "`side` must be in or out")),
    };
    let dim = p.get("dim").and_then(Value::as_u64).map(|d| d as usize);
    let speed = f_p(p, "speed");
    let influence = f_p(p, "influence").map(|v| (v / 100.0).clamp(0.001, 1.0));
    s.edit("Keyframe Velocity", merge_p(p), |proj, _| {
        let l = super::layer_mut(proj, cid, lid)?;
        let pr = l.props.find_mut(uid).ok_or_else(|| bad("keys.setEase", "no property"))?;
        let i = nearest_key(&pr.keys, t).ok_or_else(|| bad("keys.setEase", "no keyframes"))?;
        let spatial = pr.spatial;
        let n = if spatial && matches!(pr.keys[i].value, assembly_motion_keyframe::Value::Vec2(_) | assembly_motion_keyframe::Value::Vec3(_)) {
            1
        } else {
            pr.keys[i].value.dims().max(1)
        };
        // Dragging an Auto handle converts to Continuous Bezier. Materialize both
        // evaluated sides before clearing Auto, even when stale stored arrays have
        // the right dimension count, so the opposite influence and shape survive.
        let incoming: Vec<Ease> = (0..n).map(|d| side_ease(&pr.keys, i, d, spatial, false).unwrap_or_default()).collect();
        let outgoing: Vec<Ease> = (0..n).map(|d| side_ease(&pr.keys, i, d, spatial, true).unwrap_or_default()).collect();
        let cur = if out { &outgoing } else { &incoming };
        let k = &mut pr.keys[i];
        if k.auto_bezier {
            k.in_ease = incoming.clone();
            k.out_ease = outgoing.clone();
            k.continuous = true;
        }
        let list = if out { &mut k.out_ease } else { &mut k.in_ease };
        if list.len() != n {
            *list = cur.to_vec();
        }
        for (d, e) in list.iter_mut().enumerate() {
            if dim.is_some_and(|x| x != d) && n > 1 {
                continue;
            }
            if let Some(v) = speed {
                e.speed = v;
            }
            if let Some(v) = influence {
                e.influence = v;
            }
        }
        if out {
            k.out_interp = Interp::Bezier;
        } else {
            k.in_interp = Interp::Bezier;
        }
        k.auto_bezier = false;
        // Continuous Bezier keys keep matching speeds on both sides.
        if k.continuous {
            let src = if out { k.out_ease.clone() } else { k.in_ease.clone() };
            let other = if out { &mut k.in_ease } else { &mut k.out_ease };
            if other.len() != src.len() {
                *other = src.clone();
            }
            for (o, sv) in other.iter_mut().zip(&src) {
                o.speed = sv.speed;
            }
            k.in_interp = Interp::Bezier;
            k.out_interp = Interp::Bezier;
        }
        Ok(Value::Null)
    })
}

/// Speed units for a property (Keyframe Velocity dialog).
fn units(pr: &Property) -> &'static str {
    use assembly_motion_project::ParamUi;
    if pr.spatial {
        return "pixels/sec";
    }
    match pr.ui {
        ParamUi::Angle => "degrees/sec",
        ParamUi::Percent => "%/sec",
        ParamUi::Slider { .. } if pr.match_id == "opacity" => "%/sec",
        _ if pr.match_id == "opacity" => "%/sec",
        ParamUi::Pixels => "pixels/sec",
        _ => "units/sec",
    }
}

fn interp_name(i: Interp) -> &'static str {
    match i {
        Interp::Linear => "linear",
        Interp::Bezier => "bezier",
        Interp::Hold => "hold",
    }
}

/// Describe the selected (or given) keys: interpolation, eases per side and dimension, units.
fn info(s: &mut Session, p: &Value) -> Result<Value> {
    let comp = s.active_comp().ok_or(EngineError::NoComp)?;
    let refs: Vec<KeyRef> = match p.get("keys") {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|k| {
                let l = super::resolve_layer(comp, k.get("layer")?)?;
                Some(KeyRef { layer: l, prop: k.get("prop")?.as_u64()?, time: Tick::from_seconds_f64(k.get("time")?.as_f64()?) })
            })
            .collect(),
        _ => s.state.selected_keys.clone(),
    };
    let mut out = vec![];
    for r in refs {
        let Some(l) = comp.layer(r.layer) else { continue };
        let Some(pr) = l.props.find(r.prop) else { continue };
        let Some(i) = nearest_key(&pr.keys, r.time) else { continue };
        let k = &pr.keys[i];
        let spatial = pr.spatial && matches!(k.value, assembly_motion_keyframe::Value::Vec2(_) | assembly_motion_keyframe::Value::Vec3(_));
        let dims = if spatial { 1 } else { k.value.dims().max(1).min(if pr.shown_dims > 0 && !l.is_3d() { pr.shown_dims as usize } else { 4 }) };
        let side = |out: bool| -> Value {
            json!(
                (0..dims)
                    .map(|d| side_ease(&pr.keys, i, d, pr.spatial, out)
                        .map(|e| json!({"speed": e.speed, "influence": e.influence * 100.0}))
                        .unwrap_or(Value::Null))
                    .collect::<Vec<_>>()
            )
        };
        let temporal = if k.auto_bezier {
            "autoBezier"
        } else if k.continuous {
            "continuousBezier"
        } else if k.in_interp == k.out_interp {
            interp_name(k.in_interp)
        } else {
            "mixed"
        };
        let spatial_kind = if !spatial {
            Value::Null
        } else if k.spatial_auto {
            json!("autoBezier")
        } else if k.spatial_continuous {
            json!("continuousBezier")
        } else if k.spatial_in == [0.0; 3] && k.spatial_out == [0.0; 3] {
            json!("linear")
        } else {
            json!("bezier")
        };
        out.push(json!({
            "layer": l.id.0, "prop": pr.uid, "name": pr.name, "path": l.props.match_path_of(pr.uid),
            "time": k.time.seconds(), "compTime": l.comp_time(k.time).seconds(), "value": k.value.to_json(),
            "in": interp_name(k.in_interp), "out": interp_name(k.out_interp), "temporal": temporal,
            "autoBezier": k.auto_bezier, "continuous": k.continuous, "roving": k.roving, "spatial": spatial_kind,
            "dims": dims, "units": units(pr), "inEase": side(false), "outEase": side(true),
        }));
    }
    Ok(json!(out))
}

/// Keyframe Assistant ▸ Time-Reverse Keyframes: mirror the selected keys of each property.
fn time_reverse(s: &mut Session, _: &Value) -> Result<Value> {
    let cid = s.active_comp_id().ok_or(EngineError::NoComp)?;
    let sel = s.state.selected_keys.clone();
    s.edit("Time-Reverse Keyframes", None, |proj, st| {
        let comp = proj.comp_mut(cid).ok_or(EngineError::NoComp)?;
        let mut groups: std::collections::BTreeMap<(LayerId, Uid), Vec<Tick>> = Default::default();
        for k in &sel {
            groups.entry((k.layer, k.prop)).or_default().push(k.time);
        }
        let mut new_sel = vec![];
        for ((lid, uid), times) in groups {
            let Some(pr) = comp.layer_mut(lid).and_then(|l| l.props.find_mut(uid)) else { continue };
            let (mut picked, rest): (Vec<Keyframe>, Vec<Keyframe>) = pr.keys.drain(..).partition(|k| times.contains(&k.time));
            // The run's outer sides keep facing the same unselected neighbours, so the key that
            // ends up first keeps its own incoming side and the last its outgoing side (the reference motion graphics app 22.6,
            // engine `ae_kfops_oracle` reverse-subset).
            let outer = (picked.last().map(|k| (k.in_interp, k.in_ease.clone())), picked.first().map(|k| (k.out_interp, k.out_ease.clone())));
            assembly_motion_keyframe::time_reverse(&mut picked, pr.spatial);
            if let (Some((i, e)), Some(k)) = (outer.0, picked.first_mut()) {
                (k.in_interp, k.in_ease) = (i, e);
            }
            if let (Some((o, e)), Some(k)) = (outer.1, picked.last_mut()) {
                (k.out_interp, k.out_ease) = (o, e);
            }
            new_sel.extend(picked.iter().map(|k| KeyRef { layer: lid, prop: uid, time: k.time }));
            pr.keys = rest;
            for k in picked {
                match pr.keys.binary_search_by(|x| x.time.cmp(&k.time)) {
                    Ok(i) => pr.keys[i] = k,
                    Err(i) => pr.keys.insert(i, k),
                }
            }
        }
        st.selected_keys = new_sel;
        Ok(json!(st.selected_keys.len()))
    })
}

fn keys_or_layers(s: &Session) -> std::result::Result<(), String> {
    has_comp(s)
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!("keys.copy", "Copy Keyframes", [], None, "{}", has_keys, copy),
        cmd!(
            "keys.paste",
            "Paste Keyframes",
            [],
            None,
            "{layers?, prop?|path?, time?|timeTicks?, duration? (s, a path pasted into Position: 2)}",
            has_key_clip,
            paste
        ),
        cmd!(
            "keys.selectAll",
            "Select All Keyframes",
            [],
            Some("Cmd+Alt+A"),
            "{layers?, visible?: [{layer, prop}] (every key of these properties)}",
            keys_or_layers,
            select_all
        ),
        cmd!("keys.nudge", "Nudge Keyframes", [], None, "{frames, merge?}", has_keys, nudge),
        cmd!("keys.nudgeForward", "Move Keyframes 1 Frame Later", [], Some("Alt+ArrowRight"), "{}", has_keys, |s, _| nudge(s, &json!({"frames": 1}))),
        cmd!("keys.nudgeBackward", "Move Keyframes 1 Frame Earlier", [], Some("Alt+ArrowLeft"), "{}", has_keys, |s, _| nudge(s, &json!({"frames": -1}))),
        cmd!("keys.nudgeForward10", "Move Keyframes 10 Frames Later", [], Some("Alt+Shift+ArrowRight"), "{}", has_keys, |s, _| nudge(
            s,
            &json!({"frames": 10})
        )),
        cmd!("keys.nudgeBackward10", "Move Keyframes 10 Frames Earlier", [], Some("Alt+Shift+ArrowLeft"), "{}", has_keys, |s, _| nudge(
            s,
            &json!({"frames": -10})
        )),
        cmd!(
            "keys.set",
            "Edit Keyframe",
            [],
            None,
            "{layer?, path|prop, time? (layer s)|timeTicks?, newTime?|newTimeTicks?, value?, merge?}",
            has_comp,
            set_key
        ),
        cmd!("keys.selectEqual", "Select Equal Keyframes", [], None, "{}", has_keys, |s, _| select_related(s, "equal")),
        cmd!("keys.selectPrevious", "Select Previous Keyframes", [], None, "{}", has_keys, |s, _| select_related(s, "previous")),
        cmd!("keys.selectFollowing", "Select Following Keyframes", [], None, "{}", has_keys, |s, _| select_related(s, "following")),
        cmd!(
            "keys.setEase",
            "Set Keyframe Ease",
            [],
            None,
            "{layer?, path|prop, time? (layer s)|timeTicks?, side: in|out, dim?, speed?, influence? %, merge?}",
            has_comp,
            set_ease
        ),
        cmd!("keys.timeReverse", "Time-Reverse Keyframes", ["Animation", "Keyframe Assistant"], None, "{}", has_keys, time_reverse),
        query!("keys.info", "Keyframe Info", "{keys?: [{layer, prop, time}]}", info),
    ]
}

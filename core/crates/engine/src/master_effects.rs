//! Master clip effects (FX-067, Effect Controls ▸ Source tab): standard video effects stored on
//! a project item and applied to every use of its media, ahead of each clip's own effects
//! (`assembly_render::with_master`). The `effects.*` editing commands take `{"master": item}`
//! in place of `clip`; parameters are evaluated in source time, so `time` is a source time
//! (ticks, default 0).

use assembly_project::{EffectKind, ItemId, ItemKind, Project, resolve_auto_points};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::commands::{bad, json_to_param, str_p, u64_p};
use crate::{EngineError, Result, Session};

fn fx<'a>(pr: &'a mut Project, id: ItemId, cmd: &str) -> Result<&'a mut Vec<assembly_project::EffectInstance>> {
    pr.item_mut(id).map(|pi| &mut pi.effects).ok_or_else(|| bad(cmd, "no such project item"))
}

/// Run `cmd` on a project item's master effects when `p` names one (`master`); None otherwise.
pub(crate) fn run(s: &mut Session, p: &Value, cmd: &str) -> Option<Result<Value>> {
    let m = p.get("master")?;
    Some(match m.as_u64() {
        Some(id) => edit(s, p, cmd, ItemId(id)),
        None => Err(bad(cmd, "`master` must be a project item id")),
    })
}

fn edit(s: &mut Session, p: &Value, cmd: &str, id: ItemId) -> Result<Value> {
    let size = assembly_render::source_size(&s.project, id);
    let video = s.project.item(id).is_some_and(|pi| matches!(pi.kind, ItemKind::Media(_) | ItemKind::Subclip { .. }));
    let Some(size) = size.filter(|_| video) else {
        return Err(bad(cmd, "master clip effects need a video clip in the project"));
    };
    let index = || u64_p(p, "index").map(|i| i as usize).ok_or_else(|| bad(cmd, "need `index`"));
    match cmd {
        "effects.apply" => {
            let name = str_p(p, "effect").ok_or_else(|| bad(cmd, "need `effect`"))?;
            let def = crate::commands::resolve_effect_name(s, p, name).ok_or_else(|| bad(cmd, crate::plugins::unknown_effect(name)))?;
            if def.kind != EffectKind::Video || def.intrinsic || assembly_project::graphic::is_layer_id(def.id) {
                return Err(bad(cmd, format!("{} cannot be a master clip effect (standard video effects only)", def.name)));
            }
            let mut inst = def.instance();
            resolve_auto_points(&mut inst, size, size);
            // a green / blue screen: keyed clean in this one call, the room past the screen cropped
            let auto = crate::green_screen::auto_key(s, id, &mut inst);
            let at = u64_p(p, "at").map(|a| a as usize);
            let crop = auto.as_ref().and_then(|a| a.1.clone());
            s.edit(&format!("Apply {} to Master Clip", def.name), |pr, _| {
                let v = fx(pr, id, cmd)?;
                let pos = at.map_or(v.len(), |a| a.min(v.len()));
                v.insert(pos, inst);
                if let Some(c) = crop {
                    v.insert(pos + 1, c);
                }
                Ok(())
            })?;
            if let Some((screen, _)) = auto {
                let n = s.project.item(id).map_or(0, |pi| pi.effects.len());
                return Ok(json!({ "master": id.0, "effects": n, "key": crate::green_screen::key_line(&screen) }));
            }
        }
        "effects.remove" => {
            let i = index()?;
            s.edit("Remove Master Clip Effect", |pr, _| {
                let v = fx(pr, id, cmd)?;
                if i >= v.len() {
                    return Err(bad(cmd, "no such effect"));
                }
                v.remove(i);
                Ok(())
            })?;
        }
        "effects.toggleEnabled" => {
            let i = index()?;
            s.edit("Toggle Master Clip Effect", |pr, _| {
                let e = fx(pr, id, cmd)?.get_mut(i).ok_or_else(|| bad(cmd, "no such effect"))?;
                e.enabled = !e.enabled;
                Ok(())
            })?;
        }
        "effects.move" => {
            let (i, to) = (index()?, u64_p(p, "to").ok_or_else(|| bad(cmd, "need `to`"))? as usize);
            s.edit("Move Master Clip Effect", |pr, _| {
                let v = fx(pr, id, cmd)?;
                if i >= v.len() || to >= v.len() {
                    return Err(bad(cmd, "no such effect"));
                }
                let e = v.remove(i);
                v.insert(to, e);
                Ok(())
            })?;
        }
        "effects.reset" => {
            let i = index()?;
            let only = str_p(p, "param").map(str::to_string);
            let t = Tick(p.get("time").and_then(Value::as_i64).unwrap_or(0));
            s.edit("Reset Master Clip Effect", |pr, _| {
                let e = fx(pr, id, cmd)?.get_mut(i).ok_or_else(|| bad(cmd, "no such effect"))?;
                let mut fresh = e.def().ok_or_else(|| bad(cmd, "unknown effect"))?.instance();
                resolve_auto_points(&mut fresh, size, size);
                if only.as_deref().is_some_and(|o| !fresh.params.contains_key(o)) {
                    return Err(bad(cmd, "no such param"));
                }
                for (pid, fp) in fresh.params {
                    if only.as_deref().is_some_and(|o| o != pid) {
                        continue;
                    }
                    match e.params.get_mut(&pid) {
                        Some(cur) if cur.is_animated() => cur.set_at(t, fp.value),
                        _ => {
                            e.params.insert(pid, fp);
                        }
                    }
                }
                Ok(())
            })?;
        }
        "effects.toggleAnimation" => {
            let pid = str_p(p, "param").ok_or_else(|| bad(cmd, "need `param`"))?.to_string();
            let eff = p.get("effect").cloned().unwrap_or(json!(0));
            let t = Tick(p.get("time").and_then(Value::as_i64).unwrap_or(0));
            s.edit("Toggle Master Clip Effect Animation", |pr, _| {
                let v = fx(pr, id, cmd)?;
                let i = crate::effect_lookup::effect_pos(v, &eff).ok_or_else(|| bad(cmd, no_such_effect(v, &eff)))?;
                let e = &mut v[i];
                let pid = crate::effect_lookup::param_key(e, &pid).unwrap_or(pid.clone());
                crate::masks::target_param(e, p, &pid).ok_or_else(|| bad(cmd, format!("no param `{pid}`")))?.toggle_animation(t);
                Ok(())
            })?;
        }
        "effects.setParam" => {
            let pid = str_p(p, "param").ok_or_else(|| bad(cmd, "need `param`"))?.to_string();
            let val = p.get("value").cloned().ok_or_else(|| bad(cmd, "need `value`"))?;
            let eff = p.get("effect").cloned().unwrap_or(json!(0));
            let t = Tick(p.get("time").and_then(Value::as_i64).unwrap_or(0));
            s.edit("Change Master Clip Effect Parameter", |pr, _| {
                let v = fx(pr, id, cmd)?;
                let i = crate::effect_lookup::effect_pos(v, &eff).ok_or_else(|| bad(cmd, no_such_effect(v, &eff)))?;
                let e = &mut v[i];
                let pid = crate::effect_lookup::param_key(e, &pid).unwrap_or(pid.clone());
                if !e.params.contains_key(&pid)
                    && let Some(d) = e.def().and_then(|d| d.param(&pid))
                {
                    e.params.insert(pid.clone(), assembly_project::Param::new(d.default.clone()));
                }
                let prm = crate::masks::target_param(e, p, &pid).ok_or_else(|| bad(cmd, format!("no param `{pid}`")))?;
                let v = json_to_param(&prm.value, &val).ok_or_else(|| bad(cmd, "value has the wrong type"))?;
                prm.set_at(t, v);
                Ok(())
            })?;
        }
        _ => return Err(EngineError::Other(format!("{cmd} does not take `master`"))),
    }
    let n = s.project.item(id).map_or(0, |pi| pi.effects.len());
    Ok(json!({ "master": id.0, "effects": n }))
}

/// Which master clip effect was not found, and what to do: Motion and Opacity are clip effects (set them with `clip`),
/// and an item without master effects needs `effects.apply {master}` first.
fn no_such_effect(v: &[assembly_project::EffectInstance], eff: &Value) -> String {
    let fixed = eff.as_str().is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "motion" | "opacity" | "time_remap" | "time remapping"));
    let what = if fixed {
        format!("{eff} is a clip effect, not a master clip effect: set it per clip with {{\"clip\": id}} (each clip that uses this item)")
    } else {
        format!("no master clip effect {eff}")
    };
    if v.is_empty() {
        format!("{what}; this item has no master clip effects yet (add one with effects.apply {{\"master\": item, \"effect\": id}})")
    } else {
        format!("{what}; it has: {}", v.iter().map(|e| e.effect.as_str()).collect::<Vec<_>>().join(", "))
    }
}

#[cfg(test)]
mod tests {
    use crate::Session;
    use serde_json::json;

    #[test]
    fn master_clip_effects_commands_with_undo_and_hostile_params() {
        let mut s = Session::default();
        s.execute("file.openDemoProject", json!({})).unwrap();
        let (clip, item) = {
            let it = &s.active_sequence().unwrap().video_tracks[0].items[0];
            (it.id, it.item)
        };
        let m = item.0;
        let fx = |s: &Session| s.project.item(item).unwrap().effects.iter().map(|e| (e.effect.clone(), e.enabled)).collect::<Vec<_>>();
        let clip_fx = |s: &Session| s.active_sequence().unwrap().find_item(clip).unwrap().1.effects.len();
        let n = clip_fx(&s);
        s.execute("effects.apply", json!({"master": m, "effect": "gaussian_blur"})).unwrap();
        s.execute("effects.apply", json!({"master": m, "effect": "Invert", "at": 0})).unwrap();
        assert_eq!(fx(&s), [("invert".to_string(), true), ("gaussian_blur".to_string(), true)]);
        assert_eq!(clip_fx(&s), n, "the clip's own effects are untouched");
        s.execute("effects.move", json!({"master": m, "index": 1, "to": 0})).unwrap();
        assert_eq!(fx(&s)[0].0, "gaussian_blur");
        s.execute("effects.setParam", json!({"master": m, "effect": "gaussian_blur", "param": "blurriness", "value": 12.0})).unwrap();
        let blur = |s: &Session| s.project.item(item).unwrap().effects[0].f64_at("blurriness", assembly_time::Tick::ZERO);
        assert_eq!(blur(&s), 12.0);
        s.execute("effects.reset", json!({"master": m, "index": 0})).unwrap();
        assert_eq!(blur(&s), 0.0);
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(blur(&s), 12.0, "reset is one undo step");
        // FX-067: keyframes in source time; the render reads them at the clip's source time
        s.execute("effects.toggleAnimation", json!({"master": m, "effect": "gaussian_blur", "param": "blurriness", "time": 0})).unwrap();
        s.execute("effects.setParam", json!({"master": m, "effect": "gaussian_blur", "param": "blurriness", "value": 40.0, "time": 254016000000_i64})).unwrap();
        let at = |s: &Session, t: i64| s.project.item(item).unwrap().effects[0].f64_at("blurriness", assembly_time::Tick(t));
        assert_eq!((at(&s, 0), at(&s, 254016000000)), (12.0, 40.0));
        assert!(at(&s, 127008000000) > 12.0 && at(&s, 127008000000) < 40.0, "interpolated");
        s.execute("edit.undo", json!({})).unwrap();
        s.execute("edit.undo", json!({})).unwrap();
        assert!(!s.project.item(item).unwrap().effects[0].params["blurriness"].is_animated());
        s.execute("effects.toggleEnabled", json!({"master": m, "index": 1})).unwrap();
        assert!(!fx(&s)[1].1);
        s.execute("effects.remove", json!({"master": m, "index": 1})).unwrap();
        assert_eq!(fx(&s).len(), 1);
        for _ in 0..6 {
            s.execute("edit.undo", json!({})).unwrap();
        }
        assert!(fx(&s).is_empty(), "everything undoes");
        // hostile / unsupported
        for (cmd, p) in [
            ("effects.apply", json!({"master": m, "effect": "motion"})),
            ("effects.apply", json!({"master": m, "effect": "cross_dissolve"})),
            ("effects.apply", json!({"master": m, "effect": "volume"})),
            ("effects.apply", json!({"master": "x", "effect": "invert"})),
            ("effects.apply", json!({"master": u64::MAX, "effect": "invert"})),
            ("effects.remove", json!({"master": m, "index": 99})),
            ("effects.move", json!({"master": m, "index": 0, "to": 5})),
            ("effects.setParam", json!({"master": m, "effect": 3, "param": "x", "value": 1})),
            ("effects.toggleEnabled", json!({"master": m})),
        ] {
            assert!(s.execute(cmd, p.clone()).is_err(), "{cmd} {p}");
        }
        assert!(fx(&s).is_empty());
        // the error says what to do: Motion is a clip effect; this item has no master effects yet
        let e = s.execute("effects.setParam", json!({"master": m, "effect": "motion", "param": "Scale", "value": 117})).unwrap_err().to_string();
        assert!(e.contains("clip effect") && e.contains("\"clip\"") && e.contains("no master clip effects yet"), "{e}");
    }
}

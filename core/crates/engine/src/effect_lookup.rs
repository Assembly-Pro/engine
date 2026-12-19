//! Forgiving effect / param addressing for `effects.*` calls, and the small clip reads agents
//! reach for (`effects.inspect`, `clip.inspect`).
//!
//! An effect on a clip can be named by its index, its id (`gaussian_blur`) or its display name
//! (`Gaussian Blur`, any case); a param by its id (`left`) or label (`Left`, any case, spaces or
//! underscores ignored, an effect-name prefix such as `cropLeft` dropped). When nothing matches,
//! the error lists what the clip has and ends with a corrected call to copy.
use crate::{
    EngineError, Result, Session,
    commands::{CommandSpec, always, bad, clip_p, compact_param, ms},
};
use assembly_project::{ClipId, EffectInstance};
use serde_json::{Value, json};

/// Lowercase letters and digits only ("Gaussian Blur" / "gaussian_blur" -> "gaussianblur").
fn norm(s: &str) -> String {
    s.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()).collect()
}

/// Index of the effect `v` names on a clip: an index, an id or a display name.
pub(crate) fn effect_pos(effects: &[EffectInstance], v: &Value) -> Option<usize> {
    match v {
        Value::Number(n) => n.as_u64().map(|n| n as usize).filter(|i| *i < effects.len()),
        Value::String(s) => effects.iter().position(|e| &e.effect == s).or_else(|| {
            let n = norm(s);
            effects.iter().position(|e| norm(&e.effect) == n || e.def().is_some_and(|d| norm(d.name) == n))
        }),
        _ => None,
    }
}

/// The param key `pid` names on `e`: the id itself, or a case/spacing variant of an id or label.
pub(crate) fn param_key(e: &EffectInstance, pid: &str) -> Option<String> {
    let def = e.def();
    if e.params.contains_key(pid) || def.is_some_and(|d| d.param(pid).is_some()) {
        return Some(pid.to_string());
    }
    let n = norm(pid);
    let stripped: Vec<String> = [norm(&e.effect)]
        .into_iter()
        .chain(def.map(|d| norm(d.name)))
        .filter_map(|pre| n.strip_prefix(pre.as_str()).filter(|r| !r.is_empty()).map(str::to_string))
        .collect();
    let hit = |key: &str, label: Option<&str>| {
        let (k, l) = (norm(key), label.map(norm));
        [&n].into_iter().chain(&stripped).any(|w| *w == k || l.as_ref() == Some(w))
    };
    if let Some(d) = def
        && let Some(p) = d.params.iter().find(|p| hit(p.id, Some(p.label)))
    {
        return Some(p.id.to_string());
    }
    e.params.keys().find(|k| hit(k, None)).cloned()
}

/// `index id "Name"` for each effect on a clip.
fn effect_rows(effects: &[EffectInstance]) -> String {
    effects.iter().enumerate().map(|(i, e)| format!("{i} {} \"{}\"", e.effect, e.def().map_or(e.effect.as_str(), |d| d.name))).collect::<Vec<_>>().join(", ")
}

fn param_ids(e: &EffectInstance) -> Vec<String> {
    match e.def() {
        Some(d) if !d.params.is_empty() => d.params.iter().map(|p| p.id.to_string()).collect(),
        _ => e.params.keys().cloned().collect(),
    }
}

fn example(cmd: &str, p: &Value, effect: &str, param: Option<&str>) -> String {
    let mut q = p.clone();
    q["effect"] = json!(effect);
    if let Some(pid) = param.filter(|_| q.get("param").is_some()) {
        q["param"] = json!(pid);
    }
    format!("{{\"id\":\"{cmd}\",\"params\":{q}}}")
}

/// The error for an effect a clip does not have: its effects and a corrected call.
pub(crate) fn no_effect(cmd: &str, clip: ClipId, effects: &[EffectInstance], v: &Value, p: &Value) -> EngineError {
    let asked = match v {
        Value::String(s) => format!("`{s}`"),
        other => other.to_string(),
    };
    let mut msg = format!("clip {} has no effect {asked}. Its effects (index id \"Name\"): {}", clip.0, effect_rows(effects));
    let n = norm(v.as_str().unwrap_or_default());
    let known = assembly_project::effect_defs().iter().find(|d| !n.is_empty() && !d.intrinsic && (norm(d.id) == n || norm(d.name) == n));
    if let Some(d) = known {
        msg.push_str(&format!(". Apply it first: {{\"id\":\"effects.apply\",\"params\":{{\"clips\":[{}],\"effect\":\"{}\"}}}}", clip.0, d.id));
    } else if let Some(e) = effects.iter().find(|e| !e.def().is_some_and(|d| d.intrinsic)).or(effects.first()) {
        let first = param_ids(e).into_iter().next();
        msg.push_str(&format!(". Example: {}", example(cmd, p, &e.effect, first.as_deref())));
    }
    bad(cmd, msg)
}

/// The error for a param effect `ei` of a clip does not have: another effect on the clip that has
/// it (a wrong index), else the effect's params, and a corrected call.
pub(crate) fn no_param(cmd: &str, effects: &[EffectInstance], ei: usize, pid: &str, p: &Value) -> EngineError {
    let e = &effects[ei];
    let ids = param_ids(e);
    let mut msg = format!("`{}` (effect {ei}) has no param `{pid}`", e.effect);
    if let Some((i, o, k)) = effects.iter().enumerate().find_map(|(i, o)| (i != ei).then(|| param_key(o, pid).map(|k| (i, o, k))).flatten()) {
        let mut q = p.clone();
        q["effect"] = json!(o.effect);
        q["param"] = json!(k);
        msg.push_str(&format!("; effect {i} `{}` has it: {{\"id\":\"{cmd}\",\"params\":{q}}}", o.effect));
        return bad(cmd, msg);
    }
    msg.push_str(&format!(". Its params: {}", if ids.is_empty() { "(none)".into() } else { ids.join(", ") }));
    if let Some(first) = ids.first() {
        msg.push_str(&format!(". Example: {}", example(cmd, p, &e.effect, Some(first))));
    }
    bad(cmd, msg)
}

fn effect_json(i: usize, e: &EffectInstance, all: bool) -> Value {
    let def = e.def();
    let defaults = def.map(|d| d.instance());
    let mut params = serde_json::Map::new();
    let mut ids: Vec<String> = param_ids(e);
    ids.extend(e.params.keys().filter(|k| !ids.contains(k)).cloned().collect::<Vec<_>>());
    for k in ids {
        let Some(prm) = e.params.get(&k).cloned().or_else(|| def.and_then(|d| d.param(&k)).map(|d| assembly_project::Param::new(d.default.clone()))) else {
            continue;
        };
        if !prm.keyframes.is_empty() {
            params.insert(k, json!({"keys": prm.keyframes.iter().map(|f| json!([ms(f.time), compact_param(&f.value)])).collect::<Vec<_>>()}));
            continue;
        }
        if all || defaults.as_ref().and_then(|d| d.params.get(&k)).is_none_or(|d| d.value != prm.value) {
            params.insert(k, compact_param(&prm.value));
        }
    }
    let mut o = json!({"index": i, "effect": e.effect, "name": def.map_or(e.effect.as_str(), |d| d.name)});
    if !params.is_empty() {
        o[if all { "params" } else { "set" }] = Value::Object(params);
    }
    if !e.enabled {
        o["off"] = json!(true);
    }
    if !e.masks.is_empty() {
        o["masks"] = json!(e.masks.len());
    }
    o
}

fn find_clip<'a>(s: &'a Session, p: &Value, cmd: &str) -> Result<(String, &'a assembly_project::TrackItem)> {
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let c = clip_p(p, "clip")
        .or_else(|| (s.state.selection.len() == 1).then(|| s.state.selection[0]))
        .ok_or_else(|| bad(cmd, format!("need `clip` (a clip id from sequence.inspect). Example: {{\"id\":\"{cmd}\",\"params\":{{\"clip\":12}}}}")))?;
    let (tid, it) =
        q.find_item(c).ok_or_else(|| bad(cmd, format!("no clip {} in the open sequence; sequence.inspect {{\"compact\":true}} lists clip ids", c.0)))?;
    let label = q
        .video_tracks
        .iter()
        .position(|t| t.id == tid)
        .map(|n| format!("V{}", n + 1))
        .or_else(|| q.audio_tracks.iter().position(|t| t.id == tid).map(|n| format!("A{}", n + 1)))
        .unwrap_or_default();
    Ok((label, it))
}

fn effects_inspect(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "effects.inspect";
    let (_, it) = find_clip(s, p, CMD)?;
    let rows: Vec<Value> = match p.get("effect").filter(|v| !v.is_null()) {
        Some(v) => {
            let i = effect_pos(&it.effects, v).ok_or_else(|| no_effect(CMD, it.id, &it.effects, v, p))?;
            vec![effect_json(i, &it.effects[i], true)]
        }
        None => it.effects.iter().enumerate().map(|(i, e)| effect_json(i, e, true)).collect(),
    };
    Ok(json!({"clip": it.id.0, "effects": rows}))
}

fn clip_inspect(s: &mut Session, p: &Value) -> Result<Value> {
    let (track, it) = find_clip(s, p, "clip.inspect")?;
    let mut o = json!({
        "id": it.id.0, "name": it.name, "track": track, "start": ms(it.start), "end": ms(it.end()), "in": ms(it.source_in), "item": it.item.0,
        "effects": it.effects.iter().enumerate().map(|(i, e)| effect_json(i, e, false)).collect::<Vec<_>>(),
    });
    if let Some(src) = s.project.item(it.item).map(|m| &m.name).filter(|n| **n != it.name) {
        o["source"] = json!(src);
    }
    if !it.enabled {
        o["off"] = json!(true);
    }
    if it.speed != 1.0 || it.reverse {
        o["speed"] = json!(if it.reverse { -it.speed } else { it.speed });
    }
    if let Some(link) = it.link {
        o["link"] = json!(link);
    }
    if it.gain_db != 0.0 {
        o["gainDb"] = json!(it.gain_db);
    }
    Ok(o)
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "effects.inspect",
            label: "Inspect Clip Effects",
            menu: &[],
            shortcut: None,
            params: r#"{"clip":id,"effect":index|id|"Name"? (every effect on the clip with index, id, name and every param id with its value; keyed params as {keys:[[clip s, value]]})}"#,
            enabled: always,
            run: effects_inspect,
            journal: false,
        },
        CommandSpec {
            id: "clip.inspect",
            label: "Inspect Clip",
            menu: &[],
            shortcut: None,
            params: r#"{"clip":id (one clip in seconds: track, start/end/in, source, speed, link, effects with index/id/name and only changed params as `set`)}"#,
            enabled: always,
            run: clip_inspect,
            journal: false,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use assembly_project::find_effect;

    fn crop_then_motion() -> Vec<EffectInstance> {
        vec![find_effect("crop").unwrap().instance(), find_effect("motion").unwrap().instance(), find_effect("opacity").unwrap().instance()]
    }

    #[test]
    fn effects_resolve_by_index_id_or_display_name() {
        let fx = crop_then_motion();
        assert_eq!(effect_pos(&fx, &json!(1)), Some(1));
        assert_eq!(effect_pos(&fx, &json!(9)), None);
        assert_eq!(effect_pos(&fx, &json!("crop")), Some(0));
        assert_eq!(effect_pos(&fx, &json!("Crop")), Some(0));
        assert_eq!(effect_pos(&fx, &json!("MOTION")), Some(1));
        assert_eq!(effect_pos(&fx, &json!("gaussian blur")), None);
        let blur = vec![find_effect("gaussian_blur").unwrap().instance()];
        assert_eq!(effect_pos(&blur, &json!("Gaussian Blur")), Some(0));
    }

    #[test]
    fn params_resolve_by_id_label_case_or_prefix() {
        let crop = find_effect("crop").unwrap().instance();
        assert_eq!(param_key(&crop, "left").as_deref(), Some("left"));
        assert_eq!(param_key(&crop, "Left").as_deref(), Some("left"));
        assert_eq!(param_key(&crop, "cropLeft").as_deref(), Some("left"));
        assert_eq!(param_key(&crop, "Edge Feather").as_deref(), Some("feather"));
        assert_eq!(param_key(&crop, "nope"), None);
        let blur = find_effect("gaussian_blur").unwrap().instance();
        assert_eq!(param_key(&blur, "Blurriness").as_deref(), Some("blurriness"));
        assert_eq!(param_key(&blur, "Repeat Edge Pixels").as_deref(), Some("repeat_edge"));
    }

    #[test]
    fn errors_list_what_exists_and_a_call_to_copy() {
        let fx = crop_then_motion();
        let p = json!({"clip":13,"effect":"Blur","param":"left","value":25});
        let e = no_effect("effects.setParam", ClipId(13), &fx, &json!("Blur"), &p).to_string();
        assert!(e.contains("0 crop \"Crop\", 1 motion \"Motion\""), "{e}");
        assert!(e.contains(r#""effect":"crop""#), "{e}");
        let e = no_effect("effects.setParam", ClipId(13), &fx, &json!("Gaussian Blur"), &p).to_string();
        assert!(e.contains(r#"{"id":"effects.apply","params":{"clips":[13],"effect":"gaussian_blur"}}"#), "{e}");
        let e = no_param("effects.setParam", &fx, 0, "lft", &p).to_string();
        assert!(e.contains("Its params: left, top, right, bottom, zoom, feather"), "{e}");
        assert!(e.contains(r#""param":"left""#), "{e}");
        // a wrong index: the effect that has the param
        let e = no_param("effects.setParam", &fx, 2, "Left", &p).to_string();
        assert!(e.contains("effect 0 `crop` has it") && e.contains(r#""effect":"crop","param":"left""#), "{e}");
    }
}

//! `scene3d.setControl` and the control half of `scene3d.keyframe` (controls lane, see
//! `docs/scene3d.md`). Values are checked against the scene's controls schema; keyframes are
//! scene frames (media time). Every change is one undoable project edit.

use assembly_project::{ItemKind, Project, Scene3d, SceneControl};
use serde_json::Value;

use crate::commands::{bad, bool_p, str_p};
use crate::{Result, Session};

/// Edit the scene of `p`: a 3D scene item (`item`), or the scene of a 3D Scene / code layer of a
/// motion graphic (`item` + `layer` (+ `compPath`), `compose3d::layer::SceneRef`).
fn with_scene<R>(pr: &mut Project, p: &Value, cmd: &str, f: impl FnOnce(&mut Scene3d) -> Result<R>) -> Result<R> {
    let r = crate::compose3d::layer::SceneRef::from_params(p, cmd)?;
    if let crate::compose3d::layer::SceneRef::Item(id) = &r
        && pr.item(*id).is_none()
    {
        return Err(bad(cmd, format!("no project item {}", id.0)));
    }
    r.edit(pr, cmd, f)
}

/// Refuse control values while the schema is unknown: they can't be checked, and the helper
/// fails the whole clip on a name the script doesn't declare.
fn not_loaded(sc: &Scene3d, cmd: &str) -> Result<()> {
    if sc.controls_schema.is_null() {
        return Err(bad(cmd, "the scene's controls are not loaded yet; run scene3d.reload on it (or wait for it to load), then set the control"));
    }
    Ok(())
}

/// Write a controls schema the helper reported (render, or the background load after
/// `scene3d.add` / `scene3d.setCode`) into every scene of that script whose schema is still
/// unknown, and drop the values it rejects. Derived data, like proxies toggled: not an undo
/// step, and a clean project stays clean ([`Session::bump_view`]). Called from
/// [`Session::poll_persistence`]; after an undo back to an unknown schema it fills it again.
pub(crate) fn poll(s: &mut Session) {
    let found: Vec<(assembly_project::ItemId, Value)> = s
        .project
        .items
        .iter()
        .filter_map(|(id, it)| match &it.kind {
            ItemKind::Scene3d(sc) if sc.controls_schema.is_null() => {
                let schema: Value = serde_json::from_str(&assembly_scene::status::schema(sc.schema_key())?).ok()?;
                schema.is_object().then_some((*id, schema))
            }
            _ => None,
        })
        .collect();
    if found.is_empty() {
        return;
    }
    let mut dropped = Vec::new();
    let pr = std::sync::Arc::make_mut(&mut s.project);
    for (id, schema) in found {
        if let Some(ItemKind::Scene3d(sc)) = pr.item_mut(id).map(|i| &mut i.kind) {
            sc.controls_schema = schema;
            dropped.extend(sc.prune_controls());
        }
    }
    s.bump_view();
    if !dropped.is_empty() {
        s.toast(format!("Reset 3D scene controls the script doesn't declare: {}", dropped.join(", ")));
    }
}

/// `{item, name, value}`: set a constant value (removes the control's keyframes, like turning
/// the stopwatch off); `value: null` resets it to the script default.
pub(crate) fn set_control(s: &mut Session, p: &Value) -> Result<Value> {
    set_control_as(s, p, "scene3d.setControl")
}

/// [`set_control`] under another command id (`code.setControl`).
pub(crate) fn set_control_as(s: &mut Session, p: &Value, cmd: &'static str) -> Result<Value> {
    let name = str_p(p, "name").ok_or_else(|| bad(cmd, "`name` is required"))?.to_string();
    let value = p.get("value").cloned().unwrap_or(Value::Null);
    s.edit("Set 3D Scene Control", |pr, _| {
        with_scene(pr, p, cmd, |sc| {
            if value.is_null() {
                sc.controls.remove(&name);
                return Ok(Value::Null);
            }
            not_loaded(sc, cmd)?;
            sc.check_control_value(&name, &value).map_err(|e| bad(cmd, e))?;
            let c = sc.controls.entry(name).or_insert_with(|| SceneControl { value: Value::Null, keys: vec![], ease: Default::default() });
            c.value = value;
            c.keys.clear();
            Ok(Value::Null)
        })
    })
}

/// `{item, control, frame, value?, remove?, ease?}`: add or replace the key at scene `frame`
/// (`value` defaults to the control's value there), or remove it. Removing the last key leaves
/// its value as the constant. `ease` sets the control's interpolation.
pub(crate) fn keyframe(s: &mut Session, p: &Value) -> Result<Value> {
    keyframe_as(s, p, "scene3d.keyframe")
}

/// [`keyframe`] under another command id (`code.keyframe`).
pub(crate) fn keyframe_as(s: &mut Session, p: &Value, cmd: &'static str) -> Result<Value> {
    let Some(name) = str_p(p, "control").map(str::to_string) else {
        // object / property keys belong to the 3D editing mode (modeui lane)
        return Err(crate::EngineError::Other(format!("`{cmd}` for objects is not implemented yet (3D scenes, Step 2)")));
    };
    let frame = p.get("frame").and_then(Value::as_u64).and_then(|f| u32::try_from(f).ok()).ok_or_else(|| bad(cmd, "`frame` (scene frame) is required"))?;
    let remove = bool_p(p, "remove").unwrap_or(false);
    let ease = match p.get("ease") {
        None | Some(Value::Null) => None,
        Some(e) => Some(serde_json::from_value(e.clone()).map_err(|_| bad(cmd, "`ease` must be \"linear\" or \"ease_in_out\""))?),
    };
    s.edit(if remove { "Remove 3D Scene Keyframe" } else { "Set 3D Scene Keyframe" }, |pr, _| {
        with_scene(pr, p, cmd, |sc| {
            not_loaded(sc, cmd)?;
            if frame >= sc.duration_frames {
                return Err(bad(cmd, format!("frame {frame} is past the scene's {} frames", sc.duration_frames)));
            }
            if !sc.control_animatable(&name) {
                return Err(bad(cmd, format!("control {name:?} can't be keyframed")));
            }
            if remove {
                let c = sc.controls.get_mut(&name).ok_or_else(|| bad(cmd, format!("control {name:?} has no keyframes")))?;
                let i = c.keys.iter().position(|k| k.0 == frame).ok_or_else(|| bad(cmd, format!("no keyframe at frame {frame}")))?;
                let (_, v) = c.keys.remove(i);
                if c.keys.is_empty() {
                    c.value = v;
                }
            } else {
                let value = match p.get("value") {
                    Some(v) if !v.is_null() => v.clone(),
                    _ => sc
                        .control_at(&name, frame)
                        .or_else(|| sc.control_spec(&name).and_then(|s| s.get("default")).cloned())
                        .ok_or_else(|| bad(cmd, "`value` is required (the control's value is unknown)"))?,
                };
                sc.check_control_value(&name, &value).map_err(|e| bad(cmd, e))?;
                let c = sc.controls.entry(name.clone()).or_insert_with(|| SceneControl { value: value.clone(), keys: vec![], ease: Default::default() });
                match c.keys.binary_search_by_key(&frame, |k| k.0) {
                    Ok(i) => {
                        if let Some(k) = c.keys.get_mut(i) {
                            k.1 = value;
                        }
                    }
                    Err(i) => c.keys.insert(i, (frame, value)),
                }
            }
            if let (Some(e), Some(c)) = (ease, sc.controls.get_mut(&name)) {
                c.ease = e;
            }
            sc.check().map_err(|e| bad(cmd, e))?;
            Ok(Value::Null)
        })
    })
}

#[cfg(test)]
mod tests {
    use assembly_project::{ItemId, SceneSource};
    use assembly_time::FrameRate;
    use serde_json::json;

    use super::*;

    fn session() -> (Session, u64) {
        let mut s = Session::default();
        let mut sc = Scene3d::new(SceneSource::Embedded { code: String::new() }, String::new(), 64, 64, FrameRate::FPS_30, 60);
        sc.controls_schema = json!({
            "turns": {"type": "number", "label": "Turns", "default": 1, "min": 0, "max": 10, "animatable": true},
            "on": {"type": "toggle", "label": "On", "default": true, "animatable": false}
        });
        let id = s.edit("t", |pr, _| Ok(pr.add_item("Scene", assembly_project::Label::Violet, ItemKind::Scene3d(Box::new(sc)), None))).unwrap();
        (s, id.0)
    }

    fn scene(s: &Session, id: u64) -> Scene3d {
        match &s.project.item(ItemId(id)).unwrap().kind {
            ItemKind::Scene3d(sc) => (**sc).clone(),
            _ => panic!("not a scene"),
        }
    }

    #[test]
    fn set_keyframe_remove_and_undo() {
        let (mut s, id) = session();
        s.execute("scene3d.setControl", json!({"item": id, "name": "on", "value": false})).unwrap();
        assert_eq!(scene(&s, id).control_at("on", 0), Some(json!(false)));
        assert!(s.execute("scene3d.setControl", json!({"item": id, "name": "on", "value": 3})).is_err());
        assert!(s.execute("scene3d.setControl", json!({"item": id, "name": "turns", "value": 99})).is_err());
        assert!(s.execute("scene3d.keyframe", json!({"item": id, "control": "on", "frame": 0})).is_err());
        assert!(s.execute("scene3d.keyframe", json!({"item": id, "control": "turns", "frame": 60})).is_err());

        // stopwatch on (default value), then a second key; between them it interpolates
        s.execute("scene3d.keyframe", json!({"item": id, "control": "turns", "frame": 0})).unwrap();
        s.execute("scene3d.keyframe", json!({"item": id, "control": "turns", "frame": 20, "value": 5, "ease": "ease_in_out"})).unwrap();
        let sc = scene(&s, id);
        assert_eq!(sc.controls["turns"].keys.len(), 2);
        assert_eq!(sc.control_at("turns", 10), Some(json!(3.0)));
        // removing both keys leaves the last value as the constant
        s.execute("scene3d.keyframe", json!({"item": id, "control": "turns", "frame": 0, "remove": true})).unwrap();
        s.execute("scene3d.keyframe", json!({"item": id, "control": "turns", "frame": 20, "remove": true})).unwrap();
        assert_eq!(scene(&s, id).control_at("turns", 0), Some(json!(5)));
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(scene(&s, id).controls["turns"].keys.len(), 1);
        // setControl drops keys; null resets to the default
        s.execute("scene3d.setControl", json!({"item": id, "name": "turns", "value": 2})).unwrap();
        assert!(scene(&s, id).controls["turns"].keys.is_empty());
        s.execute("scene3d.setControl", json!({"item": id, "name": "turns", "value": null})).unwrap();
        assert!(!scene(&s, id).controls.contains_key("turns"));
        // hostile params
        for p in [json!({}), json!({"item": 999_999, "name": "on", "value": true}), json!({"item": id, "value": true})] {
            assert!(s.execute("scene3d.setControl", p).is_err());
        }
        assert!(s.execute("scene3d.keyframe", json!({"item": id, "control": "turns", "frame": -1})).is_err());
    }

    fn unknown_schema_session() -> (Session, u64) {
        let (mut s, id) = session();
        if let Some(ItemKind::Scene3d(sc)) = std::sync::Arc::make_mut(&mut s.project).item_mut(ItemId(id)).map(|i| &mut i.kind) {
            sc.source = SceneSource::Embedded { code: format!("// {id} {:?}", std::thread::current().id()) };
            sc.controls_schema = Value::Null;
            sc.controls.insert("turns".into(), SceneControl { value: json!(99), keys: vec![], ease: Default::default() });
            sc.controls.insert("gone".into(), SceneControl { value: json!(1), keys: vec![], ease: Default::default() });
        }
        (s, id)
    }

    /// Finding 5: one wrong name from Chat while the schema is unknown must not reach the helper.
    #[test]
    fn set_control_waits_for_the_schema() {
        let (mut s, id) = unknown_schema_session();
        let before = scene(&s, id);
        let e = s.execute("scene3d.setControl", json!({"item": id, "name": "colour", "value": "#ff0000"})).unwrap_err().to_string();
        assert!(e.contains("not loaded yet"), "{e}");
        assert!(s.execute("scene3d.keyframe", json!({"item": id, "control": "colour", "frame": 0, "value": 1})).is_err());
        assert_eq!(scene(&s, id), before);
        // resetting to the default is still fine
        s.execute("scene3d.setControl", json!({"item": id, "name": "gone", "value": null})).unwrap();
        assert!(!scene(&s, id).controls.contains_key("gone"));
    }

    /// Finding 5: a schema reported by render (or the background load after add / setCode) fills a
    /// scene whose schema is unknown, prunes stale values, and is not an undo step.
    #[test]
    fn a_reported_schema_fills_unknown_scenes_without_an_undo_step() {
        let (mut s, id) = unknown_schema_session();
        s.saved_revision = s.revision;
        let undo = s.history.undo.len();
        let key = scene(&s, id).schema_key();
        assembly_scene::status::report_schema(key, r#"{"turns":{"type":"number","default":1,"min":0,"max":10,"animatable":true}}"#);
        s.poll_persistence();
        let sc = scene(&s, id);
        assert_eq!(sc.controls_schema["turns"]["max"], json!(10));
        assert_eq!(sc.controls.keys().collect::<Vec<_>>(), ["turns"], "stale values are dropped");
        assert_eq!(sc.controls["turns"].value, json!(10.0), "numbers clamp to the range");
        assert_eq!(s.history.undo.len(), undo);
        assert!(!s.is_dirty());
        // a known schema is never overwritten by a report
        assembly_scene::status::report_schema(key, r#"{}"#);
        s.poll_persistence();
        assert_eq!(scene(&s, id).controls_schema["turns"]["max"], json!(10));
        // garbage from the helper is ignored
        let (mut t, tid) = unknown_schema_session();
        assembly_scene::status::report_schema(scene(&t, tid).schema_key(), "[not json");
        t.poll_persistence();
        assert!(scene(&t, tid).controls_schema.is_null());
    }
}

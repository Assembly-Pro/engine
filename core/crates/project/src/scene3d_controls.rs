//! 3D scene controls: validating values against the script's schema and evaluating the
//! user's values / keyframes for one scene frame (what the helper gets as `controls_json`).
//! Rules follow `crates/script-engine/CLIP-CONTRACT.md` § Controls (mirrors `js/contract.js`).

use serde_json::{Map, Value as Json};

use crate::scene3d::Scene3d;
use assembly_scene::Ease;

impl Scene3d {
    /// The schema spec of control `name` (None when the schema is unknown or has no such control).
    pub fn control_spec(&self, name: &str) -> Option<&Json> {
        self.controls_schema.get(name)
    }

    /// What the controls schema depends on (the script and its assets folder): the key the
    /// helper's reported schema is filed under in `assembly_scene::status`.
    /// ponytail: a script file edited on disk keeps its key; Reload picks up the new controls.
    pub fn schema_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::hash::DefaultHasher::new();
        serde_json::to_string(&(&self.source, &self.assets_dir)).unwrap_or_default().hash(&mut h);
        h.finish()
    }

    /// Whether `name` can take keyframes: number / color / point, unless `animatable: false`.
    /// With an unknown schema only the value shape decides (a number, colour or point).
    pub fn control_animatable(&self, name: &str) -> bool {
        match self.control_spec(name) {
            Some(s) => s.get("animatable").and_then(Json::as_bool).unwrap_or(false),
            None => self.controls_schema.is_null(),
        }
    }

    /// Check `v` against control `name`'s spec. With an unknown schema (null) any JSON scalar,
    /// colour or point is accepted; the helper re-checks every value anyway.
    pub fn check_control_value(&self, name: &str, v: &Json) -> Result<(), String> {
        if self.controls_schema.is_null() {
            return match v {
                Json::Number(_) | Json::Bool(_) | Json::String(_) => Ok(()),
                Json::Array(a) if (2..=3).contains(&a.len()) && a.iter().all(Json::is_number) => Ok(()),
                _ => Err(format!("control {name:?}: value must be a number, text, true/false or [x, y(, z)]")),
            };
        }
        let spec = self.control_spec(name).ok_or_else(|| format!("the scene has no control {name:?}"))?;
        let ty = spec.get("type").and_then(Json::as_str).unwrap_or("");
        let ok = match ty {
            "number" => {
                let n = v.as_f64().filter(|n| n.is_finite());
                let lo = spec.get("min").and_then(Json::as_f64).unwrap_or(f64::NEG_INFINITY);
                let hi = spec.get("max").and_then(Json::as_f64).unwrap_or(f64::INFINITY);
                match n {
                    Some(n) if n < lo || n > hi => return Err(format!("control {name:?}: {n} is outside {lo}..{hi}")),
                    n => n.is_some(),
                }
            }
            "color" => v.as_str().is_some_and(|s| hex(s).is_some()),
            "text" => v.is_string(),
            "toggle" => v.is_boolean(),
            "choice" => spec.get("options").and_then(Json::as_array).is_some_and(|o| o.contains(v)),
            "point" => {
                let size = spec.get("size").and_then(Json::as_u64).unwrap_or(3) as usize;
                v.as_array().is_some_and(|a| a.len() == size && a.iter().all(|x| x.as_f64().is_some_and(f64::is_finite)))
            }
            "file" => match v.as_str() {
                None => false,
                Some(f) => {
                    let ext = f.rsplit_once('.').map_or("", |x| x.1).to_ascii_lowercase();
                    let accept = spec.get("accept").and_then(Json::as_array);
                    // a plain name inside the assets folder (no paths)
                    !f.contains(['/', '\\']) && f != ".." && (f.is_empty() || accept.is_none_or(|a| a.iter().any(|x| x.as_str() == Some(ext.as_str()))))
                }
            },
            _ => false,
        };
        if ok { Ok(()) } else { Err(format!("control {name:?}: {v} is not a valid {ty} value")) }
    }

    /// Control `name` at scene frame `frame`: its keyframes (interpolated per the contract), else
    /// its constant value. None = not set by the user (the script default applies).
    pub fn control_at(&self, name: &str, frame: u32) -> Option<Json> {
        let c = self.controls.get(name)?;
        if c.keys.is_empty() {
            return Some(c.value.clone());
        }
        let i = c.keys.partition_point(|(f, _)| *f <= frame);
        Some(match (i.checked_sub(1).and_then(|j| c.keys.get(j)), c.keys.get(i)) {
            (Some((fa, a)), Some((fb, b))) => {
                let t = f64::from(frame - fa) / f64::from((fb - fa).max(1));
                lerp(a, b, if c.ease == Ease::EaseInOut { t * t * (3.0 - 2.0 * t) } else { t })
            }
            (Some((_, a)), None) => a.clone(),
            (None, Some((_, b))) => b.clone(),
            (None, None) => c.value.clone(),
        })
    }

    /// Every control's value at `frame` as one JSON object for the helper (`SceneLoad::controls_json`
    /// with `at_load`, `SceneHelper::frame_with_controls` without). Values stay in effect in the
    /// helper, so all controls are sent (user value or schema default) and a reset one goes back
    /// to its default. File controls only go with `at_load` (the helper refuses changing them later).
    pub fn controls_json_at(&self, frame: u32, at_load: bool) -> String {
        let mut out = Map::new();
        // Unknown schema (not loaded yet): the user's values are held back, since the helper
        // refuses unknown names and one would fail the clip. Script defaults render until the
        // schema is known (render reports it, see `assembly_scene::status::report_schema`).
        for (name, spec) in self.controls_schema.as_object().into_iter().flatten() {
            if !at_load && spec.get("type").and_then(Json::as_str) == Some("file") {
                continue;
            }
            if let Some(v) = self.control_at(name, frame).or_else(|| spec.get("default").cloned()) {
                out.insert(name.clone(), v);
            }
        }
        Json::Object(out).to_string()
    }
}

fn lerp(a: &Json, b: &Json, t: f64) -> Json {
    let mix = |x: f64, y: f64| x + (y - x) * t;
    match (a, b) {
        (Json::Number(x), Json::Number(y)) => match (x.as_f64(), y.as_f64()) {
            (Some(x), Some(y)) => Json::from(mix(x, y)),
            _ => a.clone(),
        },
        (Json::String(x), Json::String(y)) => match (hex(x), hex(y)) {
            (Some(x), Some(y)) => {
                let c = |i: usize| mix(f64::from(x[i]), f64::from(y[i])).round().clamp(0.0, 255.0) as u8;
                Json::from(format!("#{:02x}{:02x}{:02x}", c(0), c(1), c(2)))
            }
            // text holds
            _ => a.clone(),
        },
        (Json::Array(x), Json::Array(y)) if x.len() == y.len() => {
            let v: Option<Vec<Json>> = x.iter().zip(y).map(|(p, q)| Some(Json::from(mix(p.as_f64()?, q.as_f64()?)))).collect();
            v.map_or_else(|| a.clone(), Json::Array)
        }
        // toggle / choice / mismatched kinds hold the earlier key
        _ => a.clone(),
    }
}

fn hex(s: &str) -> Option<[u8; 3]> {
    let h = s.strip_prefix('#').filter(|h| h.len() == 6)?;
    let ch = |i: usize| h.get(i..i + 2).and_then(|p| u8::from_str_radix(p, 16).ok());
    Some([ch(0)?, ch(2)?, ch(4)?])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene3d::{SceneControl, SceneSource};
    use assembly_time::FrameRate;
    use serde_json::json;

    fn scene() -> Scene3d {
        let mut s = Scene3d::new(SceneSource::Embedded { code: String::new() }, String::new(), 64, 64, FrameRate::FPS_30, 100);
        s.controls_schema = json!({
            "turns": {"type": "number", "label": "Turns", "default": 1, "min": 0, "max": 10, "animatable": true},
            "tint": {"type": "color", "label": "Tint", "default": "#000000", "animatable": true},
            "at": {"type": "point", "label": "At", "default": [0, 0, 0], "size": 3, "animatable": true},
            "on": {"type": "toggle", "label": "On", "default": true, "animatable": false},
            "mode": {"type": "choice", "label": "Mode", "default": "a", "options": ["a", "b"], "animatable": false},
            "model": {"type": "file", "label": "Model", "default": "A.glb", "accept": ["glb"], "animatable": false}
        });
        s
    }

    #[test]
    fn checks_values_against_the_schema() {
        let s = scene();
        assert!(s.check_control_value("turns", &json!(2.5)).is_ok());
        assert!(s.check_control_value("turns", &json!(11)).is_err());
        assert!(s.check_control_value("turns", &json!("2")).is_err());
        assert!(s.check_control_value("tint", &json!("#ff8800")).is_ok());
        assert!(s.check_control_value("tint", &json!("red")).is_err());
        assert!(s.check_control_value("at", &json!([1, 2])).is_err());
        assert!(s.check_control_value("mode", &json!("c")).is_err());
        assert!(s.check_control_value("model", &json!("B.glb")).is_ok());
        assert!(s.check_control_value("model", &json!("../x.glb")).is_err());
        assert!(s.check_control_value("model", &json!("B.png")).is_err());
        assert!(s.check_control_value("nope", &json!(1)).is_err());
        assert!(s.control_animatable("turns") && !s.control_animatable("on"));
    }

    #[test]
    fn evaluates_keys_and_defaults_per_frame() {
        let mut s = scene();
        s.controls.insert("turns".into(), SceneControl { value: json!(1), keys: vec![(10, json!(0)), (20, json!(10))], ease: Ease::Linear });
        s.controls
            .insert("tint".into(), SceneControl { value: json!("#000000"), keys: vec![(0, json!("#000000")), (10, json!("#ffffff"))], ease: Ease::Linear });
        s.controls.insert("on".into(), SceneControl { value: json!(false), keys: vec![], ease: Ease::Linear });
        assert_eq!(s.control_at("turns", 0), Some(json!(0)));
        assert_eq!(s.control_at("turns", 15), Some(json!(5.0)));
        assert_eq!(s.control_at("turns", 99), Some(json!(10)));
        assert_eq!(s.control_at("tint", 5), Some(json!("#808080")));
        assert_eq!(s.control_at("mode", 5), None);
        let v: Json = serde_json::from_str(&s.controls_json_at(15, false)).unwrap();
        assert_eq!(v, json!({"turns": 5.0, "tint": "#ffffff", "at": [0, 0, 0], "on": false, "mode": "a"}));
        let v: Json = serde_json::from_str(&s.controls_json_at(15, true)).unwrap();
        assert_eq!(v["model"], json!("A.glb"));
        s.controls.get_mut("turns").unwrap().ease = Ease::EaseInOut;
        let v = s.control_at("turns", 12).and_then(|v| v.as_f64()).unwrap();
        assert!((v - 1.04).abs() < 1e-9, "{v}");
    }

    /// Finding 5: with an unknown schema nothing the user set is sent (the helper refuses unknown
    /// names); the script defaults render until the schema is known.
    #[test]
    fn unknown_schema_holds_user_values() {
        let mut s = scene();
        s.controls_schema = Json::Null;
        s.controls.insert("colour".into(), SceneControl { value: json!("#ff0000"), keys: vec![], ease: Ease::Linear });
        assert_eq!(s.controls_json_at(0, true), "{}");
        assert_eq!(s.controls_json_at(0, false), "{}");
    }
}

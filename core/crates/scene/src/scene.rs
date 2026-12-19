//! Scene outline and property overrides: the typed data the 3D editing mode reads and writes.
//! Shared by the app and the helper process (`crates/script-engine` re-exports these types).
//! JSON shapes and semantics: `crates/script-engine/src/scene.rs` (module docs) and
//! `crates/script-engine/docs/scene-introspection.md`.

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------- outline

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SceneOutline {
    /// Object id of the shot camera.
    pub shot_camera: String,
    pub objects: Vec<SceneObject>,
    /// The camera the frame was drawn through (the view camera when one is set, else the shot
    /// camera): matrices for drawing gizmos over the picture. Older helpers omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<ViewMatrices>,
}

/// Column-major 4x4 matrices (three.js `Matrix4.elements`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ViewMatrices {
    /// World -> camera (`camera.matrixWorldInverse`).
    pub view: [f64; 16],
    /// Camera -> clip space (`camera.projectionMatrix`), for the rendered frame's aspect.
    pub projection: [f64; 16],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SceneObject {
    /// Path from the scene (`scene/Group/Mesh`, `#k` for same-named siblings; `camera` for a shot
    /// camera outside the scene). Stable across loads and frames; renaming objects changes it.
    pub id: String,
    pub name: String,
    pub kind: ObjectKind,
    /// Three.js class `type`, e.g. `Mesh`, `DirectionalLight`.
    pub three_type: String,
    pub parent: Option<String>,
    pub children: Vec<String>,
    pub position: [f64; 3],
    pub rotation: [f64; 3],
    pub scale: [f64; 3],
    pub visible: bool,
    pub materials: Vec<MaterialInfo>,
    pub light: Option<LightInfo>,
    pub camera: Option<CameraInfo>,
    /// World matrix (column-major) at this frame, for gizmo drawing. Older helpers omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matrix_world: Option<[f64; 16]>,
    /// HTML label objects (`CSS2DObject` / `CSS3DObject`), drawn over the frame by the helper.
    /// Older helpers omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<LabelInfo>,
}

/// An HTML label from pasted code: what Assembly Pro needs to turn it into a 2D label layer
/// attached to its parent object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LabelInfo {
    /// `css2d` (screen-aligned, follows the object's projected position) or `css3d` (a quad in 3D).
    pub renderer: String,
    /// The element's visible text, lines joined with `\n`.
    pub text: String,
    /// The element's `className` (its CSS classes).
    pub class_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ObjectKind {
    Scene,
    Group,
    Mesh,
    Text,
    Light,
    Camera,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct MaterialInfo {
    pub three_type: String,
    pub color: Option<String>,
    pub roughness: Option<f64>,
    pub metalness: Option<f64>,
    pub opacity: f64,
    pub emissive: Option<String>,
    pub has_map: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LightInfo {
    pub color: String,
    pub intensity: f64,
    /// Hemisphere lights only.
    pub ground_color: Option<String>,
    /// Point and spot lights.
    pub distance: Option<f64>,
    pub decay: Option<f64>,
    /// Spot lights.
    pub angle: Option<f64>,
    pub penumbra: Option<f64>,
    /// World position the light aims at (directional and spot lights).
    pub target: Option<[f64; 3]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct CameraInfo {
    /// `perspective`, `orthographic` or `other`.
    pub projection: String,
    pub fov: Option<f64>,
    pub aspect: Option<f64>,
    pub near: f64,
    pub far: f64,
    pub zoom: f64,
    pub world_position: [f64; 3],
    /// Unit vector the camera looks along, in world space.
    pub direction: [f64; 3],
}

// ---------------------------------------------------------------- overrides

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Overrides {
    pub overrides: Vec<Override>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Override {
    /// Object id from the outline.
    pub id: String,
    pub property: Property,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<Vec<(u32, Value)>>,
    #[serde(default)]
    pub ease: Ease,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Property {
    #[serde(rename = "position")]
    Position,
    #[serde(rename = "rotation")]
    Rotation,
    #[serde(rename = "scale")]
    Scale,
    #[serde(rename = "visible")]
    Visible,
    #[serde(rename = "material.color")]
    MaterialColor,
    #[serde(rename = "material.emissive")]
    MaterialEmissive,
    #[serde(rename = "material.roughness")]
    MaterialRoughness,
    #[serde(rename = "material.metalness")]
    MaterialMetalness,
    /// Values below 1 also turn on `transparent` (on the object's private material copy).
    #[serde(rename = "material.opacity")]
    MaterialOpacity,
    #[serde(rename = "light.color")]
    LightColor,
    #[serde(rename = "light.intensity")]
    LightIntensity,
    #[serde(rename = "camera.fov")]
    CameraFov,
    #[serde(rename = "camera.near")]
    CameraNear,
    #[serde(rename = "camera.far")]
    CameraFar,
    /// World point to aim at (`lookAt`); applied after all other overrides of the frame.
    #[serde(rename = "camera.target")]
    CameraTarget,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Ease {
    #[default]
    Linear,
    EaseInOut,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum Value {
    Bool(bool),
    Number(f64),
    Vec3([f64; 3]),
    /// sRGB `#rrggbb`.
    Color(String),
}

/// One override resolved for one frame; this is what the JS side receives.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Resolved<'a> {
    pub id: &'a str,
    pub property: Property,
    pub value: Value,
}

impl Overrides {
    /// Parse and validate the overrides JSON.
    pub fn from_json(json: &str) -> Result<Self, String> {
        let o: Self = serde_json::from_str(json).map_err(|e| format!("overrides: {e}"))?;
        o.validate()?;
        Ok(o)
    }

    pub fn validate(&self) -> Result<(), String> {
        for (i, o) in self.overrides.iter().enumerate() {
            o.validate().map_err(|e| format!("override {i} ({}): {e}", o.id))?;
        }
        Ok(())
    }

    /// The value of every override at `frame`, in list order.
    pub fn resolve(&self, frame: u32) -> Vec<Resolved<'_>> {
        self.overrides
            .iter()
            .filter_map(|o| {
                let value = match (&o.value, &o.keys) {
                    (Some(v), _) => Some(v.clone()),
                    (None, Some(keys)) => sample(keys, o.ease, frame),
                    (None, None) => None,
                }?;
                Some(Resolved { id: &o.id, property: o.property, value })
            })
            .collect()
    }
}

impl Override {
    fn validate(&self) -> Result<(), String> {
        if self.id.is_empty() {
            return Err("empty id".into());
        }
        match (&self.value, &self.keys) {
            (Some(v), None) => self.property.check(v),
            (None, Some(keys)) => {
                if keys.is_empty() {
                    return Err("keys is empty".into());
                }
                if keys.windows(2).any(|w| matches!(w, [a, b] if a.0 >= b.0)) {
                    return Err("key frames must be strictly increasing".into());
                }
                keys.iter().try_for_each(|(_, v)| self.property.check(v))
            }
            _ => Err("needs exactly one of `value` or `keys`".into()),
        }
    }
}

impl Property {
    pub(crate) fn check(self, v: &Value) -> Result<(), String> {
        use Property::*;
        let num = |lo: f64, hi: f64, lo_open: bool| match v {
            Value::Number(n) if n.is_finite() && *n <= hi && (*n > lo || (!lo_open && *n == lo)) => Ok(()),
            _ => Err(format!("expected a number in {}{lo}, {hi}]", if lo_open { "(" } else { "[" })),
        };
        match self {
            Position | Rotation | Scale | CameraTarget => match v {
                Value::Vec3(a) if a.iter().all(|x| x.is_finite()) => Ok(()),
                _ => Err("expected [x, y, z] (finite numbers)".into()),
            },
            Visible => match v {
                Value::Bool(_) => Ok(()),
                _ => Err("expected true or false".into()),
            },
            MaterialColor | MaterialEmissive | LightColor => match v {
                Value::Color(s) if parse_hex(s).is_some() => Ok(()),
                _ => Err("expected a color \"#rrggbb\"".into()),
            },
            MaterialRoughness | MaterialMetalness | MaterialOpacity => num(0.0, 1.0, false),
            LightIntensity => num(0.0, f64::MAX, false),
            CameraFov => num(0.0, 179.0, true),
            CameraNear | CameraFar => num(0.0, f64::MAX, true),
        }
    }
}

fn sample(keys: &[(u32, Value)], ease: Ease, frame: u32) -> Option<Value> {
    let i = keys.partition_point(|(f, _)| *f <= frame);
    match (i.checked_sub(1).and_then(|j| keys.get(j)), keys.get(i)) {
        (None, Some((_, b))) => Some(b.clone()),
        (Some((_, a)), None) => Some(a.clone()),
        (Some((fa, a)), Some((fb, b))) => {
            let t = f64::from(frame.saturating_sub(*fa)) / f64::from(fb.saturating_sub(*fa).max(1));
            let t = match ease {
                Ease::Linear => t,
                Ease::EaseInOut => t * t * (3.0 - 2.0 * t),
            };
            Some(lerp(a, b, t))
        }
        (None, None) => None,
    }
}

pub(crate) fn lerp(a: &Value, b: &Value, t: f64) -> Value {
    // Finite keys whose difference overflows (-1e308 to 1e308) used to give inf; the other form
    // stays finite there, and a value that still is not holds the earlier key.
    let mix = |x: f64, y: f64| {
        let v = x + (y - x) * t;
        if v.is_finite() {
            return v;
        }
        let w = x * (1.0 - t) + y * t;
        if w.is_finite() { w } else { x }
    };
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => Value::Number(mix(*x, *y)),
        (Value::Vec3(x), Value::Vec3(y)) => Value::Vec3([mix(x[0], y[0]), mix(x[1], y[1]), mix(x[2], y[2])]),
        (Value::Color(x), Value::Color(y)) => match (parse_hex(x), parse_hex(y)) {
            (Some(x), Some(y)) => {
                let c = |i: usize| mix(f64::from(x[i]), f64::from(y[i])).round() as u8;
                Value::Color(format!("#{:02x}{:02x}{:02x}", c(0), c(1), c(2)))
            }
            _ => a.clone(),
        },
        // Booleans (and mismatched kinds, which validation rejects) hold the earlier key.
        _ => a.clone(),
    }
}

pub(crate) fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let h = s.strip_prefix('#').filter(|h| h.len() == 6)?;
    let ch = |i: usize| h.get(i..i + 2).and_then(|p| u8::from_str_radix(p, 16).ok());
    Some([ch(0)?, ch(2)?, ch(4)?])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keyed(property: &str, keys: &str, ease: &str) -> Overrides {
        let json = format!(r#"{{"overrides":[{{"id":"a","property":"{property}","keys":{keys},"ease":"{ease}"}}]}}"#);
        Overrides::from_json(&json).unwrap()
    }

    fn at(o: &Overrides, frame: u32) -> Value {
        o.resolve(frame).remove(0).value
    }

    #[test]
    fn linear_holds_ends_and_interpolates() {
        let o = keyed("light.intensity", "[[10, 1], [20, 3]]", "linear");
        assert_eq!(at(&o, 0), Value::Number(1.0));
        assert_eq!(at(&o, 15), Value::Number(2.0));
        assert_eq!(at(&o, 20), Value::Number(3.0));
        assert_eq!(at(&o, 99), Value::Number(3.0));
    }

    #[test]
    fn ease_in_out_is_symmetric_smoothstep() {
        let o = keyed("position", "[[0, [0,0,0]], [4, [8,0,-8]]]", "ease_in_out");
        assert_eq!(at(&o, 2), Value::Vec3([4.0, 0.0, -4.0]));
        // smoothstep(0.25) = 0.15625
        assert_eq!(at(&o, 1), Value::Vec3([1.25, 0.0, -1.25]));
    }

    #[test]
    fn colors_lerp_per_channel_and_visible_steps() {
        let o = keyed("material.color", r##"[[0, "#000000"], [2, "#ff8000"]]"##, "linear");
        assert_eq!(at(&o, 1), Value::Color("#804000".into()));
        let v = keyed("visible", "[[0, true], [10, false]]", "linear");
        assert_eq!(at(&v, 9), Value::Bool(true));
        assert_eq!(at(&v, 10), Value::Bool(false));
    }

    #[test]
    fn rejects_bad_overrides() {
        let bad = [
            r#"{"overrides":[{"id":"a","property":"position","value":[1,2]}]}"#,
            r#"{"overrides":[{"id":"a","property":"material.color","value":"red"}]}"#,
            r#"{"overrides":[{"id":"a","property":"material.opacity","value":1.5}]}"#,
            r#"{"overrides":[{"id":"a","property":"camera.fov","value":0}]}"#,
            r#"{"overrides":[{"id":"a","property":"visible"}]}"#,
            r#"{"overrides":[{"id":"a","property":"visible","value":true,"keys":[[0,true]]}]}"#,
            r#"{"overrides":[{"id":"a","property":"scale","keys":[[5,[1,1,1]],[5,[2,2,2]]]}]}"#,
            r#"{"overrides":[{"id":"a","property":"warp","value":1}]}"#,
            r#"{"overrides":[{"id":"","property":"visible","value":true}]}"#,
        ];
        for json in bad {
            assert!(Overrides::from_json(json).is_err(), "accepted {json}");
        }
    }

    /// Never-crash review (round 2): finite keys whose difference overflows f64 interpolated to
    /// inf (serialized as null in the helper JSON).
    #[test]
    fn interpolating_huge_finite_keys_stays_finite() {
        let Value::Vec3(v) = lerp(&Value::Vec3([-1e308, 0.0, f64::MAX]), &Value::Vec3([1e308, 1.0, -f64::MAX]), 0.5) else { panic!() };
        assert!(v.iter().all(|x| x.is_finite()), "{v:?}");
        assert_eq!(v[1], 0.5);
        assert_eq!(lerp(&Value::Number(1.0), &Value::Number(3.0), 0.5), Value::Number(2.0), "ordinary keys unchanged");
    }
}

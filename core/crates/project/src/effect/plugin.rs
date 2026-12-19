//! Plug-in clip effects: effect definitions added at run time (by the engine's plug-in loader,
//! from WebAssembly effect plug-ins, see the motion engine's `docs/plugins.md`).
//!
//! A registered plug-in is an ordinary [`EffectDef`] in the `Video Effects ▸ Plug-ins ▸
//! <category>` folder: [`find_effect`](super::find_effect) and
//! [`find_effect_by_name`](super::find_effect_by_name) find it, it is applied with
//! `effects.apply`, its parameters are ordinary (keyframeable) params and it is saved by id. A
//! project that uses a plug-in which is not installed keeps the effect (it round-trips) and
//! renders it as no change.
//!
//! Pixels are handed to the plug-in through [`set_renderer`] (the engine installs the WebAssembly
//! runtime there), so this crate stays free of the runtime.

use std::sync::{OnceLock, RwLock};

use super::{EffectDef, EffectKind, ParamDef, ParamKind};
use crate::keyframe::ParamValue;

/// One plug-in parameter, as the plug-in manifest declares it.
#[derive(Clone, Debug, PartialEq)]
pub enum PluginParamSpec {
    Slider {
        default: f64,
        min: f64,
        max: f64,
        slider_min: f64,
        slider_max: f64,
        decimals: u8,
    },
    Angle {
        default: f64,
    },
    Checkbox {
        default: bool,
    },
    Popup {
        options: Vec<String>,
        default: u32,
    },
    /// Default as fractions of the frame (`[0.5, 0.5]` = centre).
    Point {
        default: [f64; 2],
    },
    /// RGBA 0-1.
    Color {
        default: [f64; 4],
    },
}

/// What a plug-in declares (the part clip effects need).
#[derive(Clone, Debug, PartialEq)]
pub struct PluginEffectSpec {
    pub id: String,
    pub name: String,
    pub category: String,
    pub params: Vec<(String, String, PluginParamSpec)>,
}

/// Renders one plug-in effect in place: `(effect id, pixels, width, height, flat params, time s,
/// scale)`. Pixels are premultiplied, gamma-encoded RGBA (the plug-in API contract); the params
/// are flattened in declaration order (points in buffer pixels, colours as four values).
pub type PluginRenderer = fn(&str, &mut [[f32; 4]], u32, u32, &[f64], f64, f64) -> Result<(), String>;

struct Registered {
    def: &'static EffectDef,
    points: Vec<(&'static str, [f64; 2])>,
}

fn registry() -> &'static RwLock<Vec<Registered>> {
    static R: OnceLock<RwLock<Vec<Registered>>> = OnceLock::new();
    R.get_or_init(|| RwLock::new(Vec::new()))
}

static RENDERER: OnceLock<PluginRenderer> = OnceLock::new();

/// Install the function that runs plug-ins (once per process; later calls are ignored).
pub fn set_renderer(f: PluginRenderer) {
    let _ = RENDERER.set(f);
}

/// The installed plug-in runner, if any.
pub fn renderer() -> Option<PluginRenderer> {
    RENDERER.get().copied()
}

fn leak(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
}

/// Register a plug-in as a clip video effect. Refused when the id is taken (a built-in or an
/// already registered plug-in).
pub fn register_plugin_effect(spec: &PluginEffectSpec) -> Result<&'static EffectDef, String> {
    let mut reg = registry().write().map_err(|_| "plug-in registry poisoned".to_string())?;
    if super::effect_defs().iter().any(|d| d.id == spec.id) || reg.iter().any(|r| r.def.id == spec.id) {
        return Err(format!("an effect with id `{}` is already registered", spec.id));
    }
    let mut points = Vec::new();
    let params = spec
        .params
        .iter()
        .map(|(id, label, k)| {
            let id = leak(id);
            let (kind, default) = match k {
                PluginParamSpec::Slider { default, min, max, slider_min, slider_max, decimals } => (
                    ParamKind::Float { min: *min, max: *max, soft_min: *slider_min, soft_max: *slider_max, unit: "", decimals: *decimals },
                    ParamValue::Float(*default),
                ),
                PluginParamSpec::Angle { default } => (ParamKind::Angle, ParamValue::Float(*default)),
                PluginParamSpec::Checkbox { default } => (ParamKind::Bool, ParamValue::Bool(*default)),
                PluginParamSpec::Popup { options, default } => {
                    let opts: Vec<&'static str> = options.iter().map(|o| leak(o)).collect();
                    (ParamKind::Choice(Box::leak(opts.into_boxed_slice())), ParamValue::Choice(*default))
                }
                PluginParamSpec::Point { default } => {
                    points.push((id, *default));
                    // NaN = "auto": resolved to the default fraction of the frame on apply / render
                    (ParamKind::Point, ParamValue::Vec2(assembly_geom::Vec2::new(f64::NAN, f64::NAN)))
                }
                PluginParamSpec::Color { default } => (ParamKind::Color, ParamValue::Color(default.map(|v| v as f32))),
            };
            ParamDef { id, label: leak(label), kind, default, animatable: true, group: None }
        })
        .collect();
    let category: &'static [&'static str] = Box::leak(vec!["Video Effects", "Plug-ins", leak(&spec.category)].into_boxed_slice());
    let def: &'static EffectDef = Box::leak(Box::new(EffectDef {
        id: leak(&spec.id),
        name: leak(&spec.name),
        kind: EffectKind::Video,
        category,
        params,
        intrinsic: false,
        accelerated: false,
        float32: true,
        yuv: false,
    }));
    reg.push(Registered { def, points });
    Ok(def)
}

/// Every registered plug-in clip effect, in registration order.
pub fn plugin_effect_defs() -> Vec<&'static EffectDef> {
    registry().read().map(|r| r.iter().map(|r| r.def).collect()).unwrap_or_default()
}

/// The registered plug-in effect with this id.
pub fn find_plugin_effect(id: &str) -> Option<&'static EffectDef> {
    registry().read().ok()?.iter().find(|r| r.def.id == id).map(|r| r.def)
}

/// Whether `id` is a registered plug-in effect.
pub fn is_plugin_effect(id: &str) -> bool {
    find_plugin_effect(id).is_some()
}

/// A plug-in point parameter's default, as fractions of the frame.
pub fn plugin_point_default(effect: &str, param: &str) -> Option<(f64, f64)> {
    let r = registry().read().ok()?;
    let reg = r.iter().find(|r| r.def.id == effect)?;
    reg.points.iter().find(|(p, _)| *p == param).map(|(_, d)| (d[0], d[1]))
}

/// Whether an effect id looks like a plug-in's (reverse-domain, `org.example.effect`): built-in
/// ids never contain a dot. Used to explain a missing plug-in.
pub fn looks_like_plugin_id(id: &str) -> bool {
    id.contains('.') && !id.starts_with('.') && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

//! Lesson 7, Neon sign: the sign has to glow again and the light leak has to stop covering the
//! wall. Solved when, at `at`, the sign has a switched-on glow effect (any glow-family effect)
//! with intensity at least `minIntensity`, and the leak layer's blend mode is not Normal.

use assembly_motion_engine as ec;
use serde::Deserialize;

use super::{Lesson, Scene, Verdict, spec};
use crate::Session;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Spec {
    sign: String,
    leak: String,
    at: f64,
    min_intensity: f64,
}

pub fn check(s: &Session, lesson: &Lesson) -> Result<Verdict, String> {
    let c: Spec = spec(lesson)?;
    let scene = Scene::of(s, lesson)?;
    let ctx = scene.ctx(c.at)?;
    let sign = scene.layer(&c.sign)?;
    // The strongest switched-on glow, as rendered at `at`.
    let glow = sign
        .effects()
        .into_iter()
        .flat_map(|fx| fx.groups())
        .filter(|g| g.enabled && matches!(&g.kind, ec::project::GroupKind::Effect { effect } if effect.contains("glow")))
        .map(|g| ctx.f(sign, g, "intensity", 1.0))
        .fold(None, |best: Option<f64>, v| Some(best.map_or(v, |b| b.max(v))));
    let mode = scene.layer(&c.leak)?.blend_mode;
    let lit = glow.is_some_and(|v| v >= c.min_intensity);
    let blended = mode != ec::color::BlendMode::Normal;
    let at = c.at;
    let glow_line = match glow {
        Some(v) if lit => format!("At {at:.1} s the sign glows at intensity {v:.1}"),
        Some(v) => format!("At {at:.1} s the sign's glow is at intensity {v:.1}; it needs {:.1} or more", c.min_intensity),
        None => format!("At {at:.1} s {} has no glow switched on", c.sign),
    };
    let mode_line = if blended {
        format!("the {} layer is in {} mode, so it lights the room", c.leak, mode.label())
    } else {
        format!("the {} layer is in Normal mode, so it covers the wall like a slab", c.leak)
    };
    Ok(Verdict { solved: lit && blended, found: format!("{glow_line}; {mode_line}.") })
}

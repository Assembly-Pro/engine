//! Lesson 6, Vertical clip: the recording has to be cropped to a tall phone frame around the guest.
//! Solved when, at `at`, the layer has an enabled Add mask (not inverted, opacity above
//! `minOpacity`) whose box (path points in comp pixels, grown by its expansion) is centred within
//! `maxOffset` px of the dashed frame, with width / height inside `aspect` and height at least
//! `minHeightShare` of the frame's. Reshaping Mask 1 counts, and so does drawing a new mask.

use assembly_motion_engine as ec;
use serde::Deserialize;

use super::{Lesson, Scene, Verdict, spec};
use crate::Session;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Spec {
    layer: String,
    at: f64,
    frame_centre: [f64; 2],
    frame_size: [f64; 2],
    max_offset: f64,
    aspect: [f64; 2],
    min_height_share: f64,
    min_opacity: f64,
}

/// One visible crop as measured: name, box centre and size in comp pixels.
struct Crop {
    name: String,
    centre: [f64; 2],
    size: [f64; 2],
}

impl Crop {
    fn aspect(&self) -> f64 {
        if self.size[1] > 0.0 { self.size[0] / self.size[1] } else { f64::INFINITY }
    }
}

pub fn check(s: &Session, lesson: &Lesson) -> Result<Verdict, String> {
    let c: Spec = spec(lesson)?;
    let scene = Scene::of(s, lesson)?;
    let ctx = scene.ctx(c.at)?;
    let layer = scene.layer(&c.layer)?;
    let m = ctx.world_matrix(layer);
    let scale = m.0[0][0].hypot(m.0[1][0]);
    let mut crops = vec![];
    for g in layer.masks().into_iter().flat_map(|m| m.groups()).filter(|g| g.enabled) {
        let ec::project::GroupKind::Mask { mode: ec::project::MaskMode::Add, inverted: false, .. } = g.kind else { continue };
        if ctx.f(layer, g, "opacity", 100.0) <= c.min_opacity {
            continue;
        }
        let Some(ec::keyframe::Value::Path(path)) = ctx.group_value(layer, g, "path") else { continue };
        if !path.closed {
            continue;
        }
        let pts: Vec<_> = path.vertices.iter().map(|v| m.apply(ec::geom::vec3(v[0], v[1], 0.0))).collect();
        let Some(first) = pts.first() else { continue };
        let grow = ctx.f(layer, g, "expansion", 0.0) * scale;
        let (mut x0, mut y0, mut x1, mut y1) = (first.x, first.y, first.x, first.y);
        for p in &pts {
            (x0, y0, x1, y1) = (x0.min(p.x), y0.min(p.y), x1.max(p.x), y1.max(p.y));
        }
        crops.push(Crop {
            name: g.name.clone(),
            centre: [(x0 + x1) / 2.0, (y0 + y1) / 2.0],
            size: [(x1 - x0 + 2.0 * grow).max(0.0), (y1 - y0 + 2.0 * grow).max(0.0)],
        });
    }
    let [fx, fy] = c.frame_centre;
    let off = |p: &Crop| (p.centre[0] - fx).hypot(p.centre[1] - fy);
    let tall = |p: &Crop| (c.aspect[0]..=c.aspect[1]).contains(&p.aspect());
    let high = |p: &Crop| p.size[1] >= c.min_height_share * c.frame_size[1];
    let at = c.at;
    let describe = |p: &Crop| {
        format!("{} is {:.0} x {:.0} px (w/h {:.2}), centred at x {:.0}, y {:.0}", p.name, p.size[0], p.size[1], p.aspect(), p.centre[0], p.centre[1])
    };
    if let Some(p) = crops.iter().find(|p| off(p) <= c.max_offset && tall(p) && high(p)) {
        return Ok(Verdict { solved: true, found: format!("At {at:.1} s {}: a vertical clip of the guest.", describe(p)) });
    }
    let Some(p) = crops.iter().min_by(|a, b| off(a).total_cmp(&off(b))) else {
        return Ok(Verdict { solved: false, found: format!("At {at:.1} s {} has no visible Add mask, so nothing is cropped.", c.layer) });
    };
    let mut wrong = vec![];
    if off(p) > c.max_offset {
        wrong.push(format!("move it onto the dashed frame at x {fx:.0}, y {fy:.0}"));
    }
    if !tall(p) {
        wrong.push(format!("make it tall, w/h {:.2} to {:.2}", c.aspect[0], c.aspect[1]));
    }
    if !high(p) {
        wrong.push(format!("make it at least {:.0} px high", c.min_height_share * c.frame_size[1]));
    }
    Ok(Verdict { solved: false, found: format!("At {at:.1} s the crop nearest the frame, {}; {}.", describe(p), wrong.join(", and ")) })
}

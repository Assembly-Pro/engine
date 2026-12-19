//! 3D Scene layers in the compositor: the host bridge (lane: render-bridge). Contracts and lane
//! ownership: Assembly Pro Engine `docs/compose-3d.md`.
//!
//! The motion engine does not render 3D scenes itself. A [`LayerSource::Scene3d`] layer asks the host
//! through [`FootageSource::scene3d_frame`](crate::FootageSource::scene3d_frame) for its pixels.
//! It defaults to "nothing", so hosts without 3D (the stand-alone the motion engine app, tests, WASM)
//! draw an empty layer. (Attached labels and comp textures were removed in V1 with the editable
//! 3D editor; code on the `archive/editable-3d-20261114` tag.)

pub mod camera;

use assembly_motion_effects::Buf;
use assembly_motion_project::scene3d::Scene3dLayer;
use assembly_motion_project::{ItemId, Layer, LayerId, LayerSource};
use assembly_motion_time::Tick;

use crate::Image;
use crate::three_d::camera::{CameraState, Dof};
use crate::{EvalCtx, Renderer};

/// One question to the host about a 3D Scene layer at one time.
#[derive(Clone, Debug)]
pub struct SceneRequest<'a> {
    /// The comp holding the layer and the layer itself (stable keys for host-side caches).
    pub comp: ItemId,
    pub layer: LayerId,
    pub scene: &'a Scene3dLayer,
    /// Layer time (layer time 0 = scene frame 0; time offset and trim are the layer's own).
    pub time: Tick,
    /// The comp's size in pixels: the scene's frame covers the whole comp.
    pub comp_size: (u32, u32),
    /// Pixels to render (comp size × render scale). Only used by [`FootageSource::scene3d_frame`](crate::FootageSource::scene3d_frame).
    pub width: u32,
    pub height: u32,
    /// `Some` = draw through this camera (the comp's active camera, comp space: x right, y down,
    /// z into the screen, pixels) instead of the scene's shot camera ("Use composition camera").
    pub camera: Option<CameraState>,
    /// The layer is motion blurred: `time` is one instant of the shutter, drawn as it is (between
    /// two scene frames) instead of as the scene frame it falls in.
    pub subframe: bool,
}

impl<'a> Renderer<'a> {
    /// The pixels of a 3D Scene layer (layer space = comp space; `None` = nothing to draw).
    pub(crate) fn scene3d_source(&self, ctx: &EvalCtx, layer: &Layer, scene: &Scene3dLayer) -> Option<Buf> {
        let s = self.opts.scale;
        let (cw, ch) = (ctx.comp.width, ctx.comp.height);
        let width = ((cw as f64 * s).ceil() as u32).max(1);
        let height = ((ch as f64 * s).ceil() as u32).max(1);
        let req = SceneRequest {
            comp: ctx.comp_id,
            layer: layer.id,
            scene,
            time: ctx.source_time(layer),
            comp_size: (cw, ch),
            width,
            height,
            camera: camera::comp_camera(ctx, scene),
            subframe: self.mb_on(ctx, layer),
        };
        let img = self.footage.scene3d_frame(&req)?;
        // A host may answer at another size (a capped failure card, a scene over its size limit):
        // the buffer's scale stretches it over the comp.
        let scale = if img.width != width && img.width > 0 && cw > 0 { img.width as f64 / cw as f64 } else { s };
        // The comp camera's depth of field blurs the scene's parts by their own depth, exactly as
        // it blurs 3D layers (same circle of confusion, iris and highlights).
        if let Some(dof) = req.camera.and_then(|c| c.dof)
            && (img.width, img.height) == (width, height)
            && let Some(depth) = self.footage.scene3d_depth(&req)
            && depth.len() == width as usize * height as usize
        {
            return Some(Buf { img: depth_of_field(&img, &depth, &dof, s), offset: [0.0; 2], scale });
        }
        Some(Buf { img: (*img).clone(), offset: [0.0; 2], scale })
    }
}

/// Depth of field of a 3D Scene layer's picture (premultiplied) from its camera depth per pixel
/// (comp pixels in front of the comp camera; 0 or not finite = the scene drew nothing there).
/// Drawn pixels blur by their circle of confusion ([`crate::three_d::Dof::coc`], `scale` = output
/// pixels per comp pixel). Where nothing was drawn: an opaque background is far away (blurred
/// most); a see-through pixel takes the largest blur of the parts whose blur reaches it, so an
/// out-of-focus part spreads past its edge and a sharp part grows no halo.
pub fn depth_of_field(img: &Image, depth: &[f32], dof: &Dof, scale: f64) -> Image {
    let max = crate::three_d::adv::MAX_RADIUS;
    let drawn = |z: f32| z.is_finite() && z > 0.0;
    let mut radius: Vec<f32> = depth
        .iter()
        .zip(&img.data)
        .map(|(&z, p)| {
            if drawn(z) {
                ((dof.coc(z as f64) * scale * 0.5) as f32).min(max)
            } else if p[3] >= 0.999 {
                ((dof.coc(1.0e9) * scale * 0.5) as f32).min(max)
            } else {
                0.0
            }
        })
        .collect();
    spread_into_empty(&mut radius, depth, img, drawn);
    crate::three_d::adv::blur_by_radius(img, &radius, dof)
}

/// Radius of each see-through pixel where nothing was drawn: the largest blur of the drawn pixels
/// whose blur reaches it (square neighbourhood; blurs are grouped in a few size bands, each band
/// spreading as far as its largest).
fn spread_into_empty(radius: &mut [f32], depth: &[f32], img: &Image, drawn: impl Fn(f32) -> bool) {
    let (w, h) = (img.width as usize, img.height as usize);
    if w == 0 || h == 0 || radius.len() != w * h {
        return;
    }
    let empty: Vec<bool> = depth.iter().zip(&img.data).map(|(&z, p)| !drawn(z) && p[3] < 0.999).collect();
    if !empty.iter().any(|e| *e) {
        return;
    }
    const BANDS: [f32; 12] = [0.5, 1.0, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0, 32.0];
    let mut spread = vec![0.0f32; w * h];
    for (b, &lo) in BANDS.iter().enumerate() {
        let hi = BANDS.get(b + 1).copied().unwrap_or(f32::INFINITY);
        let src: Vec<bool> = (0..w * h).map(|i| !empty[i] && radius[i] >= lo && radius[i] < hi).collect();
        let r = (0..w * h).filter(|&i| src[i]).map(|i| radius[i]).fold(0.0f32, f32::max);
        if r <= 0.0 {
            continue;
        }
        let k = (r.ceil() as usize).min(w.max(h));
        // Separable dilation by k with running counts: rows, then columns.
        let mut rows = vec![false; w * h];
        for y in 0..h {
            let row = &src[y * w..(y + 1) * w];
            let mut n = row[..k.min(w)].iter().filter(|b| **b).count();
            for x in 0..w {
                if x + k < w && row[x + k] {
                    n += 1;
                }
                rows[y * w + x] = n > 0;
                if x >= k && row[x - k] {
                    n -= 1;
                }
            }
        }
        for x in 0..w {
            let mut n = (0..k.min(h)).filter(|&y| rows[y * w + x]).count();
            for y in 0..h {
                if y + k < h && rows[(y + k) * w + x] {
                    n += 1;
                }
                if n > 0 {
                    spread[y * w + x] = spread[y * w + x].max(r);
                }
                if y >= k && rows[(y - k) * w + x] {
                    n -= 1;
                }
            }
        }
    }
    for i in 0..w * h {
        if empty[i] {
            radius[i] = spread[i];
        }
    }
}

/// The 3D Scene layer a layer source is, if it is one.
pub fn scene_of(layer: &Layer) -> Option<&Scene3dLayer> {
    match &layer.source {
        LayerSource::Scene3d(s) => Some(s),
        _ => None,
    }
}

#[cfg(test)]
mod tests;

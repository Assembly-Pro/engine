//! Standard effects with a GPU implementation (`assembly_gpu` runs them in WGSL).
//!
//! Each effect here is evaluated in two steps: [`FxOp::eval`] reads the effect's parameters at a
//! time (keyframes, defaults, `px_scale`, the working image size) into plain numbers, and
//! [`FxOp::apply`] runs the CPU reference on a working [`Image`]. `effects::apply` uses exactly
//! these two steps, so the CPU render and the GPU plan agree on every parameter (and on how
//! hostile values are clamped) by construction. The GPU compositor receives the evaluated
//! [`FxOp`]s in a [`crate::plan::LayerFx`] and reproduces `apply` per pixel; the plan only hands an
//! op to the GPU when [`FxOp::gpu_ok`] says the shader covers it (finite numbers, no minifying
//! resample), otherwise the clip is rendered on the CPU as before.

use std::sync::Arc;

use assembly_color::{Lut, hsl_to_rgb, linear_to_srgb, luma709, rgb_to_hsl};
use assembly_geom::Affine;
use assembly_project::EffectInstance;
use rayon::prelude::*;

use crate::effects::{FxCtx, HslRefine, LumetriGrade, LumetriHsl, LumetriTone, b, choice, color, enc, f, gaussian_boxes, point};
use crate::image::Image;

/// A bilinear resample of the working image through an affine map (`Image::transformed` at a
/// magnification or mild minification: no mip pre-filter).
#[derive(Clone, Debug, PartialEq)]
pub struct Resample {
    /// Destination pixel → source pixel (None: singular map, the result is transparent).
    pub inv: Option<Affine>,
    /// Destination pixels written: x0..x1, y0..y1 (the rest becomes transparent).
    pub rect: [u32; 4],
    /// Alpha scale applied afterwards (Transform's Opacity; 1 = none).
    pub opacity: f32,
}

/// One evaluated effect.
#[derive(Clone, Debug, PartialEq)]
pub enum FxOp {
    BrightnessContrast {
        br: f32,
        co: f32,
    },
    ProcAmp {
        br: f32,
        co: f32,
        hue: f32,
        sat: f32,
        /// Split Screen: pixels whose centre is at or right of this x stay unadjusted (`w` = off)
        split: f32,
    },
    Tint {
        black: [f32; 3],
        white: [f32; 3],
        amount: f32,
    },
    BlackWhite,
    ColorBalance {
        sh: [f32; 3],
        md: [f32; 3],
        hi: [f32; 3],
        preserve: bool,
    },
    LeaveColor {
        amount: f32,
        key_hue: f32,
        tol: f32,
        soft: f32,
    },
    /// Change to Color: From / To as HSL, tolerance per axis (hue, lightness, saturation),
    /// Change (0 Hue, 1 + Lightness, 2 + Saturation, 3 Colorizing), Change By (0 Setting To
    /// Color, 1 Transforming To Color), View Correction Matte.
    ChangeToColor {
        from: [f32; 3],
        to: [f32; 3],
        tol: [f32; 3],
        soft: f32,
        change: u32,
        by: u32,
        matte: bool,
    },
    ColorPass {
        key: [f32; 3],
        sim: f32,
        reverse: bool,
    },
    Gamma {
        g: f32,
    },
    /// Levels: `[input black, input white, output black, output white, gamma exponent]` for the
    /// R, G and B channels, then for all three (`rgb`).
    Levels {
        ch: [[f32; 5]; 3],
        rgb: [f32; 5],
    },
    Extract {
        lo: f32,
        hi: f32,
        soft: f32,
        invert: bool,
    },
    Invert {
        channel: u32,
        blend: f32,
    },
    Posterize {
        n: f32,
    },
    /// Three box passes per axis approximating a Gaussian (radii per pass; empty: axis untouched).
    Gaussian {
        rx: Vec<u32>,
        ry: Vec<u32>,
        repeat: bool,
    },
    /// `steps` bilinear (edge-clamped) taps along `(dx, dy)` centred on the pixel.
    DirectionalBlur {
        dx: f32,
        dy: f32,
        steps: u32,
    },
    /// Unsharp mask over a repeat-edge Gaussian of the given box radii (per axis).
    Unsharp {
        rx: Vec<u32>,
        ry: Vec<u32>,
        amount: f32,
        threshold: f32,
    },
    /// Crop / Edge Feather: alpha falloff `feather` px inside the rectangle (0: half-pixel AA).
    Crop {
        x0: f32,
        x1: f32,
        y0: f32,
        y1: f32,
        feather: f32,
    },
    Resample(Resample),
    HFlip,
    VFlip,
    Mirror {
        cx: f32,
        cy: f32,
        nx: f32,
        ny: f32,
    },
    /// Wrap-around shift (dx, dy already reduced into 0..w, 0..h), mixed with the original.
    Offset {
        dx: f32,
        dy: f32,
        blend: f32,
    },
    /// ASC CDL on display-encoded colour (slope, offset, power, saturation).
    AscCdl {
        slope: [f32; 3],
        offset: [f32; 3],
        power: [f32; 3],
        sat: f32,
    },
    /// Channel Mixer: rows (r, g, b, constant) per output channel, on display-encoded colour.
    ChannelMix {
        m: [[f32; 4]; 3],
    },
    /// Color Replace: `sim` already ×1.2; `replace_hsl` the HSL of the replacement colour.
    ColorReplace {
        sim: f32,
        solid: bool,
        target: [f32; 3],
        replace: [f32; 3],
        replace_hsl: [f32; 3],
    },
    AlphaAdjust {
        opacity: f32,
        ignore: bool,
        invert: bool,
        mask_only: bool,
    },
    /// Colour grade without the parts only the CPU runs ([`crate::effects::lumetri_needs_cpu`]):
    /// the tone pass, then the grade pass (None: it changes nothing).
    ColorGrade {
        tone: Box<LumetriTone>,
        grade: Option<Box<LumetriGrade>>,
        /// Basic ▸ Input LUT (before the tone pass) and Creative ▸ Look LUT (in the grade pass).
        input_lut: Option<Arc<Lut>>,
        look_lut: Option<Arc<Lut>>,
        /// HSL Secondary (after the grade).
        hsl: Option<Box<LumetriHsl>>,
        /// Its Refine / Correction ▸ Sharpen passes (None: per pixel, [`LumetriHsl::per_pixel`]).
        hsl_refine: Option<HslRefine>,
        /// Creative ▸ Sharpen: an [`FxOp::Unsharp`] last.
        sharpen: Option<Box<FxOp>>,
    },
    /// An effect limited to its masks ([`crate::mask::apply_effect`]): `lerp(original,
    /// op(original), coverage)` per premultiplied channel. Built by [`crate::mask::masked_op`].
    Masked {
        op: Box<FxOp>,
        /// The active masks, flattened in working-image pixels (never empty).
        masks: Vec<crate::mask::FlatMask>,
    },
    /// The Opacity effect's masks ([`crate::mask::apply_opacity_masks`]): premultiplied pixels
    /// scaled by the coverage. Built by [`crate::mask::opacity_masks_op`].
    OpacityMasks {
        masks: Vec<crate::mask::FlatMask>,
    },
    /// Chroma Key ([`crate::vfx::UltraKey`]): matte, Choke / Soften, then spill and colour.
    UltraKey(Box<crate::vfx::UltraKey>),
    /// An adjustment layer moved / scaled by its Motion (`render_seq_tracks`): premultiplied
    /// pixels scaled by the coverage of its `size` frame placed by `m` (output pixels), i.e. the
    /// alpha of an opaque `size` image through `Image::transformed`. See [`region_resample`].
    Region {
        size: (usize, usize),
        m: Affine,
    },
}

/// The largest LUTs the GPU stage takes (a shaper's entries, a cube's edge); larger ones grade
/// on the CPU.
pub const GPU_LUT_MAX_1D: usize = 65536;
pub const GPU_LUT_MAX_3D: usize = 129;

/// Whether the GPU's LUT lookup reproduces [`Lut::apply`]: sizes within the caps, finite
/// entries and domains with a non-zero span.
pub fn lut_gpu_ok(l: &Lut) -> bool {
    let dom = |lo: &[f32; 3], hi: &[f32; 3]| (0..3).all(|k| lo[k].is_finite() && hi[k].is_finite() && hi[k] != lo[k]);
    let fin = |d: &[[f32; 3]]| d.iter().flatten().all(|v| v.is_finite());
    (l.shaper.is_some() || l.cube.is_some())
        && l.shaper.as_ref().is_none_or(|s| (2..=GPU_LUT_MAX_1D).contains(&s.size()) && dom(&s.domain_min, &s.domain_max) && fin(&s.data))
        && l.cube
            .as_ref()
            .is_none_or(|c| (2..=GPU_LUT_MAX_3D).contains(&c.size) && c.data.len() == c.size.pow(3) && dom(&c.domain_min, &c.domain_max) && fin(&c.data))
}

/// The largest HSL Refine ▸ Denoise median radius the GPU stage takes (7×7; larger ones, at
/// playback scales above full resolution, grade on the CPU).
pub const GPU_HSL_MEDIAN_MAX: u32 = 3;

/// Shared catalogue of effect ids with a local GPU implementation.
pub use assembly_project::effect::GPU_EFFECTS;

/// `Image::transformed` without the mip path: the destination rectangle it writes and the inverse.
fn resample(w: usize, h: usize, m: &Affine, opacity: f32) -> Resample {
    let Some(inv) = m.inverse() else { return Resample { inv: None, rect: [0; 4], opacity } };
    let b = m.bounds(&assembly_geom::Rect::new(0.0, 0.0, w as f64, h as f64));
    let y0 = (b.y.floor().max(0.0) as usize).min(h);
    let y1 = (b.bottom().ceil().max(0.0) as usize).min(h);
    let x0 = (b.x.floor().max(0.0) as usize).min(w);
    let x1 = (b.right().ceil().max(0.0) as usize).min(w);
    Resample { inv: Some(inv), rect: [x0 as u32, x1 as u32, y0.min(y1) as u32, y1 as u32], opacity }
}

/// [`FxOp::Region`] on an `out`-sized image as one bilinear resample of an opaque image (no mip
/// path): the image size `Image::transformed` ends up sampling after its mip (downsample) steps
/// (which keep an opaque image opaque), the inverse map and the destination rectangle it writes.
/// The GPU computes the coverage analytically from these.
pub fn region_resample(size: (usize, usize), m: &Affine, out: (usize, usize)) -> ((usize, usize), Resample) {
    let ((mut w, mut h), mut m) = (size, *m);
    loop {
        let sx = (m.a * m.a + m.b * m.b).sqrt();
        let sy = (m.c * m.c + m.d * m.d).sqrt();
        let minify = 1.0 / sx.min(sy).max(1e-6);
        if !(minify >= 2.0 && w >= 4 && h >= 4) {
            break;
        }
        (w, h) = ((w / 2).max(1), (h / 2).max(1));
        m = m.then_apply(&Affine::scale(2.0, 2.0));
    }
    let Some(inv) = m.inverse() else { return ((w, h), Resample { inv: None, rect: [0; 4], opacity: 1.0 }) };
    let b = m.bounds(&assembly_geom::Rect::new(0.0, 0.0, w as f64, h as f64));
    let y0 = (b.y.floor().max(0.0) as usize).min(out.1);
    let y1 = (b.bottom().ceil().max(0.0) as usize).min(out.1);
    let x0 = (b.x.floor().max(0.0) as usize).min(out.0);
    let x1 = (b.right().ceil().max(0.0) as usize).min(out.0);
    ((w, h), Resample { inv: Some(inv), rect: [x0 as u32, x1 as u32, y0.min(y1) as u32, y1 as u32], opacity: 1.0 })
}

/// Whether `Image::transformed` would take its mip (downsample) path for `m` on a `w`×`h` image.
fn minifies(m: &Affine, w: usize, h: usize) -> bool {
    let sx = (m.a * m.a + m.b * m.b).sqrt();
    let sy = (m.c * m.c + m.d * m.d).sqrt();
    let minify = 1.0 / sx.min(sy).max(1e-6);
    // (a non-finite factor: keep such maps off the GPU; `apply` still hands them to the CPU's
    // `Image::transformed`, which decides as before)
    !minify.is_finite() || minify >= 2.0 && w >= 4 && h >= 4
}

/// FX-071: how effect `e` moves its picture at media time `t` on a `w`×`h` full-resolution image
/// (forward map, source → output pixels), for the effects that only move it: Transform, Crop with
/// Zoom, Horizontal / Vertical Flip. None = the effect doesn't move the picture.
pub fn effect_geometry(e: &EffectInstance, t: assembly_time::Tick, w: usize, h: usize) -> Option<Affine> {
    let cx = FxCtx {
        t,
        px_scale: 1.0,
        seconds: 0.0,
        timecode: "",
        clip_name: "",
        project: None,
        env: None,
        working: assembly_color::WorkingSpace::Rec709,
        unclamped: false,
    };
    let (fw, fh) = (w as f64, h as f64);
    // (a motion-blurred Transform isn't a GPU op, but it moves the picture the same way)
    let op = if e.enabled && e.effect == "transform" { transform_op(e, &cx, w, h) } else { FxOp::eval(e, &cx, w, h)? };
    match op {
        // (the mip path keeps the forward map in `inv`, marked by a u32::MAX rect)
        FxOp::Resample(r) if r.rect == [u32::MAX; 4] => r.inv,
        FxOp::Resample(r) => r.inv?.inverse(),
        FxOp::HFlip => Some(Affine { a: -1.0, b: 0.0, c: 0.0, d: 1.0, e: fw, f: 0.0 }),
        FxOp::VFlip => Some(Affine { a: 1.0, b: 0.0, c: 0.0, d: -1.0, e: 0.0, f: fh }),
        _ => None,
    }
}

/// FX-071: how an effect rendered after a point-parameter effect moves those points (source →
/// output pixels) and back (for drags): the affine movers of [`effect_geometry`], Corner Pin's
/// projective map, Offset's wrap-around shift, or a distortion's warp (Twirl, Wave Warp, Lens
/// Distortion, Spherize, Magnify). Mirror keeps the side the points sit on, so it doesn't move
/// them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PointMap {
    Affine(Affine),
    Projective { fwd: [f64; 9], inv: [f64; 9] },
    Wrap { dx: f64, dy: f64, w: f64, h: f64 },
    Warp(crate::effects::Warp),
}

impl PointMap {
    pub fn apply(&self, p: assembly_geom::Vec2) -> Option<assembly_geom::Vec2> {
        use crate::vfx::distort::h_apply;
        Some(match self {
            Self::Affine(m) => m.apply(p),
            Self::Projective { fwd, .. } => h_apply(fwd, p.x, p.y).map(|(x, y)| assembly_geom::Vec2::new(x, y))?,
            Self::Wrap { dx, dy, w, h } => assembly_geom::Vec2::new((p.x + dx).rem_euclid(*w), (p.y + dy).rem_euclid(*h)),
            Self::Warp(m) => m.unsample(p.x, p.y).map(|(x, y)| assembly_geom::Vec2::new(x, y))?,
        })
    }
    pub fn unapply(&self, p: assembly_geom::Vec2) -> Option<assembly_geom::Vec2> {
        use crate::vfx::distort::h_apply;
        Some(match self {
            Self::Affine(m) => m.inverse()?.apply(p),
            Self::Projective { inv, .. } => h_apply(inv, p.x, p.y).map(|(x, y)| assembly_geom::Vec2::new(x, y))?,
            Self::Wrap { dx, dy, w, h } => assembly_geom::Vec2::new((p.x - dx).rem_euclid(*w), (p.y - dy).rem_euclid(*h)),
            Self::Warp(m) => {
                let (x, y) = m.sample(p.x, p.y);
                assembly_geom::Vec2::new(x, y)
            }
        })
    }
}

/// The [`PointMap`] of effect `e` at media time `t` (`seconds` into the clip, for animated
/// warps) on a `w`×`h` full-resolution image. None = it doesn't move points.
pub fn effect_point_map(e: &EffectInstance, t: assembly_time::Tick, seconds: f64, w: usize, h: usize) -> Option<PointMap> {
    use crate::vfx::distort::{h_inverse, square_to_quad};
    if let Some(g) = effect_geometry(e, t, w, h) {
        return Some(PointMap::Affine(g));
    }
    if !e.enabled || w == 0 || h == 0 {
        return None;
    }
    let cx = FxCtx {
        t,
        px_scale: 1.0,
        seconds,
        timecode: "",
        clip_name: "",
        project: None,
        env: None,
        working: assembly_color::WorkingSpace::Rec709,
        unclamped: false,
    };
    let (fw, fh) = (w as f64, h as f64);
    if let Some(m) = crate::effects::Warp::of(e, &cx, w, h) {
        return Some(PointMap::Warp(m));
    }
    match e.effect.as_str() {
        // (Blend With Original at 100 % shows the unshifted picture)
        "offset" => match FxOp::eval(e, &cx, w, h)? {
            FxOp::Offset { dx, dy, blend } if blend < 0.5 => Some(PointMap::Wrap { dx: dx as f64, dy: dy as f64, w: fw, h: fh }),
            _ => None,
        },
        "basic_3d" => {
            let fwd = crate::effects::basic_3d_homography(e, &cx, w, h);
            Some(PointMap::Projective { fwd, inv: h_inverse(&fwd)? })
        }
        "corner_pin" => {
            let img = Image { w, h, px: Vec::new() };
            let q = ["upper_left", "upper_right", "lower_right", "lower_left"].map(|id| crate::vfx::pv(e, id, &cx, &img));
            // pixels → unit square → the pinned quad
            let s = square_to_quad(q);
            let fwd = [s[0] / fw, s[1] / fh, s[2], s[3] / fw, s[4] / fh, s[5], s[6] / fw, s[7] / fh, s[8]];
            Some(PointMap::Projective { fwd, inv: h_inverse(&fwd)? })
        }
        _ => None,
    }
}

/// The Transform effect at `cx.t` as a resample (the mip path's forward map when it minifies).
pub(crate) fn transform_op(e: &EffectInstance, cx: &FxCtx, w: usize, h: usize) -> FxOp {
    let img = Image { w, h, px: Vec::new() };
    let anchor = point(e, "anchor", cx, &img);
    let pos = point(e, "position", cx, &img);
    let sh = f(e, "scale_height", cx) as f64 / 100.0;
    let sw = if b(e, "uniform_scale") { sh } else { f(e, "scale_width", cx) as f64 / 100.0 };
    let rot = f(e, "rotation", cx) as f64;
    let skew = (f(e, "skew", cx) as f64).to_radians().tan();
    let skew_axis = f(e, "skew_axis", cx) as f64;
    let op = f(e, "opacity", cx) / 100.0;
    let sk = Affine::rotate_deg(skew_axis).then_apply(&Affine { a: 1.0, b: 0.0, c: skew, d: 1.0, e: 0.0, f: 0.0 }).then_apply(&Affine::rotate_deg(-skew_axis));
    let m = Affine::translate(pos.x, pos.y)
        .then_apply(&Affine::rotate_deg(rot))
        .then_apply(&sk)
        .then_apply(&Affine::scale(sw, sh))
        .then_apply(&Affine::translate(-anchor.x, -anchor.y));
    if minifies(&m, w, h) {
        // the CPU's mip path (`Image::transformed` with the forward map; `rect`
        // u32::MAX marks it): CPU only
        return FxOp::Resample(Resample { inv: Some(m), rect: [u32::MAX; 4], opacity: op });
    }
    FxOp::Resample(resample(w, h, &m, op))
}

/// FX-078: Transform's motion-blur shutter as a fraction of a frame, when Use Composition's
/// Shutter Angle is off, the angle is above 0 and something that moves the picture is animated.
/// None = no blur (one sample, GPU-able).
pub(crate) fn transform_shutter(e: &EffectInstance, cx: &FxCtx) -> Option<f64> {
    if e.effect != "transform" || e.param("use_comp_shutter").and_then(|p| p.value.as_bool()).unwrap_or(true) {
        return None;
    }
    let moving = ["anchor", "position", "scale_height", "scale_width", "skew", "skew_axis", "rotation"];
    let shutter = (f(e, "shutter_angle", cx) as f64 / 360.0).clamp(0.0, 1.0);
    (shutter > 0.0 && moving.iter().any(|id| e.param(id).is_some_and(|p| p.is_animated()))).then_some(shutter)
}

impl FxOp {
    /// Evaluate `e` at `cx.t` for a `w`×`h` working image. None for effects without a GPU
    /// implementation (and for disabled effects).
    pub fn eval(e: &EffectInstance, cx: &FxCtx, w: usize, h: usize) -> Option<FxOp> {
        if !e.enabled {
            return None;
        }
        Some(match e.effect.as_str() {
            "brightness_contrast" => FxOp::BrightnessContrast { br: f(e, "brightness", cx) / 100.0 * 0.4, co: 1.0 + f(e, "contrast", cx) / 100.0 },
            "proc_amp" => FxOp::ProcAmp {
                br: f(e, "brightness", cx) / 100.0 * 0.4,
                co: f(e, "contrast", cx) / 100.0,
                hue: f(e, "hue", cx) / 360.0,
                sat: f(e, "saturation", cx) / 100.0,
                split: if b(e, "split_screen") { w as f32 * f(e, "split_percent", cx).clamp(0.0, 100.0) / 100.0 } else { w as f32 },
            },
            // Color Balance (HLS) runs as ProcAmp: lightness = an offset, saturation = a scale
            "color_balance_hls" => FxOp::ProcAmp {
                br: f(e, "lightness", cx).clamp(-100.0, 100.0) / 100.0,
                co: 1.0,
                hue: f(e, "hue", cx) / 360.0,
                sat: 1.0 + f(e, "saturation", cx).clamp(-100.0, 100.0) / 100.0,
                split: w as f32,
            },
            "tint" => {
                let (bl, wh) = (color(e, "black", cx), color(e, "white", cx));
                FxOp::Tint { black: [bl[0], bl[1], bl[2]], white: [wh[0], wh[1], wh[2]], amount: f(e, "amount", cx) / 100.0 }
            }
            "black_white" => FxOp::BlackWhite,
            "color_balance" => {
                let g = |k: &str| f(e, k, cx) / 100.0 * 0.25;
                FxOp::ColorBalance {
                    sh: [g("shadow_r"), g("shadow_g"), g("shadow_b")],
                    md: [g("mid_r"), g("mid_g"), g("mid_b")],
                    hi: [g("hi_r"), g("hi_g"), g("hi_b")],
                    preserve: b(e, "preserve"),
                }
            }
            "leave_color" => {
                let key = color(e, "color", cx);
                FxOp::LeaveColor {
                    amount: f(e, "amount", cx) / 100.0,
                    key_hue: rgb_to_hsl(key[0], key[1], key[2])[0],
                    tol: f(e, "tolerance", cx) / 100.0,
                    soft: f(e, "softness", cx) / 100.0 + 1e-4,
                }
            }
            "change_to_color" => {
                let (from, to) = (color(e, "from", cx), color(e, "to", cx));
                FxOp::ChangeToColor {
                    from: rgb_to_hsl(from[0], from[1], from[2]),
                    to: rgb_to_hsl(to[0], to[1], to[2]),
                    tol: [f(e, "hue_tol", cx) / 100.0, f(e, "light_tol", cx) / 100.0, f(e, "sat_tol", cx) / 100.0],
                    soft: f(e, "softness", cx) / 100.0 * 0.3 + 1e-4,
                    change: choice(e, "change").min(3),
                    by: choice(e, "change_by").min(1),
                    matte: b(e, "view_matte"),
                }
            }
            "color_pass" => {
                let key = color(e, "color", cx);
                FxOp::ColorPass { key: [key[0], key[1], key[2]], sim: f(e, "similarity", cx) / 100.0, reverse: b(e, "reverse") }
            }
            "gamma_correction" => FxOp::Gamma { g: f(e, "gamma", cx) / 10.0 },
            "levels" => {
                let lv = |p: &str| {
                    let ib = f(e, &format!("{p}in_black"), cx) / 255.0;
                    [
                        ib,
                        (f(e, &format!("{p}in_white"), cx) / 255.0).max(ib + 1e-3),
                        f(e, &format!("{p}out_black"), cx) / 255.0,
                        f(e, &format!("{p}out_white"), cx) / 255.0,
                        100.0 / f(e, &format!("{p}gamma"), cx).max(1.0),
                    ]
                };
                FxOp::Levels { ch: [lv("r_"), lv("g_"), lv("b_")], rgb: lv("") }
            }
            "extract" => FxOp::Extract {
                lo: f(e, "black", cx) / 255.0,
                hi: f(e, "white", cx) / 255.0,
                soft: f(e, "softness", cx) / 100.0 * 0.2 + 1e-4,
                invert: b(e, "invert"),
            },
            "invert" => FxOp::Invert { channel: choice(e, "channel"), blend: f(e, "blend", cx) / 100.0 },
            "posterize" => FxOp::Posterize { n: f(e, "levels", cx).max(2.0) - 1.0 },
            "gaussian_blur" | "gaussian_blur_legacy" => {
                let r = f(e, "blurriness", cx) * cx.px_scale * 0.5;
                let dims = choice(e, "dimensions");
                let (rx, ry) = gaussian_boxes(w, h, if dims == 2 { 0.0 } else { r }, if dims == 1 { 0.0 } else { r });
                FxOp::Gaussian { rx, ry, repeat: b(e, "repeat_edge") }
            }
            "camera_blur" => {
                let r = f(e, "percent", cx) * cx.px_scale * 0.3;
                let (rx, ry) = gaussian_boxes(w, h, r, r);
                FxOp::Gaussian { rx, ry, repeat: true }
            }
            "directional_blur" | "directional_blur_legacy" => {
                let len = f(e, "length", cx) * cx.px_scale * 2.0;
                let dir = (f(e, "direction", cx) as f64).to_radians();
                if len < 0.5 {
                    FxOp::DirectionalBlur { dx: 0.0, dy: 0.0, steps: 0 }
                } else {
                    let steps = (len.ceil() as usize).clamp(2, 64) as u32;
                    FxOp::DirectionalBlur { dx: (dir.sin() as f32) * len, dy: (-dir.cos() as f32) * len, steps }
                }
            }
            "sharpen" => {
                let r = cx.px_scale.max(0.35);
                let (rx, ry) = gaussian_boxes(w, h, r, r);
                FxOp::Unsharp { rx, ry, amount: f(e, "amount", cx) / 100.0, threshold: 0.0 }
            }
            "unsharp_mask" => {
                let r = f(e, "radius", cx) * cx.px_scale;
                let (rx, ry) = gaussian_boxes(w, h, r, r);
                FxOp::Unsharp { rx, ry, amount: f(e, "amount", cx) / 100.0, threshold: f(e, "threshold", cx) / 255.0 }
            }
            "crop" => {
                let l = f(e, "left", cx) / 100.0;
                let t = f(e, "top", cx) / 100.0;
                let r = f(e, "right", cx) / 100.0;
                let bt = f(e, "bottom", cx) / 100.0;
                if b(e, "zoom") && l + r < 0.99 && t + bt < 0.99 {
                    let (fw, fh) = (w as f64, h as f64);
                    let m = Affine::scale(1.0 / (1.0 - (l + r) as f64), 1.0 / (1.0 - (t + bt) as f64))
                        .then_apply(&Affine::translate(-(l as f64) * fw, -(t as f64) * fh));
                    if minifies(&m, w, h) {
                        // negative crops zoom out: the CPU's mip path (see `transform`)
                        return Some(FxOp::Resample(Resample { inv: Some(m), rect: [u32::MAX; 4], opacity: 1.0 }));
                    }
                    FxOp::Resample(resample(w, h, &m, 1.0))
                } else {
                    FxOp::crop_rect(w, h, l, t, r, bt, f(e, "feather", cx) * cx.px_scale)
                }
            }
            "edge_feather" => {
                let amt = f(e, "amount", cx) / 100.0 * (w.min(h) as f32) * 0.5;
                FxOp::crop_rect(w, h, 0.0, 0.0, 0.0, 0.0, amt)
            }
            "transform" if transform_shutter(e, cx).is_some() => return None,
            "transform" => transform_op(e, cx, w, h),
            "horizontal_flip" => FxOp::HFlip,
            "vertical_flip" => FxOp::VFlip,
            "mirror" => {
                let img = Image { w, h, px: Vec::new() };
                let c = point(e, "center", cx, &img);
                let ang = (f(e, "angle", cx) as f64).to_radians();
                FxOp::Mirror { cx: c.x as f32, cy: c.y as f32, nx: ang.cos() as f32, ny: ang.sin() as f32 }
            }
            "offset" => {
                let img = Image { w, h, px: Vec::new() };
                let s = point(e, "shift", cx, &img);
                let (dx, dy) = (s.x - w as f64 / 2.0, s.y - h as f64 / 2.0);
                FxOp::Offset { dx: dx.rem_euclid(w.max(1) as f64) as f32, dy: dy.rem_euclid(h.max(1) as f64) as f32, blend: f(e, "blend", cx) / 100.0 }
            }
            "asc_cdl" => {
                use crate::vfx::fv;
                FxOp::AscCdl {
                    slope: [fv(e, "r_slope", cx), fv(e, "g_slope", cx), fv(e, "b_slope", cx)],
                    offset: [fv(e, "r_offset", cx), fv(e, "g_offset", cx), fv(e, "b_offset", cx)],
                    power: [fv(e, "r_power", cx), fv(e, "g_power", cx), fv(e, "b_power", cx)],
                    sat: fv(e, "saturation", cx),
                }
            }
            "channel_mix" => {
                use crate::vfx::{bv, fv};
                let g = |k: &str| fv(e, k, cx) / 100.0;
                let mut m = [[g("rr"), g("rg"), g("rb"), g("rc")], [g("gr"), g("gg"), g("gb"), g("gc")], [g("br"), g("bg"), g("bb"), g("bc")]];
                if bv(e, "monochrome") {
                    m = [m[0]; 3];
                }
                FxOp::ChannelMix { m }
            }
            "color_replace" => {
                use crate::vfx::{bv, cv, fv};
                let t = cv(e, "target", cx);
                let r = cv(e, "replace", cx);
                FxOp::ColorReplace {
                    sim: fv(e, "similarity", cx) / 100.0 * 1.2,
                    solid: bv(e, "solid"),
                    target: [t[0], t[1], t[2]],
                    replace: [r[0], r[1], r[2]],
                    replace_hsl: rgb_to_hsl(r[0], r[1], r[2]),
                }
            }
            "alpha_adjust" => {
                use crate::vfx::{bv, fv};
                FxOp::AlphaAdjust { opacity: fv(e, "opacity", cx) / 100.0, ignore: bv(e, "ignore"), invert: bv(e, "invert"), mask_only: bv(e, "mask_only") }
            }
            "color_grade" => {
                if crate::effects::lumetri_needs_cpu(e, cx) {
                    return None;
                }
                let (input_lut, look_lut) = crate::effects::lumetri_luts(e, cx);
                let sharpen = crate::effects::lumetri_sharpen_mask(e, cx).map(|(r, amount)| {
                    let (rx, ry) = gaussian_boxes(w, h, r, r);
                    Box::new(FxOp::Unsharp { rx, ry, amount, threshold: 0.0 })
                });
                let hsl = LumetriHsl::eval(e, cx);
                let hsl_refine = hsl.as_ref().filter(|k| !k.per_pixel()).map(|k| k.refine(cx.px_scale, w, h));
                FxOp::ColorGrade {
                    tone: Box::new(LumetriTone::eval(e, cx, w, h)),
                    grade: LumetriGrade::eval(e, cx, look_lut.is_some()).map(Box::new),
                    input_lut,
                    look_lut,
                    hsl: hsl.map(Box::new),
                    hsl_refine,
                    sharpen,
                }
            }
            "chroma_key" => FxOp::UltraKey(Box::new(crate::vfx::UltraKey::eval(e, cx))),
            _ => return None,
        })
    }

    fn crop_rect(w: usize, h: usize, l: f32, t: f32, r: f32, b: f32, feather: f32) -> FxOp {
        let (w, h) = (w as f32, h as f32);
        FxOp::Crop { x0: l * w, x1: w * (1.0 - r), y0: t * h, y1: h * (1.0 - b), feather: feather.max(0.0) }
    }

    /// Whether the GPU shader reproduces [`apply`](Self::apply) for this op: every number finite
    /// (the CPU's NaN / infinity behaviour is left to the CPU) and resamples that the CPU does
    /// not pre-filter.
    pub fn gpu_ok(&self) -> bool {
        let fin = |v: &[f32]| v.iter().all(|x| x.is_finite());
        match self {
            FxOp::BrightnessContrast { br, co } => fin(&[*br, *co]),
            FxOp::ProcAmp { br, co, hue, sat, split } => fin(&[*br, *co, *hue, *sat, *split]),
            FxOp::Tint { black, white, amount } => fin(black) && fin(white) && amount.is_finite(),
            FxOp::BlackWhite | FxOp::HFlip | FxOp::VFlip => true,
            FxOp::ColorBalance { sh, md, hi, .. } => fin(sh) && fin(md) && fin(hi),
            FxOp::LeaveColor { amount, key_hue, tol, soft } => fin(&[*amount, *key_hue, *tol, *soft]),
            FxOp::ChangeToColor { from, to, tol, soft, .. } => fin(from) && fin(to) && fin(tol) && soft.is_finite(),
            FxOp::ColorPass { key, sim, .. } => fin(key) && sim.is_finite(),
            FxOp::Gamma { g } => g.is_finite(),
            FxOp::Levels { ch, rgb } => ch.iter().all(|l| fin(l)) && fin(rgb),
            FxOp::Extract { lo, hi, soft, .. } => fin(&[*lo, *hi, *soft]),
            FxOp::Invert { blend, .. } => blend.is_finite(),
            FxOp::Posterize { n } => n.is_finite(),
            FxOp::Gaussian { .. } => true,
            FxOp::DirectionalBlur { dx, dy, .. } => fin(&[*dx, *dy]),
            FxOp::Unsharp { amount, threshold, .. } => fin(&[*amount, *threshold]),
            FxOp::Crop { x0, x1, y0, y1, feather } => fin(&[*x0, *x1, *y0, *y1, *feather]),
            FxOp::Resample(r) => {
                r.rect[0] != u32::MAX
                    && r.opacity.is_finite()
                    && r.inv.as_ref().is_none_or(|m| [m.a, m.b, m.c, m.d, m.e, m.f].iter().all(|v| v.is_finite() && v.abs() < 1e7))
            }
            FxOp::Mirror { cx, cy, nx, ny } => fin(&[*cx, *cy, *nx, *ny]),
            FxOp::Offset { dx, dy, blend } => fin(&[*dx, *dy, *blend]),
            FxOp::AscCdl { slope, offset, power, sat } => fin(slope) && fin(offset) && fin(power) && sat.is_finite(),
            FxOp::ChannelMix { m } => m.iter().all(|r| fin(r)),
            FxOp::ColorReplace { sim, target, replace, replace_hsl, .. } => sim.is_finite() && fin(target) && fin(replace) && fin(replace_hsl),
            FxOp::AlphaAdjust { opacity, .. } => opacity.is_finite(),
            FxOp::ColorGrade { tone: t, grade, input_lut, look_lut, hsl, hsl_refine, sharpen } => {
                !t.gs.is_hdr()
                    && hsl_refine
                        .as_ref()
                        .is_none_or(|r| r.median <= GPU_HSL_MEDIAN_MAX && r.denoise.is_finite() && r.sharpen.as_ref().is_none_or(|s| s.2.is_finite()))
                    && hsl.as_ref().is_none_or(|k| {
                        let q = &k.key;
                        !k.gs.is_hdr()
                            && fin(&[q.hc, q.hr, k.contrast, k.htemp, k.htint, k.hsat, k.hshift, k.hlight])
                            && fin(&q.sat)
                            && fin(&q.luma)
                            && fin(&q.soft)
                            && fin(&k.hwheel)
                            && k.hwheel3.is_none_or(|w| fin(&w.concat()))
                    })
                    && sharpen.as_ref().is_none_or(|s| s.gpu_ok())
                    && [input_lut, look_lut].into_iter().flatten().all(|l| lut_gpu_ok(l))
                    && fin(&t.gains)
                    && fin(&t.st)
                    && fin(&t.ht)
                    && fin(&[
                        t.exposure, t.b0, t.w0, t.sh, t.hl, t.contrast, t.faded, t.tbal, t.sat, t.vib, t.va, t.vmid, t.vfeather, t.vsx, t.vp, t.vnorm, t.w, t.h,
                    ])
                    && grade.as_ref().is_none_or(|g| {
                        !g.gs.is_hdr()
                            && fin(&g.ws)
                            && fin(&g.wm)
                            && fin(&g.wh)
                            && fin(&[g.look_k, g.ls, g.lm, g.lh])
                            && g.curves.iter().flatten().all(|c| c.len() == crate::effects::LUMETRI_CURVE_N && fin(c))
                    })
            }
            FxOp::Masked { op, masks } => op.gpu_ok() && crate::mask::gpu_ok(masks),
            FxOp::OpacityMasks { masks } => crate::mask::gpu_ok(masks),
            FxOp::UltraKey(k) => {
                fin(&k.k)
                    && fin(&[
                        k.kmag2,
                        k.gain,
                        k.highlight,
                        k.shadow,
                        k.tol,
                        k.pedestal,
                        k.choke,
                        k.soften,
                        k.contrast,
                        k.mid,
                        k.spill,
                        k.desat,
                        k.range,
                        k.sluma,
                        k.cc_s,
                        k.cc_h,
                        k.cc_l,
                    ])
            }
            FxOp::Region { size, m } => size.0 > 0 && size.1 > 0 && [m.a, m.b, m.c, m.d, m.e, m.f].iter().all(|v| v.is_finite()),
        }
    }

    /// The CPU reference (clipped SDR: [`apply_with`](Self::apply_with) `false`).
    pub fn apply(&self, img: &mut Image) {
        self.apply_with(img, false)
    }

    /// The CPU reference; `unclamped` (float SDR sequences) keeps super-whites through the op
    /// (the GPU stage's `u.i0.w`).
    pub fn apply_with(&self, img: &mut Image, unclamped: bool) {
        if img.w == 0 || img.h == 0 {
            return;
        }
        let dec = |c: [f32; 3]| crate::effects::dec_u(c, unclamped);
        match self {
            FxOp::BrightnessContrast { br, co } => {
                let (br, co) = (*br, *co);
                img.map_rgb(|c, _, _| {
                    let c = enc(c);
                    dec(c.map(|v| (v - 0.5) * co + 0.5 + br))
                });
            }
            FxOp::ProcAmp { br, co, hue, sat, split } => {
                let (br, co, hue, sat, split) = (*br, *co, *hue, *sat, *split);
                img.map_rgb(|c, x, _| {
                    if x as f32 + 0.5 >= split {
                        return c;
                    }
                    let c = enc(c);
                    let mut hsl = rgb_to_hsl(c[0], c[1], c[2]);
                    hsl[0] = (hsl[0] + hue).rem_euclid(1.0);
                    hsl[1] = (hsl[1] * sat).clamp(0.0, 1.0);
                    let c = hsl_to_rgb(hsl[0], hsl[1], hsl[2]);
                    dec(c.map(|v| (v - 0.5) * co + 0.5 + br))
                });
            }
            FxOp::Tint { black: bl, white: wh, amount } => {
                let amt = *amount;
                img.map_rgb(|c, _, _| {
                    let l = linear_to_srgb(luma709(c[0], c[1], c[2]).max(0.0));
                    let t = [bl[0] + (wh[0] - bl[0]) * l, bl[1] + (wh[1] - bl[1]) * l, bl[2] + (wh[2] - bl[2]) * l];
                    let e = enc(c);
                    dec([e[0] + (t[0] - e[0]) * amt, e[1] + (t[1] - e[1]) * amt, e[2] + (t[2] - e[2]) * amt])
                });
            }
            FxOp::BlackWhite => img.map_rgb(|c, _, _| {
                let l = luma709(c[0], c[1], c[2]);
                [l, l, l]
            }),
            FxOp::ColorBalance { sh, md, hi, preserve } => {
                let preserve = *preserve;
                img.map_rgb(|c, _, _| {
                    let c = enc(c);
                    let l = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
                    let ws = (1.0 - l).powi(2);
                    let wh = l.powi(2);
                    let wm = 1.0 - ws - wh;
                    let mut o = [0.0; 3];
                    for k in 0..3 {
                        o[k] = c[k] + sh[k] * ws + md[k] * wm.max(0.0) + hi[k] * wh;
                    }
                    if preserve {
                        let l2 = 0.2126 * o[0] + 0.7152 * o[1] + 0.0722 * o[2];
                        let d = l - l2;
                        o = o.map(|v| v + d);
                    }
                    dec(o)
                });
            }
            FxOp::LeaveColor { amount, key_hue, tol, soft } => {
                let (amt, kh, tol, soft) = (*amount, *key_hue, *tol, *soft);
                img.map_rgb(|c, _, _| {
                    let ec = enc(c);
                    let h = rgb_to_hsl(ec[0], ec[1], ec[2])[0];
                    let d = (h - kh).abs().min(1.0 - (h - kh).abs()) * 2.0;
                    let keep = 1.0 - ((d - tol) / soft).clamp(0.0, 1.0);
                    let l = luma709(c[0], c[1], c[2]);
                    let k = amt * (1.0 - keep);
                    [c[0] + (l - c[0]) * k, c[1] + (l - c[1]) * k, c[2] + (l - c[2]) * k]
                });
            }
            FxOp::ChangeToColor { from, to, tol, soft, change, by, matte } => {
                let (from, to, tol, soft, change, by, matte) = (*from, *to, *tol, *soft, *change, *by, *matte);
                // shortest signed hue step a → b
                let dh = |a: f32, b: f32| {
                    let d = (b - a).rem_euclid(1.0);
                    if d > 0.5 { d - 1.0 } else { d }
                };
                img.map_rgb(|c, _, _| {
                    let ec = enc(c);
                    let [h, s, l] = rgb_to_hsl(ec[0], ec[1], ec[2]);
                    // how close to From: hue, lightness and saturation each within tolerance
                    let d = [dh(h, from[0]).abs(), (l - from[2]).abs(), (s - from[1]).abs()];
                    let w = (0..3).map(|k| 1.0 - ((d[k] - tol[k]) / soft).clamp(0.0, 1.0)).product::<f32>();
                    if matte {
                        return dec([w; 3]);
                    }
                    let (sets, light, sat) = (by == 0, change == 1 || change == 2, change >= 2);
                    let h2 = h + w * if sets { dh(h, to[0]) } else { dh(from[0], to[0]) };
                    let l2 = if light { l + w * if sets { to[2] - l } else { to[2] - from[2] } } else { l };
                    let s2 = if sat { s + w * if sets { to[1] - s } else { to[1] - from[1] } } else { s };
                    dec(hsl_to_rgb(h2.rem_euclid(1.0), s2.clamp(0.0, 1.0), l2.clamp(0.0, 1.0)))
                });
            }
            FxOp::ColorPass { key, sim, reverse } => {
                let (sim, rev) = (*sim, *reverse);
                img.map_rgb(|c, _, _| {
                    let ec = enc(c);
                    let d = ((ec[0] - key[0]).powi(2) + (ec[1] - key[1]).powi(2) + (ec[2] - key[2]).powi(2)).sqrt();
                    let pass = (d <= sim * 1.2) != rev;
                    if pass {
                        c
                    } else {
                        let l = luma709(c[0], c[1], c[2]);
                        [l, l, l]
                    }
                });
            }
            FxOp::Gamma { g } => {
                let g = *g;
                img.map_rgb(|c, _, _| dec(enc(c).map(|v| v.max(0.0).powf(g))));
            }
            FxOp::Levels { ch, rgb } => {
                let (ch, rgb) = (*ch, *rgb);
                let lv = |v: f32, l: [f32; 5]| l[2] + (((v - l[0]) / (l[1] - l[0])).clamp(0.0, 1.0)).powf(l[4]) * (l[3] - l[2]);
                // ponytail: per channel first, then RGB (Photoshop's order; the reference editor's is undocumented)
                img.map_rgb(|c, _, _| {
                    let e = enc(c);
                    dec([0, 1, 2].map(|k| lv(lv(e[k], ch[k]), rgb)))
                });
            }
            FxOp::Extract { lo, hi, soft, invert } => {
                let (lo, hi, soft, inv) = (*lo, *hi, *soft, *invert);
                img.map_rgb(|c, _, _| {
                    let l = linear_to_srgb(luma709(c[0], c[1], c[2]).max(0.0));
                    let inside = ((l - lo) / soft).clamp(0.0, 1.0).min(((hi - l) / soft).clamp(0.0, 1.0));
                    let v = if inv { 1.0 - inside } else { inside };
                    [v, v, v]
                });
            }
            FxOp::Invert { channel, blend } => {
                let (ch, blend) = (*channel, *blend);
                if ch == 4 {
                    img.px.par_chunks_mut(4).for_each(|p| {
                        let a = p[3];
                        let na = 1.0 - a;
                        let k = if a > 1e-6 { na / a } else { 0.0 };
                        for c in &mut p[..3] {
                            *c *= k;
                        }
                        p[3] = na * (1.0 - blend) + a * blend;
                    });
                } else {
                    img.map_rgb(|c, _, _| {
                        let ec = enc(c);
                        let mut o = ec;
                        for k in 0..3 {
                            if ch == 0 || ch as usize == k + 1 {
                                o[k] = 1.0 - ec[k];
                            }
                        }
                        dec([o[0] + (ec[0] - o[0]) * blend, o[1] + (ec[1] - o[1]) * blend, o[2] + (ec[2] - o[2]) * blend])
                    });
                }
            }
            FxOp::Posterize { n } => {
                let n = *n;
                img.map_rgb(|c, _, _| dec(enc(c).map(|v| (v * n).round() / n)));
            }
            FxOp::Gaussian { rx, ry, repeat } => crate::effects::box_blur(img, rx, ry, *repeat),
            FxOp::DirectionalBlur { dx, dy, steps } => crate::effects::directional_taps(img, *dx, *dy, *steps as usize),
            FxOp::Unsharp { rx, ry, amount, threshold } => crate::effects::unsharp_boxes(img, rx, ry, *amount, *threshold),
            FxOp::Crop { x0, x1, y0, y1, feather } => crate::effects::crop_px(img, *x0, *x1, *y0, *y1, *feather),
            FxOp::Resample(r) => {
                let out = match (&r.inv, r.rect[0]) {
                    (Some(m), u32::MAX) => img.transformed(img.w, img.h, m), // mip path (CPU only)
                    (Some(inv), _) => resample_cpu(img, inv, r.rect),
                    (None, _) => Image::new(img.w, img.h),
                };
                *img = out;
                img.scale_alpha(r.opacity);
            }
            FxOp::HFlip => {
                let w = img.w;
                img.px.par_chunks_mut(w * 4).for_each(|row| {
                    for x in 0..w / 2 {
                        for k in 0..4 {
                            row.swap(x * 4 + k, (w - 1 - x) * 4 + k);
                        }
                    }
                });
            }
            FxOp::VFlip => {
                let (w, h) = (img.w, img.h);
                for y in 0..h / 2 {
                    let (a, bb) = img.px.split_at_mut((h - 1 - y) * w * 4);
                    a[y * w * 4..(y + 1) * w * 4].swap_with_slice(&mut bb[..w * 4]);
                }
            }
            FxOp::Mirror { cx, cy, nx, ny } => {
                let (c, n) = ((*cx as f64, *cy as f64), (*nx as f64, *ny as f64));
                let src = img.clone();
                let w = img.w;
                img.px.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
                    for x in 0..w {
                        let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                        let d = (px - c.0) * n.0 + (py - c.1) * n.1;
                        if d > 0.0 {
                            let (rx, ry) = (px - 2.0 * d * n.0, py - 2.0 * d * n.1);
                            row[x * 4..x * 4 + 4].copy_from_slice(&src.sample_bilinear(rx as f32, ry as f32));
                        }
                    }
                });
            }
            FxOp::Offset { dx, dy, blend } => {
                let (dx, dy, blend) = (*dx as f64, *dy as f64, *blend);
                let src = img.clone();
                let (w, h) = (img.w as f64, img.h as f64);
                let wi = img.w;
                img.px.par_chunks_mut(wi * 4).enumerate().for_each(|(y, row)| {
                    for x in 0..wi {
                        let u = (x as f64 + 0.5 - dx).rem_euclid(w);
                        let v = (y as f64 + 0.5 - dy).rem_euclid(h);
                        let p = src.sample_bilinear_clamped(u as f32, v as f32);
                        let o = src.get(x, y);
                        for k in 0..4 {
                            row[x * 4 + k] = p[k] + (o[k] - p[k]) * blend;
                        }
                    }
                });
            }
            FxOp::AscCdl { slope, offset, power, sat } => {
                let (s, o, pw, sat) = (*slope, *offset, *power, *sat);
                img.map_rgb(|c, _, _| dec(crate::vfx::cdl(enc(c), s, o, pw, sat)));
            }
            FxOp::ChannelMix { m } => {
                let m = *m;
                img.map_rgb(|c, _, _| {
                    let v = enc(c);
                    dec([0, 1, 2].map(|k| (m[k][0] * v[0] + m[k][1] * v[1] + m[k][2] * v[2] + m[k][3]).clamp(0.0, 1.0)))
                });
            }
            FxOp::ColorReplace { sim, solid, target: t, replace: r, replace_hsl: rh } => {
                let (sim, solid) = (*sim, *solid);
                img.map_rgb(|c, _, _| {
                    let v = enc(c);
                    let d = ((v[0] - t[0]).powi(2) + (v[1] - t[1]).powi(2) + (v[2] - t[2]).powi(2)).sqrt();
                    let k = 1.0 - crate::vfx::smoothstep(sim * 0.85, sim.max(1e-4), d);
                    if k <= 0.0 {
                        return c;
                    }
                    let target = if solid {
                        [r[0], r[1], r[2]]
                    } else {
                        let l = rgb_to_hsl(v[0], v[1], v[2])[2];
                        hsl_to_rgb(rh[0], rh[1], l)
                    };
                    dec(crate::vfx::lerp3(v, target, k))
                });
            }
            FxOp::AlphaAdjust { opacity, ignore, invert, mask_only } => {
                let (op, ignore, invert, mask_only) = (*opacity, *ignore, *invert, *mask_only);
                img.px.par_chunks_mut(4).for_each(|p| {
                    let c = Image::unpremul([p[0], p[1], p[2], p[3]]);
                    let mut a = if ignore { 1.0 } else { p[3] };
                    if invert {
                        a = 1.0 - a;
                    }
                    a = (a * op).clamp(0.0, 1.0);
                    if mask_only {
                        let g = assembly_color::srgb_to_linear(a);
                        p.copy_from_slice(&[g, g, g, 1.0]);
                    } else {
                        p.copy_from_slice(&[c[0] * a, c[1] * a, c[2] * a, a]);
                    }
                });
            }
            FxOp::ColorGrade { tone, grade, input_lut, look_lut, hsl, hsl_refine, sharpen } => {
                let gs = tone.gs;
                img.map_rgb(|c, x, y| {
                    let c = match input_lut {
                        Some(l) => crate::effects::lumetri_input_lut(gs, c, l),
                        None => c,
                    };
                    tone.px(c, x, y)
                });
                if let Some(g) = grade {
                    img.map_rgb(|c, _, _| g.px(c, look_lut.as_deref()));
                }
                match (hsl, hsl_refine) {
                    (Some(k), Some(r)) => crate::effects::hsl_refined(img, k, r),
                    (Some(k), None) => img.map_rgb(|c, _, _| k.px_direct(c)),
                    _ => {}
                }
                if let Some(s) = sharpen {
                    s.apply_with(img, unclamped);
                }
            }
            FxOp::Masked { op, masks } => match crate::mask::coverage(masks, img.w, img.h) {
                Some(cov) => {
                    let original = img.clone();
                    op.apply_with(img, unclamped);
                    crate::mask::mix(img, &original, &cov);
                }
                None => op.apply_with(img, unclamped),
            },
            FxOp::OpacityMasks { masks } => {
                if let Some(cov) = crate::mask::coverage(masks, img.w, img.h) {
                    crate::mask::scale_by(img, &cov);
                }
            }
            // (Chroma Key clips its colour like the CPU effect always has, float SDR or not)
            FxOp::UltraKey(k) => k.apply(img),
            FxOp::Region { size, m } => {
                let region = Image::filled(size.0, size.1, [1.0; 4]).transformed(img.w, img.h, m);
                let cov: Vec<f32> = region.px.as_chunks::<4>().0.iter().map(|p| p[3]).collect();
                crate::mask::scale_by(img, &cov);
            }
        }
    }
}

/// The body of `Image::transformed` (no mip path) for a precomputed inverse and rectangle.
fn resample_cpu(src: &Image, inv: &Affine, rect: [u32; 4]) -> Image {
    let (w, h) = (src.w, src.h);
    let mut out = Image::new(w, h);
    let [x0, x1, y0, y1] = rect.map(|v| v as usize);
    let (x1, y1) = (x1.min(w), y1.min(h));
    let (x0, y0) = (x0.min(x1), y0.min(y1));
    let axis_aligned = inv.b == 0.0 && inv.c == 0.0;
    out.px.par_chunks_mut(w * 4).enumerate().skip(y0).take(y1 - y0).for_each(|(y, row)| {
        let py = y as f64 + 0.5;
        for x in x0..x1 {
            let px = x as f64 + 0.5;
            let (u, v) =
                if axis_aligned { (inv.a * px + inv.e, inv.d * py + inv.f) } else { (inv.a * px + inv.c * py + inv.e, inv.b * px + inv.d * py + inv.f) };
            if u < -1.0 || v < -1.0 || u > w as f64 + 1.0 || v > h as f64 + 1.0 {
                continue;
            }
            row[x * 4..x * 4 + 4].copy_from_slice(&src.sample_bilinear(u as f32, v as f32));
        }
    });
    out
}

#[cfg(test)]
mod geometry_tests {
    use assembly_geom::Vec2;
    use assembly_project::{ParamValue, find_effect};
    use assembly_time::Tick;

    #[test]
    fn effect_geometry_of_flips_transform_and_crop_zoom() {
        let g = |id: &str, set: &[(&str, ParamValue)]| {
            let mut e = find_effect(id).unwrap().instance();
            for (k, v) in set {
                e.params.get_mut(*k).unwrap().value = v.clone();
            }
            super::effect_geometry(&e, Tick::ZERO, 200, 100)
        };
        let at = |m: assembly_geom::Affine, x: f64, y: f64| m.apply(Vec2::new(x, y));
        assert_eq!(at(g("horizontal_flip", &[]).unwrap(), 20.0, 30.0), Vec2::new(180.0, 30.0));
        assert_eq!(at(g("vertical_flip", &[]).unwrap(), 20.0, 30.0), Vec2::new(20.0, 70.0));
        let t = g("transform", &[("position", ParamValue::Vec2(Vec2::new(120.0, 50.0)))]).unwrap();
        let p = at(t, 100.0, 50.0);
        assert!((p.x - 120.0).abs() < 1e-9 && (p.y - 50.0).abs() < 1e-9, "the anchor lands on the position: {p:?}");
        let z = g("crop", &[("left", ParamValue::Float(50.0)), ("zoom", ParamValue::Bool(true))]).unwrap();
        let p = at(z, 100.0, 50.0);
        assert!((p.x - 0.0).abs() < 1e-9, "the crop edge goes to the frame edge: {p:?}");
        assert!(g("gaussian_blur", &[]).is_none() && g("crop", &[("left", ParamValue::Float(20.0))]).is_none());
    }

    /// FX-071: Offset shifts points (wrapping round), Corner Pin carries them into the pinned
    /// quad; both map back for drags; Mirror and blurs don't move them.
    #[test]
    fn point_maps_of_offset_and_corner_pin() {
        let m = |id: &str, set: &[(&str, ParamValue)]| {
            let mut e = find_effect(id).unwrap().instance();
            for (k, v) in set {
                e.params.get_mut(*k).unwrap().value = v.clone();
            }
            super::effect_point_map(&e, Tick::ZERO, 0.0, 200, 100)
        };
        let close = |a: Vec2, b: Vec2| (a.x - b.x).abs() < 1e-6 && (a.y - b.y).abs() < 1e-6;
        // Offset: shift centre to (150, 50) = +50 px right; 180 wraps to 30
        let o = m("offset", &[("shift", ParamValue::Vec2(Vec2::new(150.0, 50.0)))]).unwrap();
        assert!(close(o.apply(Vec2::new(20.0, 30.0)).unwrap(), Vec2::new(70.0, 30.0)));
        assert!(close(o.apply(Vec2::new(180.0, 30.0)).unwrap(), Vec2::new(30.0, 30.0)));
        assert!(close(o.unapply(Vec2::new(30.0, 30.0)).unwrap(), Vec2::new(180.0, 30.0)));
        // Corner Pin: upper-right pulled in to (150, 20): that corner lands there, the centre follows
        let c = m("corner_pin", &[("upper_right", ParamValue::Vec2(Vec2::new(150.0, 20.0)))]).unwrap();
        assert!(close(c.apply(Vec2::new(200.0, 0.0)).unwrap(), Vec2::new(150.0, 20.0)));
        assert!(close(c.apply(Vec2::new(0.0, 100.0)).unwrap(), Vec2::new(0.0, 100.0)));
        let mid = c.apply(Vec2::new(100.0, 50.0)).unwrap();
        assert!(mid.x < 99.0 && mid.y < 50.0, "pulled towards the moved corner: {mid:?}");
        assert!(close(c.unapply(mid).unwrap(), Vec2::new(100.0, 50.0)));
        // the old affine movers still map; Mirror / blur don't move points
        assert!(matches!(m("horizontal_flip", &[]), Some(super::PointMap::Affine(_))));
        assert!(m("mirror", &[]).is_none() && m("gaussian_blur", &[]).is_none());
        assert!(m("offset", &[("shift", ParamValue::Vec2(Vec2::new(150.0, 50.0))), ("blend", ParamValue::Float(100.0))]).is_none());
    }

    /// FX-071 (w10): distortions move points the way their render moves the picture — a point
    /// maps to the output pixel that shows it (sample(apply(p)) = p) and back; Twirl turns a
    /// point inside its radius about the centre, Magnify pushes it out from the centre (or hides it
    /// under the lens).
    #[test]
    fn point_maps_follow_distortions() {
        let m = |id: &str, set: &[(&str, ParamValue)]| {
            let mut e = find_effect(id).unwrap().instance();
            for (k, v) in set {
                e.params.get_mut(*k).unwrap().value = v.clone();
            }
            super::effect_point_map(&e, Tick::ZERO, 0.5, 200, 100)
        };
        let f = |k: &'static str, v: f64| (k, ParamValue::Float(v));
        let cases = [
            m("twirl", &[f("angle", 120.0), f("radius", 80.0)]),
            m("wave_warp", &[f("height", 6.0), f("width", 60.0)]),
            m("lens_distortion", &[f("curvature", -40.0)]),
            m("lens_distortion", &[f("curvature", 30.0)]),
            m("spherize", &[f("radius", 45.0)]),
            m("magnify", &[f("magnification", 200.0), f("size", 40.0)]),
        ];
        for (i, pm) in cases.iter().enumerate() {
            let pm = pm.unwrap_or_else(|| panic!("case {i} has a point map"));
            let super::PointMap::Warp(w) = pm else { panic!("case {i}: {pm:?}") };
            for p in [Vec2::new(110.0, 45.0), Vec2::new(70.0, 60.0), Vec2::new(30.0, 20.0), Vec2::new(100.0, 50.0)] {
                // (Magnify hides (70, 60) under its lens: 32 px out, shown nowhere)
                let Some(q) = pm.apply(p) else {
                    assert!(i == 5 && p == Vec2::new(70.0, 60.0), "case {i} {p:?}");
                    continue;
                };
                let (sx, sy) = w.sample(q.x, q.y);
                assert!((sx - p.x).abs() < 1e-3 && (sy - p.y).abs() < 1e-3, "case {i}: {p:?} -> {q:?} shows ({sx}, {sy})");
                let back = pm.unapply(q).unwrap();
                assert!((back.x - p.x).abs() < 1e-3 && (back.y - p.y).abs() < 1e-3, "case {i}");
            }
        }
        // Twirl turns (100 + 10, 45) around the centre (100, 50), keeping its distance
        let q = cases[0].unwrap().apply(Vec2::new(110.0, 45.0)).unwrap();
        assert!(((q.x - 100.0).hypot(q.y - 50.0) - 125f64.sqrt()).abs() < 1e-6 && (q.x - 110.0).abs() > 1.0, "{q:?}");
        // Magnify 200 %: 10 px from the centre shows 20 px from it
        let q = cases[5].unwrap().apply(Vec2::new(110.0, 50.0)).unwrap();
        assert!((q.x - 120.0).abs() < 1e-9 && (q.y - 50.0).abs() < 1e-9, "{q:?}");
        assert!(m("magnify", &[f("opacity", 20.0)]).is_none() && m("spherize", &[f("radius", 0.0)]).is_none());
    }

    #[test]
    fn point_maps_follow_turbulent_displace_and_basic_3d() {
        // FX-071 gaps: a dot rendered through the effect lands where the point map puts it
        let run = |id: &str, set: &[(&str, ParamValue)], p: Vec2| {
            let mut e = find_effect(id).unwrap().instance();
            for (k, v) in set {
                e.params.get_mut(*k).unwrap().value = v.clone();
            }
            let pm = super::effect_point_map(&e, Tick::ZERO, 0.0, 200, 120).unwrap_or_else(|| panic!("{id} has a point map"));
            let q = pm.apply(p).unwrap();
            let back = pm.unapply(q).unwrap();
            assert!((back.x - p.x).abs() < 1e-3 && (back.y - p.y).abs() < 1e-3, "{id}: round trip {p:?} -> {q:?} -> {back:?}");
            let mut img = crate::Image::new(200, 120);
            for y in 0..120 {
                for x in 0..200 {
                    let d = (x as f64 + 0.5 - p.x).hypot(y as f64 + 0.5 - p.y);
                    let v = (2.5 - d).clamp(0.0, 1.0) as f32;
                    img.px[(y * 200 + x) * 4..(y * 200 + x) * 4 + 4].copy_from_slice(&[v, v, v, 1.0]);
                }
            }
            let cx = crate::effects::FxCtx {
                t: Tick::ZERO,
                px_scale: 1.0,
                seconds: 0.0,
                timecode: "",
                clip_name: "",
                project: None,
                env: None,
                working: assembly_color::WorkingSpace::Rec709,
                unclamped: false,
            };
            crate::mask::apply_effect(&mut img, &e, &cx);
            let (mut sx, mut sy, mut sw) = (0.0, 0.0, 0.0);
            for y in 0..120 {
                for x in 0..200 {
                    let v = img.get(x, y)[0] as f64;
                    (sx, sy, sw) = (sx + v * (x as f64 + 0.5), sy + v * (y as f64 + 0.5), sw + v);
                }
            }
            assert!(sw > 1.0, "{id}: the dot is still in the picture");
            let (dx, dy) = (sx / sw - q.x, sy / sw - q.y);
            assert!(dx.hypot(dy) < 1.5, "{id}: dot at ({}, {}), ring at {q:?}", sx / sw, sy / sw);
            q
        };
        let f = |k: &'static str, v: f64| (k, ParamValue::Float(v));
        let p = Vec2::new(70.0, 50.0);
        let q = run("turbulent_displace", &[f("amount", 40.0), f("size", 60.0)], p);
        assert!((q - p).length() > 1.0, "the noise moves the point: {q:?}");
        let q = run("basic_3d", &[f("swivel", 35.0), f("tilt", -20.0)], p);
        assert!((q - p).length() > 3.0, "the plane turns the point: {q:?}");
        run("basic_3d", &[f("distance", 30.0)], p);
    }
}

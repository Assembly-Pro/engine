//! Sequence evaluation and the CPU reference compositor.
//!
//! [`render_sequence`] turns (project, sequence, time, scale) into a premultiplied linear-light
//! image. Tracks composite bottom (V1) to top. Per item: fetch the source frame at the mapped media
//! time (already reduced for low-resolution playback), run standard effects, then the fixed effects
//! (Motion → Opacity/blend), then composite. Transitions combine outgoing/incoming layers.
//!
//! The same code renders monitors, thumbnails and exports, and is the oracle for the GPU path.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

pub mod audio;
pub mod audio_fx;
pub mod blend;
pub mod color_match;
pub mod colorman;
pub mod effects;
pub mod gpucolor;
pub mod gpufx;
pub mod graphic_clip;
pub mod graphics;
pub mod image;
pub mod lumetri_presets;
pub mod luts;
pub mod mask;
pub mod mixer;
pub mod multicam;
pub mod offline;
pub mod plan;
pub mod plan_color;
mod plugin_fx;
pub mod preview;
pub mod remix;
pub mod scene;
pub mod scene3d;
pub mod track;
pub mod transitions;
pub mod vfx;

use std::sync::Arc;

use assembly_geom::{Affine, Vec2};
use assembly_media::{FrameRequest, SharedSource};
use assembly_project::{ItemId, ItemKind, ParamValue, Project, Sequence, TrackItem};
use assembly_time::{Tick, TimeDisplay, format_time};

pub use blend::Blend;
pub use image::Image;

/// Private state for an audio consumer that must not share playback's DSP caches.
/// Passed with source resolution so nested mixes and Rayon workers use the same scope.
#[derive(Default)]
pub struct AudioDspContext {
    pub(crate) graph: mixer::DspCache,
    pub(crate) clips: audio_fx::DspCache,
}

impl AudioDspContext {
    /// Discard only this consumer's processors before rebuilding its exact mix history.
    pub fn clear(&self) {
        self.graph.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.clips.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// Resolves project items to media sources (the engine owns the media pool).
pub trait SourceProvider: Sync {
    fn source(&self, item: ItemId) -> Option<SharedSource>;

    /// None retains the shared caches used by playback and other existing consumers.
    fn audio_dsp_context(&self) -> Option<&AudioDspContext> {
        None
    }
}

impl<F: Fn(ItemId) -> Option<SharedSource> + Sync> SourceProvider for F {
    fn source(&self, item: ItemId) -> Option<SharedSource> {
        self(item)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RenderOptions {
    /// Output scale relative to the sequence frame size (1.0 = full, 0.5 = ½ resolution…).
    pub scale: f32,
    /// Skip standard effects (fast scrubbing / "Toggle Effects" off).
    pub effects: bool,
    /// Nesting depth guard.
    pub depth: u32,
    /// Draw the sequence's visible caption tracks over the picture (Program monitor, burn-in on
    /// export). A nested sequence draws its own when [`nest_shows_captions`] says so.
    pub captions: bool,
    /// Return the image in the sequence's working space (HDR exports, scopes) instead of
    /// converting it for an SDR monitor. Only matters for HDR / wide-gamut sequences.
    pub working_output: bool,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self { scale: 1.0, effects: true, depth: 0, captions: false, working_output: false }
    }
}

/// Output size for a sequence at a scale.
pub fn output_size(seq: &Sequence, scale: f32) -> (usize, usize) {
    (((seq.settings.width as f32 * scale).round() as usize).max(1), ((seq.settings.height as f32 * scale).round() as usize).max(1))
}

/// A video track at `t` inside its transition `tr`: both sides rendered with their effects and
/// opacity, mixed by the transition (composited Normal at 100 % over the tracks below).
#[allow(clippy::too_many_arguments)]
pub(crate) fn transition_image(
    project: &Project,
    seq: &Sequence,
    track: &assembly_project::Track,
    tr: &assembly_project::Transition,
    t: Tick,
    opts: RenderOptions,
    sources: &dyn SourceProvider,
    tc: &str,
) -> Image {
    let (w, h) = output_size(seq, opts.scale);
    let a = tr.from.and_then(|id| track.item(id)).filter(|i| i.enabled);
    let b = tr.to.and_then(|id| track.item(id)).filter(|i| i.enabled);
    let mut la =
        a.and_then(|i| item_layer(project, seq, i, t, opts, sources, tc)).map(|(img, op, _)| with_opacity(img, op)).unwrap_or_else(|| Image::new(w, h));
    let mut lb =
        b.and_then(|i| item_layer(project, seq, i, t, opts, sources, tc)).map(|(img, op, _)| with_opacity(img, op)).unwrap_or_else(|| Image::new(w, h));
    let linear = composite_linear(seq);
    if !linear {
        blend::encode_gamma(&mut la);
        blend::encode_gamma(&mut lb);
    }
    let p = tr.progress(t) as f32;
    // Reverse plays the transition backwards (e.g. an iris closing on the outgoing clip)
    // while still going from A to B.
    let mut out = if tr.reverse {
        transitions::apply_scaled(&tr.effect, &lb, &la, 1.0 - p, opts.scale)
    } else {
        transitions::apply_scaled(&tr.effect, &la, &lb, p, opts.scale)
    };
    if !linear {
        blend::decode_gamma(&mut out);
    }
    out
}

/// Sequence Settings ▸ Composite in Linear Color (EXP-057). HDR / wide-gamut sequences always
/// composite in linear light.
pub fn composite_linear(seq: &Sequence) -> bool {
    seq.settings.composite_linear || !seq.settings.color.is_plain()
}

/// Render sequence `seq_id` at timeline time `t`.
pub fn render_sequence(project: &Project, seq_id: ItemId, t: Tick, opts: RenderOptions, sources: &dyn SourceProvider) -> Image {
    let Some(seq) = project.sequence(seq_id) else { return Image::new(1, 1) };
    assembly_media::cancel::with_render_pass(|| render_seq(project, seq, t, opts, sources))
}

fn render_seq(project: &Project, seq: &Sequence, t: Tick, opts: RenderOptions, sources: &dyn SourceProvider) -> Image {
    render_seq_tracks(project, seq, t, opts, sources, None)
}

/// Render a sequence, or only its video track `only` (a multi-camera angle; drawn even when the
/// track's output is off).
pub(crate) fn render_seq_tracks(project: &Project, seq: &Sequence, t: Tick, opts: RenderOptions, sources: &dyn SourceProvider, only: Option<usize>) -> Image {
    let (w, h) = output_size(seq, opts.scale);
    let mut canvas = Image::new(w, h);
    if opts.depth > 8 {
        return canvas;
    }
    let tc = format_time(t, seq.settings.frame_rate, seq.settings.drop_frame, TimeDisplay::Timecode, seq.settings.sample_rate as i64);
    let linear = composite_linear(seq);
    for (ti, track) in seq.video_tracks.iter().enumerate() {
        // A cancelled frame job (playback moved on) stops here; its result is discarded.
        if assembly_media::cancel::cancelled() {
            return canvas;
        }
        if only.is_some_and(|o| o != ti) || (!track.enabled && only.is_none()) {
            continue;
        }
        // transition covering t?
        if let Some(tr) = track.transitions.iter().find(|tr| tr.range().contains(t)) {
            let mixed = transition_image(project, seq, track, tr, t, opts, sources, &tc);
            blend::composite_in(&mut canvas, mixed, 1.0, Blend::Normal, linear);
            continue;
        }
        let Some(item) = track.item_at(t) else { continue };
        if !item.enabled {
            continue;
        }
        let pi = project.item(item.item);
        if let Some(pi) = pi
            && matches!(pi.kind, ItemKind::AdjustmentLayer { .. })
        {
            if !opts.effects {
                continue;
            }
            let mt = item.effect_time_at(t);
            let mut adjusted = canvas.clone();
            let cx = effects::FxCtx {
                t: mt,
                px_scale: opts.scale,
                seconds: (t - item.start).seconds(),
                timecode: &tc,
                clip_name: &item.name,
                project: Some(project),
                env: None,
                working: seq.settings.color.working,
                unclamped: seq.settings.unclamped_sdr,
            };
            for e in item.effects.iter().filter(|e| e.def().is_some_and(|d| !d.intrinsic)) {
                mask::apply_effect(&mut adjusted, e, &cx);
            }
            let (op, bl) = opacity_blend(item, mt);
            // Adjustment layer opacity (and opacity masks, in sequence pixels) mix adjusted over original.
            let mut out = canvas.clone();
            let mut adj = adjusted;
            adj.scale_alpha(op);
            mask::apply_opacity_masks(&mut adj, item, mt, opts.scale);
            // Motion moves / scales the adjustment layer's frame: it only applies inside it.
            if let Some(region) = adjustment_region(seq, item, project, mt, opts.scale, w, h) {
                let cov: Vec<f32> = region.px.as_chunks::<4>().0.iter().map(|p| p[3]).collect();
                mask::scale_by(&mut adj, &cov);
            }
            blend::composite(&mut out, &adj, 1.0, bl);
            canvas = out;
            continue;
        }
        if let Some((layer, op, bl)) = item_layer(project, seq, item, t, opts, sources, &tc) {
            blend::composite_in(&mut canvas, layer, op, bl, linear);
        }
    }
    if opts.depth == 0 && !opts.working_output {
        colorman::to_display(&mut canvas, &seq.settings.color);
    }
    if opts.captions {
        for track in seq.caption_tracks.iter().rev().filter(|track| track.enabled) {
            if let Some(item) = track.caption_at(t).and_then(|caption| caption.media_at(t)) {
                if let Some((layer, op, bl)) = item_layer(project, seq, &item, t, opts, sources, &tc) {
                    blend::composite(&mut canvas, &layer, op, bl);
                }
            } else if let Some(overlay) = assembly_captions::burn::track_overlay(track, t, w, h) {
                overlay.composite_onto(&mut canvas.px, w, h);
            }
        }
    }
    canvas
}

/// Coverage of an adjustment layer's (Motion-transformed) frame in output pixels, or `None` when
/// it covers the whole output.
fn adjustment_region(seq: &Sequence, item: &TrackItem, project: &Project, mt: Tick, scale: f32, w: usize, h: usize) -> Option<Image> {
    let ((fw, fh), m) = adjustment_region_map(seq, item, project, mt, scale, w, h)?;
    Some(Image::filled(fw, fh, [1.0; 4]).transformed(w, h, &m))
}

/// The adjustment layer's frame size at `scale` and the map placing it in output pixels (what
/// [`adjustment_region`] covers), or `None` when it covers the whole output.
pub(crate) fn adjustment_region_map(
    seq: &Sequence,
    item: &TrackItem,
    project: &Project,
    mt: Tick,
    scale: f32,
    w: usize,
    h: usize,
) -> Option<((usize, usize), Affine)> {
    let size = source_size(project, item.item).unwrap_or((seq.settings.width, seq.settings.height));
    let motion = motion_matrix(seq, item, size, mt);
    let s = scale as f64;
    let (fw, fh) = (((size.0 as f64 * s).round() as usize).max(1), ((size.1 as f64 * s).round() as usize).max(1));
    let m = Affine::scale(s, s).then_apply(&motion).then_apply(&Affine::scale(1.0 / s, 1.0 / s));
    let full = fw == w
        && fh == h
        && (m.a - 1.0).abs() < 1e-9
        && (m.d - 1.0).abs() < 1e-9
        && m.b.abs() < 1e-12
        && m.c.abs() < 1e-12
        && m.e.abs() < 1e-9
        && m.f.abs() < 1e-9;
    if full {
        return None;
    }
    Some(((fw, fh), m))
}

/// Whether nested sequence clip `item` (on `seq`, nesting `nested`) draws `nested`'s own caption tracks, so captions
/// made inside a nest show in the parent (2026-12-03; before, a nest showed its picture only and its captions were
/// lost). Not when captions are off, for a multi-camera angle, for a nest whose picture stays in a working space other
/// than the display's (its captions would be drawn in the wrong colours), or when the parent shows captions of its own
/// over the clip (the copies shorts review timelines and assembled cuts make: shown once, never twice).
pub fn nest_shows_captions(seq: &Sequence, item: &TrackItem, nested: &Sequence, opts: RenderOptions) -> bool {
    opts.captions
        && item.multicam_angle(nested).is_none()
        && nested.settings.color.is_plain()
        && nested.caption_tracks.iter().any(|t| t.enabled && !t.captions.is_empty())
        && !seq.caption_tracks.iter().filter(|t| t.enabled).flat_map(|t| t.captions.iter()).any(|c| c.start < item.end() && c.start + c.duration > item.start)
}

/// Rendered captions of the visible caption tracks at `t` for a `w`×`h` output.
pub fn caption_overlays(seq: &Sequence, t: Tick, w: usize, h: usize) -> Vec<assembly_captions::burn::Overlay> {
    if seq.caption_tracks.is_empty() {
        return Vec::new();
    }
    assembly_captions::burn::sequence_overlays(seq, t, w, h)
}

/// The rendered caption of one caption track at `t` (None: hidden, none there, or styled media).
pub fn caption_overlay(track: &assembly_project::CaptionTrack, t: Tick, w: usize, h: usize) -> Option<assembly_captions::burn::Overlay> {
    assembly_captions::burn::track_overlay(track, t, w, h)
}

fn with_opacity(mut img: Image, op: f32) -> Image {
    img.scale_alpha(op);
    img
}

pub(crate) fn opacity_blend(item: &TrackItem, mt: Tick) -> (f32, Blend) {
    match item.effect("opacity") {
        Some(e) if e.enabled => {
            let op = (e.f64_at("opacity", mt) / 100.0).clamp(0.0, 1.0) as f32;
            let bl = match e.param("blend").map(|p| &p.value) {
                Some(ParamValue::Choice(c)) => Blend::from_index(*c),
                _ => Blend::Normal,
            };
            (op, bl)
        }
        _ => (1.0, Blend::Normal),
    }
}

/// Size of an item's source at full resolution.
pub fn source_size(project: &Project, item: ItemId) -> Option<(u32, u32)> {
    match &project.item(item)?.kind {
        ItemKind::Media(m) => m.display_size(),
        ItemKind::Sequence(s) => Some((s.settings.width, s.settings.height)),
        ItemKind::AdjustmentLayer { width, height, .. } | ItemKind::Graphic { width, height, .. } => Some((*width, *height)),
        ItemKind::Scene3d(s) => Some((s.width, s.height)),
        ItemKind::Subclip { parent, .. } => source_size(project, *parent),
    }
}

/// The Motion transform of an item at media time `mt`, mapping full-res source pixels to
/// full-res sequence pixels.
/// FX-097: Motion ▸ Anti-flicker Filter (0..1) at effect time `mt`.
pub fn anti_flicker(item: &TrackItem, mt: Tick) -> f32 {
    let v = item.effect("motion").filter(|m| m.enabled && m.param("anti_flicker").is_some()).map_or(0.0, |m| m.f64_at("anti_flicker", mt) as f32);
    if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
}

/// FX-097: the Anti-flicker Filter as an effect op (None at 0): a vertical [¼ ½ ¼]-style
/// softening at 1 — the original mixed with a 3-row box blur (`amount` −0.75 · value), colour only.
pub(crate) fn anti_flicker_op(v: f32) -> Option<gpufx::FxOp> {
    // two bilinear taps ±v/2 rows apart = ¼–½–¼ at 1 (rows above / below get v/4 each); all four
    // channels, so a title's alpha edges soften with its colour
    (v > 0.0).then(|| gpufx::FxOp::DirectionalBlur { dx: 0.0, dy: v.min(1.0), steps: 2 })
}

/// A footage item's (media or subclip) pixel aspect relative to the sequence's as `(num, den)`:
/// how much wider one of its pixels is than one sequence pixel. `None` when they match (square
/// footage in a square-pixel sequence, DVD footage in a DVD sequence): the pixels are used as
/// they are.
pub fn par_stretch(project: &Project, seq: &Sequence, item: ItemId) -> Option<(u64, u64)> {
    let footage = matches!(project.item(item).map(|i| &i.kind), Some(ItemKind::Media(_) | ItemKind::Subclip { .. }));
    if !footage {
        return None;
    }
    let (n, d) = colorman::par_of(project, item).unwrap_or((1, 1));
    let (sn, sd) = Some(seq.settings.par).filter(|(n, d)| *n > 0 && *d > 0).unwrap_or((1, 1));
    let (a, b) = (n as u64 * sd as u64, d as u64 * sn as u64);
    (a != b).then_some((a, b))
}

/// An item's size in sequence pixels (what Motion places): [`source_size`] for a square-pixel
/// sequence; footage in a sequence with non-square pixels is as many sequence pixels wide as its
/// display width covers.
pub fn layer_size(project: &Project, seq: &Sequence, item: ItemId) -> Option<(u32, u32)> {
    let (w, h) = source_size(project, item)?;
    let raw = match project.item(item).map(|i| &i.kind) {
        Some(ItemKind::Media(m)) => m.info.video.as_ref().map(|v| v.width),
        Some(ItemKind::Subclip { .. }) => None,
        _ => return Some((w, h)),
    };
    match (par_stretch(project, seq, item), raw) {
        (Some((a, b)), Some(raw)) => Some((((raw as u64 * a + b / 2) / b.max(1)).clamp(1, 65_536) as u32, h)),
        (None, Some(raw)) => Some((raw, h)),
        // ponytail: subclips use the parent's square-pixel size in PAR sequences (rare: subclips of
        // anamorphic footage cut into an anamorphic sequence); resolve the parent if it shows up
        _ => Some((w, h)),
    }
}

/// How much a `src`-sized layer must scale to cover a `frame` (Reframe's sequence-aspect fill); 1 when either is empty.
pub fn reframe_cover(frame: (u32, u32), src: (u32, u32)) -> f64 {
    if src.0 == 0 || src.1 == 0 || frame.0 == 0 || frame.1 == 0 {
        return 1.0;
    }
    (frame.0 as f64 / src.0 as f64).max(frame.1 as f64 / src.1 as f64)
}

pub fn motion_matrix(seq: &Sequence, item: &TrackItem, src: (u32, u32), mt: Tick) -> Affine {
    let (sw, sh) = (seq.settings.width as f64, seq.settings.height as f64);
    let mut pos = Vec2::new(sw / 2.0, sh / 2.0);
    let mut anchor = Vec2::new(src.0 as f64 / 2.0, src.1 as f64 / 2.0);
    let mut scale = Vec2::new(1.0, 1.0);
    let mut rot = 0.0;
    if let Some(m) = item.effect("motion").filter(|m| m.enabled) {
        let p = m.vec2_at("position", mt);
        if !p.x.is_nan() && m.param("position").is_some() {
            pos = p;
        }
        let a = m.vec2_at("anchor", mt);
        if !a.x.is_nan() && m.param("anchor").is_some() {
            anchor = a;
        }
        let s = m.f64_at("scale", mt) / 100.0;
        let uniform = m.param("uniform_scale").and_then(|p| p.value.as_bool()).unwrap_or(true);
        let swid = if uniform { s } else { m.f64_at("scale_width", mt) / 100.0 };
        scale = Vec2::new(swid, s);
        rot = m.f64_at("rotation", mt);
    }
    if item.scale_to_frame {
        let fit = (sw / src.0 as f64).min(sh / src.1 as f64);
        scale = scale * fit;
    }
    // Reframe to the sequence frame: the layer is scaled to cover the frame (the effect then pans inside it),
    // so a landscape clip fills a vertical sequence instead of sitting in a letterboxed band.
    if item.effect("reframe").is_some_and(|e| e.enabled && e.params.get("aspect").is_none_or(|p| p.value == assembly_project::ParamValue::Choice(0))) {
        scale = scale * reframe_cover((seq.settings.width, seq.settings.height), src);
    }
    Affine::motion(pos, scale, rot, anchor)
}

/// Render one track item's layer at timeline time `t` into a canvas-sized image.
/// Returns (layer, opacity, blend).
pub(crate) fn item_layer(
    project: &Project,
    seq: &Sequence,
    item: &TrackItem,
    t: Tick,
    opts: RenderOptions,
    sources: &dyn SourceProvider,
    tc: &str,
) -> Option<(Image, f32, Blend)> {
    let item = &*with_master(project, item);
    let (w, h) = output_size(seq, opts.scale);
    // `mt`: where effects and Motion/Opacity are evaluated (differs from the shown frame's media
    // time inside a frame hold without Hold Filters).
    let mt = item.effect_time_at(t);
    let src_size = layer_size(project, seq, item.item)?;
    let motion = motion_matrix(seq, item, src_size, mt);
    // How many output pixels one source pixel covers → request a reduced frame when possible.
    let lin = ((motion.a * motion.a + motion.b * motion.b).sqrt()).max((motion.c * motion.c + motion.d * motion.d).sqrt());
    let want = (lin * opts.scale as f64).clamp(1.0 / 64.0, 1.0) as f32;
    let pi = project.item(item.item)?;
    let flicker = anti_flicker(item, mt);
    if matches!(pi.kind, ItemKind::Graphic { .. }) && !(item.has_opacity_masks() || opts.effects && item.has_standard_effects() || flicker > 0.0) {
        // vectors straight to the output: no resampling, crisp at any Motion scale
        let m = Affine::scale(opts.scale as f64, opts.scale as f64).then_apply(&motion);
        let mut canvas = Image::new(w, h);
        graphic_clip::render_graphic_with(item, mt, src_size, &m, &mut canvas, &media_layer_frames(project, sources, &seq.settings.color));
        let (op, bl) = opacity_blend(item, mt);
        return Some((canvas, op, bl));
    }
    let mut layer = base_layer(project, seq, item, t, opts, sources, want)?;
    let px_scale = layer.w as f32 / src_size.0.max(1) as f32;
    // layer px → source px → sequence px → output px
    let m = Affine::scale(opts.scale as f64, opts.scale as f64).then_apply(&motion).then_apply(&Affine::scale(1.0 / px_scale as f64, 1.0 / px_scale as f64));
    if opts.effects {
        let env = vfx::ItemEnv { project, seq, item, t, opts, sources, want, layer_size: (layer.w, layer.h), layer_to_output: m, tc };
        let cx = effects::FxCtx {
            t: mt,
            px_scale,
            seconds: (t - item.start).seconds(),
            timecode: tc,
            clip_name: &item.name,
            project: Some(project),
            env: Some(&env),
            working: seq.settings.color.working,
            unclamped: seq.settings.unclamped_sdr,
        };
        for e in item.effects.iter().filter(|e| e.def().is_some_and(|d| !d.intrinsic) && !assembly_project::graphic::is_layer(e)) {
            if assembly_media::cancel::cancelled() {
                return None;
            }
            mask::apply_effect(&mut layer, e, &cx);
        }
    }
    mask::apply_opacity_masks(&mut layer, item, mt, px_scale);
    // (part of Motion: after the effects and masks, before the transform)
    if let Some(op) = anti_flicker_op(flicker) {
        op.apply(&mut layer);
    }
    let placed = if layer.w == w
        && layer.h == h
        && (m.a - 1.0).abs() < 1e-9
        && (m.d - 1.0).abs() < 1e-9
        && m.b == 0.0
        && m.c == 0.0
        && m.e.abs() < 1e-9
        && m.f.abs() < 1e-9
    {
        layer
    } else {
        layer.transformed(w, h, &m)
    };
    let (op, bl) = opacity_blend(item, mt);
    Some((placed, op, bl))
}

/// `item` with its media's master clip effects (FX-067) ahead of its own, evaluated at the same
/// (source) times; borrowed unchanged when the media has none.
pub fn with_master<'a>(project: &Project, item: &'a TrackItem) -> std::borrow::Cow<'a, TrackItem> {
    match project.item(item.item) {
        Some(pi) if !pi.effects.is_empty() && matches!(pi.kind, ItemKind::Media(_) | ItemKind::Subclip { .. }) => {
            let mut it = item.clone();
            it.effects
                .splice(0..0, pi.effects.iter().filter(|e| e.def().is_some_and(|d| d.kind == assembly_project::EffectKind::Video && !d.intrinsic)).cloned());
            std::borrow::Cow::Owned(it)
        }
        _ => std::borrow::Cow::Borrowed(item),
    }
}

/// The media time of the frame shown at timeline `t`: [`TrackItem::frame_time_at`], then Responsive Design -
/// Time for a media clip carrying a protected intro / outro (an embedded motion composition), so a longer or
/// shorter clip only stretches the hold. Native graphics apply it to their layers instead (`graphic_clip`).
pub(crate) fn shown_time(item: &TrackItem, t: Tick) -> Tick {
    let ft = item.frame_time_at(t);
    match item.graphic.as_deref() {
        Some(m) if m.has_responsive_time() => graphic_clip::graphic_time(item, ft).0,
        _ => ft,
    }
}

/// A clip's source frame for sequence `seq`: interlaced footage in a progressive sequence is
/// deinterlaced (the first field kept, the other interpolated), so motion shows no combing, when
/// its media has `deinterlace` on (media added from 2026-11-18; older media keep their fields).
pub(crate) fn clip_frame(
    src: &dyn assembly_media::MediaSource,
    req: FrameRequest,
    seq: &Sequence,
    deinterlace: bool,
) -> assembly_media::Result<std::sync::Arc<assembly_frame::VideoFrame>> {
    let f = src.video_frame(req)?;
    match src.info().video.as_ref().and_then(|v| v.field_order()) {
        Some(upper) if deinterlace && seq.settings.fields == assembly_project::FieldOrder::Progressive => Ok(std::sync::Arc::new(f.deinterlaced(upper))),
        _ => Ok(f),
    }
}

/// A track item's picture at timeline `t` before any effect (decoded, colour managed, frame
/// blended; nested sequences rendered; graphics rasterised), at `want` of its source size.
pub(crate) fn base_layer(
    project: &Project,
    seq: &Sequence,
    item: &TrackItem,
    t: Tick,
    opts: RenderOptions,
    sources: &dyn SourceProvider,
    want: f32,
) -> Option<Image> {
    // `ft`: the media time of the frame shown
    let ft = shown_time(item, t);
    let mt = item.effect_time_at(t);
    let src_size = layer_size(project, seq, item.item)?;
    let pi = project.item(item.item)?;
    Some(match &pi.kind {
        ItemKind::Media(_) | ItemKind::Subclip { .. } => {
            let src = sources.source(item.item)?;
            let ft = held_in_media(src.info(), ft);
            let deinterlace = colorman::deinterlace_of(project, item.item);
            let frame = clip_frame(&*src, FrameRequest { time: ft, scale: want }, seq, deinterlace).ok()?;
            let n = decimation(frame.width as f32, src_size.0 as f32 * want);
            let img = colorman::decode(project, item.item, &frame, n, &seq.settings.color);
            let mut img = match interpolation_blend(item, t, src.info().frame_rate()) {
                Some((next_time, wgt)) => match clip_frame(&*src, FrameRequest { time: held_in_media(src.info(), next_time), scale: want }, seq, deinterlace) {
                    Ok(f2) if f2.width == frame.width && f2.height == frame.height => {
                        let b = colorman::decode(project, item.item, &f2, n, &seq.settings.color);
                        img.lerp(&b, wgt)
                    }
                    _ => img,
                },
                None => img,
            };
            colorman::interpret_alpha(&mut img, colorman::alpha_of(project, item.item));
            // pixel aspect (the file's or Interpret Footage's, PRJ-031) into sequence pixels
            match par_stretch(project, seq, item.item) {
                Some((a, b)) => {
                    let w = ((img.w as u64 * a + b / 2) / b.max(1)).clamp(1, 65_536) as usize;
                    img.stretched_width(w)
                }
                None => img,
            }
        }
        ItemKind::Sequence(nested) => {
            let captions = nest_shows_captions(seq, item, nested, opts);
            let sub = RenderOptions { scale: want, effects: opts.effects, depth: opts.depth + 1, captions, working_output: true };
            match item.multicam_angle(nested) {
                // a multi-camera clip shows its angle's track only (nothing for an audio-only angle)
                Some(angle) => match nested.angle_video_track_index(angle) {
                    Some(ti) => render_seq_tracks(project, nested, ft, sub, sources, Some(ti)),
                    None => {
                        let (nw, nh) = output_size(nested, want);
                        Image::new(nw, nh)
                    }
                },
                None => render_seq(project, nested, ft, sub, sources),
            }
        }
        ItemKind::AdjustmentLayer { .. } => return None,
        // rendered by the scene helper at the scene's size, then handled like a decoded frame
        ItemKind::Scene3d(scene) => {
            let frame = scene3d::frame(item.item, scene, ft);
            let n = decimation(frame.width as f32, src_size.0 as f32 * want);
            colorman::decode(project, item.item, &frame, n, &seq.settings.color)
        }
        ItemKind::Graphic { .. } => {
            // standard effects work on the graphic at source resolution, then Motion places it
            let (gw, gh) = (((src_size.0 as f32 * want).ceil() as usize).max(1), ((src_size.1 as f32 * want).ceil() as usize).max(1));
            let mut img = Image::new(gw, gh);
            let media = media_layer_frames(project, sources, &seq.settings.color);
            graphic_clip::render_graphic_with(item, mt, src_size, &Affine::scale(want as f64, want as f64), &mut img, &media);
            img
        }
    })
}

/// GFX-056: pictures of graphics' media layers: decoded and colour managed for the sequence like a
/// clip's frame (no frame blending; the first / last frame holds outside the media).
pub(crate) fn media_layer_frames<'a>(
    project: &'a Project,
    sources: &'a dyn SourceProvider,
    color: &'a assembly_color::ColorPipeline,
) -> impl Fn(ItemId, Tick, f32) -> Option<Image> + Sync + 'a {
    move |item, t, want| {
        if !matches!(project.item(item)?.kind, ItemKind::Media(_)) {
            return None;
        }
        let size = source_size(project, item)?;
        let src = sources.source(item)?;
        let frame = src.video_frame(FrameRequest { time: held_in_media(src.info(), t), scale: want }).ok()?;
        let n = decimation(frame.width as f32, size.0 as f32 * want);
        let mut img = colorman::decode(project, item, &frame, n, color);
        colorman::interpret_alpha(&mut img, colorman::alpha_of(project, item));
        Some(img)
    }
}

/// The layer of one clip at timeline `t` with its effects applied, on a canvas the size of the
/// sequence output (transparent elsewhere), before opacity and blending. Used by Apply Match.
pub fn render_clip(
    project: &Project,
    seq_id: ItemId,
    clip: assembly_project::ClipId,
    t: Tick,
    opts: RenderOptions,
    sources: &dyn SourceProvider,
) -> Option<Image> {
    let seq = project.sequence(seq_id)?;
    let (_, item) = seq.find_item(clip)?;
    let tc = format_time(t, seq.settings.frame_rate, seq.settings.drop_frame, TimeDisplay::Timecode, seq.settings.sample_rate as i64);
    item_layer(project, seq, item, t, opts, sources, &tc).map(|(img, _, _)| img)
}

/// Media time `t` kept on a finite movie's frames: where a clip is shown past its media (a
/// transition running beyond the handles, the reference editor's "repeated frames") the first / last frame
/// holds instead of the decoder being asked for a time it has no picture for.
pub(crate) fn held_in_media(info: &assembly_media::MediaInfo, t: Tick) -> Tick {
    use assembly_media::MediaKind;
    if !matches!(info.kind, MediaKind::Movie | MediaKind::ImageSequence) || info.duration <= Tick::ZERO {
        return t;
    }
    t.min(info.duration - info.frame_rate().frame_duration()).max(Tick::ZERO)
}

/// Frame Blending / Optical Flow on a speed-changed clip: the later source frame to mix in and
/// its weight (0..1) at timeline `t`, or None when the exact media time falls on a source frame
/// (or the clip plays at 100 %, is frame-held, or uses Frame Sampling).
///
/// TODO(optical flow): motion-compensated interpolation; Optical Flow renders as Frame Blending.
pub fn interpolation_blend(item: &TrackItem, t: Tick, src_rate: assembly_time::FrameRate) -> Option<(Tick, f32)> {
    if item.time_interpolation == assembly_project::TimeInterpolation::FrameSampling || item.frame_hold.is_some() {
        return None;
    }
    if (item.speed.abs() - 1.0).abs() < 1e-9 {
        return None;
    }
    let mt = item.frame_time_at(t);
    if src_rate.frame_duration().0 <= 0 {
        return None;
    }
    // position in source frames from the media origin
    let f = src_rate.frame_at(mt);
    let f0 = src_rate.tick_of(f);
    let frac = (mt - f0).0 as f64 / (src_rate.tick_of(f + 1) - f0).0.max(1) as f64;
    if frac <= 1e-6 {
        return None;
    }
    // the mix depends only on the media position, so reversed clips blend the same pair
    Some((src_rate.tick_of(f + 1), frac.clamp(0.0, 1.0) as f32))
}

/// Largest power-of-two box decimation that keeps at least `target_w` pixels of width.
pub(crate) fn decimation(have_w: f32, target_w: f32) -> usize {
    let mut n = 1usize;
    while n < 16 && have_w / (n as f32 * 2.0) >= target_w.max(1.0) {
        n *= 2;
    }
    n
}

/// Render a single project item (e.g. for the Source monitor) at media time `t`.
pub fn render_item(project: &Project, item: ItemId, t: Tick, scale: f32, sources: &dyn SourceProvider) -> Option<Image> {
    let pi = project.item(item)?;
    match &pi.kind {
        ItemKind::Sequence(s) => Some(render_seq(project, s, t, RenderOptions { scale, ..Default::default() }, sources)),
        // GFX-070: a source graphic shows its shared layers (at rest: no roll / responsive time)
        ItemKind::Graphic { width, height, .. } if project.source_graphics.contains_key(&item) => {
            let sg = project.source_graphics.get(&item)?;
            let mut img = Image::new(((*width as f32 * scale).round() as usize).max(1), ((*height as f32 * scale).round() as usize).max(1));
            let media = media_layer_frames(project, sources, &assembly_color::ColorPipeline::REC709);
            graphic_clip::render_graphic_layers_with(&sg.layers, t, (*width, *height), &Affine::scale(scale as f64, scale as f64), &mut img, &media);
            Some(img)
        }
        _ => {
            let src = sources.source(item)?;
            let f = src.video_frame(FrameRequest { time: t, scale }).ok()?;
            let full_w = src.info().video.as_ref().map_or(f.width, |v| v.width) as f32;
            let n = decimation(f.width as f32, full_w * scale);
            // the Source monitor shows media as SDR Rec. 709 (log/HDR tone mapped per its colour space)
            let mut img = colorman::decode(project, item, &f, n, &assembly_color::ColorPipeline::REC709);
            // a proxy smaller than the requested size is scaled up to it, so the Source monitor
            // (and its exports and scopes) get the original's frame size, only softer
            let full_h = src.info().video.as_ref().map_or(f.height, |v| v.height) as f32;
            let (tw, th) = (((full_w * scale).round() as usize).max(1), ((full_h * scale).round() as usize).max(1));
            if img.w + 1 < tw {
                img = img.transformed(tw, th, &Affine::scale(tw as f64 / img.w.max(1) as f64, th as f64 / img.h.max(1) as f64));
            }
            // CLR-045: with its master clip effects (FX-067), evaluated at source time `t`
            let cx = effects::FxCtx {
                t,
                px_scale: img.w as f32 / full_w.max(1.0),
                seconds: t.seconds(),
                timecode: "",
                clip_name: &pi.name,
                project: Some(project),
                env: None,
                working: assembly_color::WorkingSpace::default(),
                unclamped: false,
            };
            for e in pi.effects.iter().filter(|e| e.def().is_some_and(|d| d.kind == assembly_project::EffectKind::Video && !d.intrinsic)) {
                mask::apply_effect(&mut img, e, &cx);
            }
            Some(img)
        }
    }
}

/// A shared, clonable source map for tests and simple hosts.
#[derive(Default, Clone)]
pub struct SourceMap(pub std::collections::HashMap<ItemId, SharedSource>);

impl SourceProvider for SourceMap {
    fn source(&self, item: ItemId) -> Option<SharedSource> {
        self.0.get(&item).cloned()
    }
}

pub fn arc_source(s: impl assembly_media::MediaSource + 'static) -> SharedSource {
    Arc::new(s)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod lumetri_hdr_tests;

#[cfg(test)]
mod lumetri_tests;

#[cfg(test)]
#[path = "adjustment_tests.rs"]
mod adjustment_tests;

#[cfg(test)]
#[path = "mixer_tests.rs"]
mod mixer_tests;

#[cfg(test)]
#[path = "preview_tests.rs"]
mod preview_tests;

#[cfg(test)]
#[path = "nested_plan_tests.rs"]
mod nested_plan_tests;

#[cfg(test)]
#[path = "nested_audio_rate_tests.rs"]
mod nested_audio_rate_tests;

//! Frame plans for the GPU compositor.
//!
//! [`plan_frame`] resolves what is visible at a time into a list of layers the GPU can draw
//! directly: a decoded source frame (YUV planes or RGBA), the matrix from source pixels to output
//! pixels, an opacity and a blend mode (all 27 of [`Blend`] are composited by the GPU). A media
//! clip whose enabled standard effects all have a GPU implementation ([`crate::gpufx`]) carries
//! them as a [`LayerFx`]: their parameters evaluated at the frame's time, run by the GPU on the
//! clip's working image before Motion places it, in the CPU's order (effects → Motion → Opacity /
//! blend); effect masks and opacity masks run there too ([`FxOp::Masked`], [`FxOp::OpacityMasks`]).
//! An adjustment layer whose effects all have one runs them on the composite under it
//! ([`LayerFx::backdrop`]); Frame Blending of opaque frames is two plain layers. A nested sequence
//! is planned recursively into its own layers, drawn into an offscreen canvas (a [`LayerMix`] with
//! nothing on B) that the clip's GPU effects and Motion then place. Anything the shaders don't
//! cover yet — other standard effects, other adjustment layers, transitions without a GPU mix — is
//! rendered on the CPU for that layer (or the whole frame) and handed over as a pre-composited
//! image, so the GPU path is always exact with respect to the CPU reference.

use std::sync::Arc;

use assembly_frame::VideoFrame;
use assembly_geom::Affine;
use assembly_media::FrameRequest;
use assembly_project::{ClipId, ItemId, ItemKind, Project, Sequence, TrackItem};
use assembly_time::Tick;

pub use crate::gpucolor::LayerColor;
use crate::gpufx::FxOp;
use crate::{Blend, RenderOptions, SourceProvider, motion_matrix, output_size};

/// One layer for the GPU, bottom to top.
#[derive(Clone)]
pub struct PlanLayer {
    pub frame: Arc<VideoFrame>,
    /// Maps frame pixels (0..w, 0..h) to output pixels — or, with [`fx`](Self::fx), working-image
    /// pixels (0..fx.size).
    pub matrix: Affine,
    pub opacity: f32,
    /// How the layer combines with what is under it ([`crate::blend::composite`]).
    pub blend: Blend,
    /// Standard effects to run on the frame before it is placed (None: draw the frame directly).
    pub fx: Option<Arc<LayerFx>>,
    /// A two-input transition drawn in place of `frame` (None: an ordinary layer).
    pub mix: Option<Arc<LayerMix>>,
    /// The colour-managed input transform of `frame` (None: the default transfer decode).
    pub color: Option<Arc<LayerColor>>,
}

/// A transition's track (TRN-044): the outgoing (`a`) and incoming (`b`) clips' layers are
/// composited onto two transparent `size` canvases, mixed by the transition and the result
/// placed by the layer (Normal, 100 %), as `render_seq_tracks` does on the CPU. Reverse is
/// already applied (sides swapped, progress mirrored). A nested sequence is the same at p = 0
/// with its layers on `a` and nothing on `b`, placed by the layer's matrix, opacity, blend mode
/// and effects (`fx` then runs on the canvas).
#[derive(Clone)]
pub struct LayerMix {
    pub size: (u32, u32),
    pub a: Vec<PlanLayer>,
    pub b: Vec<PlanLayer>,
    /// The CPU reference: `transitions::apply_scaled(effect, a, b, p, scale)`.
    pub effect: assembly_project::EffectInstance,
    pub p: f32,
    pub scale: f32,
    /// The same mix for the GPU stage.
    pub gpu: crate::transitions::GpuMix,
}

/// The GPU effect stage of a layer: the frame is decoded into a working image of `size` (the
/// frame box-decimated by `decimation`, as the CPU decodes it), `ops` run on it in order, and the
/// result is placed with the layer's matrix, opacity and blend mode.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerFx {
    pub size: (u32, u32),
    pub decimation: u32,
    pub ops: Vec<FxOp>,
    /// Float SDR (`SequenceSettings::unclamped_sdr`): the ops keep super-whites.
    pub unclamped: bool,
    /// An adjustment layer (planned by `adjustment_layer`): the working image is the composite of the
    /// layers under it (output size, identity matrix) instead of the layer's frame.
    pub backdrop: bool,
}

impl PlanLayer {
    /// A layer drawing `frame` directly.
    pub fn new(frame: Arc<VideoFrame>, matrix: Affine, opacity: f32, blend: Blend) -> Self {
        Self { frame, matrix, opacity, blend, fx: None, mix: None, color: None }
    }

    /// Every frame the layer draws: its own and, for a transition or nested sequence, both
    /// sides' (recursively).
    pub fn frames(&self) -> Box<dyn Iterator<Item = &Arc<VideoFrame>> + '_> {
        let sides = self.mix.iter().flat_map(|m| m.a.iter().chain(&m.b)).flat_map(PlanLayer::frames);
        Box::new(std::iter::once(&self.frame).chain(sides))
    }

    /// Size of the picture the matrix places: the working image with effects, else the frame.
    pub fn size(&self) -> (u32, u32) {
        match (&self.mix, &self.fx) {
            (Some(mix), _) => mix.size,
            (_, Some(fx)) => fx.size,
            _ => (self.frame.width, self.frame.height),
        }
    }
}

#[derive(Clone)]
pub enum FramePlan {
    /// Draw these layers over black.
    Layers { width: usize, height: usize, layers: Vec<PlanLayer> },
    /// The CPU produced the final image (fallback).
    Image(crate::Image),
    /// Layers of an HDR / wide-gamut sequence or one with Composite in Linear Color off, with
    /// the colour handling around them ([`crate::plan_color`]).
    Managed(Box<crate::plan_color::ManagedPlan>),
}

fn cpu_frame(img: crate::Image) -> Arc<VideoFrame> {
    Arc::new(VideoFrame::rgba_f32(img.w as u32, img.h as u32, img.px))
}

fn simple_transition(id: &str) -> bool {
    matches!(id, "cross_dissolve" | "dip_to_black" | "dip_to_white" | "morph_transition")
}

/// The standard effects of a media clip if the GPU can draw it (any blend mode, every enabled
/// standard effect with a GPU implementation; effect and opacity masks run on the GPU effect
/// stage too, [`masks_op`]; empty without effects or with effects off). None: the clip is
/// rendered on the CPU.
pub(crate) fn gpu_chain<'a>(project: &Project, item: &'a TrackItem, opts: RenderOptions) -> Option<Vec<&'a assembly_project::EffectInstance>> {
    let is_media = project.item(item.item).is_some_and(|p| matches!(p.kind, ItemKind::Media(_) | ItemKind::Subclip { .. }));
    if !is_media {
        return None;
    }
    if !opts.effects {
        return Some(Vec::new());
    }
    let mut chain = Vec::new();
    for e in item.effects.iter().filter(|e| e.def().is_some_and(|d| !d.intrinsic) && !assembly_project::graphic::is_layer(e)) {
        if !e.enabled {
            continue;
        }
        if !crate::gpufx::GPU_EFFECTS.contains(&e.effect.as_str()) {
            return None;
        }
        chain.push(e);
    }
    Some(chain)
}

/// Plan the frame at timeline `t`.
pub fn plan_frame(project: &Project, seq_id: ItemId, t: Tick, opts: RenderOptions, sources: &dyn SourceProvider) -> FramePlan {
    plan_frame_with_graphics(project, seq_id, t, opts, sources).0
}

/// Graphic clip ranges in an ordinary paused plan. These let a transform gesture replace just
/// its graphic while retaining the exact decoded/composited layers above and below it.
pub type GraphicSlots = Vec<(ClipId, std::ops::Range<usize>)>;

pub fn plan_frame_with_graphics(project: &Project, seq_id: ItemId, t: Tick, opts: RenderOptions, sources: &dyn SourceProvider) -> (FramePlan, GraphicSlots) {
    let mut graphics = Vec::new();
    let plan = assembly_media::cancel::with_render_pass(|| plan_frame_inner(project, seq_id, t, opts, sources, &mut graphics));
    // These effects can sample a different track. Reusing that rendered track could retain
    // the original graphic as a matte/blur/wipe input after the graphic moves.
    let reads_track = |it: &TrackItem| {
        it.enabled && it.effects.iter().any(|effect| effect.enabled && matches!(effect.effect.as_str(), "track_matte" | "compound_blur" | "gradient_wipe"))
    };
    if !graphics.is_empty()
        && opts.effects
        && project.sequence(seq_id).is_some_and(|seq| {
            seq.video_tracks.iter().filter(|tr| tr.enabled).any(|tr| {
                if let Some(transition) = tr.transitions.iter().find(|transition| transition.range().contains(t)) {
                    [transition.from, transition.to].into_iter().flatten().filter_map(|id| tr.item(id)).any(reads_track)
                } else {
                    tr.item_at(t).is_some_and(reads_track)
                }
            })
        })
    {
        graphics.clear();
    }
    (plan, graphics)
}

/// Ask `sources` for the footage frames the frame at `t` decodes, without building it: footage
/// and nested-sequence clips (transition sides included) are planned up to their decode, the
/// sources of generator clips (page graphics among them) are opened; captions, graphic clips and
/// adjustment layers are skipped. An export's decode-ahead learns the coming requests from it
/// with sources that only note them (no caption or graphic is drawn).
pub fn request_frames(project: &Project, seq_id: ItemId, t: Tick, opts: RenderOptions, sources: &dyn SourceProvider) {
    let Some(seq) = project.sequence(seq_id) else { return };
    let mut scratch = Vec::new();
    for tr in seq.video_tracks.iter().filter(|tr| tr.enabled) {
        let side = |id: Option<ClipId>| id.and_then(|id| tr.item(id));
        let items = match tr.transitions.iter().find(|x| x.range().contains(t)) {
            // (a dip shows one side at a time, as `plan_frame_inner` draws it)
            Some(trn) if matches!(trn.effect.effect.as_str(), "dip_to_black" | "dip_to_white") => {
                if trn.progress(t) < 0.5 {
                    [side(trn.from), None]
                } else {
                    [side(trn.to), None]
                }
            }
            Some(trn) => [side(trn.from), side(trn.to)],
            None => [tr.item_at(t), None],
        };
        for it in items.into_iter().flatten().filter(|it| it.enabled) {
            match project.item(it.item).map(|p| &p.kind) {
                Some(ItemKind::Media(m)) if matches!(m.media, assembly_project::MediaRef::Generator(_)) => drop(sources.source(it.item)),
                Some(ItemKind::Media(_) | ItemKind::Sequence(_)) => {
                    push_item(project, seq, it, t, opts, sources, 1.0, None, &mut scratch);
                    scratch.clear();
                }
                _ => {}
            }
        }
    }
}

fn direct_graphic(project: &Project, item: &TrackItem, t: Tick, opts: RenderOptions) -> bool {
    !(opts.effects && item.has_standard_effects() || item.has_opacity_masks() || crate::anti_flicker(item, item.effect_time_at(t)) > 0.0)
        && project.item(item.item).is_some_and(|p| matches!(p.kind, ItemKind::Graphic { .. }))
}

fn plan_frame_inner(project: &Project, seq_id: ItemId, t: Tick, opts: RenderOptions, sources: &dyn SourceProvider, graphics: &mut GraphicSlots) -> FramePlan {
    let Some(seq) = project.sequence(seq_id) else { return FramePlan::Image(crate::Image::new(1, 1)) };
    let (w, h) = output_size(seq, opts.scale);
    // HDR / wide-gamut sequences and Composite in Linear Color off (EXP-057): the same layers,
    // wrapped with their colour handling (`plan_color`).
    let managed = crate::plan_color::needs_managed_plan(seq);
    let linear = crate::composite_linear(seq);
    // Whole-frame fallback: adjustment layers the GPU can't run ([`adjustment_layer`]).
    for tr in &seq.video_tracks {
        if !tr.enabled {
            continue;
        }
        if let Some(it) = tr.item_at(t)
            && is_adjustment(project, it)
            && (tr.transitions.iter().any(|x| x.range().contains(t)) || adjustment_layer(project, seq, it, t, opts).is_err())
        {
            return FramePlan::Image(crate::render_sequence(project, seq_id, t, opts, sources));
        }
    }
    let mut layers = Vec::new();
    for tr in &seq.video_tracks {
        if !tr.enabled {
            continue;
        }
        if let Some(trn) = tr.transitions.iter().find(|x| x.range().contains(t)) {
            if !simple_transition(&trn.effect.effect) {
                let a = trn.from.and_then(|id| tr.item(id)).filter(|i| i.enabled);
                let b = trn.to.and_then(|id| tr.item(id)).filter(|i| i.enabled);
                let (a, b, p) = if trn.reverse { (b, a, 1.0 - trn.progress(t) as f32) } else { (a, b, trn.progress(t) as f32) };
                // (with Composite in Linear Color off the CPU mixes display values: below)
                if let Some(gpu) = crate::transitions::gpu_mix(&trn.effect, p, w, h, opts.scale).filter(|_| linear) {
                    // The GPU mixes the two sides itself: each side's layers stay GPU layers.
                    let side = |it: Option<&TrackItem>| {
                        let mut out = Vec::new();
                        if let Some(it) = it {
                            push_item(project, seq, it, t, opts, sources, 1.0, Some(Blend::Normal), &mut out);
                        }
                        out
                    };
                    let mix = LayerMix { size: (w as u32, h as u32), a: side(a), b: side(b), effect: trn.effect.clone(), p, scale: opts.scale, gpu };
                    let frame = Arc::new(VideoFrame::rgba_f32(1, 1, vec![0.0; 4]));
                    layers.push(PlanLayer { mix: Some(Arc::new(mix)), ..PlanLayer::new(frame, Affine::IDENTITY, 1.0, Blend::Normal) });
                    continue;
                }
                // Other transitions mix their two sides on the CPU; only this track becomes a
                // CPU image (composited Normal at 100 %, as `render_seq_tracks` does), the
                // tracks around it stay GPU layers.
                let tc = assembly_time::format_time(
                    t,
                    seq.settings.frame_rate,
                    seq.settings.drop_frame,
                    assembly_time::TimeDisplay::Timecode,
                    seq.settings.sample_rate as i64,
                );
                let img = crate::transition_image(project, seq, tr, trn, t, opts, sources, &tc);
                layers.push(PlanLayer::new(cpu_frame(img), Affine::IDENTITY, 1.0, Blend::Normal));
                continue;
            }
            // These dissolves are symmetric: Reverse (play B→A backwards) renders the same frames.
            let p = trn.progress(t) as f32;
            let a = trn.from.and_then(|id| tr.item(id)).filter(|i| i.enabled);
            let b = trn.to.and_then(|id| tr.item(id)).filter(|i| i.enabled);
            match trn.effect.effect.as_str() {
                "dip_to_black" | "dip_to_white" => {
                    let col = if trn.effect.effect == "dip_to_black" { [0.0, 0.0, 0.0, 1.0] } else { [1.0, 1.0, 1.0, 1.0] };
                    layers.push(PlanLayer::new(Arc::new(VideoFrame::rgba_f32(1, 1, col.to_vec())), Affine::scale(w as f64, h as f64), 1.0, Blend::Normal));
                    let (it, k) = if p < 0.5 { (a, 1.0 - p * 2.0) } else { (b, (p - 0.5) * 2.0) };
                    if let Some(it) = it {
                        push_item(project, seq, it, t, opts, sources, k, Some(Blend::Normal), &mut layers);
                    }
                }
                _ => {
                    if !push_cross_dissolve(project, seq, (a, b), &trn.effect, p, t, opts, sources, &mut layers) {
                        // (gamma compositing with an incoming side that isn't opaque: this track
                        // on the CPU, which mixes the sides in display values)
                        let tc = assembly_time::format_time(
                            t,
                            seq.settings.frame_rate,
                            seq.settings.drop_frame,
                            assembly_time::TimeDisplay::Timecode,
                            seq.settings.sample_rate as i64,
                        );
                        let img = crate::transition_image(project, seq, tr, trn, t, opts, sources, &tc);
                        layers.push(PlanLayer::new(cpu_frame(img), Affine::IDENTITY, 1.0, Blend::Normal));
                    }
                }
            }
            continue;
        }
        let Some(item) = tr.item_at(t) else { continue };
        if !item.enabled {
            continue;
        }
        if is_adjustment(project, item) {
            layers.extend(adjustment_layer(project, seq, item, t, opts).ok().flatten());
            continue;
        }
        let start = layers.len();
        push_item(project, seq, item, t, opts, sources, 1.0, None, &mut layers);
        if direct_graphic(project, item, t, opts) {
            graphics.push((item.id, start..layers.len()));
        }
    }
    let captions = layers.len();
    if opts.captions {
        for track in seq.caption_tracks.iter().rev().filter(|track| track.enabled) {
            if let Some(item) = track.caption_at(t).and_then(|caption| caption.media_at(t)) {
                push_item(project, seq, &item, t, opts, sources, 1.0, None, &mut layers);
                continue;
            }
            let Some((frame, x, y)) = caption_layer(track, t, w, h) else { continue };
            layers.push(PlanLayer::new(frame, Affine::translate(x as f64, y as f64), 1.0, Blend::Normal));
        }
    }
    if managed {
        return crate::plan_color::managed(seq, opts, w, h, layers, captions);
    }
    FramePlan::Layers { width: w, height: h, layers }
}

/// `ASSEMBLY_GPUCOMPOSE=0`: adjustment layers and frame-blended clips take their CPU paths as
/// before (benchmarks compare the two in one binary).
fn gpucompose_off() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| std::env::var("ASSEMBLY_GPUCOMPOSE").or_else(|_| std::env::var("FILMCRAFT_GPUCOMPOSE")).is_ok_and(|v| v == "0"))
}

fn is_adjustment(project: &Project, item: &TrackItem) -> bool {
    project.item(item.item).is_some_and(|p| matches!(p.kind, ItemKind::AdjustmentLayer { .. }))
}

/// The GPU layer of an enabled adjustment layer at `t`, as `render_seq_tracks` draws it on the
/// CPU: its effects run on the composite of the tracks below ([`LayerFx::backdrop`]) and the
/// result is drawn over it with the layer's opacity and blend mode. Effect masks, opacity masks
/// (in sequence pixels) and the region of a Motion-moved / scaled frame are ops too
/// ([`FxOp::Masked`], [`FxOp::OpacityMasks`], [`FxOp::Region`]). Ok(None): it draws nothing
/// (effects off). Err: the whole frame is rendered on the CPU — an effect or mask without a GPU
/// implementation.
pub(crate) fn adjustment_layer(project: &Project, seq: &Sequence, item: &TrackItem, t: Tick, opts: RenderOptions) -> Result<Option<PlanLayer>, ()> {
    if !opts.effects {
        return Ok(None);
    }
    if gpucompose_off() {
        return Err(());
    }
    let (w, h) = output_size(seq, opts.scale);
    let mt = item.effect_time_at(t);
    let cx = crate::effects::FxCtx {
        t: mt,
        px_scale: opts.scale,
        seconds: (t - item.start).seconds(),
        timecode: "",
        clip_name: &item.name,
        project: Some(project),
        env: None,
        working: seq.settings.color.working,
        unclamped: seq.settings.unclamped_sdr,
    };
    let mut ops = Vec::new();
    for e in item.effects.iter().filter(|e| e.def().is_some_and(|d| !d.intrinsic) && e.enabled) {
        if !crate::gpufx::GPU_EFFECTS.contains(&e.effect.as_str()) {
            return Err(());
        }
        let op = FxOp::eval(e, &cx, w, h).ok_or(())?;
        ops.push(Some(crate::mask::masked_op(op, e, mt, opts.scale)).filter(FxOp::gpu_ok).ok_or(())?);
    }
    // (`render_seq_tracks`: opacity, opacity masks and the region all scale the adjusted image)
    if let Some(masks) = crate::mask::opacity_masks_op(item, mt, opts.scale) {
        ops.push(Some(masks).filter(FxOp::gpu_ok).ok_or(())?);
    }
    if let Some((size, m)) = crate::adjustment_region_map(seq, item, project, mt, opts.scale, w, h) {
        ops.push(Some(FxOp::Region { size, m }).filter(FxOp::gpu_ok).ok_or(())?);
    }
    let (op, bl) = crate::opacity_blend(item, mt);
    let fx = LayerFx { size: (w as u32, h as u32), decimation: 1, ops, unclamped: seq.settings.unclamped_sdr, backdrop: true };
    Ok(Some(PlanLayer { fx: Some(Arc::new(fx)), ..PlanLayer::new(backdrop_frame(), Affine::IDENTITY, op, bl) }))
}

/// The frame of every adjustment layer (it draws the composite under it, not a frame): one shared
/// 1×1 transparent picture, so the GPU uploads it once.
fn backdrop_frame() -> Arc<VideoFrame> {
    static FRAME: std::sync::OnceLock<Arc<VideoFrame>> = std::sync::OnceLock::new();
    FRAME.get_or_init(|| Arc::new(VideoFrame::rgba_f32(1, 1, vec![0.0; 4]))).clone()
}

/// Refresh a directly rendered graphic in a compatible paused plan, using the ordinary native
/// graphic renderer. Callers must invalidate the base plan when the source project, time,
/// sequence or output scale changes. Unsupported whole-frame/effect paths return None.
pub fn refresh_graphic(
    project: &Project,
    seq_id: ItemId,
    t: Tick,
    opts: RenderOptions,
    clip: ClipId,
    base: &FramePlan,
    graphics: &GraphicSlots,
) -> Option<FramePlan> {
    let FramePlan::Layers { width, height, layers } = base else { return None };
    let seq = project.sequence(seq_id)?;
    if output_size(seq, opts.scale) != (*width, *height) {
        return None;
    }
    let (_, range) = graphics.iter().find(|(id, _)| *id == clip)?;
    let track = seq.video_tracks.iter().find(|tr| tr.enabled && tr.item_at(t).is_some_and(|it| it.id == clip))?;
    if track.transitions.iter().any(|tr| tr.range().contains(t)) {
        return None;
    }
    let item = track.item_at(t).filter(|it| it.enabled && direct_graphic(project, it, t, opts))?;
    // GFX-056: media layers need decoding (no sources here): rebuild the whole plan
    if item.effects.iter().any(|e| e.effect == assembly_project::graphic::MEDIA_LAYER) {
        return None;
    }
    let mut updated = layers.get(..range.start)?.to_vec();
    push_item(project, seq, item, t, opts, &|_| None, 1.0, None, &mut updated);
    updated.extend_from_slice(layers.get(range.end..)?);
    Some(FramePlan::Layers { width: *width, height: *height, layers: updated })
}

/// Push the layer(s) of `item`. `blend` overrides the item's own blend mode: inside a transition
/// the CPU reference mixes the clips and composites the result Normal, ignoring their modes.
#[allow(clippy::too_many_arguments)]
fn push_item(
    project: &Project,
    seq: &Sequence,
    item: &TrackItem,
    t: Tick,
    opts: RenderOptions,
    sources: &dyn SourceProvider,
    extra_opacity: f32,
    blend: Option<Blend>,
    out: &mut Vec<PlanLayer>,
) {
    let item = &*crate::with_master(project, item);
    // frame time (`ft`) vs. effect time (`mt`): they differ inside a frame hold without Hold Filters
    let ft = crate::shown_time(item, t);
    let mt = item.effect_time_at(t);
    let (op, own) = crate::opacity_blend(item, mt);
    let bl = blend.unwrap_or(own);
    // A multi-camera clip that only shows its angle (no effects, untransformed, same frame size)
    // draws the angle's clip directly: no CPU pass over the nested sequence.
    if let Some(ItemKind::Sequence(nested)) = project.item(item.item).map(|p| &p.kind)
        && let Some(angle) = item.multicam_angle(nested)
        && !(opts.effects && item.has_standard_effects())
        && (nested.settings.width, nested.settings.height) == (seq.settings.width, seq.settings.height)
        && (seq.settings.color.is_plain() || nested.settings.color == seq.settings.color)
        && near_identity(&motion_matrix(seq, item, (nested.settings.width, nested.settings.height), mt))
        && let Some(tr) = nested.angle_video_track_index(angle).and_then(|i| nested.video_tracks.get(i))
        && !tr.transitions.iter().any(|x| x.range().contains(ft))
        && tr.item_at(ft).is_none_or(|i| crate::opacity_blend(i, i.effect_time_at(ft)).1 != Blend::Dissolve)
    {
        // Inside the nested sequence the angle's clip is composited onto an empty canvas, where
        // every mode but Dissolve is Normal; the multicam clip's own mode then applies to it.
        if let Some(inner) = tr.item_at(ft).filter(|i| i.enabled) {
            push_item(project, nested, inner, ft, opts, sources, extra_opacity * op, Some(bl), out);
        }
        return;
    }
    // Graphic clips without standard effects: the layers are rasterised (cached) into one tight
    // image the GPU places as a layer.
    if direct_graphic(project, item, t, opts) {
        let Some(size) = crate::source_size(project, item.item) else { return };
        let (w, h) = output_size(seq, opts.scale);
        let m = Affine::scale(opts.scale as f64, opts.scale as f64).then_apply(&motion_matrix(seq, item, size, mt));
        let media = crate::media_layer_frames(project, sources, &seq.settings.color);
        if let Some((img, x, y)) = crate::graphic_clip::render_graphic_tight_with(item, mt, size, &m, w, h, &media) {
            out.push(PlanLayer::new(cpu_frame(img), Affine::translate(x as f64, y as f64), op * extra_opacity, bl));
        }
        return;
    }
    if let Some(chain) = gpu_chain(project, item, opts) {
        let Some(src) = sources.source(item.item) else { return };
        let Some(size) = crate::layer_size(project, seq, item.item) else { return };
        let motion = motion_matrix(seq, item, size, mt);
        let lin = ((motion.a * motion.a + motion.b * motion.b).sqrt()).max((motion.c * motion.c + motion.d * motion.d).sqrt());
        let want = (lin * opts.scale as f64).clamp(1.0 / 64.0, 1.0) as f32;
        let deinterlace = crate::colorman::deinterlace_of(project, item.item);
        let Ok(frame) = crate::clip_frame(&*src, FrameRequest { time: crate::held_in_media(src.info(), ft), scale: want }, seq, deinterlace) else { return };
        // log / HDR / wide-gamut media carries its input transform, which the GPU runs per
        // pixel; blended in-between frames (Frame Blending / Optical Flow on speed-changed
        // clips) and Interpret Footage alpha overrides are rendered on the CPU (below)
        let color = LayerColor::of(project, item.item, &frame, &seq.settings.color);
        let interpolated = crate::interpolation_blend(item, t, src.info().frame_rate());
        // Y'CbCr frames with an alpha plane (ProRes 4444, alpha AV1/HEVC): the GPU's planar
        // upload has no alpha plane and would draw them opaque, so they are rendered on the CPU
        // too (regression: a ProRes 4444 lower third covered the whole picture in GPU exports)
        let yuv_alpha = matches!(&frame.data, assembly_frame::PixelData::Yuv8 { alpha: Some(_), .. } | assembly_frame::PixelData::Yuv16 { alpha: Some(_), .. });
        let decodes_plain =
            !yuv_alpha && crate::colorman::alpha_of(project, item.item) == (false, false) && crate::par_stretch(project, seq, item.item).is_none();
        let plain = decodes_plain && interpolated.is_none();
        let flicker = crate::anti_flicker_op(crate::anti_flicker(item, mt));
        let masked = has_masks(item, &chain);
        // Frame Blending as two plain layers: default-decoded media in a plain (linear, SDR)
        // sequence only, where the two-layer lerp is the CPU's
        if decodes_plain
            && color.is_none()
            && !crate::plan_color::needs_managed_plan(seq)
            && chain.is_empty()
            && flicker.is_none()
            && !masked
            && bl == Blend::Normal
            && let Some((next, wgt)) = interpolated
        {
            let next = crate::clip_frame(&*src, FrameRequest { time: crate::held_in_media(src.info(), next), scale: want }, seq, deinterlace).ok();
            if let Some(pair) = frame_blend_layers(size, &motion, opts, want, frame.clone(), next, wgt, op * extra_opacity) {
                out.extend(pair);
                return;
            }
        }
        if plain && (!chain.is_empty() || flicker.is_some() || masked) {
            // GPU effect stage: the working image the CPU would decode (`base_layer`), the
            // effects evaluated for it, placed as `item_layer` places it
            let mut n = crate::decimation(frame.width as f32, size.0 as f32 * want);
            let placed = Affine::scale(opts.scale as f64, opts.scale as f64).then_apply(&motion);
            let extra = if flicker.is_none() && !masked && covers_output(&placed, size, output_size(seq, opts.scale)) {
                heavy_blur_decimation(project, &chain, mt, &item.name, (t - item.start).seconds(), seq, frame.width as usize / n, size.0)
            } else {
                1
            };
            n = n.saturating_mul(extra);
            let (lw, lh) = ((frame.width as usize / n).max(1), (frame.height as usize / n).max(1));
            let px_scale = lw as f32 / size.0.max(1) as f32;
            let tc = "";
            let cx = crate::effects::FxCtx {
                t: mt,
                px_scale,
                seconds: (t - item.start).seconds(),
                timecode: tc,
                clip_name: &item.name,
                project: Some(project),
                env: None,
                working: seq.settings.color.working,
                unclamped: seq.settings.unclamped_sdr,
            };
            let ops: Option<Vec<FxOp>> = chain
                .iter()
                .map(|e| FxOp::eval(e, &cx, lw, lh).map(|op| crate::mask::masked_op(op, e, mt, px_scale)).filter(FxOp::gpu_ok))
                .chain(masks_op(item, mt, px_scale))
                .chain(flicker.clone().map(Some))
                .collect();
            if let Some(ops) = ops {
                let mut m = Affine::scale(opts.scale as f64, opts.scale as f64)
                    .then_apply(&motion)
                    .then_apply(&Affine::scale(1.0 / px_scale as f64, 1.0 / px_scale as f64));
                if extra > 1 {
                    // Magnified, the working image's outermost half pixel fades to transparent
                    // over a few output pixels, which a frame-filling layer shows as dark rows
                    // at the frame's edges. Grow it by one working pixel each side (a ~0.5 %
                    // larger, already featureless picture) so that fade falls outside the frame.
                    let (cx, cy) = (lw as f64 / 2.0, lh as f64 / 2.0);
                    let grow = Affine::translate(cx, cy)
                        .then_apply(&Affine::scale((lw + 2) as f64 / lw as f64, (lh + 2) as f64 / lh as f64))
                        .then_apply(&Affine::translate(-cx, -cy));
                    m = m.then_apply(&grow);
                }
                let fx = LayerFx { size: (lw as u32, lh as u32), decimation: n as u32, ops, unclamped: seq.settings.unclamped_sdr, backdrop: false };
                out.push(PlanLayer { fx: Some(Arc::new(fx)), color, ..PlanLayer::new(frame, m, op * extra_opacity, bl) });
                return;
            }
        } else if plain {
            // Draft playback at reduced resolution: hand over planes box-filtered to the size
            // drawn instead of the full picture (a quarter at 1/2, a sixteenth at 1/4 of the
            // upload and sampling). The mean is taken over Y'CbCr codes, not linear light as
            // the shader's supersampling does, so this stays limited to the opt-in draft mode.
            let n = if assembly_media::cancel::draft() { crate::decimation(frame.width as f32, size.0 as f32 * want) } else { 1 };
            let frame = match frame.box_decimated(n) {
                Some(small) => Arc::new(small),
                None => frame,
            };
            let px_scale = frame.width as f64 / size.0.max(1) as f64;
            let m = Affine::scale(opts.scale as f64, opts.scale as f64).then_apply(&motion).then_apply(&Affine::scale(1.0 / px_scale, 1.0 / px_scale));
            out.push(PlanLayer { color, ..PlanLayer::new(frame, m, op * extra_opacity, bl) });
            return;
        }
    }
    if push_nested(project, seq, item, t, opts, sources, op * extra_opacity, bl, out) {
        return;
    }
    // CPU-rendered layer (standard effects): drawn by the GPU as a pre-rendered canvas image.
    let tc = assembly_time::format_time(t, seq.settings.frame_rate, seq.settings.drop_frame, assembly_time::TimeDisplay::Timecode, 48_000);
    let key = static_layer_key(project, seq, item, opts);
    if let Some((frame, op2)) = key.as_deref().and_then(static_layer_get) {
        out.push(PlanLayer::new(frame, Affine::IDENTITY, op2 * extra_opacity, bl));
        return;
    }
    if let Some((img, op2, _)) = crate::item_layer(project, seq, item, t, opts, sources, &tc) {
        let frame = cpu_frame(img);
        if let Some(key) = key {
            static_layer_put(key, frame.clone(), op2);
        }
        out.push(PlanLayer::new(frame, Affine::IDENTITY, op2 * extra_opacity, bl));
    }
}

/// Whether the GPU effect stage of `item` carries masks: on an effect of `chain` or the Opacity
/// effect's (heavy-blur preview decimation is then off: it would soften the mask edges).
fn has_masks(item: &TrackItem, chain: &[&assembly_project::EffectInstance]) -> bool {
    item.has_opacity_masks() || chain.iter().any(|e| e.masks.iter().any(|m| m.mode != assembly_project::MaskMode::None))
}

/// The op of `item`'s opacity masks for the GPU effect stage (after the effects, before
/// anti-flicker, as `item_layer` applies them), if it has any: `Some(None)` when the stage can't
/// run them (the layer is then rendered on the CPU).
fn masks_op(item: &TrackItem, mt: Tick, px_scale: f32) -> Option<Option<FxOp>> {
    crate::mask::opacity_masks_op(item, mt, px_scale).map(|op| op.gpu_ok().then_some(op))
}

/// Frame Blending / Optical Flow (`base_layer`'s `lerp(a, b, wgt)` of two decoded frames) as two
/// plain layers, for opaque (Y'CbCr) frames composited Normal at `opacity`: A at
/// `opacity·(1−wgt)/(1−opacity·wgt)`, then B over it at `opacity·wgt`, which is exactly
/// `lerp(A, B, wgt)` placed at `opacity` over what is under them (the coefficients of A, B and
/// the backdrop match; only the antialiased quad outline differs). None (the CPU blends):
/// frames with alpha. A second frame of another size shows A alone, as on the CPU.
#[allow(clippy::too_many_arguments)]
fn frame_blend_layers(
    size: (u32, u32),
    motion: &Affine,
    opts: RenderOptions,
    want: f32,
    a: Arc<VideoFrame>,
    b: Option<Arc<VideoFrame>>,
    wgt: f32,
    opacity: f32,
) -> Option<Vec<PlanLayer>> {
    use assembly_frame::PixelData;
    // (zero-copy hardware pictures are alpha-less Y'CbCr too)
    let opaque = |f: &VideoFrame| matches!(f.data, PixelData::Yuv8 { alpha: None, .. } | PixelData::Yuv16 { alpha: None, .. } | PixelData::Native(_));
    if gpucompose_off() || !opaque(&a) || !wgt.is_finite() || b.as_ref().is_some_and(|b| !opaque(b)) {
        return None;
    }
    let b = b.filter(|b| (b.width, b.height) == (a.width, a.height));
    // (draft playback hands over decimated planes, as for a plain layer)
    let n = if assembly_media::cancel::draft() { crate::decimation(a.width as f32, size.0 as f32 * want) } else { 1 };
    let small = |f: Arc<VideoFrame>| f.box_decimated(n).map_or(f, Arc::new);
    let a = small(a);
    let px_scale = a.width as f64 / size.0.max(1) as f64;
    let m = Affine::scale(opts.scale as f64, opts.scale as f64).then_apply(motion).then_apply(&Affine::scale(1.0 / px_scale, 1.0 / px_scale));
    let Some(b) = b else { return Some(vec![PlanLayer::new(a, m, opacity, Blend::Normal)]) };
    let wgt = wgt.clamp(0.0, 1.0);
    let k = opacity * wgt;
    let ka = if k >= 1.0 { 0.0 } else { opacity * (1.0 - wgt) / (1.0 - k) };
    Some(vec![PlanLayer::new(a, m, ka, Blend::Normal), PlanLayer::new(small(b), m, k, Blend::Normal)])
}

/// A cross dissolve (or Morph Transition) track: the CPU mixes the two sides linearly, A·(1−p) + B·p.
/// Drawn as plain layers — A at full, B over it at p — that is the same only where B is opaque
/// (over: B·p + A·(1 − p·B.alpha)); otherwise (a semi-transparent, effected, moved or keyed
/// incoming clip) the GPU mixes the two sides as a [`LayerMix`]. A missing side is a fade, exact
/// as layers. False (nothing pushed): Composite in Linear Color off with such an incoming side —
/// the CPU mixes the sides in display values, which the linear-light mix stage does not; the
/// caller renders the track on the CPU.
#[allow(clippy::too_many_arguments)]
fn push_cross_dissolve(
    project: &Project,
    seq: &Sequence,
    (a, b): (Option<&TrackItem>, Option<&TrackItem>),
    effect: &assembly_project::EffectInstance,
    p: f32,
    t: Tick,
    opts: RenderOptions,
    sources: &dyn SourceProvider,
    out: &mut Vec<PlanLayer>,
) -> bool {
    let side = |it: Option<&TrackItem>| {
        let mut v = Vec::new();
        if let Some(it) = it {
            push_item(project, seq, it, t, opts, sources, 1.0, Some(Blend::Normal), &mut v);
        }
        v
    };
    let (mut la, mut lb) = (side(a), side(b));
    let (w, h) = output_size(seq, opts.scale);
    if a.is_some() && b.is_some() && !opaque_cover(&lb, (w, h)) {
        if !crate::composite_linear(seq) {
            return false;
        }
        if let Some(gpu) = crate::transitions::gpu_mix(effect, p, w, h, opts.scale) {
            let mix = LayerMix { size: (w as u32, h as u32), a: la, b: lb, effect: effect.clone(), p, scale: opts.scale, gpu };
            let frame = Arc::new(VideoFrame::rgba_f32(1, 1, vec![0.0; 4]));
            out.push(PlanLayer { mix: Some(Arc::new(mix)), ..PlanLayer::new(frame, Affine::IDENTITY, 1.0, Blend::Normal) });
            return true;
        }
    }
    let ka = if b.is_none() { 1.0 - p } else { 1.0 };
    la.iter_mut().for_each(|l| l.opacity *= ka);
    lb.iter_mut().for_each(|l| l.opacity *= p);
    out.extend(la);
    out.extend(lb);
    true
}

/// Whether `layers` certainly paint every pixel of a `size` output fully opaque: one layer at full
/// opacity, Normal, without effects or a mix, an alpha-less Y'CbCr frame, placed unrotated over
/// the whole output.
fn opaque_cover(layers: &[PlanLayer], size: (usize, usize)) -> bool {
    let [l] = layers else { return false };
    let opaque = match &l.frame.data {
        assembly_frame::PixelData::Yuv8 { alpha, .. } => alpha.is_none(),
        assembly_frame::PixelData::Yuv16 { alpha, .. } => alpha.is_none(),
        assembly_frame::PixelData::Native(_) => true,
        _ => false,
    };
    opaque && l.opacity >= 1.0 && l.blend == Blend::Normal && l.fx.is_none() && l.mix.is_none() && covers_output(&l.matrix, l.size(), size)
}

/// A nested sequence clip (or a multi-camera clip the shortcut in [`push_item`] can't draw) as GPU
/// layers: the nested sequence — for a multi-camera clip only its angle's track — is planned
/// recursively at the size `base_layer` renders it (its own frame size × the clip's on-screen
/// scale), drawn by the GPU into an offscreen canvas (a [`LayerMix`] at p = 0 with nothing on
/// B), then the clip's standard effects run on that canvas ([`LayerFx`], when every one has a GPU
/// implementation) and it is placed with the clip's Motion, opacity and blend mode, as
/// `item_layer` does with the CPU picture. False: the clip is rendered on the CPU (opacity masks,
/// effects without a GPU implementation, an angle track inside a transition or showing an
/// adjustment layer).
#[allow(clippy::too_many_arguments)]
fn push_nested(
    project: &Project,
    seq: &Sequence,
    item: &TrackItem,
    t: Tick,
    opts: RenderOptions,
    sources: &dyn SourceProvider,
    opacity: f32,
    blend: Blend,
    out: &mut Vec<PlanLayer>,
) -> bool {
    let Some(ItemKind::Sequence(nested)) = project.item(item.item).map(|p| &p.kind) else { return false };
    let mt = item.effect_time_at(t);
    let Some(chain) = nested_chain(item, opts) else { return false };
    let Some(size) = crate::layer_size(project, seq, item.item) else { return false };
    let motion = motion_matrix(seq, item, size, mt);
    let lin = ((motion.a * motion.a + motion.b * motion.b).sqrt()).max((motion.c * motion.c + motion.d * motion.d).sqrt());
    let want = (lin * opts.scale as f64).clamp(1.0 / 64.0, 1.0) as f32;
    let captions = crate::nest_shows_captions(seq, item, nested, opts);
    let sub = RenderOptions { scale: want, effects: opts.effects, depth: opts.depth + 1, captions, working_output: true };
    let ft = crate::shown_time(item, t);
    let (nw, nh) = output_size(nested, want);
    let px_scale = nw as f32 / size.0.max(1) as f32;
    // the clip's effects on the nested picture, evaluated as `item_layer` evaluates them
    let cx = crate::effects::FxCtx {
        t: mt,
        px_scale,
        seconds: (t - item.start).seconds(),
        timecode: "",
        clip_name: &item.name,
        project: Some(project),
        env: None,
        working: seq.settings.color.working,
        unclamped: seq.settings.unclamped_sdr,
    };
    let flicker = crate::anti_flicker_op(crate::anti_flicker(item, mt));
    let ops: Option<Vec<FxOp>> = chain.iter().map(|e| FxOp::eval(e, &cx, nw, nh).filter(FxOp::gpu_ok)).chain(flicker.map(Some)).collect();
    let Some(ops) = ops else { return false };
    let fx = (!ops.is_empty())
        .then(|| Arc::new(LayerFx { size: (nw as u32, nh as u32), decimation: 1, ops, unclamped: seq.settings.unclamped_sdr, backdrop: false }));
    let layers = match item.multicam_angle(nested) {
        Some(angle) => {
            // `render_seq_tracks(.., Some(track))`: the angle's track alone (even with its output
            // off), composited over transparency
            if !nested.settings.color.is_plain() || !crate::composite_linear(nested) || sub.depth > 8 {
                return false;
            }
            let Some(tr) = nested.angle_video_track_index(angle).and_then(|i| nested.video_tracks.get(i)) else { return true };
            if tr.transitions.iter().any(|x| x.range().contains(ft)) {
                return false;
            }
            let mut layers = Vec::new();
            if let Some(inner) = tr.item_at(ft).filter(|i| i.enabled) {
                if project.item(inner.item).is_some_and(|p| matches!(p.kind, ItemKind::AdjustmentLayer { .. })) {
                    return false;
                }
                push_item(project, nested, inner, ft, sub, sources, 1.0, None, &mut layers);
            }
            layers
        }
        None => {
            // (the CPU draws nothing below eight levels of nesting)
            if sub.depth > 8 {
                return true;
            }
            match plan_frame_inner(project, item.item, ft, sub, sources, &mut Vec::new()) {
                FramePlan::Layers { layers, .. } => layers,
                // (HDR / wide-gamut / gamma-compositing nested sequences and adjustment layers:
                // the nested picture comes from the CPU; its effects and placement stay on the GPU)
                other => vec![PlanLayer::new(cpu_frame(execute_cpu(&other)), Affine::IDENTITY, 1.0, Blend::Normal)],
            }
        }
    };
    let m = Affine::scale(opts.scale as f64, opts.scale as f64).then_apply(&motion).then_apply(&Affine::scale(1.0 / px_scale as f64, 1.0 / px_scale as f64));
    let p = 0.0;
    let Some(effect) = assembly_project::find_effect("cross_dissolve").map(|d| d.instance()) else { return false };
    let Some(gpu) = crate::transitions::gpu_mix(&effect, p, nw, nh, want) else { return false };
    let mix = LayerMix { size: (nw as u32, nh as u32), a: layers, b: Vec::new(), effect, p, scale: want, gpu };
    let frame = Arc::new(VideoFrame::rgba_f32(1, 1, vec![0.0; 4]));
    out.push(PlanLayer { mix: Some(Arc::new(mix)), fx, ..PlanLayer::new(frame, m, opacity, blend) });
    true
}

/// The standard effects of a nested sequence clip if the GPU can run them on its picture (no
/// opacity masks; every enabled standard effect unmasked and with a GPU implementation; empty
/// with effects off), as [`gpu_chain`] does for media clips.
fn nested_chain(item: &TrackItem, opts: RenderOptions) -> Option<Vec<&assembly_project::EffectInstance>> {
    if item.has_opacity_masks() {
        return None;
    }
    if !opts.effects {
        return Some(Vec::new());
    }
    let mut chain = Vec::new();
    for e in item.effects.iter().filter(|e| e.enabled && e.def().is_some_and(|d| !d.intrinsic) && !assembly_project::graphic::is_layer(e)) {
        if e.masks.iter().any(|m| m.mode != assembly_project::MaskMode::None) || !crate::gpufx::GPU_EFFECTS.contains(&e.effect.as_str()) {
            return None;
        }
        chain.push(e);
    }
    Some(chain)
}

/// The smallest box radius (working-image pixels, about the Gaussian's sigma) a heavy blur keeps
/// once its working image is decimated further ([`heavy_blur_decimation`]).
pub const BLUR_MIN_RADIUS: u32 = 16;

/// Preview only (plans are never exported): extra decimation (1, 2 or 4) of the working image of a
/// layer that fills the frame ([`covers_output`]) and whose effects are only Gaussian Blurs, so
/// heavy that every box radius stays at least [`BLUR_MIN_RADIUS`] pixels at the smaller size. A blurred background of a vertical short
/// (blurriness 80 on a 4K frame) otherwise runs its box passes over a full 4K float image every
/// frame; at half the size it costs a quarter, and the result differs from the full-size blur by
/// at most two 8-bit levels, p99 one (`heavy_blur_preview_matches_the_full_size_blur`; a quarter
/// size measured p99 2 / max 4 for little more speed): the picture has no finer detail anyway.
#[allow(clippy::too_many_arguments)]
fn heavy_blur_decimation(
    project: &Project,
    chain: &[&assembly_project::EffectInstance],
    mt: Tick,
    name: &str,
    seconds: f64,
    seq: &Sequence,
    lw: usize,
    src_w: u32,
) -> usize {
    if chain.is_empty() || !chain.iter().all(|e| matches!(e.effect.as_str(), "gaussian_blur" | "gaussian_blur_legacy")) {
        return 1;
    }
    let px_scale = lw as f32 / src_w.max(1) as f32;
    let cx = crate::effects::FxCtx {
        t: mt,
        px_scale,
        seconds,
        timecode: "",
        clip_name: name,
        project: Some(project),
        env: None,
        working: seq.settings.color.working,
        unclamped: seq.settings.unclamped_sdr,
    };
    // the smallest box radius of any blur (a blur along one axis only keeps its full size)
    let mut min_r = u32::MAX;
    for e in chain {
        match FxOp::eval(e, &cx, lw, lw) {
            Some(FxOp::Gaussian { rx, ry, .. }) if !rx.is_empty() && !ry.is_empty() => min_r = rx.iter().chain(&ry).fold(min_r, |m, r| m.min(*r)),
            _ => return 1,
        }
    }
    let mut k = 1;
    while k < 4 && min_r / (2 * k as u32) >= BLUR_MIN_RADIUS && lw / (2 * k) >= 64 {
        k *= 2;
    }
    k
}

/// Whether `placed` (source pixels → output pixels, unrotated) draws a `size` picture over the
/// whole `out` frame.
fn covers_output(placed: &Affine, size: (u32, u32), out: (usize, usize)) -> bool {
    if placed.b.abs() > 1e-9 || placed.c.abs() > 1e-9 {
        return false;
    }
    let (p, q) = (placed.apply(assembly_geom::Vec2::new(0.0, 0.0)), placed.apply(assembly_geom::Vec2::new(size.0 as f64, size.1 as f64)));
    let eps = 1e-3;
    p.x.min(q.x) <= eps && p.y.min(q.y) <= eps && p.x.max(q.x) >= out.0 as f64 - eps && p.y.max(q.y) >= out.1 as f64 - eps
}

/// The caption overlay of `track` at `t` as a layer frame. A still caption's picture depends only
/// on the caption, the track style and the frame size, not on the time: the last few are kept, so
/// playing through a caption lays its text out once and hands the GPU the same frame (no
/// conversion, no upload) instead of rendering it again every frame. A moving caption (lit words,
/// animated look: [`assembly_captions::burn::moves`]) also keys on its caption-relative time, or,
/// when only its lit word changes, on that word.
/// ponytail: 4 entries keyed by the Debug text of what the picture depends on, linear scan.
fn caption_layer(track: &assembly_project::CaptionTrack, t: Tick, w: usize, h: usize) -> Option<(Arc<VideoFrame>, i32, i32)> {
    static CAPTIONS: std::sync::Mutex<Vec<(String, Arc<VideoFrame>, i32, i32)>> = std::sync::Mutex::new(Vec::new());
    if !track.enabled {
        return None;
    }
    let c = track.caption_at(t)?;
    // A look that only lights words (no animation) draws the same picture for as long as the same
    // word is lit, so it keys on that word: a 2 s caption renders once per word, not every frame.
    let style = c.style.apply(&track.style);
    let at = if !style.animation.is_none() {
        Some(format!("t{:?}", t - c.start))
    } else if style.lights_words() {
        Some(format!("w{:?}", c.active_word(t - c.start)))
    } else {
        None
    };
    let key = format!("{c:?}|{:?}|{w}x{h}|{at:?}", track.style);
    let mut cache = CAPTIONS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(i) = cache.iter().position(|e| e.0 == key) {
        let hit = cache.remove(i);
        let out = (hit.1.clone(), hit.2, hit.3);
        cache.insert(0, hit);
        return Some(out);
    }
    drop(cache);
    let o = assembly_captions::burn::track_overlay(track, t, w, h)?;
    let frame = Arc::new(VideoFrame::rgba_f32(o.w as u32, o.h as u32, o.px));
    let mut cache = CAPTIONS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    cache.insert(0, (key, frame.clone(), o.x, o.y));
    cache.truncate(4);
    Some((frame, o.x, o.y))
}

/// Effects whose pixels depend only on their (unanimated) parameters and the frame size.
const STATIC_EFFECTS: [&str; 5] = ["motion", "opacity", "time_remap", "gradient", "ramp"];

/// A CPU layer that is the same on every frame: a Color Matte whose effects are all in
/// [`STATIC_EFFECTS`], with no keyframes, effect masks, opacity masks or anti-flicker. The key holds
/// everything its pixels depend on (the project item with its colour, size and colour settings,
/// the clip's effects, the sequence settings and the render options), so equal keys give equal
/// pixels.
fn static_layer_key(project: &Project, seq: &Sequence, item: &TrackItem, opts: RenderOptions) -> Option<String> {
    let item = crate::with_master(project, item);
    let pi = project.item(item.item)?;
    let ItemKind::Media(m) = &pi.kind else { return None };
    let assembly_project::MediaRef::Generator(assembly_media::generators::Generator::ColorMatte { .. }) = &m.media else { return None };
    let fixed = item.effects.iter().all(|e| STATIC_EFFECTS.contains(&e.effect.as_str()) && e.masks.is_empty() && e.params.values().all(|p| !p.is_animated()));
    (fixed && !item.has_opacity_masks() && crate::anti_flicker(&item, Tick::ZERO) == 0.0)
        .then(|| format!("{pi:?}|{:?}|{:?}|{opts:?}", item.effects, seq.settings))
}

/// The last few static layers rendered ([`static_layer_key`]), most recent first. Reusing the
/// same frame also lets the GPU compositor keep its texture instead of converting and uploading
/// the layer again (P4 in docs/performance.md).
/// ponytail: 4 entries, linear scan (a 1080p layer is 33 MB); a real LRU if projects need more.
static STATIC_LAYERS: std::sync::Mutex<Vec<(String, Arc<VideoFrame>, f32)>> = std::sync::Mutex::new(Vec::new());
const STATIC_LAYERS_MAX: usize = 4;

fn static_layer_get(key: &str) -> Option<(Arc<VideoFrame>, f32)> {
    let mut cache = STATIC_LAYERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let i = cache.iter().position(|(k, _, _)| k == key)?;
    let hit = cache.remove(i);
    let found = (hit.1.clone(), hit.2);
    cache.insert(0, hit);
    Some(found)
}

fn static_layer_put(key: String, frame: Arc<VideoFrame>, opacity: f32) {
    let mut cache = STATIC_LAYERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    cache.retain(|(k, _, _)| *k != key);
    cache.insert(0, (key, frame, opacity));
    cache.truncate(STATIC_LAYERS_MAX);
}

fn near_identity(m: &Affine) -> bool {
    (m.a - 1.0).abs() < 1e-9 && (m.d - 1.0).abs() < 1e-9 && m.b.abs() < 1e-9 && m.c.abs() < 1e-9 && m.e.abs() < 1e-6 && m.f.abs() < 1e-6
}

/// A layer's working image with its effects applied, on the CPU (the reference for the GPU
/// effect stage).
pub fn effect_image(frame: &VideoFrame, fx: &LayerFx) -> crate::Image {
    effect_image_with(frame, fx, None)
}

/// [`effect_image`] of a colour-managed layer ([`PlanLayer::color`]).
pub fn effect_image_with(frame: &VideoFrame, fx: &LayerFx, color: Option<&LayerColor>) -> crate::Image {
    let n = fx.decimation.max(1) as usize;
    let mut img = match color {
        Some(c) => c.decode(frame, n),
        None => {
            let (w, h, px) = frame.to_linear_f32_decimated(n);
            crate::Image { w, h, px }
        }
    };
    for op in &fx.ops {
        op.apply_with(&mut img, fx.unclamped);
    }
    img
}

/// A transition's (or nested sequence's) picture on the CPU at `mix.size`: both sides executed,
/// mixed, then `fx` (a nested clip's effects) applied. The reference for the GPU mix stage.
pub fn mix_image(mix: &LayerMix, fx: Option<&LayerFx>) -> crate::Image {
    let side = |layers: &[PlanLayer]| execute_cpu(&FramePlan::Layers { width: mix.size.0 as usize, height: mix.size.1 as usize, layers: layers.to_vec() });
    let mut img = crate::transitions::apply_scaled(&mix.effect, &side(&mix.a), &side(&mix.b), mix.p, mix.scale);
    if let Some(fx) = fx {
        for op in &fx.ops {
            op.apply_with(&mut img, fx.unclamped);
        }
    }
    img
}

/// Execute a plan on the CPU (reference for the GPU compositor).
pub fn execute_cpu(plan: &FramePlan) -> crate::Image {
    match plan {
        FramePlan::Image(img) => img.clone(),
        FramePlan::Managed(m) => crate::plan_color::execute_managed(m),
        FramePlan::Layers { width, height, layers } => {
            let mut canvas = crate::Image::new(*width, *height);
            for l in layers {
                if let Some(mix) = &l.mix {
                    let img = mix_image(mix, l.fx.as_deref());
                    // (transitions are planned full-frame at the identity; nested sequences are
                    // placed as `item_layer` places their picture)
                    let m = &l.matrix;
                    let identity = (img.w, img.h) == (*width, *height)
                        && (m.a - 1.0).abs() < 1e-9
                        && (m.d - 1.0).abs() < 1e-9
                        && m.b == 0.0
                        && m.c == 0.0
                        && m.e.abs() < 1e-9
                        && m.f.abs() < 1e-9;
                    let placed = if identity { img } else { img.transformed(*width, *height, m) };
                    crate::blend::composite(&mut canvas, &placed, l.opacity, l.blend);
                    continue;
                }
                if let Some(fx) = l.fx.as_ref().filter(|fx| fx.backdrop) {
                    // an adjustment layer: its effects on the canvas so far, drawn over it
                    let mut adjusted = canvas.clone();
                    for op in &fx.ops {
                        op.apply_with(&mut adjusted, fx.unclamped);
                    }
                    crate::blend::composite(&mut canvas, &adjusted, l.opacity, l.blend);
                    continue;
                }
                let src = match (&l.fx, &l.color) {
                    (Some(fx), _) => effect_image_with(&l.frame, fx, l.color.as_deref()),
                    (None, Some(c)) => c.decode(&l.frame, 1),
                    (None, None) => crate::Image { w: l.frame.width as usize, h: l.frame.height as usize, px: l.frame.to_linear_f32() },
                };
                let placed = if l.matrix == Affine::scale(*width as f64, *height as f64) && src.w == 1 && src.h == 1 {
                    crate::Image::filled(*width, *height, src.get(0, 0))
                } else {
                    src.transformed(*width, *height, &l.matrix)
                };
                crate::blend::composite(&mut canvas, &placed, l.opacity, l.blend);
            }
            canvas
        }
    }
}

#[cfg(test)]
mod graphic_drag_tests {
    use super::*;
    use assembly_geom::Vec2;
    use assembly_project::{Label, ParamValue, SequenceSettings, TrackKind, graphic};
    use assembly_time::{FrameRate, TimeRange};

    fn fixture() -> (Project, ItemId, ClipId, ClipId) {
        let mut project = Project::new("drag");
        let rate = FrameRate::FPS_30;
        let seq = project.new_sequence("s", SequenceSettings { width: 160, height: 90, frame_rate: rate, ..Default::default() }, 2, 0, None);
        let graphic = project.add_item("g", Label::Rose, ItemKind::Graphic { width: 160, height: 90, rate }, None);
        let mut ids = Vec::new();
        for track in 0..2 {
            let mut item = project.make_track_item(graphic, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, rate.tick_of(60)), rate).unwrap();
            item.effects.push(graphic::new_shape_layer(track, Vec2::new(45.0 + track as f64 * 40.0, 40.0), Vec2::new(35.0, 25.0), vec![]));
            ids.push(item.id);
            project.sequence_mut(seq).unwrap().video_tracks[track as usize].items.push(item);
        }
        (project, seq, ids[0], ids[1])
    }

    #[test]
    fn native_graphic_refresh_preserves_order_pixels_and_unchanged_layer_identity() {
        let (mut project, seq, target, _) = fixture();
        let opts = RenderOptions::default();
        let (base, slots) = plan_frame_with_graphics(&project, seq, Tick::ZERO, opts, &|_| None);
        let original = execute_cpu(&base).to_rgba8();
        let item = project.sequence_mut(seq).unwrap().find_item_mut(target).unwrap().1;
        let effect = item.effects.iter_mut().find(|e| graphic::is_layer(e)).unwrap();
        effect.params.get_mut("position").unwrap().value = ParamValue::Vec2(Vec2::new(84.0, 42.0));
        let updated = refresh_graphic(&project, seq, Tick::ZERO, opts, target, &base, &slots).unwrap();
        let exact = plan_frame(&project, seq, Tick::ZERO, opts, &|_| None);
        assert_ne!(execute_cpu(&updated).to_rgba8(), original);
        assert_eq!(execute_cpu(&updated).to_rgba8(), execute_cpu(&exact).to_rgba8(), "other artwork still overlaps at its original stack position");
        let (FramePlan::Layers { layers: old, .. }, FramePlan::Layers { layers: new, .. }) = (&base, &updated) else { panic!("layer plans") };
        assert!(Arc::ptr_eq(&old[1].frame, &new[1].frame));
        assert!(!Arc::ptr_eq(&old[0].frame, &new[0].frame));
        assert!(refresh_graphic(&project, seq, Tick::ZERO, RenderOptions { scale: 0.5, ..opts }, target, &base, &slots).is_none());
    }

    #[test]
    fn track_input_effects_decline_cached_graphic_refresh() {
        for effect in ["track_matte", "compound_blur", "gradient_wipe"] {
            let (mut project, seq, target, other) = fixture();
            project.sequence_mut(seq).unwrap().find_item_mut(other).unwrap().1.effects.push(assembly_project::find_effect(effect).unwrap().instance());
            let (base, slots) = plan_frame_with_graphics(&project, seq, Tick::ZERO, RenderOptions::default(), &|_| None);
            assert!(slots.is_empty(), "{effect} can read the original graphic from another track");
            assert!(refresh_graphic(&project, seq, Tick::ZERO, RenderOptions::default(), target, &base, &slots).is_none());
        }
    }
}

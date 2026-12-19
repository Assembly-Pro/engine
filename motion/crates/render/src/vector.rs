//! Text and shape layers drawn straight at their output transform, as geometry for a GPU
//! rasteriser: the line segments, colours and pixel rectangles the CPU's direct path
//! ([`Renderer::direct_buf`]: `shapes::render_px` / `text::render_px`) rasterises, so a
//! compositor can compute the same exact-area coverage per pixel (to float rounding) instead of
//! having the CPU paint, quantise and upload a buffer every frame.
//!
//! Only the common case is described; anything else is `None` and renders on the CPU path:
//! solid fills and strokes in Normal mode (no gradients, no blending groups), text without
//! per-character blur in Normal mode, no masks, no colour conversions of authored colours or into
//! a linear blending space.

use assembly_motion_geom::{Mat3, vec2};
use assembly_motion_project::Layer;

use crate::{EvalCtx, Renderer};

/// Text smoothing's exponent: coverage `c` of a [`VectorDraw::text`] draw becomes `c^γ`.
pub const TEXT_EDGE_GAMMA: f32 = crate::text::TEXT_EDGE_GAMMA;

/// One paint of a [`VectorLayer`]: coverage of its segments (non-zero or even-odd), inside its
/// pixel rectangle, painted over what the earlier draws left (Normal mode).
#[derive(Clone, Debug, PartialEq)]
pub struct VectorDraw {
    /// Straight colour (alpha included).
    pub color: [f32; 4],
    /// Multiplies the colour's alpha.
    pub opacity: f32,
    /// Pixel rectangle in the layer buffer (x0, y0, width, height); segments are relative to
    /// its top-left corner.
    pub rect: [u32; 4],
    pub even_odd: bool,
    /// Text smoothing (`text::text_smoothing`) applies to the coverage.
    pub text: bool,
    /// The draw's segments in [`VectorLayer::segments`].
    pub segments: std::ops::Range<usize>,
}

/// A direct text/shape layer's buffer as geometry: pixel (0, 0) of the `size` buffer is output
/// pixel `-offset` (whole pixels), as for the CPU's buffer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VectorLayer {
    pub offset: [f64; 2],
    pub size: (u32, u32),
    pub draws: Vec<VectorDraw>,
    /// Line segments (x0, y0, x1, y1), relative to their draw's rectangle.
    pub segments: Vec<[f32; 4]>,
    /// The buffer is clamped and quantised to this many levels (8/16 bpc).
    pub levels: Option<f32>,
}

impl VectorLayer {
    /// Add a draw of the segments `segs` produces (device space of the buffer) inside `rect`.
    pub(crate) fn draw(
        &mut self,
        color: [f32; 4],
        opacity: f32,
        rect: [u32; 4],
        even_odd: bool,
        text: bool,
        segs: impl FnOnce(&Mat3, &mut dyn FnMut(kurbo::Point, kurbo::Point)),
    ) {
        let start = self.segments.len();
        let sub = Mat3::translate(vec2(-(rect[0] as f64), -(rect[1] as f64)));
        let out = &mut self.segments;
        segs(&sub, &mut |a, b| out.push([a.x as f32, a.y as f32, b.x as f32, b.y as f32]));
        self.draws.push(VectorDraw { color, opacity, rect, even_odd, text, segments: start..self.segments.len() });
    }
}

impl<'a> Renderer<'a> {
    /// The cache key of a text/shape layer a GPU compositor may rasterise itself
    /// ([`Renderer::vector_layer`]): `Some(key)` when it is drawn straight at its output transform
    /// without masks or colour conversions, `None` otherwise (draw it through
    /// [`Renderer::styled_layer`]). The key covers everything the layer's pixels depend on but its
    /// opacity and blend mode, like the CPU's buffer key.
    pub fn vector_key(&self, ctx: &EvalCtx, layer: &Layer) -> Option<u64> {
        let m = self.vector_matrix(ctx, layer)?;
        let clip = self.frame_clip(ctx);
        let k = crate::cache::layer_key(ctx, layer, self.opts.scale, self.opts.draft, false)?;
        let k = crate::cache::derive(k, u64::from(self.pipe.levels.unwrap_or(0.0).to_bits()));
        Some(m.0.iter().flatten().chain(&clip).fold(crate::cache::derive(k, 0x7ec7), |k, v| crate::cache::derive(k, v.to_bits())))
    }

    /// The layer as geometry for a GPU rasteriser (see the module docs); `None` when it has
    /// something the description does not cover (render it through [`Renderer::styled_layer`]).
    pub fn vector_layer(&self, ctx: &EvalCtx, layer: &Layer) -> Option<VectorLayer> {
        let m = self.vector_matrix(ctx, layer)?;
        let clip = self.frame_clip(ctx);
        let mut v = match &layer.source {
            assembly_motion_project::LayerSource::Text => crate::text::vector_px(ctx, layer, &m, clip)?,
            _ => crate::shapes::vector_px(ctx, layer, layer.props.sub("contents")?, &m, clip)?,
        };
        v.levels = self.pipe.levels;
        Some(v)
    }

    fn vector_matrix(&self, ctx: &EvalCtx, layer: &Layer) -> Option<Mat3> {
        let masked = layer.props.sub("masks").is_some_and(|m| !m.children.is_empty());
        if masked || self.pipe.authored_in().is_some() || self.pipe.to_blend().is_some() {
            return None;
        }
        self.direct(ctx, layer)
    }
}

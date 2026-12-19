//! A plain-data description of an [`InputTransform`] for GPU shaders (`assembly-gpu`'s colour
//! input stage). Every stage of [`InputTransform::apply`] is described here with the same tables
//! the CPU samples, so a shader that interpolates them the same way reproduces the CPU maths.

use super::{DecodeTable, InputTransform, SdrMatch, ToneMap};

/// A [`ToneMap`]: `gain(nits)` = `dst / nits` at or above `src_peak_nits`, else
/// `table.lookup(pq_inverse_eotf(nits / 10000))`.
#[derive(Clone, Debug)]
pub struct ToneGpu {
    pub src_peak_nits: f32,
    pub dst_peak_nits: f32,
    pub table: DecodeTable,
}

impl ToneGpu {
    fn of(t: &ToneMap) -> Self {
        ToneGpu { src_peak_nits: t.src_peak_nits as f32, dst_peak_nits: t.dst_peak_nits as f32, table: t.table.clone() }
    }
}

/// The macOS-matched HDR → SDR conversion ([`SdrMatch`]).
#[derive(Clone, Debug)]
pub enum SdrGpu {
    /// PQ: ratio from `tone` on BT.2020 luminance, ×(203 / 200), matrix, clip, then `display` per channel.
    Pq { tone: ToneGpu, display: DecodeTable },
    /// HLG: ratio `a^(0.845 − 1)`, `a` = 0.4·max + 0.6·Y, matrix, clip.
    Hlg,
}

/// Every stage of an [`InputTransform`], in its order. `table` maps the signal per channel (not
/// applied to linear float sources); the rest is the per-pixel stage.
#[derive(Clone, Debug)]
pub struct InputGpu {
    pub table: DecodeTable,
    /// Row-major 3×3 into the working primaries (skipped when `identity_matrix`).
    pub matrix: [[f32; 3]; 3],
    pub identity_matrix: bool,
    /// HLG OOTF: luma weights and the scale to working units (γ = 1.2).
    pub hlg: Option<([f32; 3], f32)>,
    pub tone: Option<ToneGpu>,
    /// ACES-style gamut compression (threshold 0.8, limit 1.25, power 1.2).
    pub compress: bool,
    /// Desaturate into gamut with these luma weights.
    pub desaturate: Option<[f32; 3]>,
    /// Replaces the stages after `table` when set, with the source gamut's luma weights.
    pub sdr: Option<(SdrGpu, [f32; 3])>,
    /// Whether anything runs after `table` ([`InputTransform::has_pixel_stage`]).
    pub pixel_stage: bool,
}

impl InputTransform {
    /// This transform as plain data for a shader.
    pub fn gpu(&self) -> InputGpu {
        InputGpu {
            table: self.table.clone(),
            matrix: self.matrix,
            identity_matrix: self.identity_matrix,
            hlg: self.hlg,
            tone: self.tone.as_ref().map(ToneGpu::of),
            compress: self.compress,
            desaturate: self.desaturate,
            sdr: self.sdr_match.as_ref().map(|(m, l)| {
                let m = match m {
                    SdrMatch::Pq { tone, display } => SdrGpu::Pq { tone: ToneGpu::of(tone), display: display.clone() },
                    SdrMatch::Hlg => SdrGpu::Hlg,
                };
                (m, *l)
            }),
            pixel_stage: self.has_pixel_stage(),
        }
    }
}

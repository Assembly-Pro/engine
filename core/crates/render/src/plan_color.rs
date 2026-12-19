//! Frame plans of sequences whose colour settings are not the classic pipeline: HDR or wide-gamut
//! working spaces, and Composite in Linear Color off (EXP-057).
//!
//! Their layers are planned exactly as in a plain sequence (media that needs colour management
//! arrives already converted into the working space), and a [`ManagedPlan`] says what happens
//! around them, as `render_seq_tracks` does on the CPU:
//! 1. the layers composite in the working space's linear light, or — Composite in Linear Color
//!    off — Normal layers mix display-encoded (sRGB curve) colour ([`crate::blend::composite_in`]);
//! 2. the result is converted for the output ([`PlanOutput`]): the SDR monitor transform
//!    ([`crate::colorman::to_display`]), the working space itself, or the encoded export signal;
//! 3. captions ([`ManagedPlan::overlay`]) are composited last, in linear light, after the monitor
//!    transform.
//!
//! [`execute_managed`] is the CPU reference the GPU compositor is tested against.

use assembly_color::{ColorPipeline, OutputTransform};
use assembly_project::Sequence;

use crate::plan::{FramePlan, PlanLayer, execute_cpu};
use crate::{Blend, Image, RenderOptions, blend, colorman};

/// What the compositor hands out after compositing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanOutput {
    /// SDR BT.709 for monitors (tone and gamut mapped from HDR / wide gamut), sRGB-encoded
    /// RGBA8 like a plain plan.
    Display,
    /// Linear light in the working space ([`RenderOptions::working_output`]: HDR exports,
    /// scopes), as floats.
    Working,
    /// The encoded signal of the working space's output colour space (PQ / HLG / BT.709
    /// R'G'B', what an HDR export writes), as floats: the premultiplied colour encoded as over
    /// black (as the exporter does), alpha kept.
    Encoded,
}

/// A frame plan for a non-plain sequence (see the module docs).
#[derive(Clone)]
pub struct ManagedPlan {
    pub width: usize,
    pub height: usize,
    /// The sequence's layers, bottom to top, in the working space.
    pub layers: Vec<PlanLayer>,
    /// The sequence's colour pipeline.
    pub color: ColorPipeline,
    /// Composite in Linear Color ([`crate::composite_linear`]); false: Normal layers mix
    /// display-encoded colour.
    pub linear: bool,
    pub output: PlanOutput,
    /// Caption layers drawn after the output conversion, in linear light.
    pub overlay: Vec<PlanLayer>,
}

impl ManagedPlan {
    /// Every layer, the sequence's then the overlay's (the order of
    /// `assembly_gpu::PreparedPlan` layers).
    pub fn all_layers(&self) -> impl Iterator<Item = &PlanLayer> {
        self.layers.iter().chain(&self.overlay)
    }

    /// Whether the monitor transform (working → SDR BT.709) runs: a Display output of an HDR or
    /// wide-gamut sequence.
    pub fn display_transform(&self) -> bool {
        self.output == PlanOutput::Display && !self.color.is_plain()
    }
}

/// Whether a sequence needs a [`ManagedPlan`].
pub fn needs_managed_plan(seq: &Sequence) -> bool {
    !seq.settings.color.is_plain() || !crate::composite_linear(seq)
}

/// Wrap the planned layers of `seq` (`layers[captions..]` are its caption layers).
pub fn managed(seq: &Sequence, opts: RenderOptions, width: usize, height: usize, mut layers: Vec<PlanLayer>, captions: usize) -> FramePlan {
    let overlay = layers.split_off(captions.min(layers.len()));
    let output = if opts.working_output { PlanOutput::Working } else { PlanOutput::Display };
    FramePlan::Managed(Box::new(ManagedPlan { width, height, layers, color: seq.settings.color, linear: crate::composite_linear(seq), output, overlay }))
}

/// The output transform of an [`PlanOutput::Encoded`] plan.
pub fn encode_transform(color: &ColorPipeline) -> OutputTransform {
    OutputTransform::new(color, color.working.output_space())
}

/// One layer composited alone onto a transparent canvas with Normal (its opacity applied).
fn alone(l: &PlanLayer, w: usize, h: usize) -> Image {
    execute_cpu(&FramePlan::Layers { width: w, height: h, layers: vec![PlanLayer { blend: Blend::Normal, ..l.clone() }] })
}

/// Execute a managed plan on the CPU (the reference for the GPU compositor). Display and Working
/// outputs give linear light (as [`crate::render_sequence`] does); Encoded gives the encoded
/// signal in the colour channels.
pub fn execute_managed(m: &ManagedPlan) -> Image {
    let (w, h) = (m.width, m.height);
    let mut canvas = Image::new(w, h);
    for l in &m.layers {
        if let Some(fx) = l.fx.as_ref().filter(|fx| fx.backdrop) {
            // an adjustment layer: its effects on the (linear) canvas so far, composited in linear
            // light whatever Composite in Linear Color says (`render_seq_tracks`)
            let mut adjusted = canvas.clone();
            for op in &fx.ops {
                op.apply_with(&mut adjusted, fx.unclamped);
            }
            blend::composite(&mut canvas, &adjusted, l.opacity, l.blend);
            continue;
        }
        // compositing a layer that already carries its opacity at 100 % equals compositing the
        // placed picture at its opacity, for every mode
        blend::composite_in(&mut canvas, alone(l, w, h), 1.0, l.blend, m.linear);
    }
    if m.output == PlanOutput::Display {
        colorman::to_display(&mut canvas, &m.color);
    }
    for l in &m.overlay {
        blend::composite(&mut canvas, &alone(l, w, h), 1.0, l.blend);
    }
    if m.output == PlanOutput::Encoded {
        let tf = encode_transform(&m.color);
        for p in canvas.px.chunks_exact_mut(4) {
            let e = tf.encode([p[0], p[1], p[2]]);
            p[..3].copy_from_slice(&e);
        }
    }
    canvas
}

#[cfg(test)]
#[path = "plan_color_tests.rs"]
mod tests;

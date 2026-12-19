//! Colour-managed clips as GPU layers: a plan layer whose source needs more than the default
//! transfer decode ([`crate::colorman::needs_management`]: iPhone HLG, PQ, BT.2020 / Display P3,
//! camera log, Interpret Footage overrides) carries its [`LayerColor`]. The GPU compositor runs
//! the input transform per source pixel (`assembly-gpu`'s colour stage) and composites the
//! result like any linear layer; [`LayerColor::decode`] is the CPU reference
//! ([`crate::colorman::decode`] uses it).

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use assembly_color::{ColorPipeline, InputTransform, Range};
use assembly_frame::{PixelData, VideoFrame};
use assembly_project::{ItemId, Project};

use crate::Image;
use crate::colorman;

/// The input transform of a colour-managed layer's frame.
#[derive(Debug)]
pub struct LayerColor {
    pub transform: Arc<InputTransform>,
    /// Identifies the transform (colour space, range, pipeline, content peak): equal keys, equal
    /// transforms. The GPU caches its tables and converted frames by it.
    pub key: u64,
}

impl LayerColor {
    /// The transform of `frame` of `item` in a sequence with pipeline `pipe`; None when the frame
    /// takes the default decode.
    pub fn of(project: &Project, item: ItemId, frame: &VideoFrame, pipe: &ColorPipeline) -> Option<Arc<Self>> {
        let cs = colorman::source_space(project, item, frame);
        if !colorman::needs_management(pipe, cs, frame) {
            return None;
        }
        // RGB stills/generators carry full-range code values; YUV carries its own range flag
        let range = match frame.data {
            PixelData::Rgba8(_) | PixelData::RgbaF32(_) => Range::Full,
            _ => frame.color.range,
        };
        let peak = colorman::source_peak_nits(project, item);
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (cs, range, *pipe, peak.map(|p| p.round() as u32)).hash(&mut h);
        Some(Arc::new(LayerColor { transform: colorman::input_transform(cs, range, pipe, peak), key: h.finish() }))
    }

    /// `frame` (box-decimated by `n`) in the working space: the table on the signal (float frames
    /// are linear already: only the pixel stage applies), then the pixel stage.
    pub fn decode(&self, frame: &VideoFrame, n: usize) -> Image {
        let t = &self.transform;
        let float_src = matches!(frame.data, PixelData::RgbaF32(_));
        let (w, h, px) = frame.to_linear_f32_decimated_with(n, if float_src { None } else { Some(&t.table) });
        let mut img = Image { w, h, px };
        if t.has_pixel_stage() {
            img.map_rgb(|c, _, _| t.apply(c));
        }
        img
    }
}

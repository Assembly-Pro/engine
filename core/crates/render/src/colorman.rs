//! Colour management in the renderer: source colour space resolution (Interpret Footage override
//! or stream metadata), source → working conversion of decoded frames, and the working → monitor
//! transform. The maths lives in `assembly_color::transform`.
//!
//! A sequence whose pipeline is "plain" (Rec. 709 working space without wide gamut) and media
//! whose metadata says Rec. 709 / sRGB / linear take the original fast path unchanged.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use assembly_color::{ColorPipeline, ColorSpace, InputTransform, OutputTransform, Range};
use assembly_frame::VideoFrame;
use assembly_project::{ItemId, ItemKind, Project};

use crate::Image;

/// The Interpret Footage colour-space override of an item (following subclips to their media).
pub fn override_of(project: &Project, item: ItemId) -> Option<ColorSpace> {
    match &project.item(item)?.kind {
        ItemKind::Media(m) => m.interpret.color_space,
        ItemKind::Subclip { parent, .. } => override_of(project, *parent),
        _ => None,
    }
}

/// Interpret Footage ▸ Alpha Channel (PRJ-032): (Ignore Alpha, Invert Alpha) of an item, following
/// subclips to their media (bounded: subclip chains are hostile input).
/// Pixel aspect ratio of an item (or a subclip's media) when not square: Interpret Footage ▸
/// Pixel Aspect Ratio (media added to a project take their file's there).
pub fn par_of(project: &Project, mut item: ItemId) -> Option<(u32, u32)> {
    for _ in 0..8 {
        match project.item(item).map(|i| &i.kind) {
            Some(ItemKind::Media(m)) => return m.interpret.par.filter(|(n, d)| *n > 0 && *d > 0 && n != d),
            Some(ItemKind::Subclip { parent, .. }) => item = *parent,
            _ => break,
        }
    }
    None
}

/// Whether an item's (or a subclip's media's) interlaced footage is deinterlaced in progressive
/// sequences ([`assembly_project::Interpretation::deinterlace`]).
pub fn deinterlace_of(project: &Project, mut item: ItemId) -> bool {
    for _ in 0..8 {
        match project.item(item).map(|i| &i.kind) {
            Some(ItemKind::Media(m)) => return m.interpret.deinterlace,
            Some(ItemKind::Subclip { parent, .. }) => item = *parent,
            _ => break,
        }
    }
    false
}

pub fn alpha_of(project: &Project, mut item: ItemId) -> (bool, bool) {
    for _ in 0..8 {
        match project.item(item).map(|i| &i.kind) {
            Some(ItemKind::Media(m)) => return (m.interpret.ignore_alpha, m.interpret.invert_alpha),
            Some(ItemKind::Subclip { parent, .. }) => item = *parent,
            _ => break,
        }
    }
    (false, false)
}

/// Apply Ignore / Invert Alpha to a premultiplied working image. Ignore wins over Invert. Colour
/// under fully transparent pixels is unknown after premultiplication, so it reads as black.
pub fn interpret_alpha(img: &mut Image, (ignore, invert): (bool, bool)) {
    if !ignore && !invert {
        return;
    }
    for px in img.px.chunks_exact_mut(4) {
        let a = px[3];
        let k = if a > 0.0 { 1.0 / a } else { 0.0 };
        let na = if ignore { 1.0 } else { 1.0 - a };
        for c in &mut px[..3] {
            *c *= k * na;
        }
        px[3] = na;
    }
}

/// The colour space a frame of `item` is interpreted in.
pub fn source_space(project: &Project, item: ItemId, frame: &VideoFrame) -> ColorSpace {
    override_of(project, item).unwrap_or_else(|| ColorSpace::from_info(&frame.color))
}

/// Whether the frame needs more than the default (transfer-only) decode.
pub fn needs_management(pipe: &ColorPipeline, cs: ColorSpace, frame: &VideoFrame) -> bool {
    let default_decode = cs == ColorSpace::from_info(&frame.color) && matches!(cs, ColorSpace::Rec709 | ColorSpace::Srgb | ColorSpace::Linear709);
    !(pipe.is_plain() && default_decode)
}

type Key = (ColorSpace, Range, ColorPipeline, Option<u32>);

/// The content peak (cd/m²) of an item's HDR metadata (MaxCLL, else the mastering display peak),
/// following subclips to their media. Used as the tone-mapping source peak of PQ media.
pub fn source_peak_nits(project: &Project, item: ItemId) -> Option<f32> {
    match &project.item(item)?.kind {
        ItemKind::Media(m) => m.info.video.as_ref()?.hdr.as_ref()?.peak_nits(),
        ItemKind::Subclip { parent, .. } => source_peak_nits(project, *parent),
        _ => None,
    }
}

/// A cached input transform (`peak_nits`: the PQ content peak from the file's HDR metadata).
pub fn input_transform(cs: ColorSpace, range: Range, pipe: &ColorPipeline, peak_nits: Option<f32>) -> Arc<InputTransform> {
    static C: OnceLock<Mutex<HashMap<Key, Arc<InputTransform>>>> = OnceLock::new();
    let c = C.get_or_init(Default::default);
    let key = (cs, range, *pipe, peak_nits.map(|p| p.round() as u32));
    if let Some(t) = c.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return t.clone();
    }
    let t = Arc::new(InputTransform::new(cs, range, pipe, key.3.map(f64::from)));
    c.lock().unwrap_or_else(|e| e.into_inner()).insert(key, t.clone());
    t
}

/// Decode a frame of `item` (box-decimated by `n`) into the working space of `pipe`.
pub fn decode(project: &Project, item: ItemId, frame: &VideoFrame, n: usize, pipe: &ColorPipeline) -> Image {
    match crate::gpucolor::LayerColor::of(project, item, frame, pipe) {
        Some(c) => c.decode(frame, n),
        None => {
            let (w, h, px) = frame.to_linear_f32_decimated(n);
            Image { w, h, px }
        }
    }
}

/// Working space → monitor (SDR BT.709) for a non-plain pipeline; no-op otherwise.
pub fn to_display(img: &mut Image, pipe: &ColorPipeline) {
    if pipe.is_plain() {
        return;
    }
    let o = display_transform(pipe);
    if o.is_identity() {
        return;
    }
    img.map_rgb(|c, _, _| o.apply(c));
}

pub fn display_transform(pipe: &ColorPipeline) -> Arc<OutputTransform> {
    static C: OnceLock<Mutex<HashMap<ColorPipeline, Arc<OutputTransform>>>> = OnceLock::new();
    let c = C.get_or_init(Default::default);
    c.lock().unwrap_or_else(|e| e.into_inner()).entry(*pipe).or_insert_with(|| Arc::new(OutputTransform::display(pipe))).clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use assembly_color::{ColorInfo, Primaries, Transfer, WorkingSpace};

    fn frame(rgb: [u8; 3], color: ColorInfo) -> VideoFrame {
        let mut f = VideoFrame::rgba8(2, 2, [rgb[0], rgb[1], rgb[2], 255].repeat(4));
        f.color = color;
        f
    }

    #[test]
    fn interpret_alpha_ignores_or_inverts_premultiplied_alpha() {
        let img = Image { w: 2, h: 1, px: vec![0.25, 0.25, 0.25, 0.5, 0.0, 0.0, 0.0, 0.0] };
        let mut ignore = img.clone();
        interpret_alpha(&mut ignore, (true, true));
        assert_eq!(ignore.px, vec![0.5, 0.5, 0.5, 1.0, 0.0, 0.0, 0.0, 1.0], "ignore wins; unknown colour is black");
        let mut invert = img.clone();
        interpret_alpha(&mut invert, (false, true));
        assert_eq!(invert.px, vec![0.25, 0.25, 0.25, 0.5, 0.0, 0.0, 0.0, 1.0]);
        let mut same = img.clone();
        interpret_alpha(&mut same, (false, false));
        assert_eq!(same.px, img.px);
    }

    #[test]
    fn mastering_metadata_sets_the_tone_mapping_peak() {
        use assembly_color::HdrMetadata;
        use assembly_media::MediaSource;
        use assembly_project::{Label, MediaClip, MediaRef};
        let pq = ColorInfo { transfer: Transfer::Pq, primaries: Primaries::Bt2020, ..ColorInfo::SRGB_FULL };
        // a PQ grey of ≈ 2000 cd/m² (code 0.83) and one of ≈ 4000 cd/m² (code 0.90)
        let px = |nits: f32| (assembly_color::pq_inverse_eotf(nits / 10_000.0) * 255.0).round() as u8;
        let item_with = |hdr: Option<HdrMetadata>| {
            let mut p = Project::new("t");
            let g = assembly_media::Generator::BlackVideo;
            let mut info = assembly_media::generators::GeneratorSource::new(g.clone(), 2, 2, Default::default(), assembly_time::Tick(1)).info().clone();
            if let Some(v) = info.video.as_mut() {
                v.color = pq;
                v.hdr = hdr;
            }
            let clip = MediaClip {
                media: MediaRef::Generator(g),
                info,
                interpret: Default::default(),
                mark_in: None,
                mark_out: None,
                markers: vec![],
                offline: false,
                proxy: None,
                identity: None,
            };
            let id = p.add_item("hdr", Label::Iris, ItemKind::Media(clip), None);
            (p, id)
        };
        let out = |hdr: Option<HdrMetadata>, nits: f32| {
            let (p, id) = item_with(hdr);
            decode(&p, id, &frame([px(nits); 3], pq), 1, &ColorPipeline::REC709).px[0]
        };
        // no metadata: a 1000 cd/m² master is assumed, so 2000 and 4000 both clip to SDR white
        assert!((out(None, 2000.0) - 1.0).abs() < 0.01 && (out(None, 4000.0) - 1.0).abs() < 0.01);
        // MaxCLL 4000: the knee spreads up to 4000, so 1000 and 2000 stay below white and 4000 reaches it
        let m4000 = HdrMetadata { max_cll: Some(4000.0), mastering_max_nits: Some(4000.0), ..Default::default() };
        let (a, a2, b) = (out(Some(m4000), 1000.0), out(Some(m4000), 2000.0), out(Some(m4000), 4000.0));
        assert!(a < out(None, 1000.0) - 0.01 && a > 0.8 && a < a2 && a2 < b && (b - 1.0).abs() < 0.02, "{a} {a2} {b}");
        // the mastering peak alone works too; MaxCLL wins when it is lower (the real content peak)
        let md = HdrMetadata { mastering_max_nits: Some(4000.0), ..Default::default() };
        assert_eq!(md.peak_nits(), Some(4000.0));
        let both = HdrMetadata { mastering_max_nits: Some(4000.0), max_cll: Some(1500.0), ..Default::default() };
        assert_eq!(both.peak_nits(), Some(1500.0));
        assert_eq!(HdrMetadata { max_cll: Some(0.0), ..Default::default() }.peak_nits(), None, "0 = unknown");
        // and reference white is no lower peak than 203
        assert_eq!(HdrMetadata { max_cll: Some(80.0), ..Default::default() }.peak_nits(), Some(203.0));
    }

    #[test]
    fn plain_media_keeps_the_fast_path() {
        let f = frame([200, 100, 50], ColorInfo::SRGB_FULL);
        assert!(!needs_management(&ColorPipeline::REC709, ColorSpace::Srgb, &f));
        let hdr = ColorPipeline { working: WorkingSpace::Rec2100Pq, ..ColorPipeline::REC709 };
        assert!(needs_management(&hdr, ColorSpace::Srgb, &f));
        let pq = ColorInfo { transfer: Transfer::Pq, primaries: Primaries::Bt2020, ..ColorInfo::SRGB_FULL };
        assert!(needs_management(&ColorPipeline::REC709, ColorSpace::from_info(&pq), &frame([1, 2, 3], pq)));
    }

    #[test]
    fn pq_frame_is_tone_mapped_into_rec709() {
        let p = Project::new("t");
        let pq = ColorInfo { transfer: Transfer::Pq, primaries: Primaries::Bt2020, ..ColorInfo::SRGB_FULL };
        // ~1000 cd/m² white (PQ 0.75) → SDR peak after BT.2390; 203 cd/m² (PQ 0.58) → ≈ 0.8
        let hi = decode(&p, ItemId(99), &frame([192, 192, 192], pq), 1, &ColorPipeline::REC709);
        assert!((hi.px[0] - 1.0).abs() < 0.03, "{:?}", &hi.px[..4]);
        let rw = decode(&p, ItemId(99), &frame([148, 148, 148], pq), 1, &ColorPipeline::REC709);
        assert!((0.7..0.9).contains(&rw.px[0]), "{:?}", &rw.px[..4]);
        // the same frame in a PQ sequence keeps its HDR values (working units, 1.0 = 203 cd/m²)
        let hdr = ColorPipeline { working: WorkingSpace::Rec2100Pq, ..ColorPipeline::REC709 };
        let w = decode(&p, ItemId(99), &frame([192, 192, 192], pq), 1, &hdr);
        assert!(w.px[0] > 4.0, "{:?}", &w.px[..4]);
        let mut d = w.clone();
        to_display(&mut d, &hdr);
        assert!((d.px[0] - 1.0).abs() < 0.03);
    }
}

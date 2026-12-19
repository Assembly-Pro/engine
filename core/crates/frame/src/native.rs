//! GPU-resident pictures: a decoded picture that stays where the OS decoder put it (on macOS, a
//! VideoToolbox `CVPixelBuffer` backed by an IOSurface), so the GPU compositor can sample it with no
//! copy at all ([`PixelData::Native`]).
//!
//! This crate knows nothing about any OS or GPU API: the surface is an opaque
//! [`NativeSurface`] trait object (implemented by `assembly-platform`), which the GPU compositor's
//! registered importer recognises by downcasting ([`NativeSurface::as_any`]). Every CPU consumer
//! (the CPU renderer, export, thumbnails, scopes) reads the picture through
//! [`NativePixels::cpu`]: planar Y'CbCr copied out of the surface on first use and cached, so it
//! sees exactly the planes the decoder would have copied out before.

use std::any::Any;
use std::fmt;
use std::sync::{Arc, OnceLock};

use crate::{Chroma, PixelData};

/// A decoded picture held by the operating system (GPU-visible memory).
pub trait NativeSurface: Send + Sync + fmt::Debug {
    /// The picture as planar Y'CbCr ([`PixelData::Yuv8`] / [`PixelData::Yuv16`]) at the frame's
    /// size: what a CPU consumer sees.
    fn read_back(&self) -> Result<PixelData, String>;
    /// For importers: the concrete surface type.
    fn as_any(&self) -> &dyn Any;
}

/// A [`NativeSurface`] plus its lazily read-back CPU copy. Cloning shares both.
///
/// A picture shown turned (a container's display rotation, [`VideoFrame::rotated`]) keeps the
/// surface as decoded and records the turn ([`NativePixels::turns`]): the GPU folds it into the
/// layer's placement, and the CPU copy is the read-back turned the same way.
///
/// [`VideoFrame::rotated`]: crate::VideoFrame::rotated
#[derive(Clone)]
pub struct NativePixels {
    surface: Arc<dyn NativeSurface>,
    cpu: Arc<OnceLock<PixelData>>,
    /// Size of the surface as decoded (before `turns`).
    width: u32,
    height: u32,
    chroma: Chroma,
    bits: u32,
    /// Clockwise quarter turns from the surface to the picture shown.
    turns: u8,
}

impl fmt::Debug for NativePixels {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativePixels")
            .field("surface", &self.surface)
            .field("size", &(self.width, self.height))
            .field("chroma", &self.chroma)
            .field("bits", &self.bits)
            .field("turns", &self.turns)
            .field("read_back", &self.cpu.get().is_some())
            .finish()
    }
}

impl NativePixels {
    /// A `width`×`height` picture of `bits`-bit Y'CbCr with `chroma` subsampling held by `surface`.
    pub fn new(surface: Arc<dyn NativeSurface>, width: u32, height: u32, chroma: Chroma, bits: u32) -> Self {
        Self { surface, cpu: Arc::new(OnceLock::new()), width, height, chroma, bits, turns: 0 }
    }

    /// The same surface shown turned clockwise by `quarter_turns` × 90° more (no pixels move:
    /// the CPU copy, if one is ever read, is turned then).
    pub fn rotated(&self, quarter_turns: u8) -> Self {
        let turns = (self.turns + quarter_turns % 4) % 4;
        if turns == self.turns {
            return self.clone();
        }
        Self { cpu: Arc::new(OnceLock::new()), turns, ..self.clone() }
    }

    /// Clockwise quarter turns (0–3) from the surface as decoded to the picture shown.
    pub fn turns(&self) -> u8 {
        self.turns
    }

    /// Width and height of the surface as decoded (the picture shown is this turned by
    /// [`turns`](Self::turns)).
    pub fn surface_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn surface(&self) -> &Arc<dyn NativeSurface> {
        &self.surface
    }

    pub fn chroma(&self) -> Chroma {
        self.chroma
    }

    /// Significant bits per sample (8 = what [`PixelData::Yuv8`] would carry).
    pub fn bits(&self) -> u32 {
        self.bits
    }

    /// Whether a CPU consumer has read the picture (the copy exists).
    pub fn is_read_back(&self) -> bool {
        self.cpu.get().is_some()
    }

    /// The planar CPU copy (of the picture shown: turned by [`turns`](Self::turns)), read back on
    /// first use. A surface that cannot be read (never expected: it was decoded fine) gives
    /// mid-grey planes and a logged error instead of a crash.
    pub fn cpu(&self) -> &PixelData {
        self.cpu.get_or_init(|| {
            let planes = match self.surface.read_back() {
                Ok(PixelData::Native(_)) => self.grey("surface read back as another surface"),
                Ok(p) => p,
                Err(e) => self.grey(&e),
            };
            if self.turns == 0 {
                return planes;
            }
            crate::VideoFrame { width: self.width, height: self.height, data: planes, ..crate::VideoFrame::rgba8(1, 1, vec![0; 4]) }.rotated(self.turns).data
        })
    }

    fn grey(&self, why: &str) -> PixelData {
        log::error!("cannot read a decoded picture back from the GPU ({why}); showing grey");
        let (w, h) = (self.width as usize, self.height as usize);
        let (sx, sy) = self.chroma.shifts();
        let c = w.div_ceil(1 << sx) * h.div_ceil(1 << sy);
        if self.bits > 8 {
            let mid = 1u16 << (self.bits.min(16) - 1);
            PixelData::Yuv16 {
                planes: [Arc::new(vec![mid; w * h]), Arc::new(vec![mid; c]), Arc::new(vec![mid; c])],
                chroma: self.chroma,
                bits: self.bits,
                alpha: None,
            }
        } else {
            PixelData::Yuv8 { planes: [Arc::new(vec![128; w * h]), Arc::new(vec![128; c]), Arc::new(vec![128; c])], chroma: self.chroma, alpha: None }
        }
    }

    /// Bytes the picture occupies (as the planar copy would), for cache budgets.
    pub fn byte_size(&self) -> usize {
        let (w, h) = (self.width as usize, self.height as usize);
        let (sx, sy) = self.chroma.shifts();
        let samples = w * h + 2 * w.div_ceil(1 << sx) * h.div_ceil(1 << sy);
        samples * if self.bits > 8 { 2 } else { 1 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VideoFrame;

    #[derive(Debug)]
    struct Planes(Result<PixelData, String>);

    impl NativeSurface for Planes {
        fn read_back(&self) -> Result<PixelData, String> {
            self.0.clone()
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    fn planar(w: u32, h: u32) -> VideoFrame {
        let y: Vec<u16> = (0..w * h).map(|i| (64 + i * 7 % 876) as u16).collect();
        let c: Vec<u16> = (0..w.div_ceil(2) * h.div_ceil(2)).map(|i| (300 + i * 13 % 400) as u16).collect();
        let data = PixelData::Yuv16 { planes: [Arc::new(y), Arc::new(c.clone()), Arc::new(c)], chroma: Chroma::C420, bits: 10, alpha: None };
        VideoFrame { width: w, height: h, data, color: assembly_color::ColorInfo::REC709, par: (1, 1), pts: assembly_time::Tick::ZERO }
    }

    fn native(f: &VideoFrame, read: Result<PixelData, String>) -> VideoFrame {
        VideoFrame { data: PixelData::Native(NativePixels::new(Arc::new(Planes(read)), f.width, f.height, Chroma::C420, 10)), ..f.clone() }
    }

    #[test]
    fn cpu_consumers_see_the_read_back_planes() {
        let f = planar(33, 17);
        let n = native(&f, Ok(f.data.clone()));
        assert_eq!(n.to_linear_f32(), f.to_linear_f32());
        assert_eq!(n.to_linear_f32_decimated(2), f.to_linear_f32_decimated(2));
        assert_eq!(n.to_rgba8(), f.to_rgba8());
        assert_eq!(n.luma8(), f.luma8());
        assert_eq!(n.rotated(1).to_rgba8(), f.rotated(1).to_rgba8());
        assert_eq!(n.deinterlaced(true).to_rgba8(), f.deinterlaced(true).to_rgba8());
        assert!(n.box_decimated(2).is_none(), "sampled on the GPU at full size");
        assert_eq!(n.format_label(), "YUV 4:2:0 10-bit (GPU)");
        let PixelData::Native(px) = &n.data else { unreachable!() };
        assert!(px.is_read_back());
        assert_eq!(n.byte_size(), 2 * f.byte_size(), "surface + its CPU copy");
    }

    #[test]
    fn rotated_native_pictures_stay_on_the_surface_and_read_back_turned() {
        for chroma in [Chroma::C420, Chroma::C422] {
            let mut f = planar(33, 17);
            if chroma == Chroma::C422 {
                let c: Vec<u16> = (0..17 * 17).map(|i| (300 + i * 11 % 400) as u16).collect();
                let PixelData::Yuv16 { planes, .. } = &f.data else { panic!("planar") };
                f.data = PixelData::Yuv16 { planes: [planes[0].clone(), Arc::new(c.clone()), Arc::new(c)], chroma, bits: 10, alpha: None };
            }
            for q in 1..4u8 {
                let n = VideoFrame { data: PixelData::Native(NativePixels::new(Arc::new(Planes(Ok(f.data.clone()))), 33, 17, chroma, 10)), ..f.clone() };
                let r = n.rotated(q);
                let want = f.rotated(q);
                assert_eq!((r.width, r.height, r.par), (want.width, want.height, want.par));
                let PixelData::Native(px) = &r.data else { panic!("still a surface after turning") };
                assert!(!px.is_read_back(), "turning reads nothing back");
                assert_eq!((px.turns(), px.surface_size()), (q, (33, 17)));
                assert_eq!(r.to_rgba8(), want.to_rgba8(), "q {q}");
                // turns add up (and a full turn is the surface as decoded)
                assert_eq!(r.rotated(4 - q).to_rgba8(), f.to_rgba8());
            }
        }
    }

    #[test]
    fn an_unreadable_surface_gives_grey_not_a_crash() {
        let f = planar(8, 6);
        let n = native(&f, Err("lost".into()));
        let PixelData::Yuv16 { planes, bits: 10, .. } = n.to_cpu().data else { panic!("planar 10-bit") };
        assert_eq!((planes[0].len(), planes[1].len()), (48, 12));
        assert!(planes.iter().all(|p| p.iter().all(|&c| c == 512)));
        // a surface reading back as another surface is refused the same way
        let inner = native(&f, Ok(f.data.clone())).data;
        assert!(matches!(native(&f, Ok(inner)).to_cpu().data, PixelData::Yuv16 { .. }));
    }
}

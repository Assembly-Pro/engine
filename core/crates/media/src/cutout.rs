//! Subject cut-out hook (`media.cutout`, 2026-12-03): a soft mask of the subject of a picture, so a frame becomes a PNG
//! with alpha (a thumbnail's cut-out person). `assembly_platform` registers Apple Vision on macOS (built in: nothing to
//! download, no model in the engine). Without a registered maker there are no cut-outs on this machine.
use std::sync::RwLock;

/// What to cut out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// People only, best quality (stills).
    Person,
    /// People only, quicker (every frame of a clip).
    PersonFast,
    /// Every separate foreground thing (people, objects, animals).
    Foreground,
}

/// A soft mask the size of the picture.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mask {
    /// One alpha byte per pixel, rows top to bottom (0 = gone, 255 = kept).
    pub alpha: Vec<u8>,
    /// Foreground only: the boxes of the separate things found (`[x, y, w, h]` shares, top-left origin), in the order
    /// `keep` numbers them (1-based).
    pub things: Vec<[f32; 4]>,
}

/// Mask of a straight sRGB RGBA8 picture `w`x`h`; `keep` (foreground only, 1-based) picks things, empty = all.
/// None: nothing found or the system could not run.
pub type MaskMaker = fn(rgba: &[u8], w: u32, h: u32, kind: Kind, keep: &[usize]) -> Option<Mask>;

static MAKER: RwLock<Option<MaskMaker>> = RwLock::new(None);

/// Register the system's mask maker (repeat calls replace it).
pub fn register(maker: MaskMaker) {
    *MAKER.write().unwrap_or_else(|e| e.into_inner()) = Some(maker);
}

/// Whether this machine can cut out subjects.
pub fn available() -> bool {
    MAKER.read().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// The mask; None when no maker is registered or it found nothing.
pub fn mask(rgba: &[u8], w: u32, h: u32, kind: Kind, keep: &[usize]) -> Option<Mask> {
    let f = (*MAKER.read().unwrap_or_else(|e| e.into_inner()))?;
    f(rgba, w, h, kind, keep).filter(|m| m.alpha.len() == (w as usize).saturating_mul(h as usize))
}

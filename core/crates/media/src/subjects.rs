//! Subject finder and follower hooks (`subject.*` commands, 2026-11-27): what is in a picture (people, faces, salient
//! objects, cats and dogs) and a follower that keeps a box on one of them from frame to frame. `assembly_platform`
//! registers Apple Vision on macOS (local, free, nothing to download). Without a registered finder there are no
//! candidates; without a registered follower the engine falls back to its own point tracker.
use std::sync::RwLock;

/// One thing found in a picture.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// "person", "face", "object", "cat" or "dog".
    pub kind: &'static str,
    /// `[x, y, w, h]` as shares of the picture, top-left origin.
    pub rect: [f32; 4],
    pub confidence: f32,
}

/// What to look for: everything, or only whole people (cheap, for every frame while following a person).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    All,
    People,
}

/// Things in a straight sRGB RGBA8 picture `w`x`h`.
pub type SubjectFinder = fn(rgba: &[u8], w: u32, h: u32, look: Look) -> Vec<Found>;

/// Keeps a box on one subject across frames (state lives between calls).
pub trait Follower: Send {
    /// The subject's box on the next frame (`[x, y, w, h]` shares, top-left origin) and how sure the follower is
    /// (0..1); None when the frame could not be read.
    fn follow(&mut self, rgba: &[u8], w: u32, h: u32) -> Option<([f32; 4], f32)>;
    /// Continue from this box instead (a detector found the subject again).
    fn restart(&mut self, rect: [f32; 4]);
}

/// A follower starting from `rect` on the frame before the first `follow` call.
pub type FollowerMaker = fn(rect: [f32; 4]) -> Option<Box<dyn Follower>>;

static FINDER: RwLock<Option<SubjectFinder>> = RwLock::new(None);
static FOLLOWER: RwLock<Option<FollowerMaker>> = RwLock::new(None);

/// Register the system's subject finder and follower (repeat calls replace them).
pub fn register(finder: SubjectFinder, follower: FollowerMaker) {
    *FINDER.write().unwrap_or_else(|e| e.into_inner()) = Some(finder);
    *FOLLOWER.write().unwrap_or_else(|e| e.into_inner()) = Some(follower);
}

/// Whether a finder is registered.
pub fn has_finder() -> bool {
    FINDER.read().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// The things in the picture; None when no finder is registered.
pub fn find(rgba: &[u8], w: u32, h: u32, look: Look) -> Option<Vec<Found>> {
    let f = (*FINDER.read().unwrap_or_else(|e| e.into_inner()))?;
    Some(f(rgba, w, h, look))
}

/// A follower from the registered maker; None without one.
pub fn follower(rect: [f32; 4]) -> Option<Box<dyn Follower>> {
    let f = (*FOLLOWER.read().unwrap_or_else(|e| e.into_inner()))?;
    f(rect)
}

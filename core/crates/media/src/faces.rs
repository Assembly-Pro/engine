//! Face finder hook: where faces are in a picture, from the operating system's own face detector
//! (`assembly_platform` registers Apple Vision on macOS). Caption placement reads it to keep captions
//! clear of faces. Without a registered finder (other systems, tests) there are no faces.
use std::sync::RwLock;

/// Faces in a straight sRGB RGBA8 picture `w`x`h`: boxes `[x, y, w, h]` as shares of the picture,
/// top-left origin.
pub type FaceFinder = fn(rgba: &[u8], w: u32, h: u32) -> Vec<[f32; 4]>;

static FINDER: RwLock<Option<FaceFinder>> = RwLock::new(None);

thread_local! {
    /// A finder for this thread only, ahead of the registered one: tests set a fake here so tests running side by
    /// side never see each other's fake (the registered finder is one for the whole process).
    static THREAD_FINDER: std::cell::Cell<Option<FaceFinder>> = const { std::cell::Cell::new(None) };
}

/// Test hook: use `f` as the face finder on the calling thread only (None = back to the registered one).
#[doc(hidden)]
pub fn set_thread_face_finder(f: Option<FaceFinder>) {
    THREAD_FINDER.with(|t| t.set(f));
}

fn finder() -> Option<FaceFinder> {
    THREAD_FINDER.with(std::cell::Cell::get).or_else(|| *FINDER.read().unwrap_or_else(|e| e.into_inner()))
}

/// Register the system's face finder (repeat calls replace it).
pub fn register_face_finder(f: FaceFinder) {
    *FINDER.write().unwrap_or_else(|e| e.into_inner()) = Some(f);
}

/// Whether a face finder is registered.
pub fn has_face_finder() -> bool {
    finder().is_some()
}

/// The faces in the picture; None when no finder is registered.
pub fn find_faces(rgba: &[u8], w: u32, h: u32) -> Option<Vec<[f32; 4]>> {
    let f = finder()?;
    Some(f(rgba, w, h))
}

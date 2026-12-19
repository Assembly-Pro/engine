//! Footage inside 3D: the host supplies decoded video frames for named sources, and scene code
//! sees each one as a Three.js texture that is refreshed before every `render(frame)`.
//!
//! Contract: before the script's `render(n)` runs, the engine asks every video the script opened
//! (`api.video(name)`) for frame `n` and uploads it. Frame `n` is always the same picture, whatever
//! order frames are rendered in. Mapping scene frames to source frames (offset, speed, hold at the
//! end) is the source's job, so the app's decoder and timeline logic plug in here unchanged.

use std::collections::HashMap;

use deno_core::{OpState, op2};
use deno_error::JsErrorBox;

/// Writes scene frame `n` as straight-alpha RGBA8 (top row first, no row padding) into `out`,
/// which is exactly `width * height * 4` bytes.
pub type ReadFrame = Box<dyn FnMut(u32, &mut [u8]) -> Result<(), String>>;

/// A host-decoded video the script can open by name.
pub struct VideoSource {
    pub width: u32,
    pub height: u32,
    pub read: ReadFrame,
}

#[derive(Default)]
pub(crate) struct VideoSources(pub(crate) HashMap<String, VideoSource>);

fn source<'a>(state: &'a mut OpState, name: &str) -> Result<&'a mut VideoSource, JsErrorBox> {
    state.try_borrow_mut::<VideoSources>().and_then(|v| v.0.get_mut(name)).ok_or_else(|| JsErrorBox::type_error(format!("unknown video {name:?}")))
}

/// `[width, height]` of a video source.
#[op2]
#[serde]
pub fn op_appa_video_size(state: &mut OpState, #[string] name: &str) -> Result<(u32, u32), JsErrorBox> {
    let s = source(state, name)?;
    Ok((s.width, s.height))
}

/// Fill `out` (the texture's backing buffer) with frame `frame` of video `name`.
#[op2(fast)]
pub fn op_appa_video_frame(state: &mut OpState, #[string] name: &str, frame: u32, #[buffer] out: &mut [u8]) -> Result<(), JsErrorBox> {
    let s = source(state, name)?;
    let want = s.width as usize * s.height as usize * 4;
    if out.len() != want {
        return Err(JsErrorBox::range_error(format!("video {name:?}: buffer is {} bytes, expected {want}", out.len())));
    }
    (s.read)(frame, out).map_err(|e| JsErrorBox::generic(format!("video {name:?}: {e}")))
}

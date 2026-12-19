//! Cooperative cancellation of frame requests.
//!
//! A frame worker runs a job inside [`with_cancel`]; sources that do long work for a request (a
//! decoder seeking back to a keyframe and decoding forward) poll [`cancelled`] and give up with
//! [`MediaError::Cancelled`](crate::MediaError::Cancelled) once the job is no longer wanted, e.g.
//! playback has moved past its frame. The flag travels through a thread-local, so the
//! [`MediaSource`](crate::MediaSource) API is unchanged.
//!
//! The same way, [`with_catch_up`] tells sources which frames before the requested one are late
//! (playback has passed them): a decoder that has to decode forward to the frame may skip
//! pictures that only produce late frames and that nothing else references.
//!
//! [`with_draft`] marks reduced-resolution playback (opt-in): decoders may take spec-safe
//! shortcuts that only change pictures nothing references (H.264: no deblocking of non-reference
//! pictures). Never set for exports, renders or a frame shown while paused.
//!
//! [`with_background`] marks work nobody waits on interactively (thumbnails of the Project panel,
//! the Media Browser and the timeline): sources should not keep expensive state, such as a
//! frame-threaded 4K decoder, for it once it is done.

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use assembly_time::Tick;

thread_local! {
    static CURRENT: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
    static CATCH_UP: Cell<Option<Tick>> = const { Cell::new(None) };
    static DRAFT: Cell<bool> = const { Cell::new(false) };
    static BACKGROUND: Cell<bool> = const { Cell::new(false) };
    static RENDER_PASS: Cell<u64> = const { Cell::new(0) };
}

/// Run `f` as one render pass (one output frame: every layer it composites), unless this thread
/// is already in one (nested sequences stay in their frame's pass). Decoders tell two layers
/// showing one file at two times in the same frame from a scrub by it ([`render_pass`]).
pub fn with_render_pass<R>(f: impl FnOnce() -> R) -> R {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    if render_pass() != 0 {
        return f();
    }
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            RENDER_PASS.with(|c| c.set(0));
        }
    }
    RENDER_PASS.with(|c| c.set(NEXT.fetch_add(1, Ordering::Relaxed)));
    let _restore = Restore;
    f()
}

/// The render pass this thread is in (0: none; see [`with_render_pass`]).
pub fn render_pass() -> u64 {
    RENDER_PASS.with(Cell::get)
}

/// Run `f` as background work when `on` (restoring the previous hint after): a thumbnail, not a
/// frame a monitor or playback waits for.
pub fn with_background<R>(on: bool, f: impl FnOnce() -> R) -> R {
    /// Restores the previous hint however `f` ends (a panic caught further up must not leave the
    /// worker thread marked as background).
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            BACKGROUND.with(|c| c.set(self.0));
        }
    }
    let _restore = Restore(BACKGROUND.with(|c| c.replace(on)));
    f()
}

/// Whether the work running on this thread is background work (off unless inside
/// [`with_background`]`(true, …)`).
pub fn background() -> bool {
    BACKGROUND.with(Cell::get)
}

/// Run `f` with the draft-decoding hint `on` (restoring the previous one after). Frames decoded
/// in draft mode are only handed to requests made in draft mode.
pub fn with_draft<R>(on: bool, f: impl FnOnce() -> R) -> R {
    let prev = DRAFT.with(|c| c.replace(on));
    let r = f();
    DRAFT.with(|c| c.set(prev));
    r
}

/// Whether the work running on this thread accepts draft-quality decoding (off unless inside
/// [`with_draft`]`(true, …)`).
pub fn draft() -> bool {
    DRAFT.with(Cell::get)
}

/// Run `f` with the catch-up hint `margin` (restoring the previous one after): frames shown more
/// than `margin` before the requested time are late (`Some(Tick::ZERO)`: everything before it).
/// The margin is measured in media time at normal speed; a wrong guess (a sped-up or reversed
/// clip) only costs a later re-seek, never a wrong frame.
pub fn with_catch_up<R>(margin: Option<Tick>, f: impl FnOnce() -> R) -> R {
    let prev = CATCH_UP.with(|c| c.replace(margin));
    let r = f();
    CATCH_UP.with(|c| c.set(prev));
    r
}

/// The catch-up margin of the work running on this thread (None: no frame is late).
pub fn catch_up() -> Option<Tick> {
    CATCH_UP.with(Cell::get)
}

/// Run `f` with `flag` as this thread's cancellation flag (restoring the previous one after).
pub fn with_cancel<R>(flag: &Arc<AtomicBool>, f: impl FnOnce() -> R) -> R {
    let prev = CURRENT.with(|c| c.replace(Some(flag.clone())));
    let r = f();
    CURRENT.with(|c| *c.borrow_mut() = prev);
    r
}

/// Whether the work running on this thread has been cancelled.
pub fn cancelled() -> bool {
    CURRENT.with(|c| c.borrow().as_ref().is_some_and(|f| f.load(Ordering::Relaxed)))
}

static EXACT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// While the returned guard lives (an export), decoding is exact: hardware factories decline
/// streams whose hardware pictures are not bit-identical to our decoders' (VideoToolbox ProRes),
/// and cached pictures of such decoders are not served (`assembly_codecs::VideoDecoder::exact`), so the
/// export's bytes do not depend on the machine or on what played before. Process-wide (exports
/// decode on any thread); playback during an export decodes exactly too.
pub fn exact_decoding() -> ExactDecoding {
    EXACT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    ExactDecoding(())
}

/// Whether an [`exact_decoding`] scope is active.
pub fn exact_required() -> bool {
    EXACT.load(std::sync::atomic::Ordering::Relaxed) > 0
}

/// The scope of [`exact_decoding`] (ends when dropped).
#[must_use]
pub struct ExactDecoding(());

impl Drop for ExactDecoding {
    fn drop(&mut self) {
        EXACT.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

static CPU_RENDERING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// While the returned guard lives (an export with GPU rendering Off, the default), sources
/// render on the CPU reference only: motion graphics do not use appa-motion's GPU compositor
/// (its pictures are within parity tolerance of the CPU's, not identical, and its device may or
/// may not be ready), so the export's bytes are the CPU renderer's on every machine.
/// Process-wide (exports render on any thread); graphics playing during such an export render on
/// the CPU too.
pub fn cpu_rendering() -> CpuRendering {
    CPU_RENDERING.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    CpuRendering(())
}

/// Whether a [`cpu_rendering`] scope is active.
pub fn cpu_rendering_required() -> bool {
    CPU_RENDERING.load(std::sync::atomic::Ordering::Relaxed) > 0
}

/// The scope of [`cpu_rendering`] (ends when dropped).
#[must_use]
pub struct CpuRendering(());

impl Drop for CpuRendering {
    fn drop(&mut self) {
        CPU_RENDERING.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_is_scoped_to_the_closure() {
        let flag = Arc::new(AtomicBool::new(false));
        assert!(!cancelled());
        with_cancel(&flag, || {
            assert!(!cancelled());
            flag.store(true, Ordering::Relaxed);
            assert!(cancelled());
        });
        assert!(!cancelled());
    }

    #[test]
    fn draft_is_off_by_default_and_scoped() {
        assert!(!draft());
        with_draft(true, || {
            assert!(draft());
            with_draft(false, || assert!(!draft()));
            assert!(draft());
        });
        assert!(!draft());
    }

    #[test]
    fn background_is_off_by_default_and_scoped() {
        assert!(!background());
        with_background(true, || {
            assert!(background());
            with_background(false, || assert!(!background()));
            assert!(background());
        });
        assert!(!background());
    }

    #[test]
    fn a_panic_inside_background_work_does_not_leave_the_thread_marked() {
        let r = std::panic::catch_unwind(|| with_background(true, || panic!("boom")));
        assert!(r.is_err());
        assert!(!background());
    }

    #[test]
    fn catch_up_is_scoped_to_the_closure() {
        assert_eq!(catch_up(), None);
        with_catch_up(Some(Tick(5)), || {
            assert_eq!(catch_up(), Some(Tick(5)));
            with_catch_up(None, || assert_eq!(catch_up(), None));
            assert_eq!(catch_up(), Some(Tick(5)));
        });
        assert_eq!(catch_up(), None);
    }
}

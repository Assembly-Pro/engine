//! Decode-ahead for an export's sequential reads.
//!
//! An export asks each source for its frames in order, one batch of output frames at a time,
//! with every core rendering one frame of the batch. A source has one decoder (its GOP cache), so
//! those requests used to queue on the cache's lock while the decoder produced the batch's frames
//! one after another (~35 % of the render workers' time at 4K, docs/performance.md item 10).
//!
//! Here every movie source the export reads gets a dedicated thread that decodes ahead of the
//! export cursor into a bounded set of ready frames. It learns what to ask for from the requests
//! the render made: the media times one finished output frame asked a source for, minus those of
//! the frame before, are the step per output frame (one per clip showing that source; a clip at
//! a constant speed steps by the same amount every frame). Predicted requests run through the
//! same `MediaSource::video_frame` call with the same request, so a ready frame is exactly the
//! frame the render would have decoded itself; a request nobody predicted (a cut, a speed ramp,
//! the first frames) simply decodes as before.
//!
//! The GPU export also tells each thread ahead of time what the coming frames will ask for: it
//! plans them early with sources that only note the request ([`DecodeAhead::probe`]). That makes
//! the prediction exact across cuts too, where the step model cannot know the next clip: the
//! render used to wait there while one worker decoded from the keyframe to the cut (~0.25 s per
//! cut of a long-GOP recording).

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use assembly_frame::VideoFrame;
use assembly_media::{FrameRequest, MediaInfo, MediaKind, MediaSource, SharedSource};
use assembly_project::ItemId;
use assembly_render::SourceProvider;
use assembly_time::Tick;
use rayon::prelude::*;

/// Bytes of ready frames one source may hold (beside its GOP cache, which holds many of the
/// same frames).
const BUDGET: usize = 384 << 20;

thread_local! {
    /// The output frame this thread renders (requests made while it is set are learned from).
    static FRAME: Cell<Option<i64>> = const { Cell::new(None) };
}

/// Render output frame `f` with `render`: the source requests it makes are attributed to `f`.
pub(crate) fn frame_scope<R>(f: i64, render: impl FnOnce() -> R) -> R {
    let prior = FRAME.with(|c| c.replace(Some(f)));
    let r = render();
    FRAME.with(|c| c.set(prior));
    r
}

/// A request as a map key: media time and the requested scale's bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Key(i64, u32);

impl Key {
    fn of(r: &FrameRequest) -> Self {
        Key(r.time.0, r.scale.to_bits())
    }
    fn request(self) -> FrameRequest {
        FrameRequest { time: Tick(self.0), scale: f32::from_bits(self.1) }
    }
}

/// Counters for tests and the export report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AheadStats {
    /// Requests served from the decode-ahead frames.
    pub hits: u64,
    /// Requests the render decoded itself.
    pub misses: u64,
    /// Frames the decode-ahead threads decoded.
    pub decoded: u64,
}

#[derive(Default)]
struct State {
    /// Requests per output frame (sorted, distinct), for the frames rendered recently.
    seen: BTreeMap<i64, Vec<Key>>,
    /// Decoded ahead: request → (the output frame it was predicted for, the frame).
    ready: HashMap<Key, (i64, Arc<VideoFrame>)>,
    /// First output frame whose render may not have finished (frames before it are complete).
    cursor: i64,
    /// The last output frame of the export (exclusive).
    end: i64,
    /// Output frames from `cursor` the thread decodes ahead.
    depth: i64,
    /// Next output frame the thread predicts for.
    next: i64,
    /// Exactly what output frames will ask for (from [`DecodeAhead::probe`]; empty: nothing).
    hints: BTreeMap<i64, Vec<Key>>,
    /// Output frames before this one were probed (0: never; the step model predicts).
    probed: i64,
    stop: bool,
    stats: AheadStats,
}

/// One source with its decode-ahead thread; the render reads it like the source itself.
struct Ahead {
    inner: SharedSource,
    st: Mutex<State>,
    wake: Condvar,
}

impl Ahead {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The requests output frame `g` will make, from the two last complete frames' requests.
    fn predict(st: &State, g: i64) -> Option<Vec<Key>> {
        if let Some(keys) = st.hints.get(&g) {
            return Some(keys.clone());
        }
        // probed exports: a frame not probed yet waits for its probe (a step-model guess made
        // first would be decoded instead, and wrong at a cut)
        if g >= st.probed && st.probed > 0 {
            return None;
        }
        let mut done = st.seen.range(..st.cursor).rev();
        let (b, kb) = done.next()?;
        let (a, ka) = done.next()?;
        if *b != a + 1 || g <= *b || ka.len() != kb.len() || kb.is_empty() {
            return None;
        }
        let k = g - b;
        let mut out = Vec::with_capacity(kb.len());
        for (x, y) in ka.iter().zip(kb) {
            let step = y.0 - x.0;
            if x.1 != y.1 || step < 0 {
                return None;
            }
            out.push(Key(y.0.checked_add(step.checked_mul(k)?)?, y.1));
        }
        out.dedup();
        Some(out)
    }

    /// The decode-ahead thread: predict the next output frame's requests and decode them, in
    /// output order, while it is within `depth` frames of the cursor.
    fn run(self: Arc<Self>) {
        let mut st = self.lock();
        loop {
            if st.stop {
                return;
            }
            let g = st.next.max(st.cursor);
            let keys = if g < st.end && g < st.cursor + st.depth { Self::predict(&st, g) } else { None };
            let Some(keys) = keys else {
                st = self.wake.wait(st).unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            st.next = g + 1;
            let todo: Vec<Key> = keys.into_iter().filter(|k| !st.ready.contains_key(k)).collect();
            drop(st);
            // one render pass per output frame: two clips of this source showing at once get two
            // decoder lanes, as when the render asks
            let frames: Vec<(Key, Arc<VideoFrame>)> = assembly_media::cancel::with_render_pass(|| {
                todo.into_iter().filter_map(|k| self.inner.video_frame(k.request()).ok().map(|f| (k, f))).collect()
            });
            st = self.lock();
            for (k, f) in frames {
                st.stats.decoded += 1;
                // a frame the render has moved past is not kept
                if g >= st.cursor {
                    st.ready.insert(k, (g, f));
                }
            }
        }
    }
}

impl MediaSource for Ahead {
    fn info(&self) -> &MediaInfo {
        self.inner.info()
    }

    fn video_frame(&self, req: FrameRequest) -> assembly_media::Result<Arc<VideoFrame>> {
        let key = Key::of(&req);
        {
            let mut st = self.lock();
            if let Some(f) = FRAME.with(Cell::get) {
                let keys = st.seen.entry(f).or_default();
                if let Err(at) = keys.binary_search(&key) {
                    keys.insert(at, key);
                }
            }
            if let Some((_, frame)) = st.ready.get(&key) {
                let frame = frame.clone();
                st.stats.hits += 1;
                return Ok(frame);
            }
            st.stats.misses += 1;
        }
        self.inner.video_frame(req)
    }

    fn audio(&self, start: i64, frames: usize, sample_rate: u32) -> assembly_media::Result<assembly_frame::AudioBuffer> {
        self.inner.audio(start, frames, sample_rate)
    }

    fn video_unsupported(&self) -> Option<String> {
        self.inner.video_unsupported()
    }
}

/// The decode-ahead state of one export: a thread per movie source it reads.
pub(crate) struct DecodeAhead {
    sources: Mutex<HashMap<ItemId, Arc<Ahead>>>,
    threads: Mutex<Vec<std::thread::JoinHandle<()>>>,
    /// Output frames per render batch (the thread stays up to [`AHEAD_BATCHES`] batches ahead).
    batch: i64,
    cursor: Mutex<(i64, i64)>,
    /// Output frames before this one were probed ([`DecodeAhead::probe`]).
    probed: Mutex<i64>,
}

/// Batches the threads decode ahead of the render (within [`BUDGET`]): far enough that a seek
/// at a cut (decoding from the keyframe) finishes before the render reaches it.
const AHEAD_BATCHES: i64 = 4;

/// A source that only notes what a probe plan asks of it ([`DecodeAhead::probe`]).
struct Probe {
    inner: SharedSource,
    /// The movie's decode-ahead thread (None: not read ahead; nothing is noted).
    ahead: Option<Arc<Ahead>>,
    asked: Arc<Mutex<Vec<(Arc<Ahead>, Key)>>>,
}

impl MediaSource for Probe {
    fn info(&self) -> &MediaInfo {
        self.inner.info()
    }

    fn video_frame(&self, req: FrameRequest) -> assembly_media::Result<Arc<VideoFrame>> {
        if let Some(a) = &self.ahead {
            self.asked.lock().unwrap_or_else(PoisonError::into_inner).push((a.clone(), Key::of(&req)));
        }
        Err(assembly_media::MediaError::Decode("probe".into()))
    }

    fn audio(&self, _start: i64, _frames: usize, _sample_rate: u32) -> assembly_media::Result<assembly_frame::AudioBuffer> {
        Err(assembly_media::MediaError::NoStream("audio"))
    }
}

struct ProbeProvider<'a> {
    inner: &'a dyn SourceProvider,
    ahead: &'a DecodeAhead,
    asked: Arc<Mutex<Vec<(Arc<Ahead>, Key)>>>,
}

impl SourceProvider for ProbeProvider<'_> {
    fn source(&self, item: ItemId) -> Option<SharedSource> {
        let inner = self.inner.source(item)?;
        let ahead = self.ahead.ahead_for(item, &inner);
        Some(Arc::new(Probe { inner, ahead, asked: self.asked.clone() }))
    }
}

impl DecodeAhead {
    /// Decode-ahead for the output frames `f0..f1`, rendered `batch` at a time.
    pub fn new(f0: i64, f1: i64, batch: i64) -> Self {
        Self { sources: Mutex::default(), threads: Mutex::default(), batch: batch.max(1), cursor: Mutex::new((f0, f1)), probed: Mutex::new(f0) }
    }

    /// Tell the threads what the output frames up to [`AHEAD_BATCHES`] batches after `f` (the
    /// batch about to render) will ask for: `plan` (the render's planning up to the decode) runs
    /// for each frame not probed yet with sources that only note the requests. Pixels are not
    /// touched.
    pub fn probe(&self, f: i64, sources: &dyn SourceProvider, plan: &(dyn Fn(i64, &dyn SourceProvider) + Sync)) {
        let end = self.cursor.lock().unwrap_or_else(PoisonError::into_inner).1;
        let to = (f + AHEAD_BATCHES * self.batch).min(end);
        let from = {
            let mut p = self.probed.lock().unwrap_or_else(PoisonError::into_inner);
            // (a later pass of a two-pass export starts again at the first frame)
            let from = if *p > to || *p < f { f } else { *p };
            *p = to;
            from
        };
        let probed: Vec<(i64, Vec<(Arc<Ahead>, Key)>)> = (from..to)
            .into_par_iter()
            .map(|g| {
                let asked = Arc::new(Mutex::new(Vec::new()));
                plan(g, &ProbeProvider { inner: sources, ahead: self, asked: asked.clone() });
                let asked = std::mem::take(&mut *asked.lock().unwrap_or_else(PoisonError::into_inner));
                (g, asked)
            })
            .collect();
        for a in self.sources.lock().unwrap_or_else(PoisonError::into_inner).values() {
            let mut st = a.lock();
            for (g, asked) in &probed {
                let mut keys: Vec<Key> = asked.iter().filter(|(b, _)| Arc::ptr_eq(a, b)).map(|(_, k)| *k).collect();
                keys.sort_unstable();
                keys.dedup();
                if *g >= st.cursor {
                    st.hints.insert(*g, keys);
                }
            }
            st.probed = st.probed.max(to);
            drop(st);
            a.wake.notify_all();
        }
    }

    /// Frames before `f` are rendered; the render continues at `f` (a later pass of a two-pass
    /// export starts again at the first frame: what was learned is dropped).
    pub fn set_cursor(&self, f: i64) {
        let end = {
            let mut c = self.cursor.lock().unwrap_or_else(PoisonError::into_inner);
            c.0 = f;
            c.1
        };
        for a in self.sources.lock().unwrap_or_else(PoisonError::into_inner).values() {
            let mut st = a.lock();
            if f < st.cursor {
                st.seen.clear();
                st.ready.clear();
                st.hints.clear();
                st.probed = 0;
                st.next = f;
            }
            st.cursor = f;
            st.end = end;
            st.ready.retain(|_, (g, _)| *g >= f);
            st.hints = st.hints.split_off(&f);
            st.seen = st.seen.split_off(&(f - 2));
            drop(st);
            a.wake.notify_all();
        }
    }

    /// Hits, misses and frames decoded ahead, over every source.
    pub fn stats(&self) -> AheadStats {
        let mut s = AheadStats::default();
        for a in self.sources.lock().unwrap_or_else(PoisonError::into_inner).values() {
            let st = a.lock().stats;
            s.hits += st.hits;
            s.misses += st.misses;
            s.decoded += st.decoded;
        }
        s
    }

    /// `src` (item `item`'s source) read through its decode-ahead thread (started on first use).
    fn wrap(&self, item: ItemId, src: SharedSource) -> SharedSource {
        match self.ahead_for(item, &src) {
            Some(a) => a as SharedSource,
            None => src,
        }
    }

    /// The decode-ahead thread of `src` (item `item`'s source), started on first use; None when
    /// it is not a movie (or no thread could start).
    fn ahead_for(&self, item: ItemId, src: &SharedSource) -> Option<Arc<Ahead>> {
        let info = src.info();
        let v = info.video.as_ref().filter(|_| matches!(info.kind, MediaKind::Movie | MediaKind::ImageSequence))?;
        let mut map = self.sources.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(a) = map.get(&item)
            && std::ptr::addr_eq(Arc::as_ptr(&a.inner), Arc::as_ptr(src))
        {
            return Some(a.clone());
        }
        // ~1.5 bytes a pixel at 8-bit 4:2:0 (more for 10-bit / 4:4:4: the budget is a guide)
        let frame_bytes = (v.width as usize * v.height as usize * 3 / 2).max(1);
        let depth = (AHEAD_BATCHES * self.batch).min((BUDGET / frame_bytes) as i64).max(self.batch);
        let (cursor, end) = *self.cursor.lock().unwrap_or_else(PoisonError::into_inner);
        let a = Arc::new(Ahead { inner: src.clone(), st: Mutex::new(State { cursor, end, depth, next: cursor, ..Default::default() }), wake: Condvar::new() });
        if let Some(old) = map.insert(item, a.clone()) {
            // the item's media changed (relinked): the old thread stops
            old.lock().stop = true;
            old.wake.notify_all();
        }
        drop(map);
        let runner = a.clone();
        match std::thread::Builder::new().name("export-decode-ahead".into()).spawn(move || runner.run()) {
            Ok(h) => self.threads.lock().unwrap_or_else(PoisonError::into_inner).push(h),
            // no thread: read the source directly
            Err(_) => return None,
        }
        Some(a)
    }
}

impl Drop for DecodeAhead {
    fn drop(&mut self) {
        for a in self.sources.get_mut().unwrap_or_else(PoisonError::into_inner).values() {
            a.lock().stop = true;
            a.wake.notify_all();
        }
        for h in self.threads.get_mut().unwrap_or_else(PoisonError::into_inner).drain(..) {
            let _ = h.join();
        }
    }
}

/// `inner`'s sources read through `ahead`.
pub(crate) struct AheadProvider<'a> {
    pub inner: &'a dyn SourceProvider,
    pub ahead: &'a DecodeAhead,
}

impl SourceProvider for AheadProvider<'_> {
    fn source(&self, item: ItemId) -> Option<SharedSource> {
        let src = self.inner.source(item)?;
        Some(self.ahead.wrap(item, src))
    }

    fn audio_dsp_context(&self) -> Option<&assembly_render::AudioDspContext> {
        self.inner.audio_dsp_context()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use assembly_color::ColorInfo;
    use assembly_media::VideoStreamInfo;
    use assembly_time::FrameRate;

    /// A movie that counts the frames it decodes.
    struct Movie(MediaInfo, Mutex<u64>);

    impl MediaSource for Movie {
        fn info(&self) -> &MediaInfo {
            &self.0
        }
        fn video_frame(&self, req: FrameRequest) -> assembly_media::Result<Arc<VideoFrame>> {
            *self.1.lock().unwrap() += 1;
            Ok(Arc::new(VideoFrame::rgba8(1, 1, vec![0; 4]).with_pts(req.time)))
        }
        fn audio(&self, _start: i64, _frames: usize, _sample_rate: u32) -> assembly_media::Result<assembly_frame::AudioBuffer> {
            Err(assembly_media::MediaError::NoStream("audio"))
        }
    }

    /// A probed export's decode-ahead serves every frame, the ones after a cut included (the step
    /// model alone cannot predict the first frames of the next clip).
    #[test]
    fn probed_frames_are_decoded_ahead_across_a_cut() {
        let video = VideoStreamInfo {
            width: 1,
            height: 1,
            frame_rate: FrameRate::FPS_30,
            par: (1, 1),
            codec: "test".into(),
            pixel_format: "RGBA 8-bit".into(),
            color: ColorInfo::SRGB_FULL,
            has_alpha: false,
            bitrate: None,
            hdr: None,
        };
        let info = MediaInfo {
            name: "m".into(),
            kind: MediaKind::Movie,
            duration: Tick::from_seconds_f64(100.0),
            video: Some(video),
            audio: None,
            container: "test".into(),
            start_timecode: None,
            file_size: None,
        };
        let movie: SharedSource = Arc::new(Movie(info, Mutex::new(0)));
        let sources = |_: ItemId| Some(movie.clone());
        // output frame g shows source frame g, then (a cut at 6) source frame 1000 + g
        let plan = |g: i64, s: &dyn SourceProvider| {
            let t = if g < 6 { g } else { 1000 + g };
            let _ = s.source(ItemId(1)).map(|src| src.video_frame(FrameRequest::full(Tick(t))));
        };
        let ahead = DecodeAhead::new(0, 12, 4);
        for f in (0..12).step_by(4) {
            ahead.set_cursor(f);
            ahead.probe(f, &sources, &plan);
            // the thread decodes the probed frames (up to the end: 12 < AHEAD_BATCHES batches)
            let t0 = std::time::Instant::now();
            while ahead.stats().decoded < 12 && t0.elapsed().as_secs() < 10 {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let provider = AheadProvider { inner: &sources, ahead: &ahead };
            for g in f..f + 4 {
                frame_scope(g, || plan(g, &provider));
            }
        }
        assert_eq!(ahead.stats(), AheadStats { hits: 12, misses: 0, decoded: 12 });
    }
}

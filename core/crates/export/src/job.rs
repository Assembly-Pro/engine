//! Step-wise export of the encoded-video formats (H.264 MP4/MOV, ProRes / DNxHR / Motion-JPEG MOV).
//!
//! [`Exporter::step`] renders, encodes and muxes one batch of frames (plus the audio up to its
//! end) per call, so a host without threads (the web app) can run an export a slice at a time
//! between UI frames; [`crate::export`] simply loops it on a worker thread.
//!
//! Before the first batch, loudness normalization (when enabled) measures the export range. A
//! two-pass VBR H.264 export renders and analyses every frame once (first pass, nothing written),
//! then encodes for real with the first pass's statistics.
//!
//! When a source's bytes are not available yet (asynchronous web reads mark
//! [`assembly_media::pending`]), the batch is rendered again on the next call: nothing is encoded
//! from frames or audio with missing media.
//!
//! Natively the steps overlap: while one batch is encoded and muxed (with its audio), the next
//! batch renders on the other cores ([`Exporter::step`] keeps it for the next call), so the
//! encoder never waits for a whole batch to render. The web (one thread) renders and encodes in
//! turn.
//!
//! The file does not depend on how many frames a step renders (one per core natively, one on the
//! web): packets go to the muxer in fixed groups of [`INTERLEAVE`] output frames, each followed by
//! the audio up to its end, so the same project and settings give the same bytes on any machine.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use assembly_isobmff::{Brand, Mp4Writer, PcmConfig, SampleEntry, TrackConfig, WriteSample, WriterOptions};
use assembly_project::{ItemId, Project};
use assembly_render::SourceProvider;
use assembly_time::FrameRate;
use rayon::prelude::*;

use crate::ahead::{AheadProvider, DecodeAhead};
use crate::audio_out::AudioOut;
use crate::gpu::GpuRenderer;
use crate::mxf_out::{MxfMux, MxfSetup};
use crate::pipeline::Pipeline;
use crate::settings::{AudioCodec, BitrateMode, Multiplexer};
use crate::{
    AudioEncoder, ColorSignal, EncodedPacket, EncoderFrame, ExportError, ExportSettings, Format, H264Pass, Out, Progress, Report, Result, VideoEncoder,
    audio_factories, export_range, frame_span, video_factories,
};
use assembly_media::memory::Window;

/// Output frames per interleaved group: the video packets of these frames, then the audio up to
/// their end, form one chunk of each track. Fixed (not the batch size, which follows the core
/// count) so the file layout is the same on every machine.
pub const INTERLEAVE: i64 = 16;

/// Render the next batch while the current one encodes (not on the web: one thread, and a pending
/// source must be seen by the thread that rendered it).
const PIPELINED: bool = cfg!(not(target_arch = "wasm32"));

/// Rendered output frames (RGBA8 or HDR floats, see [`Pipeline::frame`]).
type Frames = Vec<(Vec<u8>, Vec<f32>)>;

/// Render output frames `f..end`: on the GPU compositor when the export has one, else on the CPU
/// (each frame on its own core). With decode-ahead, sources are read through it. At most
/// `window` frames are in progress at once (it narrows when memory runs short, see
/// [`assembly_media::memory`]).
fn render(
    pipe: &Pipeline,
    gpu: Option<&Mutex<GpuRenderer>>,
    ahead: Option<&DecodeAhead>,
    window: &Window,
    f: i64,
    end: i64,
    sources: &dyn SourceProvider,
) -> Frames {
    let (unwrapped, wrapped) = (sources, ahead.map(|ahead| AheadProvider { inner: sources, ahead }));
    if let Some(ahead) = ahead {
        ahead.set_cursor(f);
    }
    let sources: &dyn SourceProvider = match &wrapped {
        Some(w) => w,
        None => sources,
    };
    match gpu {
        // the decode-ahead threads learn the coming frames' exact requests from the same planning,
        // up to the decode (the CPU path renders differently, so it keeps their step model)
        Some(gpu) => match ahead {
            #[cfg(not(target_arch = "wasm32"))]
            Some(ahead) => {
                rayon::join(|| ahead.probe(f, unwrapped, &|g, s| pipe.request_frames(g, s)), || crate::gpu::render(gpu, pipe, window, f, end, sources)).1
            }
            // the web build has no decode-ahead probe (`Pipeline::request_frames` is native only)
            _ => crate::gpu::render(gpu, pipe, window, f, end, sources),
        },
        None => {
            // `window` frames at a time (all of them at once unless memory is short)
            let mut out = Vec::with_capacity((end - f).max(0) as usize);
            let mut g = f;
            while g < end {
                let e = (g + window.get().max(1) as i64).min(end);
                out.par_extend((g..e).into_par_iter().map(|fi| {
                    let frame = crate::ahead::frame_scope(fi, || pipe.frame(fi, sources));
                    window.update();
                    frame
                }));
                g = e;
            }
            out
        }
    }
}

/// What one [`Exporter::step`] did.
#[derive(Debug)]
pub enum Step {
    /// A batch was encoded; call again.
    Progress,
    /// Media bytes are still loading: nothing was encoded, call again later.
    Pending,
    /// The file is complete.
    Done(Report),
}

/// An export of an encoded-video format, advanced one batch at a time.
pub struct Exporter {
    /// Sources decode exactly while the export lives (no VideoToolbox ProRes: its pictures are
    /// within a code of ours, and export bytes must not depend on the machine).
    _exact: assembly_media::cancel::ExactDecoding,
    /// With GPU rendering Off (the default), sources render on the CPU reference only (motion
    /// graphics skip appa-motion's GPU compositor), so the export is deterministic.
    _cpu: Option<assembly_media::cancel::CpuRendering>,
    pipe: Arc<Pipeline>,
    /// The batch starting at `next`, rendered during the previous step (see [`PIPELINED`]).
    pub(crate) ahead: Option<(i64, Frames)>,
    /// Steps overlap (starts as [`PIPELINED`]).
    pipelined: bool,
    /// The GPU compositor rendering the frames (None: the CPU renders them).
    gpu: Option<Arc<Mutex<GpuRenderer>>>,
    /// The GPU hands the encoder Y'CbCr (read without locking `gpu`, which the next batch's
    /// render holds while this one encodes).
    gpu_yuv: bool,
    /// Decode-ahead threads per source (natively; None on the web).
    decode_ahead: Option<Arc<DecodeAhead>>,
    /// Frames rendered at once, within the machine's memory budget.
    window: Arc<Window>,
    settings: ExportSettings,
    f0: i64,
    f1: i64,
    /// Next frame to render.
    next: i64,
    batch: i64,
    brand: Brand,
    venc: Box<dyn VideoEncoder>,
    aenc: Option<Box<dyn AudioEncoder>>,
    audio: Option<AudioOut>,
    /// The loudness pass ran (or is not needed).
    measured: bool,
    /// The first pass of a two-pass encode is running.
    first_pass: bool,
    /// Encoded video packets not written yet (the current [`INTERLEAVE`] group).
    queued: Vec<EncodedPacket>,
    /// Created after the first group was encoded (encoders may finalise their codec config then).
    mux: Option<Mp4Writer<Out>>,
    /// MXF exports write through this instead of `mux`.
    mxf: Option<MxfMux>,
    seq: ItemId,
    project: Arc<Project>,
    vt: usize,
    at: Option<usize>,
    t0: web_time::Instant,
    failed: bool,
}

/// Whether [`Exporter`] handles a format.
pub fn stepped(format: Format) -> bool {
    matches!(format, Format::H264 | Format::Hevc | Format::ProRes | Format::DnxHr | Format::Mjpeg | Format::MxfOp1a | Format::MxfOpAtom)
}

/// The GPU renderer of an export to `venc`: NV12 frames when the encoder takes them.
fn gpu_renderer(device: wgpu::Device, queue: wgpu::Queue, venc: &dyn VideoEncoder, w: u32, h: u32) -> Option<Arc<Mutex<GpuRenderer>>> {
    let mut g = GpuRenderer::new(device, queue)?;
    g.set_yuv(venc.takes_yuv().filter(|&l| crate::gpu::yuv_fits(l, w, h)));
    Some(Arc::new(Mutex::new(g)))
}

/// Below this memory budget (machines under ~30 GB of RAM) exports render graphics on the CPU
/// from the start: on appa-motion's GPU compositor a graphics-heavy export holds ~10 GB even one
/// frame at a time (uploaded layers, working textures, float layer copies), the CPU ~4-5 GB at full
/// speed. Footage still composites on the GPU.
const GRAPHICS_GPU_MIN_BUDGET: u64 = 12 << 30;

/// Whether an export with this memory budget renders its graphics on the CPU.
fn graphics_on_cpu(budget: Option<u64>) -> bool {
    budget.is_some_and(|b| b < GRAPHICS_GPU_MIN_BUDGET)
}

/// Whether `gpu` converts frames to Y'CbCr for the encoder.
fn gpu_yuv(gpu: &Option<Arc<Mutex<GpuRenderer>>>) -> bool {
    gpu.as_ref().is_some_and(|g| g.lock().unwrap_or_else(std::sync::PoisonError::into_inner).yuv().is_some())
}

fn make_venc(settings: &ExportSettings, w: u32, h: u32, rate: FrameRate) -> Result<Box<dyn VideoEncoder>> {
    video_factories()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find_map(|fac| fac(settings.video_format(), w, h, rate, settings))
        .ok_or_else(|| ExportError::Unsupported(format!("{} encoder not available yet", settings.video_format().label())))?
}

impl Exporter {
    /// Set up an export (encoder, output size, colour signalling); sets `progress.total`.
    pub fn new(project: Arc<Project>, seq: ItemId, settings: &ExportSettings, progress: &Progress) -> Result<Self> {
        if !stepped(settings.format) {
            return Err(ExportError::Unsupported(format!("{} is not a stepped export", settings.format.label())));
        }
        settings.validate()?;
        let q = project.sequence(seq).ok_or(ExportError::NoSequence)?;
        // HDR sequences export HDR (H.264 / ProRes / DNxHR) unless SDR is asked for; HEVC is
        // always SDR (Rec. 709, tone mapped)
        let pipe = q.settings.color;
        let hdr_out = pipe.working.is_hdr() && !settings.sdr && matches!(settings.video_format(), Format::H264 | Format::ProRes | Format::DnxHr);
        let mut settings = settings.clone();
        settings.signal = match (hdr_out, pipe.working) {
            (true, assembly_color::WorkingSpace::Rec2100Pq) => ColorSignal::PQ,
            (true, _) => ColorSignal::HLG,
            _ => ColorSignal::default(),
        };
        // bake the derived bitrate / keyframe values in for the encoder factories
        let r = settings.resolve(q.settings.width, q.settings.height, q.settings.frame_rate, q.settings.sample_rate);
        settings.bitrate_kbps = r.target_kbps;
        settings.max_bitrate_kbps = Some(r.max_kbps);
        settings.keyframe_distance = Some(r.keyint);
        settings.adaptive_bitrate = None;
        let two_pass = settings.video_format() == Format::H264 && settings.bitrate_mode == BitrateMode::Vbr2Pass;
        settings.h264_pass = if two_pass { H264Pass::First } else { H264Pass::Single };
        let range = export_range(&project, seq, &settings)?;
        let pipe = Pipeline::new(project.clone(), seq, &settings, hdr_out)?;
        let (f0, f1) = frame_span(pipe.rate, range);
        let nframes = (f1 - f0) as u64;
        if !settings.part_of_batch {
            progress.total.store(nframes * if two_pass { 2 } else { 1 }, Ordering::Relaxed);
            progress.set_status(format!("Exporting {} frames ({})", nframes, settings.format.label()));
        }
        let venc = make_venc(&settings, pipe.w, pipe.h, pipe.rate)?;
        let gpu = if settings.gpu == crate::GpuMode::Auto && pipe.gpu_plain() { crate::gpu::headless_device() } else { None };
        let gpu = gpu.and_then(|(d, q)| gpu_renderer(d, q, &*venc, pipe.w, pipe.h));
        if gpu.is_some() && !settings.part_of_batch {
            progress.set_status(format!("Exporting {} frames ({}, GPU)", nframes, settings.format.label()));
        }
        let batch = rayon::current_num_threads().clamp(2, 16) as i64;
        let brand = if settings.format.uses_multiplexer() && settings.multiplexer == Multiplexer::Mp4 { Brand::Mp4 } else { Brand::Mov };
        let audio = if settings.has_audio() { Some(AudioOut::new(project.clone(), seq, &settings, range)?) } else { None };
        let aenc: Option<Box<dyn AudioEncoder>> = match (&audio, settings.audio_codec()) {
            (Some(a), AudioCodec::Aac) => {
                let found =
                    audio_factories().read().unwrap_or_else(|e| e.into_inner()).iter().find_map(|f| f(settings.format, a.sr, a.channels as u32, &settings));
                Some(found.ok_or_else(|| ExportError::Unsupported("AAC encoder not available".into()))??)
            }
            _ => None,
        };
        let measured = !settings.effects.loudness.enabled || audio.is_none();
        Ok(Self {
            _exact: assembly_media::cancel::exact_decoding(),
            _cpu: (settings.gpu == crate::GpuMode::Off || graphics_on_cpu(assembly_media::memory::budget())).then(assembly_media::cancel::cpu_rendering),
            pipe: Arc::new(pipe),
            ahead: None,
            pipelined: PIPELINED,
            gpu_yuv: gpu_yuv(&gpu),
            gpu,
            decode_ahead: PIPELINED.then(|| Arc::new(DecodeAhead::new(f0, f1, batch))),
            window: Arc::new(Window::new(batch as usize)),
            f0,
            f1,
            next: f0,
            batch,
            brand,
            venc,
            aenc,
            audio,
            measured,
            first_pass: two_pass,
            queued: Vec::new(),
            mux: None,
            mxf: None,
            seq,
            project: project.clone(),
            vt: 0,
            at: None,
            t0: web_time::Instant::now(),
            failed: false,
            settings,
        })
    }

    /// Frames in the export.
    pub fn frames(&self) -> u64 {
        (self.f1 - self.f0).max(0) as u64
    }

    /// Frames per [`Self::step`] (default: one per core); 1 keeps web UI frames short.
    pub fn set_batch(&mut self, n: i64) {
        self.batch = n.max(1);
    }

    /// Overlap rendering the next batch with encoding this one (the default natively); off
    /// renders and encodes in turn, as the web does. The file is the same either way.
    pub fn set_pipelined(&mut self, on: bool) {
        self.pipelined = on;
    }

    /// Read sources through decode-ahead threads (the default natively); off decodes on the
    /// render workers only. The file is the same either way.
    pub fn set_decode_ahead(&mut self, on: bool) {
        self.decode_ahead = on.then(|| Arc::new(DecodeAhead::new(self.f0, self.f1, self.batch)));
    }

    /// Composite on this GPU device instead of the headless one (`None`: the CPU renders),
    /// before the first step. Ignored when the export's picture needs the CPU
    /// (`Pipeline::gpu_plain`).
    pub fn set_gpu_device(&mut self, device: Option<(wgpu::Device, wgpu::Queue)>) {
        self.gpu = device.filter(|_| self.pipe.gpu_plain()).and_then(|(d, q)| gpu_renderer(d, q, &*self.venc, self.pipe.w, self.pipe.h));
        self.gpu_yuv = gpu_yuv(&self.gpu);
    }

    /// Replace the video encoder (tests capture the frames it is given).
    #[cfg(test)]
    pub(crate) fn set_encoder(&mut self, venc: Box<dyn VideoEncoder>) {
        self.venc = venc;
        if let Some(g) = &self.gpu {
            g.lock().unwrap().set_yuv(self.venc.takes_yuv().filter(|&l| crate::gpu::yuv_fits(l, self.pipe.w, self.pipe.h)));
        }
        self.gpu_yuv = gpu_yuv(&self.gpu);
    }

    /// Whether the frames are composited on the GPU.
    pub fn uses_gpu(&self) -> bool {
        self.gpu.is_some()
    }

    /// Decode-ahead hits, misses and frames decoded so far.
    pub fn decode_ahead_stats(&self) -> Option<crate::AheadStats> {
        self.decode_ahead.as_ref().map(|a| a.stats())
    }

    fn sample_at_frame(&self, f: i64, sr: u32) -> i64 {
        self.pipe.rate.tick_of(f).to_units_floor(sr as i64)
    }

    fn write_audio(&mut self, planar: Option<Vec<Vec<f32>>>) -> Result<()> {
        if let Some(m) = self.mxf.as_mut() {
            return match planar {
                Some(buf) => m.write_audio(&buf),
                None => Ok(()),
            };
        }
        let (Some(at), Some(buf)) = (self.at, planar) else { return Ok(()) };
        let n = buf.first().map_or(0, Vec::len);
        if n == 0 {
            return Ok(());
        }
        let mux = self.mux.as_mut().ok_or_else(|| ExportError::Encode("internal: the container writer was not created".into()))?;
        match self.aenc.as_mut() {
            Some(a) => {
                for au in a.encode(&buf)? {
                    mux.write_sample(at, WriteSample { data: &au, duration: a.frame_size(), composition_offset: 0, is_sync: true })
                        .map_err(|e| ExportError::Io(e.to_string()))?;
                }
            }
            None => {
                let bps = if self.settings.audio.bits >= 24 { 3 } else { 2 };
                let mut pcm = Vec::with_capacity(n * buf.len() * bps);
                for i in 0..n {
                    for c in &buf {
                        let s = c[i].clamp(-1.0, 1.0);
                        if bps == 3 {
                            pcm.extend_from_slice(&((s * 8_388_607.0).round() as i32).to_le_bytes()[..3]);
                        } else {
                            pcm.extend_from_slice(&((s * 32767.0).round() as i16).to_le_bytes());
                        }
                    }
                }
                mux.write_sample(at, WriteSample { data: &pcm, duration: n as u32, composition_offset: 0, is_sync: true })
                    .map_err(|e| ExportError::Io(e.to_string()))?;
            }
        }
        Ok(())
    }

    fn write_video(&mut self, packets: Vec<EncodedPacket>) -> Result<()> {
        if let Some(m) = self.mxf.as_mut() {
            return m.write_video(packets);
        }
        let mux = self.mux.as_mut().ok_or_else(|| ExportError::Encode("internal: the container writer was not created".into()))?;
        for p in packets {
            mux.write_sample(self.vt, WriteSample { data: &p.data, duration: p.duration, composition_offset: p.composition_offset, is_sync: p.key })
                .map_err(|e| ExportError::Io(e.to_string()))?;
        }
        Ok(())
    }

    /// Create the muxer and its tracks (after the first batch was encoded).
    fn open_mux(&mut self) -> Result<()> {
        if self.settings.format.is_mxf() {
            let q = self.project.sequence(self.seq).ok_or(ExportError::NoSequence)?;
            // start timecode of the first exported frame, at the output rate
            let seq_rate = q.settings.frame_rate;
            let df = q.settings.drop_frame && self.pipe.rate.supports_drop_frame();
            let start = match self.settings.start_frame(self.pipe.rate, df)? {
                Some(f) => f,
                None => self.pipe.rate.frame_at(seq_rate.tick_of(q.start_timecode)) + self.f0,
            };
            let name = self.project.item(self.seq).map(|i| i.name.clone()).unwrap_or_default();
            self.mxf = Some(MxfMux::new(MxfSetup {
                settings: &self.settings,
                name,
                width: self.pipe.w,
                height: self.pipe.h,
                rate: self.pipe.rate,
                audio: self.audio.as_ref().map(|a| (a.sr, a.channels)),
                timecode: (start, q.settings.drop_frame),
            })?);
            return Ok(());
        }
        let file = Out::create(&self.settings)?;
        let mut opts = WriterOptions::new(self.brand);
        opts.metadata = self.settings.metadata.udta();
        let mut mux = Mp4Writer::new(file, opts).map_err(|e| ExportError::Io(e.to_string()))?;
        let mut vcfg = TrackConfig::new(self.venc.sample_entry(), self.venc.timescale());
        vcfg.media_start = self.venc.media_start();
        self.vt = mux.add_track(vcfg).map_err(|e| ExportError::Io(e.to_string()))?;
        // EXP-080: Set Start Timecode → a QuickTime timecode track on the video
        let df = self.project.sequence(self.seq).is_some_and(|q| q.settings.drop_frame) && self.pipe.rate.supports_drop_frame();
        if let Some(f) = self.settings.start_frame(self.pipe.rate, df)? {
            let r = self.pipe.rate;
            let tc = assembly_isobmff::TimecodeConfig {
                flags: u32::from(df),
                timescale: u32::try_from(r.num).unwrap_or(0),
                frame_duration: u32::try_from(r.den).unwrap_or(0),
                frames_per_second: u8::try_from(r.timecode_base()).unwrap_or(0),
                start_frame: None,
                name: None,
            };
            mux.add_timecode_track(self.vt, tc, u32::try_from(f).unwrap_or(0)).map_err(|e| ExportError::Io(e.to_string()))?;
        }
        // EXP-031: Embed in Output File → a CEA-608 caption track (29.97 fps samples, one `cdat`
        // pair each; a sample lasts until the next pair, leading gap = padding).
        if let Some(&(last, ..)) = self.settings.cc608.last() {
            let ct = mux.add_track(TrackConfig::new(SampleEntry::cea608(), 30000)).map_err(|e| ExportError::Io(e.to_string()))?;
            let mut prev = 0i64;
            let mut pending = (0x80u8, 0x80u8); // parity-coded padding (0x00, 0x00)
            for &(f, b1, b2) in self.settings.cc608.iter().chain(std::iter::once(&(last + 1, 0, 0))) {
                if f > prev {
                    let data = [0, 0, 0, 10, b'c', b'd', b'a', b't', pending.0, pending.1];
                    let duration = u32::try_from((f - prev) * 1001).unwrap_or(u32::MAX);
                    mux.write_sample(ct, WriteSample { data: &data, duration, composition_offset: 0, is_sync: true })
                        .map_err(|e| ExportError::Io(e.to_string()))?;
                    prev = f;
                }
                pending = (b1, b2);
            }
        }
        // Format CEA-708: a `c708` track, one `ccdp` box per packet
        if !self.settings.cc708.is_empty() {
            let ct = mux.add_track(TrackConfig::new(SampleEntry::cea708(), 30000)).map_err(|e| ExportError::Io(e.to_string()))?;
            let cc = &self.settings.cc708;
            for (k, (f, cdp)) in cc.iter().enumerate() {
                let next = cc.get(k + 1).map_or(f + 1, |n| n.0);
                let mut data = Vec::with_capacity(cdp.len() + 8);
                data.extend_from_slice(&u32::try_from(cdp.len() + 8).unwrap_or(0).to_be_bytes());
                data.extend_from_slice(b"ccdp");
                data.extend_from_slice(cdp);
                let duration = u32::try_from((next - f).max(1) * 1001).unwrap_or(u32::MAX);
                mux.write_sample(ct, WriteSample { data: &data, duration, composition_offset: 0, is_sync: true })
                    .map_err(|e| ExportError::Io(e.to_string()))?;
            }
        }
        self.at = match (&self.audio, &self.aenc) {
            (None, _) => None,
            (Some(a), Some(enc)) => {
                let mut c = TrackConfig::new(enc.sample_entry(), a.sr);
                c.media_start = Some(enc.priming() as i64);
                Some(mux.add_track(c).map_err(|e| ExportError::Io(e.to_string()))?)
            }
            (Some(a), None) => {
                let bits = if self.settings.audio.bits >= 24 { 24 } else { 16 };
                let pcm = PcmConfig { bits, float: false, big_endian: false, signed: true, channels: a.channels as _, sample_rate: a.sr as f64 };
                Some(mux.add_track(TrackConfig::new(SampleEntry::pcm(pcm), a.sr)).map_err(|e| ExportError::Io(e.to_string()))?)
            }
        };
        self.mux = Some(mux);
        Ok(())
    }

    fn pending(&mut self) -> Step {
        if let Some(audio) = self.audio.as_mut() {
            audio.discard_pending();
        }
        Step::Pending
    }

    /// Render, encode and mux the next batch (or finish the file).
    pub fn step(&mut self, sources: &dyn SourceProvider, progress: &Progress) -> Result<Step> {
        if self.failed {
            return Err(ExportError::Encode("export stopped; start a new export to retry".into()));
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.step_inner(sources, progress)))
            .unwrap_or_else(|_| Err(ExportError::Encode("internal encoder error (see the crash log); start a new export to retry".into())));
        if let Err(error) = &result {
            self.failed = true;
            // Release attempt-owned partial files even while the caller retains the job.
            self.mux.take();
            self.mxf.take();
            *progress.error.lock().unwrap_or_else(|e| e.into_inner()) = Some(error.to_string());
            progress.finished.store(true, Ordering::Relaxed);
        }
        result
    }

    fn step_inner(&mut self, sources: &dyn SourceProvider, progress: &Progress) -> Result<Step> {
        if progress.cancel.load(Ordering::Relaxed) {
            return Err(ExportError::Cancelled);
        }
        let _ = assembly_media::pending::take();
        if let Some(audio) = self.audio.as_mut() {
            let (rate, sr, f0, next) = (self.pipe.rate, audio.sr, self.f0, self.next);
            let untils = ((f0 + INTERLEAVE)..=next).step_by(INTERLEAVE as usize).map(|frame| rate.tick_of(frame).to_units_floor(sr as i64));
            match audio.replay(sources, untils, &|| progress.cancel.load(Ordering::Relaxed)) {
                Err(ExportError::MediaPending) => return Ok(self.pending()),
                result => result?,
            }
        }
        if !self.measured {
            if !self.settings.part_of_batch {
                progress.set_status("Measuring loudness");
            }
            let a = self.audio.as_mut().ok_or_else(|| ExportError::Encode("internal: the audio pipeline was not created".into()))?;
            match a.measure(&self.settings, sources, &|| progress.cancel.load(Ordering::Relaxed)) {
                Err(ExportError::MediaPending) => return Ok(self.pending()),
                result => result?,
            }
            if assembly_media::pending::take() {
                return Ok(self.pending());
            }
            *progress.loudness.lock().unwrap_or_else(|e| e.into_inner()) = a.loudness;
            self.measured = true;
            if !self.settings.part_of_batch {
                progress.set_status(format!("Exporting {} frames ({})", self.frames(), self.settings.format.label()));
            }
            return Ok(Step::Progress);
        }
        if self.next < self.f1 {
            // fewer frames at once first (big machines keep the GPU); graphics move to the CPU only
            // when that is not enough
            if self._cpu.is_none() && self.window.stuck() {
                self.lighten();
            } else if self.window.pressed() {
                self.window.tell("rendering fewer frames at once");
            }
            let (f, end) = (self.next, (self.next + self.batch).min(self.f1));
            let frames = match self.ahead.take() {
                Some((at, frames)) if at == f && frames.len() as i64 == end - f => frames,
                _ => render(&self.pipe, self.gpu.as_deref(), self.decode_ahead.as_deref(), &self.window, f, end, sources),
            };
            let following = (end, (end + self.batch).min(self.f1));
            if !self.pipelined || following.0 >= following.1 {
                return self.encode_batch(frames, f, end, sources, progress);
            }
            // the encode stays on this thread (media-pending flags are per thread), the next batch
            // renders on the pool
            let (pipe, gpu, decode_ahead, window) = (self.pipe.clone(), self.gpu.clone(), self.decode_ahead.clone(), self.window.clone());
            let mut ahead = None;
            let step = rayon::in_place_scope(|scope| {
                scope.spawn(|_| ahead = Some(render(&pipe, gpu.as_deref(), decode_ahead.as_deref(), &window, following.0, following.1, sources)));
                self.encode_batch(frames, f, end, sources, progress)
            })?;
            if matches!(step, Step::Progress) {
                self.ahead = ahead.map(|frames| (following.0, frames));
            }
            return Ok(step);
        }
        self.finish_pass(sources, progress)
    }

    /// The render stayed near the memory budget at one frame at once, with graphics on appa-motion's GPU compositor (its
    /// full-frame float layers and caches are most of an export's memory): render the rest of
    /// the graphics on the CPU, which holds far less at once.
    fn lighten(&mut self) {
        self._cpu = Some(assembly_media::cancel::cpu_rendering());
        self.window.restart();
        self.window.tell("rendering this export's graphics on the CPU (it holds less at once)");
    }

    /// Encode and mux the rendered frames `f..end` (with the audio of every interleave group
    /// ending among them).
    fn encode_batch(&mut self, frames: Frames, f: i64, end: i64, sources: &dyn SourceProvider, progress: &Progress) -> Result<Step> {
        if self.first_pass {
            if assembly_media::pending::take() {
                return Ok(self.pending());
            }
            self.encode(&frames, f)?;
            progress.done.fetch_add((end - f) as u64, Ordering::Relaxed);
            self.next = end;
            return Ok(Step::Progress);
        }
        // the audio of every interleave group that ends in this batch (before encoding, so a
        // pending source can still make the batch run again)
        let cuts: Vec<i64> = (f + 1..=end).filter(|&g| (g - self.f0) % INTERLEAVE == 0).collect();
        if assembly_media::pending::take() {
            return Ok(self.pending());
        }
        let mixed = if let Some(sr) = self.audio.as_ref().map(|a| a.sr) {
            let untils: Vec<i64> = cuts.iter().map(|&g| self.sample_at_frame(g, sr)).collect();
            match self.audio.as_mut().map(|a| a.pull_batch(&untils, sources)).transpose() {
                Err(ExportError::MediaPending) => return Ok(self.pending()),
                result => result?.unwrap_or_default(),
            }
        } else {
            Vec::new()
        };
        let mut mixed = mixed.into_iter();
        for (k, packets) in self.encode(&frames, f)?.into_iter().enumerate() {
            let fi = f + k as i64;
            self.queued.extend(packets);
            if cuts.contains(&(fi + 1)) {
                if self.mux.is_none() && self.mxf.is_none() {
                    self.open_mux()?;
                }
                let packets = std::mem::take(&mut self.queued);
                self.write_video(packets)?;
                self.write_audio(mixed.next().flatten())?;
            }
        }
        progress.done.fetch_add((end - f) as u64, Ordering::Relaxed);
        self.next = end;
        Ok(Step::Progress)
    }

    /// After the last batch: start the second pass of a two-pass encode, or finish the file.
    fn finish_pass(&mut self, sources: &dyn SourceProvider, progress: &Progress) -> Result<Step> {
        if self.first_pass {
            // end of the analysis pass: encode for real with its statistics
            let _ = self.venc.flush()?;
            let stats = self.venc.pass_stats().ok_or_else(|| ExportError::Encode("two-pass statistics missing".into()))?;
            self.settings.h264_pass = H264Pass::Second(stats);
            self.venc = make_venc(&self.settings, self.pipe.w, self.pipe.h, self.pipe.rate)?;
            self.first_pass = false;
            self.next = self.f0;
            return Ok(Step::Progress);
        }
        let mixed = match self.audio.as_mut().map(|a| a.rest(sources)).transpose() {
            Err(ExportError::MediaPending) => return Ok(self.pending()),
            result => result?.flatten(),
        };
        if assembly_media::pending::take() {
            return Ok(self.pending());
        }
        if self.mux.is_none() && self.mxf.is_none() {
            self.open_mux()?;
        }
        let mut tail = std::mem::take(&mut self.queued);
        tail.extend(self.venc.flush()?);
        self.write_video(tail)?;
        self.write_audio(mixed)?;
        if let (Some(at), Some(a)) = (self.at, self.aenc.as_mut()) {
            let fs = a.frame_size();
            let mux = self.mux.as_mut().ok_or_else(|| ExportError::Encode("internal: the container writer was not created".into()))?;
            for au in a.flush()? {
                mux.write_sample(at, WriteSample { data: &au, duration: fs, composition_offset: 0, is_sync: true })
                    .map_err(|e| ExportError::Io(e.to_string()))?;
            }
        }
        let (bytes, extra_files) = match self.mxf.take() {
            Some(m) => m.finish(&self.settings)?,
            None => {
                let w = self
                    .mux
                    .take()
                    .ok_or_else(|| ExportError::Encode("internal: the container writer was not created".into()))?
                    .finish()
                    .map_err(|e| ExportError::Io(e.to_string()))?;
                (w.finish(&self.settings)?, Vec::new())
            }
        };
        let secs = self.t0.elapsed().as_secs_f64();
        let nframes = self.frames();
        if !self.settings.part_of_batch {
            progress.finished.store(true, Ordering::Relaxed);
            progress.set_status(format!("Done in {secs:.1}s"));
        }
        Ok(Step::Done(Report {
            path: self.settings.path.clone(),
            frames: nframes,
            seconds: secs,
            bytes,
            render_fps: nframes as f64 / secs.max(1e-6),
            renderer: if self.gpu.is_some() { "gpu" } else { "cpu" }.into(),
            decode_ahead: self.decode_ahead_stats().map(|s| (s.hits, s.misses)),
            extra_files,
        }))
    }

    /// Encode the rendered frames starting at output frame `f`: each frame's packets.
    fn encode(&mut self, frames: &[(Vec<u8>, Vec<f32>)], f: i64) -> Result<Vec<Vec<EncodedPacket>>> {
        // GPU frames converted for the encoder carry Y'CbCr bytes in place of RGBA
        let yuv = self.gpu_yuv;
        let frames: Vec<EncoderFrame> = frames
            .iter()
            .enumerate()
            .map(|(k, (rgba, hdr))| EncoderFrame {
                width: self.pipe.w,
                height: self.pipe.h,
                rgba: if yuv { &[] } else { rgba },
                yuv: yuv.then_some(rgba.as_slice()),
                hdr: self.pipe.hdr_out.then_some(hdr.as_slice()),
                index: (f - self.f0) as u64 + k as u64,
            })
            .collect();
        self.venc.encode_frames(&frames)
    }
}

#[cfg(all(test, unix))]
mod ownership_tests {
    use super::*;

    struct FailedEncoder(bool);
    impl VideoEncoder for FailedEncoder {
        fn sample_entry(&self) -> SampleEntry {
            SampleEntry::jpeg(320, 180)
        }
        fn timescale(&self) -> u32 {
            24
        }
        fn encode(&mut self, _: &EncoderFrame) -> Result<Vec<EncodedPacket>> {
            if self.0 {
                panic!("synthetic encoder panic after output creation");
            }
            Err(ExportError::Encode("synthetic encoder failure after output creation".into()))
        }
        fn flush(&mut self) -> Result<Vec<EncodedPacket>> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn failed_encoder_releases_partial_output_for_retry() {
        for panic in [false, true] {
            let (project, seq, sources) = crate::tests::project();
            let path = std::env::temp_dir().join(format!("fc-encoder-retry-{}-{panic}.mov", std::process::id()));
            let _ = std::fs::remove_file(&path);
            let settings = ExportSettings { format: Format::Mjpeg, path: path.to_string_lossy().into_owned(), ..Default::default() };
            let progress = Progress::default();
            let mut exporter = Exporter::new(project.clone(), seq, &settings, &progress).unwrap();
            exporter.set_batch(16);
            assert!(matches!(exporter.step(&sources, &progress).unwrap(), Step::Progress));
            let partial = path.with_file_name(format!(".{}.partial", path.file_name().unwrap().to_string_lossy()));
            assert!(partial.exists() && !path.exists(), "an unfinished export is written next to the destination");
            exporter.venc = Box::new(FailedEncoder(panic));
            assert!(matches!(exporter.step(&sources, &progress), Err(ExportError::Encode(_))));
            assert!(!partial.exists() && !path.exists());
            assert!(progress.finished.load(Ordering::Relaxed));
            assert!(progress.error.lock().unwrap().is_some());
            assert!(crate::export(&project, seq, &settings, &sources, &Progress::default()).unwrap().bytes > 0);
        }
    }
}

#[cfg(test)]
mod memory_tests {
    use super::*;

    #[test]
    fn graphics_render_on_the_cpu_only_on_small_budgets() {
        const GB: u64 = 1 << 30;
        // 16 GB laptop (6.4 GB budget) and 8 GB (3.2): CPU; 64 GB (25.6): GPU; unknown RAM: GPU
        assert!(graphics_on_cpu(Some(assembly_media::memory::budget_for(16 * GB))));
        assert!(graphics_on_cpu(Some(assembly_media::memory::budget_for(8 * GB))));
        assert!(!graphics_on_cpu(Some(assembly_media::memory::budget_for(32 * GB))));
        assert!(!graphics_on_cpu(Some(assembly_media::memory::budget_for(64 * GB))));
        assert!(!graphics_on_cpu(None));
    }
}

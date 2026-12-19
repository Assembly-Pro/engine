//! Media Foundation (Windows) hardware H.264 and HEVC encoding for exports
//! (`assembly_export::VideoEncoder`), the counterpart of [`crate::vt_encode`].
//!
//! **Status: code complete and cross-compiled, not yet run on Windows** (no Windows machine in the
//! 2026-11-21 Windows-full run). `docs/perf-lanes/windows.md` has the checklist to verify it.
//!
//! - **Hardware required.** The encoder MFT comes from `MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER,
//!   MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER)` for NV12 (P010 for HEVC Main 10) in and
//!   H.264 / HEVC out; candidates are tried in the order Media Foundation sorts them (the GPU
//!   vendor's encoder: NVENC, Quick Sync, AMF). Hardware MFTs are asynchronous: they are unlocked
//!   (`MF_TRANSFORM_ASYNC_UNLOCK`) and driven by their events (`METransformNeedInput` /
//!   `METransformHaveOutput` / `METransformDrainComplete`), polled with a timeout so a stuck driver
//!   is an error, not a hang. A synchronous one (if a driver registers one) is driven the
//!   `ProcessInput` / `ProcessOutput` way. A D3D11-aware MFT gets a device through an
//!   `IMFDXGIDeviceManager`; input pictures are system-memory buffers either way.
//! - **Settings** are VideoToolbox's ([`crate::hwenc::plan`]): average bitrate, VBR peak
//!   (peak-constrained VBR) or CBR, keyframe distance, profile (H.264 Baseline / Main / High, HEVC
//!   Main / Main 10; level automatic), no B-frames, BT.709 video-range tags. Pictures are converted
//!   by the export's own BT.709 converters and packed as NV12 / P010.
//! - **Output** is Annex B: parameter sets are taken out into the `avcC` / `hvcC` (muxed as
//!   `avc1` / `hvc1`), samples get 4-byte length prefixes ([`crate::hwenc::to_sample`]). Output must
//!   come in presentation order (sample times increasing); anything else is an error.
//! - **Never a lost export.** The factory declines (Assembly Pro Engine's encoder writes the file) when
//!   Hardware encoding is off, `APPA_WINDOWS_HW_ENCODE` is not `1`, for what [`crate::hwenc::plan`]
//!   declines, when no hardware MFT takes the settings, when its self-test fails (the first export
//!   of each kind and size encodes 6 frames of a test pattern and decodes them with our own decoder:
//!   every plane must match, [`crate::hwenc::self_test`]), and after a hardware encoder failed
//!   mid-export in this process. A failure on the first frame switches to the software encoder
//!   transparently ([`crate::hwenc::FallbackEncoder`]); a later one stops the export with the
//!   reason (the next export is in software). No unwrap / panic; every `unsafe` block has a
//!   `// SAFETY:` comment; no callback runs on an OS thread.

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use assembly_export::{EncodedPacket, EncoderFrame, ExportError, ExportSettings, Format, Result, VideoEncoder};
use assembly_isobmff::SampleEntry;
use assembly_time::FrameRate;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncCommonMaxBitRate, CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVDefaultBPictureCount,
    CODECAPI_AVEncMPVGOPSize, ICodecAPI, IMFActivate, IMFDXGIDeviceManager, IMFMediaEventGenerator, IMFMediaType, IMFSample, IMFTransform,
    METransformDrainComplete, METransformHaveOutput, METransformNeedInput, MF_E_NO_EVENTS_AVAILABLE, MF_E_NOTACCEPTING, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_STREAM_CHANGE, MF_EVENT_FLAG_NO_WAIT, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
    MF_MT_MAJOR_TYPE, MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_MT_TRANSFER_FUNCTION,
    MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_VIDEO_PRIMARIES, MF_MT_YUV_MATRIX, MF_SA_D3D11_AWARE, MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFNominalRange_16_235, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_FRIENDLY_NAME_Attribute, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM,
    MFT_MESSAGE_NOTIFY_END_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_MESSAGE_TYPE, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_HEVC,
    MFVideoFormat_NV12, MFVideoFormat_P010, MFVideoInterlace_Progressive, MFVideoPrimaries_BT709, MFVideoTransFunc_709, MFVideoTransferMatrix_BT709,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface};

use crate::hwenc::{EncKind, EncodePlan, FallbackEncoder, ParamSets, frame_time_100ns, pack_nv12, pack_p010, pack_pair, plan, to_sample};
use crate::mediafoundation::{com_ready, d3d11_device, err, mf_started};

/// How long the encoder may stay silent while we wait for it (an answer to an input, a drain).
const EVENT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the first frame waits for its output (so the parameter sets are known early).
const FIRST_OUTPUT_WAIT: Duration = Duration::from_secs(2);
/// `ProcessOutput` calls per pull before giving up (a synchronous encoder that keeps producing).
const MAX_PULLS: usize = 256;
/// Encoder MFTs tried before giving up.
const MAX_CANDIDATES: usize = 8;

/// A set-up encoder MFT.
struct Mft {
    transform: IMFTransform,
    activate: IMFActivate,
    /// The event queue of an asynchronous MFT (`None`: synchronous).
    events: Option<IMFMediaEventGenerator>,
    /// `METransformNeedInput` events not yet answered with an input.
    need_input: u32,
    /// The MFT allocates its own output samples; otherwise we give it a buffer of this size.
    provides_samples: bool,
    out_size: u32,
    name: String,
    _manager: Option<IMFDXGIDeviceManager>,
    _device: Option<ID3D11Device>,
}

// SAFETY: Media Foundation transforms, their event queues and D3D11 devices (multithread
// protected) are free-threaded COM objects; the encoder owning an `Mft` uses it from one thread at
// a time (behind a mutex), and every call into it initialises COM on the calling thread first.
unsafe impl Send for Mft {}

impl Drop for Mft {
    fn drop(&mut self) {
        // SAFETY: valid interfaces; ending streaming and shutting the activation down release the
        // MFT's resources (failures ignored: nothing is left to do).
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            let _ = self.activate.ShutdownObject();
        }
    }
}

/// One encoder output: the Annex B bytes and the sample time (100 ns), if the MFT set one.
type Output = (Vec<u8>, Option<i64>);

/// The hardware encoder MFTs for `plan`, in Media Foundation's order.
fn candidates(p: &EncodePlan) -> std::result::Result<Vec<IMFActivate>, String> {
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: if p.ten_bit() { MFVideoFormat_P010 } else { MFVideoFormat_NV12 } };
    let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: subtype(p.kind) };
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    // SAFETY: valid pointers to locals; on success MF returns a CoTaskMemAlloc'ed array of `count`
    // activation objects, each holding a reference we take over below.
    unsafe { MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, Some(&input), Some(&output), &mut list, &mut count) }
        .map_err(err("MFTEnumEx"))?;
    if list.is_null() {
        return Ok(Vec::new());
    }
    // SAFETY: `list` holds `count` initialised entries (MFTEnumEx); `take` moves each reference
    // out, so freeing the array afterwards leaks nothing and releases nothing twice.
    let found = unsafe { std::slice::from_raw_parts_mut(list, count as usize) }.iter_mut().filter_map(Option::take).collect();
    // SAFETY: the array was allocated by MFTEnumEx with CoTaskMemAlloc and is not used again.
    unsafe { CoTaskMemFree(Some(list as *const c_void)) };
    Ok(found)
}

fn subtype(kind: EncKind) -> GUID {
    match kind {
        EncKind::H264 => MFVideoFormat_H264,
        EncKind::Hevc { .. } => MFVideoFormat_HEVC,
    }
}

/// The MFT's friendly name (for the log), or "unnamed".
fn friendly_name(a: &IMFActivate) -> String {
    // SAFETY: valid attribute store; the buffer holds the reported length plus the terminator.
    unsafe {
        let Ok(n) = a.GetStringLength(&MFT_FRIENDLY_NAME_Attribute) else { return "unnamed".into() };
        let mut buf = vec![0u16; (n as usize).min(1024) + 1];
        if a.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut buf, None).is_err() {
            return "unnamed".into();
        }
        String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(buf.len())])
    }
}

/// BT.709 video-range colour tags, the frame size / rate and square pixels on a media type.
fn set_video_attrs(ty: &IMFMediaType, p: &EncodePlan) -> std::result::Result<(), String> {
    // SAFETY: a valid media type; attribute writes with valid GUID pointers.
    unsafe {
        ty.SetUINT64(&MF_MT_FRAME_SIZE, pack_pair(p.width, p.height)).map_err(err("MF_MT_FRAME_SIZE"))?;
        ty.SetUINT64(&MF_MT_FRAME_RATE, pack_pair(p.rate.num as u32, p.rate.den as u32)).map_err(err("MF_MT_FRAME_RATE"))?;
        ty.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_pair(1, 1)).map_err(err("MF_MT_PIXEL_ASPECT_RATIO"))?;
        ty.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).map_err(err("MF_MT_INTERLACE_MODE"))?;
        // tags are hints: an MFT that refuses one still encodes BT.709 (the muxer writes `colr`)
        let _ = ty.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
        let _ = ty.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32);
        let _ = ty.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
        let _ = ty.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32);
    }
    Ok(())
}

/// Rate control, bitrates, keyframe distance and no B-frames through `ICodecAPI` (before the
/// media types, as the encoders ask). B-frames off must hold (our samples carry no composition
/// offsets); the rest are best effort, logged when refused.
fn set_codec_api(t: &IMFTransform, p: &EncodePlan, name: &str) -> std::result::Result<(), String> {
    let Ok(api) = t.cast::<ICodecAPI>() else {
        log::info!("{name}: no ICodecAPI; encoder defaults for rate control");
        return Ok(());
    };
    let set = |key: &GUID, value: VARIANT, what: &str| {
        // SAFETY: a valid interface, GUID and VARIANT (VT_UI4) for the call.
        let r = unsafe { api.SetValue(key, &value) };
        if let Err(e) = &r {
            log::info!("{name}: {what} not set ({e})");
        }
        r.is_ok()
    };
    set(&CODECAPI_AVEncCommonRateControlMode, VARIANT::from(p.rate_mode.codecapi_value()), "rate control mode");
    set(&CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(p.bitrate), "mean bitrate");
    if p.rate_mode == crate::hwenc::RateMode::PeakVbr {
        set(&CODECAPI_AVEncCommonMaxBitRate, VARIANT::from(p.max_bitrate), "max bitrate");
    }
    set(&CODECAPI_AVEncMPVGOPSize, VARIANT::from(p.gop), "GOP size");
    if !set(&CODECAPI_AVEncMPVDefaultBPictureCount, VARIANT::from(0u32), "B-frame count") {
        // not fatal: frame reordering is caught on the output (sample times must increase)
        log::info!("{name}: B-frames could not be turned off explicitly");
    }
    Ok(())
}

impl Mft {
    /// Set up one candidate for `p`, or why it does not take the export.
    fn new(activate: IMFActivate, p: &EncodePlan) -> std::result::Result<Mft, String> {
        let name = friendly_name(&activate);
        // SAFETY: a valid activation object; activation creates the MFT.
        let transform: IMFTransform = unsafe { activate.ActivateObject() }.map_err(err("ActivateObject"))?;
        let mut m =
            Mft { transform, activate, events: None, need_input: 0, provides_samples: false, out_size: 0, name: name.clone(), _manager: None, _device: None };
        let t = m.transform.clone();
        // SAFETY: valid interfaces; attribute reads / writes with valid GUID pointers.
        let (asynchronous, d3d11) = unsafe {
            match t.GetAttributes() {
                Ok(attrs) => {
                    let asynchronous = attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0;
                    if asynchronous {
                        attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1).map_err(err("MF_TRANSFORM_ASYNC_UNLOCK"))?;
                    }
                    (asynchronous, attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) != 0)
                }
                Err(_) => (false, false),
            }
        };
        if asynchronous {
            m.events = Some(t.cast::<IMFMediaEventGenerator>().map_err(err("IMFMediaEventGenerator"))?);
        }
        if d3d11 {
            match d3d11_device() {
                // SAFETY: a valid transform; the manager is a live COM interface the transform
                // AddRefs; we keep our reference for the MFT's lifetime.
                Ok((device, manager)) => match unsafe { t.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize) } {
                    Ok(()) => {
                        m._manager = Some(manager);
                        m._device = Some(device);
                    }
                    Err(e) => log::info!("{name}: no D3D11 device manager ({e}); system-memory input"),
                },
                Err(e) => log::info!("{name}: no D3D11 device ({e}); system-memory input"),
            }
        }
        set_codec_api(&t, p, &name)?;
        // SAFETY: valid transform and media types; attribute writes with valid GUID pointers. An
        // encoder takes its output type first, then the input type.
        unsafe {
            let out = MFCreateMediaType().map_err(err("MFCreateMediaType"))?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(err("MF_MT_MAJOR_TYPE"))?;
            out.SetGUID(&MF_MT_SUBTYPE, &subtype(p.kind)).map_err(err("MF_MT_SUBTYPE"))?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, p.bitrate).map_err(err("MF_MT_AVG_BITRATE"))?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, p.profile).map_err(err("MF_MT_MPEG2_PROFILE"))?;
            set_video_attrs(&out, p)?;
            t.SetOutputType(0, &out, 0).map_err(err("SetOutputType"))?;

            let want = if p.ten_bit() { MFVideoFormat_P010 } else { MFVideoFormat_NV12 };
            let input = MFCreateMediaType().map_err(err("MFCreateMediaType"))?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(err("MF_MT_MAJOR_TYPE"))?;
            input.SetGUID(&MF_MT_SUBTYPE, &want).map_err(err("MF_MT_SUBTYPE"))?;
            input.SetUINT32(&MF_MT_DEFAULT_STRIDE, p.input_stride()).map_err(err("MF_MT_DEFAULT_STRIDE"))?;
            set_video_attrs(&input, p)?;
            t.SetInputType(0, &input, 0).map_err(err("SetInputType"))?;

            let info = t.GetOutputStreamInfo(0).map_err(err("GetOutputStreamInfo"))?;
            m.provides_samples = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32 != 0;
            m.out_size = info.cbSize;
            t.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(err("NOTIFY_BEGIN_STREAMING"))?;
            t.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(err("NOTIFY_START_OF_STREAM"))?;
        }
        Ok(m)
    }

    fn message(&self, m: MFT_MESSAGE_TYPE, what: &str) -> std::result::Result<(), String> {
        // SAFETY: a valid transform; these messages carry no pointer parameter.
        unsafe { self.transform.ProcessMessage(m, 0) }.map_err(err(what))
    }

    /// The next event of an asynchronous MFT: `Ok(None)` when none arrived within `wait`
    /// (`Duration::ZERO`: only what is queued). A failed event status is an error.
    fn next_event(&self, wait: Duration) -> std::result::Result<Option<u32>, String> {
        let Some(events) = self.events.as_ref() else { return Ok(None) };
        let deadline = Instant::now() + wait;
        loop {
            // SAFETY: a valid event generator; the non-blocking call returns at once.
            match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(ev) => {
                    // SAFETY: a valid event; plain getters.
                    let (ty, status) = unsafe { (ev.GetType().map_err(err("IMFMediaEvent::GetType"))?, ev.GetStatus().map_err(err("GetStatus"))?) };
                    if status.is_err() {
                        return Err(format!("{}: encoder event {ty} failed ({status:?})", self.name));
                    }
                    return Ok(Some(ty));
                }
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                    if Instant::now() >= deadline {
                        return Ok(None);
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(e) => return Err(format!("{}: GetEvent failed ({e})", self.name)),
            }
        }
    }

    /// Handle one event of an asynchronous MFT; returns its type.
    fn on_event(&mut self, ty: u32, out: &mut Vec<Output>) -> std::result::Result<u32, String> {
        if ty == METransformNeedInput.0 as u32 {
            self.need_input += 1;
        } else if ty == METransformHaveOutput.0 as u32
            && let Some(o) = self.process_output()?
        {
            out.push(o);
        }
        Ok(ty)
    }

    /// Everything already queued (asynchronous) or ready (synchronous), without waiting.
    fn poll(&mut self, out: &mut Vec<Output>) -> std::result::Result<(), String> {
        if self.events.is_none() {
            return self.pull_sync(out);
        }
        while let Some(ty) = self.next_event(Duration::ZERO)? {
            self.on_event(ty, out)?;
        }
        Ok(())
    }

    /// Submit one picture.
    fn submit(&mut self, sample: &IMFSample, out: &mut Vec<Output>) -> std::result::Result<(), String> {
        if self.events.is_some() {
            while self.need_input == 0 {
                let ty = self.next_event(EVENT_TIMEOUT)?.ok_or_else(|| format!("{}: no request for input within {EVENT_TIMEOUT:?}", self.name))?;
                self.on_event(ty, out)?;
            }
            // SAFETY: a valid transform and sample; the MFT asked for input.
            unsafe { self.transform.ProcessInput(0, sample, 0) }.map_err(err("ProcessInput"))?;
            self.need_input -= 1;
            return Ok(());
        }
        // SAFETY: a valid transform and sample.
        match unsafe { self.transform.ProcessInput(0, sample, 0) } {
            Ok(()) => Ok(()),
            Err(e) if e.code() == MF_E_NOTACCEPTING => {
                self.pull_sync(out)?;
                // SAFETY: as above.
                unsafe { self.transform.ProcessInput(0, sample, 0) }.map_err(err("ProcessInput"))
            }
            Err(e) => Err(format!("ProcessInput failed: {e}")),
        }
    }

    /// Wait (up to `wait`) for an asynchronous MFT's next output.
    fn wait_output(&mut self, wait: Duration, out: &mut Vec<Output>) -> std::result::Result<(), String> {
        let n = out.len();
        let deadline = Instant::now() + wait;
        while out.len() == n && self.events.is_some() {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.next_event(left)? {
                Some(ty) => {
                    self.on_event(ty, out)?;
                }
                None => break,
            }
        }
        Ok(())
    }

    /// End of stream: every remaining output.
    fn drain(&mut self, out: &mut Vec<Output>) -> std::result::Result<(), String> {
        self.message(MFT_MESSAGE_NOTIFY_END_OF_STREAM, "NOTIFY_END_OF_STREAM")?;
        self.message(MFT_MESSAGE_COMMAND_DRAIN, "COMMAND_DRAIN")?;
        if self.events.is_none() {
            return self.pull_sync(out);
        }
        loop {
            let ty = self.next_event(EVENT_TIMEOUT)?.ok_or_else(|| format!("{}: drain did not complete within {EVENT_TIMEOUT:?}", self.name))?;
            if self.on_event(ty, out)? == METransformDrainComplete.0 as u32 {
                return Ok(());
            }
        }
    }

    /// Synchronous MFT: take outputs until it needs more input.
    fn pull_sync(&mut self, out: &mut Vec<Output>) -> std::result::Result<(), String> {
        for _ in 0..MAX_PULLS {
            match self.process_output()? {
                Some(o) => out.push(o),
                None => return Ok(()),
            }
        }
        Err("the encoder produced output without end".into())
    }

    /// One `ProcessOutput`: the output, or `None` when there is none (needs more input, or the
    /// output type was renegotiated).
    fn process_output(&mut self) -> std::result::Result<Option<Output>, String> {
        let given: Option<IMFSample> = if self.provides_samples {
            None
        } else {
            // SAFETY: MF allocates the buffer and the sample; the sample keeps the buffer alive.
            unsafe {
                let size = self.out_size.max(1 << 20);
                let buffer = MFCreateMemoryBuffer(size).map_err(err("MFCreateMemoryBuffer"))?;
                let s = MFCreateSample().map_err(err("MFCreateSample"))?;
                s.AddBuffer(&buffer).map_err(err("AddBuffer"))?;
                Some(s)
            }
        };
        let mut buf = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: 0, pSample: ManuallyDrop::new(given), dwStatus: 0, pEvents: ManuallyDrop::new(None) }];
        let mut status = 0u32;
        // SAFETY: a valid transform; `pSample` is empty when the MFT provides samples, otherwise
        // our sample (whose reference the struct holds). Whatever comes back in `pSample` /
        // `pEvents` is a reference we own and release by taking it out right after the call.
        let r = unsafe { self.transform.ProcessOutput(0, &mut buf, &mut status) };
        // SAFETY: each field is taken exactly once and `buf` is not used afterwards.
        let (sample, _events) = unsafe { (ManuallyDrop::take(&mut buf[0].pSample), ManuallyDrop::take(&mut buf[0].pEvents)) };
        match r {
            Ok(()) => match sample {
                Some(s) => read_output(&s).map(Some),
                None => Ok(None),
            },
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(None),
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                // the encoder changed its output type: take the first one it offers now
                // SAFETY: a valid transform; an offered type.
                unsafe {
                    let ty = self.transform.GetOutputAvailableType(0, 0).map_err(err("GetOutputAvailableType"))?;
                    self.transform.SetOutputType(0, &ty, 0).map_err(err("SetOutputType"))?;
                }
                Ok(None)
            }
            Err(e) => Err(format!("ProcessOutput failed: {e}")),
        }
    }

    /// The parameter sets the MFT put on its output type (`MF_MT_MPEG_SEQUENCE_HEADER`, Annex B), if any.
    fn sequence_header(&self) -> Option<Vec<u8>> {
        // SAFETY: a valid transform and media type; the blob is copied into a buffer of its size.
        unsafe {
            let ty = self.transform.GetOutputCurrentType(0).ok()?;
            let n = ty.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).ok()?;
            let mut buf = vec![0u8; (n as usize).min(1 << 16)];
            let mut got = 0u32;
            ty.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut buf, Some(&mut got)).ok()?;
            buf.truncate(got as usize);
            Some(buf)
        }
    }
}

/// The bytes and time of an output sample.
fn read_output(s: &IMFSample) -> std::result::Result<Output, String> {
    // SAFETY: a valid sample; the contiguous buffer is locked, copied and unlocked; `len` bytes
    // are readable from the locked pointer (IMFMediaBuffer::Lock).
    unsafe {
        let time = s.GetSampleTime().ok();
        let buffer = s.ConvertToContiguousBuffer().map_err(err("ConvertToContiguousBuffer"))?;
        let mut p: *mut u8 = std::ptr::null_mut();
        let mut len = 0u32;
        buffer.Lock(&mut p, None, Some(&mut len)).map_err(err("IMFMediaBuffer::Lock"))?;
        let data = if p.is_null() { Vec::new() } else { std::slice::from_raw_parts(p, len as usize).to_vec() };
        buffer.Unlock().map_err(err("IMFMediaBuffer::Unlock"))?;
        Ok((data, time))
    }
}

/// State behind the encoder's mutex (`sample_entry` takes `&self` and may need to wait for the
/// first output).
struct Inner {
    mft: Mft,
    params: ParamSets,
    /// Packets taken from the MFT but not yet handed out.
    pending: Vec<EncodedPacket>,
    /// Sample time of the last output (they must increase: no reordering).
    last_time: Option<i64>,
    sent: u64,
    returned: u64,
    /// An error met while `sample_entry` waited; returned by the next call.
    error: Option<String>,
}

impl Inner {
    fn take_outputs(&mut self, outs: Vec<Output>, kind: EncKind, rate: FrameRate) -> std::result::Result<(), String> {
        for (data, time) in outs {
            if data.is_empty() {
                continue;
            }
            if let (Some(t), Some(last)) = (time, self.last_time)
                && t <= last
            {
                return Err(format!("{}: output out of presentation order (frame reordering)", self.mft.name));
            }
            if time.is_some() {
                self.last_time = time;
            }
            let (sample, key) = to_sample(kind, &data, &mut self.params)?;
            if sample.is_empty() {
                continue;
            }
            if self.returned == 0 && !key {
                return Err(format!("{}: the first sample is not a keyframe", self.mft.name));
            }
            self.returned += 1;
            self.pending.push(EncodedPacket { data: sample, key, duration: rate.den as u32, composition_offset: 0 });
        }
        Ok(())
    }

    /// Make sure the parameter sets are known (waiting for the first output if need be; else the
    /// output type's sequence header).
    fn ensure_params(&mut self, kind: EncKind, rate: FrameRate) -> std::result::Result<(), String> {
        if self.params.complete(kind) || self.sent == 0 {
            return Ok(());
        }
        let mut outs = Vec::new();
        self.mft.wait_output(EVENT_TIMEOUT, &mut outs)?;
        self.take_outputs(outs, kind, rate)?;
        if !self.params.complete(kind)
            && let Some(h) = self.mft.sequence_header()
        {
            to_sample(kind, &h, &mut self.params)?;
        }
        if self.params.complete(kind) { Ok(()) } else { Err(format!("{}: no parameter sets after the first frame", self.mft.name)) }
    }
}

/// The H.264 / HEVC encoder on a Media Foundation hardware MFT.
pub struct MfEncoder {
    inner: Mutex<Inner>,
    plan: EncodePlan,
    signal: assembly_export::ColorSignal,
    y8: Vec<u8>,
    u8_: Vec<u8>,
    v8: Vec<u8>,
    y16: Vec<u16>,
    u16_: Vec<u16>,
    v16: Vec<u16>,
    packed: Vec<u8>,
    /// Test hook: fail every frame from this one on.
    fail_after: Option<u64>,
}

impl MfEncoder {
    /// An encoder for the export, or why the hardware path does not take it.
    pub fn new(format: Format, w: u32, h: u32, rate: FrameRate, s: &ExportSettings) -> std::result::Result<Self, String> {
        let p = plan(format, w, h, rate, s)?;
        mf_started()?;
        com_ready();
        let mut why = Vec::new();
        let mut mft = None;
        for a in candidates(&p)?.into_iter().take(MAX_CANDIDATES) {
            let name = friendly_name(&a);
            match Mft::new(a, &p) {
                Ok(m) => {
                    mft = Some(m);
                    break;
                }
                Err(e) => why.push(format!("{name}: {e}")),
            }
        }
        let Some(mft) = mft else {
            return Err(if why.is_empty() { "no hardware encoder MFT for this format".into() } else { why.join("; ") });
        };
        log::info!("hardware encoding {} {}x{} on {}", format.label(), w, h, mft.name);
        Ok(Self {
            inner: Mutex::new(Inner { mft, params: ParamSets::default(), pending: Vec::new(), last_time: None, sent: 0, returned: 0, error: None }),
            plan: p,
            signal: s.signal,
            y8: Vec::new(),
            u8_: Vec::new(),
            v8: Vec::new(),
            y16: Vec::new(),
            u16_: Vec::new(),
            v16: Vec::new(),
            packed: Vec::new(),
            fail_after: None,
        })
    }

    /// The encoder MFT's name.
    pub fn mft_name(&self) -> String {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).mft.name.clone()
    }

    /// Test hook: from the `n`-th frame on, every frame fails as a lost device would.
    pub fn fail_after(&mut self, n: u64) {
        self.fail_after = Some(n);
    }

    /// The frame as an input sample (NV12 / P010 in system memory, time and duration in 100 ns).
    fn input_sample(&mut self, f: &EncoderFrame, index: u64) -> std::result::Result<IMFSample, String> {
        let (w, h) = (self.plan.width as usize, self.plan.height as usize);
        if (f.width, f.height) != (self.plan.width, self.plan.height) || f.rgba.len() != w * h * 4 {
            return Err(format!("frame is {}x{}, the encoder {w}x{h}", f.width, f.height));
        }
        if self.plan.ten_bit() {
            assembly_export::rgba_to_yuv420_10(f.rgba, w, h, &mut self.y16, &mut self.u16_, &mut self.v16);
            pack_p010(&self.y16, &self.u16_, &self.v16, w, h, &mut self.packed);
        } else {
            assembly_export::rgba_to_yuv420_8(f.rgba, w, h, &mut self.y8, &mut self.u8_, &mut self.v8);
            pack_nv12(&self.y8, &self.u8_, &self.v8, w, h, &mut self.packed);
        }
        if self.packed.len() != self.plan.input_len() {
            return Err("packed picture has the wrong size".into());
        }
        let len = u32::try_from(self.packed.len()).map_err(|_| "picture too large")?;
        let (t0, t1) = (frame_time_100ns(index, self.plan.rate), frame_time_100ns(index + 1, self.plan.rate));
        // SAFETY: MF allocates a buffer of `len` bytes; we write exactly `len` bytes into its
        // locked memory (checked against the reported maximum) and unlock it before handing the
        // sample on; the sample keeps the buffer alive.
        unsafe {
            let buffer = MFCreateMemoryBuffer(len).map_err(err("MFCreateMemoryBuffer"))?;
            let mut p: *mut u8 = std::ptr::null_mut();
            let mut max = 0u32;
            buffer.Lock(&mut p, Some(&mut max), None).map_err(err("IMFMediaBuffer::Lock"))?;
            if p.is_null() || max < len {
                let _ = buffer.Unlock();
                return Err("input buffer too small".into());
            }
            std::ptr::copy_nonoverlapping(self.packed.as_ptr(), p, self.packed.len());
            buffer.Unlock().map_err(err("IMFMediaBuffer::Unlock"))?;
            buffer.SetCurrentLength(len).map_err(err("SetCurrentLength"))?;
            let sample = MFCreateSample().map_err(err("MFCreateSample"))?;
            sample.AddBuffer(&buffer).map_err(err("AddBuffer"))?;
            sample.SetSampleTime(t0).map_err(err("SetSampleTime"))?;
            sample.SetSampleDuration(t1 - t0).map_err(err("SetSampleDuration"))?;
            Ok(sample)
        }
    }

    fn encode_inner(&mut self, f: &EncoderFrame) -> std::result::Result<Vec<EncodedPacket>, String> {
        com_ready();
        let index = self.inner.get_mut().unwrap_or_else(PoisonError::into_inner).sent;
        if self.fail_after.is_some_and(|n| index >= n) {
            return Err("Media Foundation encoder failed (test hook)".into());
        }
        let sample = self.input_sample(f, index)?;
        let (kind, rate) = (self.plan.kind, self.plan.rate);
        let inner = self.inner.get_mut().unwrap_or_else(PoisonError::into_inner);
        if let Some(e) = inner.error.take() {
            return Err(e);
        }
        let mut outs = Vec::new();
        inner.mft.submit(&sample, &mut outs)?;
        inner.sent += 1;
        inner.mft.poll(&mut outs)?;
        if inner.sent == 1 && outs.is_empty() {
            // the first picture: give the encoder a moment, so the parameter sets (and a failure
            // to encode at all, which then falls back to software) are known at once
            inner.mft.wait_output(FIRST_OUTPUT_WAIT, &mut outs)?;
        }
        inner.take_outputs(outs, kind, rate)?;
        Ok(std::mem::take(&mut inner.pending))
    }

    fn flush_inner(&mut self) -> std::result::Result<Vec<EncodedPacket>, String> {
        com_ready();
        let (kind, rate) = (self.plan.kind, self.plan.rate);
        let inner = self.inner.get_mut().unwrap_or_else(PoisonError::into_inner);
        if let Some(e) = inner.error.take() {
            return Err(e);
        }
        if inner.sent == 0 {
            return Ok(Vec::new());
        }
        let mut outs = Vec::new();
        inner.mft.drain(&mut outs)?;
        inner.take_outputs(outs, kind, rate)?;
        if inner.returned != inner.sent {
            return Err(format!("{}: returned {} of {} frames", inner.mft.name, inner.returned, inner.sent));
        }
        Ok(std::mem::take(&mut inner.pending))
    }
}

impl VideoEncoder for MfEncoder {
    fn sample_entry(&self) -> SampleEntry {
        com_ready();
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Err(e) = inner.ensure_params(self.plan.kind, self.plan.rate) {
            log::error!("{e}");
            inner.error.get_or_insert(e);
        }
        let mut e = crate::hwenc::sample_entry(self.plan.kind, &inner.params, self.plan.width, self.plan.height);
        self.signal.apply_to(&mut e, false);
        e
    }
    fn timescale(&self) -> u32 {
        self.plan.rate.num as u32
    }
    fn encode(&mut self, f: &EncoderFrame) -> Result<Vec<EncodedPacket>> {
        self.encode_inner(f).map_err(ExportError::Encode)
    }
    fn flush(&mut self) -> Result<Vec<EncodedPacket>> {
        self.flush_inner().map_err(ExportError::Encode)
    }
}

/// The export encoder factory (Windows): a Media Foundation hardware encoder (behind
/// [`FallbackEncoder`]) for the H.264 / HEVC exports it takes, `None` (Assembly Pro Engine's own encoder)
/// otherwise.
pub fn factory(format: Format, w: u32, h: u32, rate: FrameRate, s: &ExportSettings) -> Option<Result<Box<dyn VideoEncoder>>> {
    if !matches!(format, Format::H264 | Format::Hevc) || !s.hardware_encoding {
        return None;
    }
    if crate::hwenc::hardware_encoder_failed() {
        log::info!("hardware encoding declined for {}: a hardware encoder failed earlier (restart the app to retry)", format.label());
        return None;
    }
    // the first export of each kind and size encodes a test pattern and checks it decodes to the
    // right pictures (a hardware encoder that runs but writes wrong pictures is never used)
    let kind = plan(format, w, h, rate, s).ok()?.kind;
    if !crate::hwenc::passes_self_test(kind, w, h, || MfEncoder::new(format, w, h, rate, s).map(|e| Box::new(e) as Box<dyn VideoEncoder>)) {
        log::info!("hardware encoding declined for {}: its self-test at {w}x{h} failed", format.label());
        return None;
    }
    match MfEncoder::new(format, w, h, rate, s) {
        Ok(e) => Some(Ok(with_software_fallback(e, format, w, h, rate, s))),
        Err(why) => {
            log::info!("hardware encoding declined for {}: {why}", format.label());
            None
        }
    }
}

/// `e` behind [`FallbackEncoder`]: Assembly Pro Engine's own encoder for the same export takes over when
/// `e` fails on its first frame (what [`factory`] returns).
pub fn with_software_fallback(e: MfEncoder, format: Format, w: u32, h: u32, rate: FrameRate, s: &ExportSettings) -> Box<dyn VideoEncoder> {
    let s = s.clone();
    let software: crate::hwenc::SoftwareMaker = Box::new(move || assembly_export::software_encoder(format, w, h, rate, &s));
    let label = if format == Format::Hevc { "Media Foundation HEVC" } else { "Media Foundation H.264" };
    Box::new(FallbackEncoder::new(Box::new(e), software, label))
}

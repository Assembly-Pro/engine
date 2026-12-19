//! Media Foundation (Windows) hardware H.264 / HEVC decoding on a D3D11 (DXVA) device.
//!
//! **Status: code complete and cross-compiled, not yet run on Windows** (no Windows machine in the
//! 2026-11-20 performance lane or the 2026-11-21 Windows-full run). Off by default until verified
//! on a PC (`APPA_WINDOWS_HW_DECODE=1` turns it on); `docs/perf-lanes/windows.md` has the
//! checklist to verify it.
//!
//! The Windows counterpart of [`crate::videotoolbox`], behind the same factory rules
//! (docs/adr/0001-platform-ffi.md):
//!
//! - **Hardware required.** Before anything is set up, the GPU's video device must list the DXVA
//!   decoding profile (H.264 VLD, HEVC Main / Main 10), the output format (NV12 / P010) and at
//!   least one decoder configuration for the stream's coded size; otherwise the factory declines
//!   and our software decoder is used. A decoder MFT is found with `MFTEnumEx`
//!   (`MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SYNCMFT`, sorted): the first synchronous, D3D11-aware
//!   one is given the device through an `IMFDXGIDeviceManager`. Asynchronous (vendor) MFTs are
//!   skipped in this first slice. Every decoded picture must come back as a D3D11 texture
//!   (`IMFDXGIBuffer`): a picture decoded in software by the MFT is an error, which the
//!   [`crate::HybridDecoder`] answers by switching to our software decoder.
//! - **Interchangeable pictures.** Samples go in as Annex B with the record's parameter sets in
//!   front of every restart point ([`crate::hwcommon::to_annex_b`]); pictures come out of the
//!   texture (mapped by `IMF2DBuffer2::Lock2DSize`) copied into planar `Yuv8` / `Yuv16`, cropped to
//!   the SPS conformance window ([`crate::hwcommon::copy_biplanar`]); a reorder buffer of the
//!   stream's own depth keeps presentation order; a run starting at an HEVC CRA leaves out its
//!   RASL pictures. Colour, pixel aspect, `is_disposable` come from `assembly_codecs::hw`.
//! - **Never crash.** No unwrap / panic; every `unsafe` block has a `// SAFETY:` comment; every OS
//!   failure is a `Result` (decline up front, or a mid-stream error the hybrid falls back on).
//!   Media Foundation calls are synchronous here: no callback runs on an OS thread.
//!
//! A seek ([`VideoDecoder::reset`]) flushes the transform (`MFT_MESSAGE_COMMAND_FLUSH`) and keeps
//! it, so the device and the MFT are made once per decoder. After an end-of-stream drain
//! ([`VideoDecoder::flush`]) the next sample must be a restart point; anything else is an error
//! (and so the software decoder), because whether the MFT keeps its reference pictures across a
//! drain is not something we rely on unverified.

use std::cell::Cell;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::OnceLock;

use assembly_codecs::hw::{NalCodec, NalStreamInfo};
use assembly_codecs::{CodecError, DecodedFrame, Result, VideoDecoder};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_DECODER_PROFILE_H264_VLD_NOFGT, D3D11_DECODER_PROFILE_HEVC_VLD_MAIN, D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_VIDEO_DECODER_DESC, D3D11CreateDevice, ID3D11Device, ID3D11Multithread, ID3D11Texture2D, ID3D11VideoDevice,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_FORMAT_P010};
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer2, IMFActivate, IMFDXGIBuffer, IMFDXGIDeviceManager, IMFSample, IMFTransform, MF_E_NOTACCEPTING, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_STREAM_CHANGE, MF_LOW_LATENCY, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_SA_D3D11_AWARE,
    MF_TRANSFORM_ASYNC, MF_VERSION, MF2DBuffer_LockFlags_Read, MFCreateDXGIDeviceManager, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MFMediaType_Video, MFSTARTUP_LITE, MFSampleExtension_CleanPoint, MFStartup, MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_HARDWARE,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_END_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_HEVC,
    MFVideoFormat_NV12, MFVideoFormat_P010, MFVideoInterlace_Progressive,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::core::{GUID, Interface};

use crate::hwcommon::{HwFormat, PictureInfo, RaslGate, ReorderBuffer, copy_biplanar, hw_format, split_biplanar, to_annex_b};

/// `ProcessOutput` calls per decode / drain before giving up (a decoder that keeps producing
/// stream changes or pictures forever is broken).
const MAX_PULLS: usize = 256;
/// Output types looked at when choosing NV12 / P010.
const MAX_OUTPUT_TYPES: u32 = 64;

/// Media Foundation, started once per process (and never shut down: decoders may live until exit).
pub(crate) fn mf_started() -> std::result::Result<(), String> {
    static STARTED: OnceLock<std::result::Result<(), String>> = OnceLock::new();
    STARTED
        .get_or_init(|| {
            com_ready();
            // SAFETY: a plain initialisation call with no pointer arguments; MFStartup is reference
            // counted, and we never call MFShutdown.
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }.map_err(|e| format!("MFStartup failed: {e}"))
        })
        .clone()
}

/// COM on the calling thread (the decoder may be used from any thread, one at a time). Once per
/// thread, never uninitialised. An STA thread (`RPC_E_CHANGED_MODE`) is fine too: the Media
/// Foundation and D3D11 objects we use are free-threaded.
pub(crate) fn com_ready() {
    thread_local!(static READY: Cell<bool> = const { Cell::new(false) });
    READY.with(|r| {
        if !r.get() {
            // SAFETY: no reserved pointer; initialising COM on this thread has no other precondition.
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            r.set(true);
        }
    });
}

pub(crate) fn err(what: &str) -> impl Fn(windows::core::Error) -> String + '_ {
    move |e| format!("{what} failed: {e}")
}

/// The input subtype and DXVA decoding profile for a stream.
fn subtypes(f: &HwFormat) -> (GUID, GUID, GUID) {
    let input = if f.codec == NalCodec::Hevc { MFVideoFormat_HEVC } else { MFVideoFormat_H264 };
    let profile = match (f.codec, f.ten_bit) {
        (NalCodec::Hevc, true) => D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10,
        (NalCodec::Hevc, false) => D3D11_DECODER_PROFILE_HEVC_VLD_MAIN,
        _ => D3D11_DECODER_PROFILE_H264_VLD_NOFGT,
    };
    let output = if f.ten_bit { MFVideoFormat_P010 } else { MFVideoFormat_NV12 };
    (input, profile, output)
}

/// A hardware D3D11 device with video support, multithread protected, and a DXGI device manager
/// sharing it with the decoder (or encoder).
pub(crate) fn d3d11_device() -> std::result::Result<(ID3D11Device, IMFDXGIDeviceManager), String> {
    let mut device: Option<ID3D11Device> = None;
    // SAFETY: the out pointer is a valid local; no adapter (default) and no software module.
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
    }
    .map_err(err("D3D11CreateDevice"))?;
    let device = device.ok_or("no D3D11 device")?;
    // The device's immediate context is used by the MFT's threads and ours (Lock2DSize copies
    // through it), so it must be multithread protected. `ID3D11Multithread` is an interface of
    // the immediate context, not of the device (a cast from the device fails, silently leaving
    // the context unprotected); without it, decline rather than risk a corrupted context.
    // SAFETY: a valid device; the getter returns a new reference.
    let context = unsafe { device.GetImmediateContext() }.map_err(err("GetImmediateContext"))?;
    let mt: ID3D11Multithread = context.cast().map_err(err("ID3D11Multithread"))?;
    // SAFETY: a valid interface; the call only sets a flag on the context.
    let _ = unsafe { mt.SetMultithreadProtected(true) };
    let mut token = 0u32;
    let mut manager: Option<IMFDXGIDeviceManager> = None;
    // SAFETY: both out pointers are valid locals.
    unsafe { MFCreateDXGIDeviceManager(&mut token, &mut manager) }.map_err(err("MFCreateDXGIDeviceManager"))?;
    let manager = manager.ok_or("no DXGI device manager")?;
    // SAFETY: a valid device and the token the manager was created with.
    unsafe { manager.ResetDevice(&device, token) }.map_err(err("IMFDXGIDeviceManager::ResetDevice"))?;
    Ok((device, manager))
}

/// Whether the GPU decodes the stream: DXVA profile, output format and a configuration for its
/// coded size (e.g. older GPUs take no 4K H.264).
fn dxva_supports(device: &ID3D11Device, f: &HwFormat) -> std::result::Result<(), String> {
    let (_, profile, _) = subtypes(f);
    let format = if f.ten_bit { DXGI_FORMAT_P010 } else { DXGI_FORMAT_NV12 };
    let video: ID3D11VideoDevice = device.cast().map_err(err("ID3D11VideoDevice"))?;
    // SAFETY: a valid interface; the count query has no arguments.
    let n = unsafe { video.GetVideoDecoderProfileCount() };
    // SAFETY: indices below the reported count.
    if !(0..n).any(|i| unsafe { video.GetVideoDecoderProfile(i) }.is_ok_and(|g| g == profile)) {
        return Err("the GPU has no decoder for this profile".into());
    }
    // SAFETY: a pointer to a local GUID valid for the call.
    if !unsafe { video.CheckVideoDecoderFormat(&profile, format) }.map_err(err("CheckVideoDecoderFormat"))?.as_bool() {
        return Err("the GPU decoder does not output NV12 / P010 for this profile".into());
    }
    let desc = D3D11_VIDEO_DECODER_DESC { Guid: profile, SampleWidth: f.coded.0, SampleHeight: f.coded.1, OutputFormat: format };
    // SAFETY: a pointer to a local descriptor valid for the call.
    let configs = unsafe { video.GetVideoDecoderConfigCount(&desc) }.map_err(err("GetVideoDecoderConfigCount"))?;
    if configs == 0 {
        return Err(format!("the GPU decoder does not take {}x{}", f.coded.0, f.coded.1));
    }
    Ok(())
}

/// The first synchronous, D3D11-aware decoder MFT for `input` (hardware MFTs are listed too, and
/// asynchronous ones skipped). Returns the transform and the activation object that owns it.
fn find_decoder(input: GUID) -> std::result::Result<(IMFTransform, IMFActivate), String> {
    let info = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: input };
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    let flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER;
    // SAFETY: valid pointers to locals; on success MF returns a CoTaskMemAlloc'ed array of `count`
    // activation objects, each holding a reference we take over below.
    unsafe { MFTEnumEx(MFT_CATEGORY_VIDEO_DECODER, flags, Some(&info), None, &mut list, &mut count) }.map_err(err("MFTEnumEx"))?;
    let activates: Vec<IMFActivate> = if list.is_null() {
        Vec::new()
    } else {
        // SAFETY: `list` holds `count` initialised entries (MFTEnumEx); `take` moves each reference
        // out, so freeing the array afterwards leaks nothing and releases nothing twice.
        let entries = unsafe { std::slice::from_raw_parts_mut(list, count as usize) };
        entries.iter_mut().filter_map(Option::take).collect()
    };
    if !list.is_null() {
        // SAFETY: the array was allocated by MFTEnumEx with CoTaskMemAlloc and is not used again.
        unsafe { CoTaskMemFree(Some(list as *const c_void)) };
    }
    for a in activates {
        // SAFETY: a valid activation object; activation creates the MFT.
        let Ok(t) = (unsafe { a.ActivateObject::<IMFTransform>() }) else { continue };
        // SAFETY: valid interfaces; reading attributes with valid GUID pointers.
        let usable = unsafe { t.GetAttributes() }
            .is_ok_and(|attrs| unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) == 0 && attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) != 0 });
        if usable {
            return Ok((t, a));
        }
        drop(t);
        // SAFETY: the object we activated is released above; shutting the activation down frees it.
        let _ = unsafe { a.ShutdownObject() };
    }
    Err("no synchronous D3D11-aware decoder MFT".into())
}

/// Choose the NV12 / P010 output type the transform offers.
fn set_output_type(t: &IMFTransform, want: GUID) -> std::result::Result<(), String> {
    for i in 0..MAX_OUTPUT_TYPES {
        // SAFETY: a valid transform; an index past the last type is an error, which ends the loop.
        let Ok(ty) = (unsafe { t.GetOutputAvailableType(0, i) }) else { break };
        // SAFETY: a valid media type and GUID pointer.
        if unsafe { ty.GetGUID(&MF_MT_SUBTYPE) }.is_ok_and(|g| g == want) {
            // SAFETY: a type the transform itself offered.
            return unsafe { t.SetOutputType(0, &ty, 0) }.map_err(err("SetOutputType"));
        }
    }
    Err("the decoder offers no NV12 / P010 output".into())
}

/// Whether the transform hands out its own (GPU) output samples, as it must on a D3D11 device.
fn provides_samples(t: &IMFTransform) -> std::result::Result<(), String> {
    // SAFETY: a valid transform, output stream 0.
    let info = unsafe { t.GetOutputStreamInfo(0) }.map_err(err("GetOutputStreamInfo"))?;
    let flags = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32;
    if info.dwFlags & flags == 0 {
        return Err("the decoder does not provide GPU output samples".into());
    }
    Ok(())
}

/// A set-up decoder MFT on its own D3D11 device.
struct Session {
    transform: IMFTransform,
    activate: IMFActivate,
    _manager: IMFDXGIDeviceManager,
    _device: ID3D11Device,
}

// SAFETY: Media Foundation transforms, attributes and D3D11 devices (multithread protected) are
// free-threaded COM objects; the decoder owning a `Session` uses it from one thread at a time
// (`&mut self`), and every thread that calls into it initialises COM first (`com_ready`).
unsafe impl Send for Session {}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: valid interfaces; ending streaming and shutting the activation down release the
        // MFT's resources (failures are ignored: there is nothing left to do).
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            let _ = self.activate.ShutdownObject();
        }
    }
}

impl Session {
    fn new(f: &HwFormat) -> std::result::Result<Session, String> {
        mf_started()?;
        com_ready();
        let (device, manager) = d3d11_device()?;
        dxva_supports(&device, f)?;
        let (input, _, output) = subtypes(f);
        let (transform, activate) = find_decoder(input)?;
        let s = Session { transform, activate, _manager: manager, _device: device };
        let t = &s.transform;
        // SAFETY: valid transform and media type; the manager pointer is a live COM interface the
        // transform AddRefs (MFT_MESSAGE_SET_D3D_MANAGER); attribute writes use valid GUID pointers.
        unsafe {
            if let Ok(attrs) = t.GetAttributes() {
                // pictures out as soon as their order allows (no full-DPB delay after a seek)
                let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            t.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, s._manager.as_raw() as usize).map_err(err("MFT_MESSAGE_SET_D3D_MANAGER"))?;
            let ty = MFCreateMediaType().map_err(err("MFCreateMediaType"))?;
            ty.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(err("MF_MT_MAJOR_TYPE"))?;
            ty.SetGUID(&MF_MT_SUBTYPE, &input).map_err(err("MF_MT_SUBTYPE"))?;
            ty.SetUINT64(&MF_MT_FRAME_SIZE, (u64::from(f.coded.0) << 32) | u64::from(f.coded.1)).map_err(err("MF_MT_FRAME_SIZE"))?;
            ty.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).map_err(err("MF_MT_INTERLACE_MODE"))?;
            t.SetInputType(0, &ty, 0).map_err(err("SetInputType"))?;
        }
        set_output_type(t, output)?;
        provides_samples(t)?;
        // SAFETY: a valid, fully typed transform.
        unsafe {
            t.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(err("NOTIFY_BEGIN_STREAMING"))?;
            t.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(err("NOTIFY_START_OF_STREAM"))?;
        }
        Ok(s)
    }

    /// Submit one Annex B access unit; `Ok(false)` when the transform wants its output taken
    /// first (`MF_E_NOTACCEPTING`).
    fn submit(&self, annex_b: &[u8], pts: i64, clean_point: bool) -> std::result::Result<bool, String> {
        let len = u32::try_from(annex_b.len()).map_err(|_| "sample too large")?;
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
            std::ptr::copy_nonoverlapping(annex_b.as_ptr(), p, annex_b.len());
            buffer.Unlock().map_err(err("IMFMediaBuffer::Unlock"))?;
            buffer.SetCurrentLength(len).map_err(err("SetCurrentLength"))?;
            let sample: IMFSample = MFCreateSample().map_err(err("MFCreateSample"))?;
            sample.AddBuffer(&buffer).map_err(err("AddBuffer"))?;
            // The time is passed through to the picture: our own pts, not 100 ns units.
            sample.SetSampleTime(pts).map_err(err("SetSampleTime"))?;
            if clean_point {
                let _ = sample.SetUINT32(&MFSampleExtension_CleanPoint, 1);
            }
            match self.transform.ProcessInput(0, &sample, 0) {
                Ok(()) => Ok(true),
                Err(e) if e.code() == MF_E_NOTACCEPTING => Ok(false),
                Err(e) => Err(format!("ProcessInput failed: {e}")),
            }
        }
    }

    /// Take every picture the transform has ready (until it needs more input).
    fn pull(&self, pic: &PictureInfo, out: &mut Vec<DecodedFrame>) -> std::result::Result<(), String> {
        for _ in 0..MAX_PULLS {
            let mut buf = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: 0, pSample: ManuallyDrop::new(None), dwStatus: 0, pEvents: ManuallyDrop::new(None) }];
            let mut status = 0u32;
            // SAFETY: a valid transform that provides its own samples (checked at set-up), so
            // `pSample` goes in empty; whatever it returns in `pSample` / `pEvents` is a reference
            // we own and release by taking it out of the `ManuallyDrop`s right after the call.
            let r = unsafe { self.transform.ProcessOutput(0, &mut buf, &mut status) };
            // SAFETY: each field is taken exactly once and `buf` is not used afterwards.
            let (sample, _events) = unsafe { (ManuallyDrop::take(&mut buf[0].pSample), ManuallyDrop::take(&mut buf[0].pEvents)) };
            match r {
                Ok(()) => {
                    if let Some(s) = sample {
                        out.push(read_picture(&s, pic)?);
                    }
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    // The decoder parsed the stream and renegotiates its output (normal on the
                    // first picture): pick NV12 / P010 again.
                    let output = if pic.bits > 8 { MFVideoFormat_P010 } else { MFVideoFormat_NV12 };
                    set_output_type(&self.transform, output)?;
                    provides_samples(&self.transform)?;
                }
                Err(e) => return Err(format!("ProcessOutput failed: {e}")),
            }
        }
        Err("the decoder produced output without end".into())
    }

    fn message(&self, m: windows::Win32::Media::MediaFoundation::MFT_MESSAGE_TYPE, what: &str) -> std::result::Result<(), String> {
        // SAFETY: a valid transform; these messages carry no pointer parameter.
        unsafe { self.transform.ProcessMessage(m, 0) }.map_err(err(what))
    }
}

/// Unlocks a 2-D buffer when dropped.
struct Locked2D<'a>(&'a IMF2DBuffer2);

impl Drop for Locked2D<'_> {
    fn drop(&mut self) {
        // SAFETY: the buffer was locked by `read_picture` and is still alive (borrowed).
        let _ = unsafe { self.0.Unlock2D() };
    }
}

/// Copy a decoded picture out of its D3D11 texture into a planar frame.
fn read_picture(s: &IMFSample, pic: &PictureInfo) -> std::result::Result<DecodedFrame, String> {
    // SAFETY: valid sample; plain getters.
    let (pts, buffer) = unsafe { (s.GetSampleTime().map_err(err("GetSampleTime"))?, s.GetBufferByIndex(0).map_err(err("GetBufferByIndex"))?) };
    // Hardware required: a picture the MFT decoded in software (system memory) is refused.
    let dxgi: IMFDXGIBuffer = buffer.cast().map_err(|_| "the decoder returned a picture in system memory (not hardware decoded)".to_string())?;
    let mut raw: *mut c_void = std::ptr::null_mut();
    // SAFETY: valid buffer; on success `raw` is an AddRef'ed ID3D11Texture2D we take over.
    unsafe { dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw) }.map_err(err("IMFDXGIBuffer::GetResource"))?;
    if raw.is_null() {
        return Err("decoded picture has no texture".into());
    }
    // SAFETY: a non-null, AddRef'ed ID3D11Texture2D pointer (asked for by its IID).
    let texture = unsafe { ID3D11Texture2D::from_raw(raw) };
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: valid texture and out pointer.
    unsafe { texture.GetDesc(&mut desc) };
    let want = if pic.bits > 8 { DXGI_FORMAT_P010 } else { DXGI_FORMAT_NV12 };
    if desc.Format != want {
        return Err(format!("decoded texture format {:?}", desc.Format));
    }
    let b2: IMF2DBuffer2 = buffer.cast().map_err(err("IMF2DBuffer2"))?;
    let (mut scan0, mut start): (*mut u8, *mut u8) = (std::ptr::null_mut(), std::ptr::null_mut());
    let (mut pitch, mut len) = (0i32, 0u32);
    // SAFETY: valid buffer and out pointers; MF maps the texture (a staging copy) for reading.
    unsafe { b2.Lock2DSize(MF2DBuffer_LockFlags_Read, &mut scan0, &mut pitch, &mut start, &mut len) }.map_err(err("Lock2DSize"))?;
    let lock = Locked2D(&b2);
    if scan0.is_null() || start.is_null() || pitch <= 0 || (scan0 as usize) < (start as usize) {
        return Err("decoded picture is not mapped top-down".into());
    }
    // SAFETY: while `lock` lives, MF guarantees `len` readable bytes from `start` (Lock2DSize);
    // the slice is dropped before `lock` (declared after it, used only inside this function).
    let mapped = unsafe { std::slice::from_raw_parts(start as *const u8, len as usize) };
    let offset = scan0 as usize - start as usize;
    let (luma, chroma) = split_biplanar(mapped, offset, pitch as usize, desc.Height as usize)?;
    let frame = copy_biplanar(luma, chroma, pitch as usize, pic)?;
    drop(lock);
    Ok(DecodedFrame { pts, frame, draft: false })
}

/// The Media Foundation decoder for one `avcC` / `hvcC` stream.
pub struct MfDecoder {
    info: NalStreamInfo,
    format: HwFormat,
    picture: PictureInfo,
    /// `None` after a failed seek-flush until the next sample (then made again).
    session: Option<Session>,
    reorder: ReorderBuffer,
    rasl: RaslGate,
    /// An end-of-stream drain happened: the next sample must be a restart point.
    drained: bool,
    /// Reused Annex B conversion buffer.
    scratch: Vec<u8>,
    /// Test hook: fail every decode once this many samples were fed.
    fail_after: Option<u64>,
    fed: u64,
    name: &'static str,
}

impl MfDecoder {
    /// A decoder for the stream, or why the hardware path does not take it (format, no DXVA
    /// decoder for the profile / size, no decoder MFT, set-up failed).
    pub fn new(info: NalStreamInfo) -> std::result::Result<Self, String> {
        let format = hw_format(&info)?;
        // Set up now so unsupported streams are declined up front.
        let session = Session::new(&format)?;
        let name = if format.codec == NalCodec::Hevc { "Media Foundation HEVC" } else { "Media Foundation H.264" };
        Ok(Self {
            picture: PictureInfo::new(&info),
            reorder: ReorderBuffer::new(info.reorder),
            info,
            format,
            session: Some(session),
            rasl: RaslGate::default(),
            drained: false,
            scratch: Vec::new(),
            fail_after: None,
            fed: 0,
            name,
        })
    }

    /// Test hook: from the `n`-th sample on, every decode fails as a lost device would.
    pub fn fail_after(&mut self, n: u64) {
        self.fail_after = Some(n);
    }

    fn decode_inner(&mut self, sample: &[u8], pts: i64) -> std::result::Result<Vec<DecodedFrame>, String> {
        com_ready();
        let start = self.rasl.at_start();
        if self.rasl.skip(&self.info, sample) {
            return Ok(Vec::new());
        }
        let irap = self.info.is_irap(sample);
        if self.drained {
            if !irap {
                return Err("decoding continued after a drain without a restart point".into());
            }
            if let Some(s) = self.session.as_ref() {
                s.message(MFT_MESSAGE_COMMAND_FLUSH, "MFT_MESSAGE_COMMAND_FLUSH")?;
            }
            self.drained = false;
        }
        if self.session.is_none() {
            self.session = Some(Session::new(&self.format)?);
        }
        let Some(session) = self.session.as_ref() else {
            return Err("no Media Foundation decoder".into());
        };
        self.scratch.clear();
        let sets: &[Vec<u8>] = if start || irap { &self.info.parameter_sets } else { &[] };
        to_annex_b(sample, self.info.length_size, sets, &mut self.scratch)?;
        let mut got = Vec::new();
        let mut accepted = session.submit(&self.scratch, pts, irap)?;
        // Not accepting: take its pictures, then try once more.
        if !accepted {
            session.pull(&self.picture, &mut got)?;
            accepted = session.submit(&self.scratch, pts, irap)?;
        }
        if !accepted {
            return Err("the decoder accepts no input".into());
        }
        session.pull(&self.picture, &mut got)?;
        assembly_codecs::hw::note_hw_frames(got.len());
        for f in got {
            self.reorder.push(f);
        }
        Ok(self.reorder.due())
    }
}

impl VideoDecoder for MfDecoder {
    fn decode(&mut self, sample: &[u8], pts: i64) -> Result<Vec<DecodedFrame>> {
        self.fed += 1;
        if self.fail_after.is_some_and(|n| self.fed > n) {
            return Err(CodecError::Decode("Media Foundation decoder failed (test hook)".into()));
        }
        self.decode_inner(sample, pts).map_err(CodecError::Decode)
    }

    fn flush(&mut self) -> Vec<DecodedFrame> {
        com_ready();
        if let Some(s) = self.session.as_ref() {
            let mut got = Vec::new();
            let r = s.message(MFT_MESSAGE_COMMAND_DRAIN, "MFT_MESSAGE_COMMAND_DRAIN").and_then(|()| s.pull(&self.picture, &mut got));
            if let Err(e) = r {
                log::warn!("{}: {e} while flushing", self.name);
            }
            assembly_codecs::hw::note_hw_frames(got.len());
            for f in got {
                self.reorder.push(f);
            }
            self.drained = true;
        }
        self.reorder.flush()
    }

    fn reset(&mut self) {
        com_ready();
        // Discard everything the transform holds; keep the transform (and its device).
        if let Some(s) = self.session.as_ref()
            && let Err(e) = s.message(MFT_MESSAGE_COMMAND_FLUSH, "MFT_MESSAGE_COMMAND_FLUSH")
        {
            log::warn!("{}: {e}; a new decoder is made for the next run", self.name);
            self.session = None;
        }
        self.reorder.clear();
        self.rasl.reset();
        self.drained = false;
    }

    fn name(&self) -> &str {
        self.name
    }

    fn is_random_access(&self, sample: &[u8]) -> Option<bool> {
        self.info.is_random_access(sample)
    }

    fn is_disposable(&self, sample: &[u8]) -> bool {
        self.info.is_disposable(sample)
    }
}

//! OS media integration (layer L5): hardware video decoding and export encoding through the
//! operating system's codecs (export encoding: [`vt_encode`], H.264, HEVC and ProRes 422 on macOS).
//!
//! [`register`] puts the platform's hardware decoder factory in front of Assembly Pro Engine's own decoders
//! (`assembly_codecs::register_video_decoder`). Today that is VideoToolbox on macOS for H.264
//! (`avcC`), HEVC (`hvcC`) and AV1 (`av1C`, Apple M3 and later) streams, 8- and 10-bit, 4:2:0 and
//! 4:2:2, and ProRes 422 on Macs with a ProRes engine ([`vt_prores`]); on Windows Media Foundation
//! with a D3D11 (DXVA) device for H.264 and HEVC, 8-bit and HEVC Main 10, 4:2:0
//! ([`mediafoundation`]; off by default, `APPA_WINDOWS_HW_DECODE=1` turns it on) and the Media
//! Foundation hardware encoder for H.264 / HEVC exports ([`mf_encode`]; off by default, so Windows
//! exports are software only unless `APPA_WINDOWS_HW_ENCODE=1`). Neither has been run on Windows hardware yet (docs/perf-lanes/windows.md has the
//! checklist). On other systems registration does nothing and reports
//! [`Availability::Unavailable`].
//!
//! Hardware decoding never makes a file undecodable:
//!
//! - the factory declines (falls through to the software decoder) when Settings ▸ Playback ▸
//!   Hardware decoding is Off (`assembly_codecs::hw::set_hardware_decoding`), when the stream's
//!   format is one the hardware path does not take, or when the OS cannot create a hardware
//!   session for it (profile, size, no hardware decoder);
//! - a decoder that fails mid-stream switches to the software decoder transparently
//!   ([`HybridDecoder`]) and logs it.
//!
//! Pictures are the software decoder's: same planes (bit-exact on the parity fixtures), colour,
//! pixel aspect, pts and presentation order, so the two are interchangeable. ProRes is the
//! exception to bit-exactness: within a small tolerance of `assembly-prores` (see [`vt_prores`]).
//!
//! This is the one crate allowed to use `unsafe` (OS FFI), and only in its FFI modules
//! (docs/adr/0001-platform-ffi.md).

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

pub mod heif;
mod hwcommon;
mod hwenc;
pub mod hybrid;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub mod imageio;
pub mod jxl;
#[cfg(windows)]
#[allow(unsafe_code)]
pub mod mediafoundation;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub mod memory;
#[cfg(windows)]
#[allow(unsafe_code)]
pub mod mf_encode;
/// Built-in speech to text (Apple Speech on macOS; no key).
pub mod speech;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub mod videotoolbox;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub mod vision;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub mod vt_encode;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub mod vt_prores;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub mod vt_surface;

pub use hwenc::hardware_encoder_failed;
pub use hybrid::HybridDecoder;

/// What [`register`] made available.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Availability {
    /// A hardware decoder factory was registered (its name).
    Available(&'static str),
    /// Nothing to register on this system (why).
    Unavailable(&'static str),
}

/// Register the platform's hardware video decoders and export encoders (call once at startup;
/// repeated calls are harmless). Streams they do not take, and every stream while hardware
/// decoding is Off, keep using Assembly Pro Engine's own decoders; exports they do not take (and every
/// export with Hardware encoding off) keep Assembly Pro Engine's own encoders.
pub fn register() -> Availability {
    #[cfg(target_os = "macos")]
    {
        assembly_media::memory::register(assembly_media::memory::Probe { ram: memory::ram, used: memory::used });
        assembly_codecs::register_video_decoder(videotoolbox_factory);
        assembly_export::register_encoder(vt_encode::factory);
        // HEIF / HEIC and JPEG XL photos through ImageIO (tried before the MP4 opener, which would
        // claim them); the pure-Rust readers instead with the test switch
        if pure_rust_photos() {
            register_pure_rust_photos();
        } else {
            assembly_codecs::register_reader_opener(imageio::reader_opener);
        }
        // faces for caption placement (Vision face rectangles)
        assembly_media::faces::register_face_finder(vision::find_faces);
        // people, faces and objects to follow (`subject.*`: Vision rectangles + its object tracker)
        assembly_media::subjects::register(vision::find_subjects, vision::new_follower);
        // subject cut-outs (`media.cutout`: Vision person segmentation and foreground instance masks)
        assembly_media::cutout::register(vision::cutout_mask);
        Availability::Available("VideoToolbox")
    }
    #[cfg(windows)]
    {
        register_pure_rust_photos();
        // Off by default until the Windows checklist (docs/perf-lanes/windows.md) passes on real
        // hardware: opt in with APPA_WINDOWS_HW_DECODE=1 / APPA_WINDOWS_HW_ENCODE=1 (Settings >
        // Playback > Hardware decoding and Export > Video > Hardware encoding still apply).
        if windows_switch(WINDOWS_HW_ENCODE_ENV) {
            assembly_export::register_encoder(mf_encode::factory);
        } else {
            log::info!("Media Foundation encoding is off until verified (set {WINDOWS_HW_ENCODE_ENV}=1)");
        }
        if !windows_switch(WINDOWS_HW_DECODE_ENV) {
            return Availability::Unavailable("Media Foundation decoding is off until verified (set APPA_WINDOWS_HW_DECODE=1)");
        }
        assembly_codecs::register_video_decoder(mediafoundation_factory);
        Availability::Available("Media Foundation")
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        register_pure_rust_photos();
        Availability::Unavailable("no hardware video decoder for this system yet")
    }
}

/// HEIF / HEIC and JPEG XL photos through the pure-Rust readers ([`heif`], [`jxl`]; tried before
/// the MP4 opener, which would claim HEIF files). Every system except macOS, where ImageIO decodes
/// them unless [`PURE_RUST_PHOTOS_ENV`] is on.
fn register_pure_rust_photos() {
    assembly_codecs::register_reader_opener(heif::reader_opener);
    assembly_codecs::register_reader_opener(jxl::reader_opener);
}

/// Test switch (macOS): `ASSEMBLY_PURE_RUST_PHOTOS=1` (or `on`, `true`, `yes`) decodes HEIF / HEIC and
/// JPEG XL photos with the pure-Rust readers other systems use, instead of ImageIO, to check that
/// path on a Mac. Unset or anything else: ImageIO.
pub const PURE_RUST_PHOTOS_ENV: &str = "ASSEMBLY_PURE_RUST_PHOTOS";

#[cfg(target_os = "macos")]
fn pure_rust_photos() -> bool {
    hwenc::switch_on(std::env::var(PURE_RUST_PHOTOS_ENV).ok().as_deref())
}

/// Whether this system's hardware decoder takes the stream of `entry` (whatever the Hardware
/// decoding setting says; on Windows `false` unless `APPA_WINDOWS_HW_DECODE=1`): diagnostics and tests.
pub fn hardware_decoder_for(entry: &assembly_isobmff::SampleEntry) -> bool {
    #[cfg(target_os = "macos")]
    {
        if matches!(entry.codec, assembly_isobmff::CodecConfig::ProRes { .. }) {
            return vt_prores::VtProResDecoder::new(entry).is_ok();
        }
        assembly_codecs::hw::NalStreamInfo::from_entry(entry).and_then(|r| r.ok()).is_some_and(|info| videotoolbox::VtDecoder::new(info).is_ok())
    }
    #[cfg(windows)]
    {
        windows_switch(WINDOWS_HW_DECODE_ENV)
            && assembly_codecs::hw::NalStreamInfo::from_entry(entry).and_then(|r| r.ok()).is_some_and(|info| mediafoundation::MfDecoder::new(info).is_ok())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = entry;
        false
    }
}

/// The VideoToolbox factory: a [`HybridDecoder`] around [`videotoolbox::VtDecoder`] for `avcC` /
/// `hvcC` / `av1C` streams VideoToolbox can decode in hardware, a [`vt_prores::VtProResDecoder`]
/// for ProRes 422 on a Mac with a ProRes engine, `None` otherwise.
#[cfg(target_os = "macos")]
pub fn videotoolbox_factory(entry: &assembly_isobmff::SampleEntry) -> Option<assembly_codecs::Result<Box<dyn assembly_codecs::VideoDecoder>>> {
    if !assembly_codecs::hw::hardware_decoding() {
        return None;
    }
    if matches!(entry.codec, assembly_isobmff::CodecConfig::ProRes { .. }) {
        // VideoToolbox ProRes is within a code of `assembly-prores`, not bit-exact: exports
        // (`assembly_media::cancel::exact_decoding`) decode ProRes in software
        if assembly_media::cancel::exact_required() {
            return None;
        }
        return match vt_prores::VtProResDecoder::new(entry) {
            Ok(d) => {
                assembly_codecs::hw::note_hw_session();
                Some(Ok(Box::new(d)))
            }
            Err(why) => {
                log::info!("hardware decoding declined for {} video: {why}", entry.codec.name());
                assembly_codecs::hw::note_hw_declined();
                None
            }
        };
    }
    let info = assembly_codecs::hw::NalStreamInfo::from_entry(entry)?.ok()?;
    match videotoolbox::VtDecoder::new(info.clone()) {
        Ok(vt) => Some(Ok(Box::new(HybridDecoder::new(Box::new(vt), entry.clone(), info)))),
        Err(why) => {
            log::info!("hardware decoding declined for {} video: {why}", entry.codec.name());
            assembly_codecs::hw::note_hw_declined();
            None
        }
    }
}

/// The opt-in switch of the Media Foundation decoder: `APPA_WINDOWS_HW_DECODE=1` (or `on`,
/// `true`, `yes`) puts it in front of Assembly Pro Engine's own decoders. Unset or anything else: off.
pub const WINDOWS_HW_DECODE_ENV: &str = "APPA_WINDOWS_HW_DECODE";

/// The opt-in switch of the Media Foundation export encoder: `APPA_WINDOWS_HW_ENCODE=1` (or `on`,
/// `true`, `yes`) registers it for H.264 / HEVC exports. Unset or anything else: off (software only).
pub const WINDOWS_HW_ENCODE_ENV: &str = "APPA_WINDOWS_HW_ENCODE";

/// Whether a Windows hardware path is on: its environment opt-in switch is set to on.
#[cfg(windows)]
fn windows_switch(var: &str) -> bool {
    hwenc::switch_on(std::env::var(var).ok().as_deref())
}

/// The Media Foundation factory (Windows): a [`HybridDecoder`] around
/// [`mediafoundation::MfDecoder`] for `avcC` / `hvcC` streams the GPU decodes (DXVA), `None`
/// otherwise (Hardware decoding Off, a format the hardware path does not take, no hardware decoder).
#[cfg(windows)]
pub fn mediafoundation_factory(entry: &assembly_isobmff::SampleEntry) -> Option<assembly_codecs::Result<Box<dyn assembly_codecs::VideoDecoder>>> {
    if !assembly_codecs::hw::hardware_decoding() {
        return None;
    }
    let info = assembly_codecs::hw::NalStreamInfo::from_entry(entry)?.ok()?;
    match mediafoundation::MfDecoder::new(info.clone()) {
        Ok(mf) => Some(Ok(Box::new(HybridDecoder::new(Box::new(mf), entry.clone(), info)))),
        Err(why) => {
            log::info!("hardware decoding declined for {} video: {why}", entry.codec.name());
            assembly_codecs::hw::note_hw_declined();
            None
        }
    }
}

# assembly-platform

OS media integration for Assembly Pro Engine (layer L5): hardware video decoding and export encoding through
the operating system's codecs, behind `assembly_codecs::VideoDecoder` and
`assembly_export::VideoEncoder`. It holds OS media FFI and nothing else.
It is the one crate of the workspace allowed to contain `unsafe`, under the rules of
[ADR 0001](../../docs/adr/0001-platform-ffi.md) and [docs/rules.md](../../docs/rules.md) §0.3.

```rust
// at startup (the desktop app, assembly, the bench)
let availability = assembly_platform::register(); // Available("VideoToolbox") on macOS
```

## What it does

- **macOS: VideoToolbox H.264 (`avcC`) and HEVC (`hvcC`)**, 8- and 10-bit, 4:2:0 and 4:2:2
  (`videotoolbox.rs`). The session is created from the sample entry's parameter sets with a
  hardware decoder *required*; samples go in as `CMSampleBuffer`s with asynchronous decompression
  (two access units in flight); the output callback copies each NV12 / P010-style biplanar
  `CVPixelBuffer` into planar `Yuv8` / `Yuv16` (chroma deinterleaved, 10-bit samples shifted down
  from the high bits, cropped to the conformance window when the buffer is the coded size). A
  reorder buffer of the stream's own depth (`max_num_reorder_frames` /
  `sps_max_num_reorder_pics`) restores presentation order; a run starting at an HEVC CRA leaves
  out its RASL pictures, as our decoder does. The session survives seeks: `reset` drains it, and
  the next run reuses it when it starts at an IDR / IRAP / key frame (anything else, and a format
  change, gets a fresh session).
- **macOS: VideoToolbox ProRes 422 decoding** (Proxy / LT / 422 / HQ, `vt_prores.rs`) on Macs with a
  ProRes engine (hardware required; 4444 and interlaced frames stay in `assembly-prores`). Intra-only
  and synchronous (one sample in, its picture out), planar 10-bit 4:2:2 clipped to 4-1019 like ours;
  within ±1 code of the software decoder (not bit-exact). A sample it cannot decode switches the
  instance to the software decoder. Exports decode ProRes in software
  (`assembly_media::cancel::exact_decoding`: the factory declines and cached VideoToolbox
  pictures are not served), so export bytes stay identical across machines and settings.
- **macOS: VideoToolbox export encoding, H.264, HEVC and ProRes 422** (`vt_encode.rs`), registered
  with `assembly_export::register_encoder`. Frames go through the export's own BT.709
  limited-range converters (the software encoders' maths) into pooled `CVPixelBuffer`s (NV12 for
  H.264 and HEVC Main, 10-bit biplanar 4:2:0 for HEVC Main 10, 10-bit biplanar 4:2:2 for ProRes),
  are submitted asynchronously (up to 8 in flight) and come back as length-prefixed H.264 / HEVC /
  ProRes samples; the `avcC` is built from the session's parameter sets, the `hvcC` is the one
  VideoToolbox attaches to the format description, muxed as `hvc1` (parameter sets out of band, the
  tag QuickTime and Apple devices play). H.264 and HEVC run on the media engine (hardware
  *required*; otherwise HEVC falls back to the pure-Rust `assembly-motion-hevcenc`) without frame reordering
  (no B-frames, zero composition offsets), at the export's average bitrate, VBR peak (data rate
  limit of max bitrate per second), keyframe distance and profile (H.264 Baseline / Main / High, HEVC
  Main / Main 10; level automatic); ProRes Proxy /
  LT / 422 / HQ use the ProRes engine when the Mac has one. Streams are tagged BT.709 (primaries,
  transfer, matrix; video range) like the software files. The factory declines, so the engine's own
  encoder writes the file, when Export ▸ Video ▸ Hardware Encoding is off (for ProRes also when
  Preferences ▸ Media ▸ ProRes hardware encoding is off) and for MXF, HDR or any non-BT.709 signal,
  interlaced, two-pass VBR, an explicit H.264 level, non-square pixels, ProRes 4444 / 4444 XQ and
  odd or larger-than-8192 frame sizes, or when VideoToolbox cannot create the session. Render
  previews and proxies always use our encoders. Hardware files are not byte-identical across
  machines; software files are.
- **Windows: Media Foundation H.264 and HEVC on a D3D11 (DXVA) device** (`mediafoundation.rs`),
  **off by default until verified on a PC**: the environment variable
  `APPA_WINDOWS_HW_DECODE=1` (or `on` / `true` / `yes`) turns it on (Settings > Playback >
  Hardware decoding then applies as on macOS); unset, Windows uses Assembly Pro Engine's software decoders
  and `register()` returns `Unavailable`. The decoder's own tests call `mediafoundation_factory` directly.
  8-bit and HEVC Main 10, 4:2:0. **Code complete and cross-compiled (`x86_64-pc-windows-msvc`),
  not yet run on Windows hardware**. Hardware is required up front:
  the GPU's video device must list the DXVA profile (H.264 VLD, HEVC Main / Main 10), NV12 / P010
  output and a configuration for the coded size; the decoder MFT comes from `MFTEnumEx`
  (hardware + synchronous, sorted; the first synchronous D3D11-aware one, asynchronous vendor MFTs
  are skipped for now) and gets the device through an `IMFDXGIDeviceManager`. Samples go in as
  Annex B with the parameter sets in front of every restart point; each picture must come back as
  a D3D11 texture (otherwise it is an error and `HybridDecoder` switches to software) and is
  copied (`IMF2DBuffer2::Lock2DSize`) into planar `Yuv8` / `Yuv16`, cropped to the SPS window. A
  reorder buffer of the stream's depth and the CRA / RASL rule are the VideoToolbox decoder's. A
  seek flushes and keeps the transform. The OS-free parts (format decision, Annex B conversion,
  reorder buffer, RASL gate, NV12 / P010 copy) live in `hwcommon.rs` and are unit-tested on every
  platform. The D3D11 device is multithread protected on its immediate context (or refused).
- **Windows: Media Foundation hardware export encoding, H.264 and HEVC Main / Main 10**
  (`mf_encode.rs`), registered with `assembly_export::register_encoder`, **off by default**
  (exports are software only until `APPA_WINDOWS_HW_ENCODE=1`; then Export > Video > Hardware encoding applies).
  **Code complete and cross-compiled, not yet run on Windows hardware.** The hardware encoder MFT
  comes from `MFTEnumEx` (video encoder category, hardware, sorted; up to 8 candidates tried);
  asynchronous MFTs are unlocked and driven by their events (polled with a 10 s timeout, never a
  hang), synchronous ones by `ProcessInput` / `ProcessOutput`; a D3D11-aware MFT gets a device
  manager. Settings and declines are VideoToolbox's (average bitrate, peak-constrained VBR or
  CBR, keyframe distance, profile, no B-frames, BT.709 video-range tags; MXF, HDR, interlaced,
  two-pass, explicit level, non-square, odd sizes decline). Frames go through the export's own
  converters into NV12 / P010 system-memory buffers; the Annex B output becomes 4-byte
  length-prefixed samples with the parameter sets in the `avcC` / `hvcC` (`avc1` / `hvc1`).
  `FallbackEncoder`: a failure on the first frame continues with Assembly Pro Engine's own encoder
  (`assembly_export::software_encoder`), a later one stops the export with the reason and turns
  hardware encoding off until the app restarts (`hardware_encoder_failed`). The OS-free parts
  (plan / declines, Annex B to samples, `avcC` / `hvcC`, NV12 / P010 packing, the fallback rule)
  live in `hwenc.rs` and are unit-tested on every platform.
- **Other systems:** `register()` does nothing and returns `Availability::Unavailable`.
- **`HybridDecoder`** (`hybrid.rs`, safe code): the hardware decoder plus the means to build our
  software decoder for the same `SampleEntry` (`assembly_codecs::software_video_decoder`). On a
  mid-stream failure (decode error, invalidated session, changed in-band parameter sets) it replays
  the samples since the last restart point (IDR / IRAP; for an HEVC CRA the one before, so its RASL
  pictures decode) through the software decoder, drops pictures already returned, keeps the ones
  the hardware had decoded but not returned, and stays in software for that instance. The replay
  log is bounded (600 samples / 256 MB); beyond it one error is returned and the next seek restarts
  in software. Streams our decoders cannot decode (HEVC 4:2:2) have no fallback: the error stands.

## Guarantees

- **Never undecodable:** the factory declines (returns `None`, so the software decoder is used)
  when Settings ▸ Playback ▸ Hardware decoding is Off, for formats it does not take (field-coded
  H.264, bit depths other than 8 / 10, 4:4:4 or monochrome, luma / chroma depth mismatch, larger
  than 8192×8192) and when VideoToolbox cannot create a hardware session.
- **Interchangeable:** colour, pixel aspect, pts, presentation order, `is_random_access` and
  `is_disposable` come from the software decoders' own helpers (`assembly_codecs::hw`,
  `video::vui_color`, `sar_par`).
- **Never crash:** no `unwrap` / `expect` / `panic!` outside tests; the output callback runs under
  `catch_unwind`; every `unsafe` block has a `// SAFETY:` comment; the public API is safe.
- **Counted:** `perf.stats` `decode.hardware` (frames, software frames, sessions, declined,
  fallbacks; `assembly_codecs::hw::hw_stats`).

## Tests

| test | what |
|---|---|
| `tests/videotoolbox.rs` (macOS) | H.264 High, HEVC Main (open GOP: CRA + RASL) and HEVC Main 10, 640×360 (coded 368: cropping) with B-frames: every picture **bit-exact** with our software decoder, same pts order, count, colour and aspect, also after `reset` + reseek to every later sync sample, mid-stream `flush`, and a full pass after resets; forced mid-stream failures (`VtDecoder::fail_after`) at five points continue with the software decoder's exact output; seeded mutation of samples and parameter sets (bit flips, truncation, corrupt length prefixes) never panics or hangs; HEVC 4:2:2 10-bit is bit-exact with ffmpeg's decode |
| `tests/vt_encode.rs` (macOS) | VideoToolbox H.264, HEVC Main / Main 10 and ProRes 422 of a moving test pattern decode with our software decoders to the export's own luma of every frame (PSNR > 38 / 38 / 48 dB), one sample per frame in order, keyframe first; full H.264 + AAC, HEVC + AAC and ProRes + PCM exports through `assembly_export::export` mux all 48 frames, decode with our decoders and with ffprobe (oracle), differ from the Hardware Encoding off file and carry the same colour tags as it (ffprobe `tv,bt709,bt709,bt709`, at 320×180 where VideoToolbox would otherwise guess BT.601); the factory declines Hardware Encoding off, MXF, HDR, interlaced, two-pass, an explicit H.264 level, ProRes 4444, DNxHR and HEVC with Hardware Encoding off; HEVC Main / Main 10 exports are `hvc1` with an `hvcC`, 48 frames, 2 s, keyframe first (ffprobe: codec, tag, profile, pixel format, frames, duration); ignored bench `hevc_vs_h264_size_and_speed` |
| `tests/fallback.rs` (every OS) | `HybridDecoder` with a stand-in hardware decoder failing after N samples (every sync sample ± a few, first / last sample, after a seek): output identical to the software decoder; in-band parameter sets identical to the sample entry's stay in hardware, different ones switch to software |
| `tests/setting.rs` | Hardware decoding Off gives the software decoder through `make_video_decoder` and the media stack (no hardware frames); Auto gives VideoToolbox / Media Foundation where available; on Windows `register()` is `Unavailable` by default and `Available("Media Foundation")` with `APPA_WINDOWS_HW_DECODE=1` |
| `tests/mediafoundation.rs` (Windows) | the `videotoolbox.rs` parity / fallback / fuzz tests against Media Foundation (never run yet) |
| `tests/mf_encode.rs`, `tests/mf_encode_stop.rs` (Windows) | Media Foundation H.264 / HEVC Main / Main 10 decode with our decoders to the export's pictures (> 38 dB), one sample per frame, keyframe first; a first-frame failure gives the software encoder's exact stream; a frame-5 failure stops with "export again" and the factory declines afterwards; declines; full H.264 / HEVC + AAC exports are complete `avc1` / `hvc1` files (never run yet) |

Fixtures are made with ffmpeg into `target/fixtures/platform/` (generator only, never linked);
tests skip without ffmpeg or without a hardware decoder.

## Performance

M4 Pro, load 150–190 (`cargo xtask bench --hw off|auto`): CPU per decoded frame H.264 2160p
119 → 4.2 ms, HEVC 2160p 86 → 3.7 ms; decode 35 → 107 fps and 49 → 217 fps; 4K H.264 and HEVC
playback with no dropped frames at Full, 1/2 and 1/4. Details in
[docs/performance.md](../../docs/performance.md).

## Not yet

Zero-copy upload of `CVPixelBuffer`s into wgpu textures; hardware H.264 / HEVC with B-frames /
two-pass; HDR (PQ / HLG) HEVC export; any run of the Windows encoder on real hardware, GPU NV12 / D3D11 input for it; hardware encoding on Linux; asynchronous (vendor) Media
Foundation MFTs, AV1 / VP9 through Media Foundation, zero-copy D3D11 textures, and any run of the
Windows decoder on real hardware; VA-API (Linux) decoders; field-coded H.264.

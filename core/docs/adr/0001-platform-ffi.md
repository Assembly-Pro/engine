# ADR 0001: `unsafe` OS media FFI in `crates/platform`, and nowhere else

- **Status:** accepted (2026-10-05, approved by the project owner; recorded in
  [docs/rules.md](../rules.md) §0 item 3)
- **Issue:** #30 (hardware acceleration)

## Context

Assembly Pro Engine is pure Rust and the workspace sets `unsafe_code = "forbid"`. Every codec has a
clean-room software decoder, and those remain the reference. But decoding 4K H.264 / HEVC in
software costs 85–120 ms of CPU per frame on an M4 Pro, so 4K playback drops frames under load,
while every current computer has a hardware video decoder the operating system exposes
(VideoToolbox on macOS; Media Foundation / D3D11 on Windows and VA-API on Linux later).

Using it needs FFI into C / Objective-C APIs, which is `unsafe` Rust. The bindings we use (the
`objc2-*` crates, MIT / Apache-2.0 / Zlib) are generated declarations; nothing GPL/LGPL is linked.

## Decision

Allow `unsafe` in exactly one crate, `crates/platform` (`assembly-platform`, layer L5), for one
job: OS media FFI (hardware decoding, and hardware export encoding since 2026-11-15). Audio output, dialogs, menus
and other OS integration do not go in it.

Containment rules:

1. The crate does not use `lints.workspace = true`. Its own `[lints]` table copies the workspace
   lints except `unsafe_code = "deny"` (not `forbid`), and adds
   `clippy::undocumented_unsafe_blocks = "deny"`. Only the FFI modules (`videotoolbox`, `vt_encode`, `imageio`, and on Windows `mediafoundation`, `mf_encode`) carry
   `#[allow(unsafe_code)]`; the rest of the crate (the fallback logic in `hybrid`) has no `unsafe`.
2. Every `unsafe` block has a `// SAFETY:` comment saying why it is sound.
3. The public API is safe: no `pub unsafe fn`, no raw pointers or FFI types in public signatures;
   failures are `Result`s. The crate keeps the never-crash `deny(clippy::unwrap_used, …)`
   attribute of every clean crate.
4. No panic crosses the FFI boundary: the VideoToolbox output callback runs under `catch_unwind`
   and reports a panic as a failed frame.
5. The crate compiles on every target. OS bindings are target-specific dependencies; elsewhere
   `register()` reports `Unavailable` and does nothing. It is not part of the wasm check (L5).

## The fallback guarantee

Registering a hardware decoder never makes a file undecodable, and never changes a picture:

- The factory declines (the software decoder is used) when Settings ▸ Playback ▸ Hardware
  decoding is Off, for formats the hardware path does not take (field-coded H.264, bit depths
  other than 8 / 10, 4:4:4, mismatched luma / chroma depth), and when the OS cannot create a
  hardware session for the stream (hardware decoding is *required*, so the OS's own software
  decoder is never used instead of ours).
- A hardware decoder that fails mid-stream (decode error, session invalidated by a GPU change or
  sleep, in-band parameter sets that differ from the sample entry) becomes the software decoder
  for that stream without the caller noticing: `HybridDecoder` replays the samples since the last
  restart point through it and drops pictures already returned. It is logged and counted
  (`perf.stats` `decode.hardware.fallbacks`).
- Pictures are interchangeable with the software decoder's: same planes (bit-exact on the H.264
  High, HEVC Main and Main 10 parity fixtures, including after seeks and flushes), colour, pixel
  aspect, pts and presentation order. Tests compare the two on every run on macOS, and the
  fallback logic is tested on every platform with a stand-in hardware decoder.

Hardware export encoding (VideoToolbox H.264 / ProRes 422, `vt_encode.rs`) follows the same
rule from the other side: the encoder factory declines, so the engine's own encoder writes the
file, when Export ▸ Video ▸ Hardware Encoding is off, for exports the hardware path does not take
(MXF, HDR, interlaced, two-pass, an explicit H.264 level, non-square pixels, ProRes 4444; render
previews and proxies never ask for it) and when the OS cannot create the
session (H.264 requires the hardware encoder). Software exports stay byte-identical on every
machine; hardware exports are visually equivalent (tested by decoding them with our decoders),
not byte-identical.

## Consequences

- 4K H.264 / HEVC decode costs ~4 ms of CPU per frame instead of 85–120 ms
  ([performance.md](../performance.md)).
- Better patent posture for the most encumbered formats: H.264 / HEVC decoding is done by the
  operating system, which carries the licences, wherever hardware decoding is used.
- A new review burden: changes to `crates/platform` need the same scrutiny as any FFI code.
  Anything else that wants `unsafe` needs a new decision, not an extension of this one.

## Amendment 1 (2026-11-18, approved by the project owner)

1. **MPEG-4 Part 2 may use the OS's software decoder.** VideoToolbox sessions require a hardware
   decoder, except for MPEG-4 Part 2 (`mp4v`): Assembly Pro Engine has no decoder of its own for it, so
   there is nothing of ours for the OS decoder to replace, and Apple Silicon has no hardware
   decoder for it. macOS takes Simple Profile only; other streams are declined and show the
   "unsupported format" slate. The fallback guarantee above does not apply (there is no software
   decoder to fall back to): a mid-stream failure is a decode error.
2. **HEIF / HEIC photos decode through macOS ImageIO** in `crates/platform` (`imageio`), an OS
   media API under the same containment rules; JPEG XL too (2026-11-25). Amended 2026-11-26: every
   other system (Windows, Linux) decodes them in pure Rust, safe code: HEIF through
   `platform/src/heif.rs` over our HEVC decoder, JPEG XL through `platform/src/jxl.rs` (`jxl-oxide`,
   MIT OR Apache-2.0). macOS keeps ImageIO; `ASSEMBLY_PURE_RUST_PHOTOS=1` switches a Mac to the
   pure-Rust readers to test them. The HEIF item boxes and transforms (`codecs/src/heif.rs`) are
   shared with the AVIF opener; AVIF never goes through ImageIO (2026-11-26).
3. **Note (2026-11-18): interlaced H.264 may use the OS's software decoder too.** Field- and
   MBAFF-coded H.264 (AVCHD `.mts` / `.m2ts`, 1080i camcorders, interlaced MOV) is not decoded
   by the engine's H.264 decoder, and Apple Silicon's hardware decoder declines it, so the same
   reasoning as item 1 applies: there is no decoder of ours to replace. The session for such a
   stream does not require hardware; MPEG transport streams hand it to the registered decoders
   through an `avcC` built from the in-band parameter sets. A stream the OS declines shows the
   "unsupported format" slate. Measured: luma matches ffmpeg's decode almost bit for bit,
   chroma departs on some frames (worst ~30 dB PSNR on a noisy synthetic MBAFF source).

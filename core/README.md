<h1 align="center">Assembly Pro Engine</h1>

<p align="center">
  <b>Edit video, not boilerplate.</b><br>
  The agent-native video engine, written in Rust.
</p>

<p align="center">
  Edit footage, build motion graphics, mix sound and render, from one editable project file.<br>
  Headless from the command line or an AI connection (MCP), or visual in the Assembly Pro editor.
</p>

<p align="center">
  <a href="#license-and-credits"><img alt="License: AGPL-3.0" src="https://img.shields.io/badge/license-AGPL--3.0-8b5cf6"></a>
  <img alt="Written in Rust" src="https://img.shields.io/badge/written%20in-Rust-6a3fd6?logo=rust&logoColor=white">
  <img alt="Runs on macOS, with Windows and Linux in progress" src="https://img.shields.io/badge/runs%20on-macOS%20%7C%20Windows%20%7C%20Linux-8b5cf6">
</p>

<p align="center">
  <a href="#why-this-engine">Why</a> ·
  <a href="#built-for-agents">Agents</a> ·
  <a href="#editing">Editing</a> ·
  <a href="#motion-graphics">Motion graphics</a> ·
  <a href="#color">Color</a> ·
  <a href="#audio">Audio</a> ·
  <a href="#titles-and-captions">Titles</a> ·
  <a href="#formats-and-codecs">Formats</a> ·
  <a href="#export">Export</a> ·
  <a href="#the-assembly-pro-editor">The editor</a> ·
  <a href="#get-started">Get started</a> ·
  <a href="#status">Status</a>
</p>

<br>

## Why this engine

Most tools an AI agent uses to make video today are a browser in disguise: the agent writes a web
page, a headless browser screenshots it frame by frame, and FFmpeg stitches the frames into a file.
The result is a video, not a project. To change one title, the agent rewrites the page.

Assembly Pro Engine works the other way round:

- **One project, editing and motion graphics together.** Footage, cuts, captions, sound, titles,
  shape and text layers, 2.5D cameras and code layers all live in one project file that stays
  editable after every render.
- **Small changes stay small.** "Move the title two seconds later" is one command on one named
  layer, not a rewrite.
- **Native and fast.** Our own codecs, a GPU compositor and hardware encoding on the Mac. No
  browser and no FFmpeg at render time: graphics an agent writes as a web page are recorded once and
  replayed as native layers. HTML and SVG pages record with the engine's own page renderer; only pages
  with WebGL, video or iframes, URLs and code projects such as Remotion need Node and a headless browser
  ([docs/replay.md](docs/replay.md)).
- **The agent can check its own work.** Built-in quality checks report cut-off words, captions out
  of sync, loudness against a platform target, text outside a phone's safe zone and more, so an
  agent looks at frames only when it needs a visual judgement.

<br>

## Built for agents

Every action in the engine is a **command** with an id, typed parameters and an enabled state. There
are about 800 of them. The editor's menus and buttons, the command-line tool, a JSON control channel
and an **MCP server** all dispatch the same commands, so an AI agent can cut, trim, animate, grade,
mix and export exactly the way a person does in the editor.

```jsonc
// over the control channel (JSON lines on TCP) or as MCP tool calls
{"method": "engine.execute", "params": {"command": "timeline.place",
  "params": {"item": 1, "track": "V1", "seconds": 0}}}
{"method": "engine.execute", "params": {"command": "qc.sequence", "params": {"compact": true}}}
```

- **One page per job:** `exec guide` lists the jobs (one long talk, interview, many takes, shorts,
  narration, revising, looks); `exec guide <job>` is one page that is enough for the whole job.
- **One-call builders:** a first cut of a talk, an interview, a folder of takes or a set of shorts is
  one command (`footage.roughCut`, `episode.make`, `shorts.make`), and every cut snaps to a safe point
  in the sound.
- **A note is one call:** `apply note.txt` runs the change, saves only if every line worked, writes
  the cut list, re-renders the stills that changed and prints what changed.
- **The project remembers:** every save writes a project note (`<p>.assembly.md`) the next session reads
  first; `transcript.search` finds any spoken moment in one call.
- **Graphics as code:** graphics written as code (HTML, SVG, canvas) are replayed as native layers
  (`replay`).
- **Compact replies** on request, so long sessions stay cheap.
- **Stills and contact sheets** (`file.exportStills`) for when an agent does need to look.
- **Clear errors:** a mistyped command or parameter gets a "did you mean", and a missing id lists
  the closest valid ones and the command that lists them.

<br>

## Editing

- **Three-point editing,** insert, overwrite, lift and extract, with source and program monitors,
  bins, and a multi-track timeline with patching, sync locks and linked selection.
- **Every trim:** ripple, roll, slip, slide, rate stretch and razor, a trim monitor, and dynamic
  trimming during playback.
- **Exact time.** Every edit is computed on integer ticks (254,016,000,000 per second), which
  divide evenly by every common frame rate and sample rate. 23.976, 29.97 drop-frame and 59.94 are
  exact.
- **Multicam, speed changes, nesting, markers,** copy and paste, ripple delete and close gap,
  snapping, and unlimited undo with a history.
- **Never lose work.** Atomic saves, rolling auto-save versions and a crash-recovery journal.

<br>

## Motion graphics

- **Shape, text and footage layers** with keyframes (linear, Bezier, hold, ease in and out),
  value and speed graphs, blend modes, masks and track mattes.
- **Expressions** for procedural animation.
- **2.5D:** 3D layers with cameras, depth of field, four kinds of light and shadows, 3D null rigs,
  nested compositions that keep their depth, and per-letter 3D text.
- **A large effects library:** blurs, glows, distortions, keys, wipes, generators, color effects
  and more, matched frame by frame against an industry reference.
- **A one-call finish:** a subtle grade, glow and grain over a whole graphic.
- **Code layers, when layers aren't enough:** 2D code layers (Canvas 2D) for particles, physics and
  data visuals, and sealed 3D code clips running real three.js, each with named controls you can
  animate. Every code layer states why code was needed.

<br>

## Color

A full grading panel in the order a colourist works: basic correction, creative looks, curves
(RGB and hue/saturation/luma curves), colour wheels, HSL secondary keying and vignette. Scopes
(waveform and vectorscope) are computed from the graded frame, and all grading happens in linear
light, in 32-bit float.

<br>

## Audio

- **Loudness to broadcast standards:** momentary, short-term and integrated loudness and true peak
  to ITU-R BS.1770 and EBU R128.
- **Clip effects on our own DSP library:** EQ, filters, dynamics, a true-peak limiter, delay,
  reverb, noise and hum removal, de-essing and pitch shift, all keyframable.
- **Mixers:** faders, pan, mute, solo, inserts, sends, submixes and a mix track, sample-accurate
  and latency-compensated, with automation (read, latch, touch, write).
- **Sound cleanup tools:** match loudness, automatic ducking of music under dialogue, and repair.

<br>

## Titles and captions

- **A real text engine:** OpenType shaping with kerning and ligatures, bidirectional text, line
  breaking, tracking and leading, sharp at any scale or rotation.
- **Bundled open fonts** so a project renders the same on any machine.
- **Captions:** caption tracks in subtitle, CEA-608, CEA-708 and Teletext formats; import and
  export SRT, WebVTT and SCC with frame-exact timing; word-by-word highlight captions for shorts.
- **Transcripts** are imported (`transcript.set`) from the analysis service of your choice and
  drive captions, text-based editing and the quality checks.

<br>

## Formats and codecs

No FFmpeg inside. The video codecs, AAC, Opus and the containers are our own Rust code, written from
the public ITU-T, ISO and IETF specifications and tested frame by frame against ffmpeg as an
external reference.

| | Decode | Encode | Notes |
|---|:---:|:---:|---|
| **H.264 / AVC** | yes | yes | Decoder bit-exact on 37+ test streams |
| **HEVC / H.265** | yes | yes | Main and Main 10; exports `hvc1` MP4 / MOV (VideoToolbox on a Mac, a pure-Rust encoder elsewhere) |
| **Apple ProRes** | yes | yes | Decodes 422 Proxy to 4444 XQ; exports 422 HQ |
| **AAC-LC** | yes | yes | Also raw ADTS `.aac`; HE-AAC plays its AAC-LC core (no SBR/PS: highs above ~12 kHz missing, v2 plays mono) |
| **AC-3, E-AC-3** | yes | | In MP4 / MOV, Matroska, MPEG TS and raw `.ac3` / `.ec3` |
| **VP9, AV1, Opus** | yes | | In WebM/Matroska and MP4 |
| **Avid DNxHD / DNxHR** | yes | yes | |
| **MJPEG, PCM** | yes | yes | |
| **MP3, FLAC, ALAC, Vorbis** | yes | | Via the [symphonia](https://github.com/pdeljanov/Symphonia) crate (MPL-2.0) for now |
| **MP4 / MOV, Matroska / WebM, MXF** | yes | MP4 / MOV, MXF | |
| **Stills** | yes | yes | PNG, JPEG, GIF, WebP, TIFF, BMP, TGA, OpenEXR (float), AVIF, HEIC / HEIF, JPEG XL, SVG, PDF / AI / EPS, PSD in (16-bit PNG / TIFF / PSD and 10-bit AVIF keep their depth; transparency kept); PNG sequences and animated GIF out |

Not yet: AV1 export, camera RAW, DTS and Dolby TrueHD audio (the picture plays; the audio says it has no decoder). Hardware decoding and encoding work on macOS
(VideoToolbox); Windows and Linux use the software path for now.

<br>

## Export

- **H.264 or HEVC MP4 with AAC, Apple ProRes 422 HQ, DNxHR, MJPEG, MXF,** PNG sequences, animated GIF and
  WAV, as background jobs you can keep editing through.
- **Hardware encoding on the Mac.** Measured on an M5 Pro, exporting H.264: a two-camera 1080p
  podcast at 144 fps, a motion graphics composition at 174 fps, a vertical short at 72 fps (real
  time is 24 fps). Details in [docs/performance.md](docs/performance.md).
- **Render previews** cached by content, so an edit only re-renders what it touches.
- **Interchange:** editing project XML, FCPXML, OpenTimelineIO, CMX 3600 EDL, AAF and OMF, so
  timelines move to and from other editors and audio post.

<br>

## The Assembly Pro editor

The engine is the open foundation of **Assembly Pro**, a desktop video editor for podcasts, clips,
tutorials and motion graphics. The editor is a separate product, not part of this repository: its
monitors, timeline, bins and color, audio and motion graphics panels drive the same commands as the
command-line tool.

Assembly Pro adds what turns the engine into a finished edit with an AI collaborator: **Chat**, which
plans and makes changes you confirm; **workflows and skills**, reusable recipes for a show; and
**comments on the picture** that Chat can fix. When an agent builds a project headless with this
engine, you open the same project file in Assembly Pro to watch it, drag a layer, or ask for a
change. Nothing needs converting.

<br>

## Get started

```sh
cargo run --release -p assembly -- exec guide         # pick your job, then read one page
cargo run --release -p assembly -- commands           # list every engine command
cargo run --release -p assembly -- describe <command> # one command's parameters
cargo run --release -p assembly -- mcp                # MCP server for AI agents (headless)
```

<br>

## Documentation

| | |
|---|---|
| [docs/agents.md](docs/agents.md) · [docs/agents-reference.md](docs/agents-reference.md) · [docs/agents-mcp.md](docs/agents-mcp.md) | Driving the engine (CLI, MCP, control channel) |
| [docs/control-protocol.md](docs/control-protocol.md) | Control-channel and MCP reference |
| [docs/architecture.md](docs/architecture.md) | Layers, data model, time base, command system, render and export pipeline |
| [docs/project-files.md](docs/project-files.md) | Project file format, schema migrations, auto-save and crash recovery |
| [docs/graphics.md](docs/graphics.md) · [docs/captions.md](docs/captions.md) · [docs/transcripts.md](docs/transcripts.md) | Text, graphics, captions and transcripts |
| [docs/testing.md](docs/testing.md) | Unit, property and reference tests, accuracy criteria, benchmarks |
| [docs/performance.md](docs/performance.md) | Playback and export speed |
| [CONTRIBUTING.md](CONTRIBUTING.md) · [docs/rules.md](docs/rules.md) | Setup, quality gates and the rules every contributor follows |

<br>

## Status

The engine is young and moving fast. Editing, trimming, multicam, motion graphics, color, effects,
titles, captions, mixing, codecs and export work today on macOS.

The biggest gaps:

- **Windows and Linux** build from the same code but get far less testing than macOS, and have no
  hardware decode or encode path yet.
- **Delivery codecs:** H.264 and HEVC are the delivery-codec exports; no AV1 export yet.
- **Plug-ins:** no VST3, Audio Units or OpenFX hosting.
- **Real-world media:** decoders are bit-exact on conformance streams; camera and phone files in the
  wild are less tested.

<br>

## Architecture

A layered Cargo workspace:

| Layer | Crates |
|---|---|
| Codecs and containers | `h264`, `h264enc`, `hevc`, `vp9`, `prores`, `aac`, `opus`, `isobmff`, `matroska`, `bitstream` |
| Foundations | `time`, `geom`, `color`, `frame`, `media`, `text`, `project`, `audio-dsp` |
| Editing and interchange | `edit`, `codecs`, `captions`, `format` (project files), `interchange` |
| Rendering and output | `render`, `gpu`, `export` |
| Engine | `engine`: command registry, session, undo, jobs, quality checks |
| Front ends | `automation` (MCP), `apps/assembly` |
| Test support | `testkit` (ffmpeg references, fixtures), `golden` (golden-image tests) |

Nothing below the front ends depends on a UI toolkit or OS API.

<br>

## License and credits

Assembly Pro Engine is open source under the [GNU AGPL-3.0](LICENSE) (`AGPL-3.0-only`). Required
notices are in [NOTICE](NOTICE). What that means in plain words: the videos and projects you make with
the engine are yours, under any terms you like. If you distribute a modified engine, or let people use a
modified engine or a product built on it over a network, you must publish that source under the AGPL
too. Effect plug-ins that talk to the engine only through its WebAssembly plug-in interface do not have to be
AGPL, closed ones too: that is the plug-in exception in [LICENSE-PLUGIN-EXCEPTION](LICENSE-PLUGIN-EXCEPTION)
(plug-in docs: [motion/docs/plugins.md](../motion/docs/plugins.md)). Contributions are submitted under MIT OR Apache-2.0 ([CONTRIBUTING.md](CONTRIBUTING.md)).
The project file format specification in [docs/format/](docs/format/) is Apache-2.0, so anyone may implement the format.

It is built on **FilmCraft** and **EffectCraft**, open-source projects by the ArtCraft Team and their
contributors, used under the MIT OR Apache-2.0 license (texts kept in
[LICENSE-MIT-upstream](LICENSE-MIT-upstream) and [LICENSE-APACHE-upstream](LICENSE-APACHE-upstream)).
Copyright (c) 2026 ArtCraft Team and the FilmCraft contributors; modifications copyright (c) 2026 the
Assembly Pro contributors. Assembly Pro
Engine is an independent project and is not affiliated with or endorsed by the ArtCraft Team.

Bundled fonts, icons and other assets keep their own open licenses; each one is listed with its
author, source and license in [ATTRIBUTION.md](ATTRIBUTION.md). ffmpeg is used only as an external
test reference.

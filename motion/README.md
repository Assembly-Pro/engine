<h1 align="center">Assembly Pro Engine: Motion Graphics</h1>

<p align="center">
  <b>The motion graphics and visual effects half of Assembly Pro Engine, written in Rust.</b>
</p>

<p align="center">
  Compositions, layers, keyframes, effects, expressions, 2.5D cameras and lights, and a render queue,<br>
  in one readable project file. Headless from the command line or an AI connection (MCP), or visual in its own app.
</p>

<p align="center">
  <a href="#license-and-credits"><img alt="License: AGPL-3.0" src="https://img.shields.io/badge/license-AGPL--3.0-8b5cf6"></a>
  <img alt="Written in Rust" src="https://img.shields.io/badge/written%20in-Rust-6a3fd6?logo=rust&logoColor=white">
  <img alt="Runs on macOS, with Windows, Linux and the browser in progress" src="https://img.shields.io/badge/runs%20on-macOS%20%7C%20Windows%20%7C%20Linux%20%7C%20web-8b5cf6">
</p>

<p align="center">
  <a href="#what-it-is">What it is</a> ·
  <a href="#built-for-agents">Agents</a> ·
  <a href="#animate">Animate</a> ·
  <a href="#effects">Effects</a> ·
  <a href="#3d">3D</a> ·
  <a href="#export">Export</a> ·
  <a href="#get-started">Get started</a> ·
  <a href="#status">Status</a>
</p>

<br>

## What it is

Assembly Pro Engine has two parts: the editing engine (video, audio, color, captions, export) and
this one, the **motion graphics engine**. The Assembly Pro editor links both, so a title, lower third
or animated explainer built here sits on the same timeline as the footage it belongs to.

- **A project file you can read.** Projects are versioned JSON (`.assembly`), so they diff cleanly in
  version control and an agent can inspect them.
- **Small changes stay small.** "Make the title slide in half a second later" is one command on one
  named layer, not a re-render of a web page.
- **Lottie in and out,** so animations can go straight to the web and apps.
- **No FFmpeg.** Decoding and encoding are pure Rust: the editing engine's codecs plus this engine's
  own VP9, AV1, HEVC and Opus encoders.

<br>

## Built for agents

Every action is a **command** with an id and typed parameters. The menus, timeline drags and
property edits in the app, the command-line tool, a JSON control channel and an **MCP server** all
dispatch the same commands.

- **MCP server:** `assembly-motion-cli mcp` speaks the Model Context Protocol over stdio, headless or
  bridged to the running app (`--bridge 9877`). Tools cover commands, the project and property
  tree, keyframes and rendered frames.
- **Command line:** one-shot calls with JSON output, for example
  `assembly-motion-cli set Main '#1' transform/position '[100,360]' --time 0 main.assembly --save`,
  `assembly-motion-cli render --comp Main --out main.mp4`, or
  `assembly-motion-cli exec file.exportLottie '{"comp":"Main","path":"main.json"}' main.assembly`.
- **Control channel:** `assembly-motion --control 9877` accepts JSON lines to run commands, inspect and
  click any widget by its automation id, and take screenshots.

<br>

## Animate

- **Layers of every kind:** solids, shapes, text, footage, nested compositions, nulls, adjustment
  layers, cameras and lights; parenting, track mattes, 38 blend modes and motion blur.
- **Keyframes:** linear, Bezier, hold, auto and continuous Bezier, roving keys, easy ease, velocity
  and interpolation dialogs, and a **graph editor** with value and speed graphs.
- **Time:** time remapping, time stretch, reverse, freeze frame, work area and markers, exact at
  every frame rate including 29.97 drop-frame.
- **Shapes and masks:** trim paths, repeaters, round corners, offset, zig zag, twist, wiggle, merge
  paths and gradient strokes; pen-drawn masks with modes, feather and expansion.
- **Text:** point and paragraph text with real shaping, and text animators with range selectors.
- **Expressions:** JavaScript with the familiar motion-graphics object model (`wiggle`, `loopOut`,
  `thisComp.layer("…")`, vector maths on arrays), an inline editor and the pick-whip.
- **Puppet tools:** pins on a mesh built from the layer, real-time pin recording and rigging with
  nulls.

<br>

## Effects

About 300 effects with their parameter names, order and defaults, checked against an industry
reference where noted: blur and sharpen, channel, color correction (curves, levels, hue and
saturation, a full grading effect), distort, generate (fractal noise, gradients, stroke, write-on,
audio spectrum), keying, matte, noise and grain, perspective, **simulation** (particles, rain,
shatter, caustics), stylize, **time** (echo, posterize time, timewarp), **audio**, transitions,
utility and expression controls. Nine **layer styles** (drop shadow, inner and outer glow, bevel and
emboss, satin, overlays, stroke) with a global light. Preview plays audio in sync.

<br>

## 3D

Classic 2.5D: 3D layers with orientation and material options, one- and two-node **cameras** with
depth of field, **lights** (parallel, spot, point, ambient) with soft ray-traced shadows, layers that
intersect correctly, orbit, pan and dolly camera tools, and front, top, left and custom views.

<br>

## Export

A render queue with render settings and output modules: **H.264** MP4 and **ProRes** MOV (Proxy to
4444 XQ with alpha) with audio, **HEVC** (Main and Main 10) and **AV1** MP4, **WebM** (VP9 with alpha,
or AV1; Opus audio), PNG, JPEG, TIFF and 32-bit EXR sequences, animated GIF and WAV/AIFF. The same
queue runs from the command line.

**Lottie** goes both ways: export writes a composition (precomps, shape, solid, image, text and null
layers, eased and spatial keyframes, masks, track mattes, blend modes, time remapping, optionally
expressions) as `.json` or `.lottie` and lists anything Lottie cannot express; import opens one as a
new composition.

<br>

## Get started

To use the motion graphics engine, build the `assembly` command-line tool and MCP server from the editing
engine (`../core`, see its README): the motion graphics commands run through it. The standalone motion app
(`assembly-motion`, `assembly-motion-cli`) and its browser build are development tools, not part of the public
repository.

To work on the crates you need [Rust](https://rustup.rs/) 1.95 or newer. The codec and container crates come
from the editing engine, so keep its checkout in the folder next to this one (as the public repository lays
them out).

To work on it: `cargo test --workspace`, and `cargo xtask ci` before every commit (format, lints,
tests, layering, asset attribution and the WebAssembly build).

<br>

## Documentation

| | |
|---|---|
| [docs/agents.md](docs/agents.md) | Driving the engine over MCP and the control channel |
| [docs/control-protocol.md](docs/control-protocol.md) | Control-channel method reference |
| [docs/architecture.md](docs/architecture.md) | Layers, data model, commands, render pipeline |
| [docs/effects.md](docs/effects.md) | The effects |
| [docs/testing.md](docs/testing.md) | Reference tests, accuracy criteria, benchmarks |
| [docs/web.md](docs/web.md) | The browser build |
| [CONTRIBUTING.md](CONTRIBUTING.md) · [docs/rules.md](docs/rules.md) | Setup, quality gates and the rules every contributor follows |

<br>

## Status

The engine is young and moving fast. Compositions, animation, effects, 2.5D, Lottie and export work
today, and macOS is the most tested platform. The biggest gaps:

- **Behaviour still differs from the industry reference in places,** and only part of it is
  compared automatically.
- **Other tools' native project files can't be opened,** and third-party effect plug-ins don't run.
- **Windows and Linux** get far less testing than macOS.
- **The trained models are new.** Rotoscoping can use MobileSAM and face tracking can use MediaPipe
  Face Landmarker, both optional downloads in Settings.

<br>

## License and credits

Assembly Pro Engine is open source under the [GNU AGPL-3.0](LICENSE) (`AGPL-3.0-only`). Required
notices are in [NOTICE](NOTICE). What that means in plain words: the videos and projects you make with
the engine are yours, under any terms you like. If you distribute a modified engine, or let people use a
modified engine or a product built on it over a network, you must publish that source under the AGPL
too. Effect plug-ins that talk to the engine only through its WebAssembly plug-in interface do not have to be
AGPL, closed ones too: that is the plug-in exception in [LICENSE-PLUGIN-EXCEPTION](LICENSE-PLUGIN-EXCEPTION)
(plug-in docs: [docs/plugins.md](docs/plugins.md)). Contributions are submitted under MIT OR Apache-2.0 ([CONTRIBUTING.md](CONTRIBUTING.md)).

It is built on **FilmCraft** and **EffectCraft**, open-source projects by the ArtCraft Team and their
contributors, used under the MIT OR Apache-2.0 license (texts kept in
[LICENSE-MIT-upstream](LICENSE-MIT-upstream) and [LICENSE-APACHE-upstream](LICENSE-APACHE-upstream)).
Copyright (c) 2026 ArtCraft Team and the EffectCraft contributors; modifications copyright (c) 2026 the
Assembly Pro contributors. Assembly Pro
Engine is an independent project and is not affiliated with or endorsed by the ArtCraft Team.

Bundled fonts, icons and other assets keep their own open licenses; each one is listed with its
author, source and license in [ATTRIBUTION.md](ATTRIBUTION.md). ffmpeg is used only as an external
test reference.

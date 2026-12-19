<a name="top"></a>
<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/readme/logo-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/readme/logo-light.svg">
    <img alt="Assembly Pro Engine" src="docs/readme/logo-light.svg" width="360">
  </picture>
</p>

<p align="center">
  <a href="https://github.com/Assembly-Pro/engine/releases/latest"><img alt="Release v0.3.0" src="https://img.shields.io/badge/release-v0.3.0-111113"></a>
  <a href="#license-and-credits"><img alt="License: AGPL-3.0" src="https://img.shields.io/badge/license-AGPL--3.0-ff5c38"></a>
  <a href="#platforms"><img alt="Platforms: macOS, Windows beta, Linux beta" src="https://img.shields.io/badge/platforms-macOS%20%7C%20Windows%20beta%20%7C%20Linux%20beta-111113"></a>
  <img alt="Written in Rust" src="https://img.shields.io/badge/written%20in-Rust-111113?logo=rust&logoColor=white">
</p>

<h1 align="center">Edit video, not boilerplate.</h1>

<p align="center"><b>The agent-native video engine.</b></p>

<p align="center">
  <a href="https://github.com/Assembly-Pro/engine/releases/latest"><img src="docs/readme/btn-download.svg" height="56" alt="Download for free"></a>
  <br>
  <sub>Mac (Apple silicon + Intel) · Windows beta · Linux beta</sub>
</p>

<h3 align="center">What you get.</h3>

<table align="center">
<tr>
<td align="center" valign="top" width="25%"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/stats/cheaper-dark.svg"><source media="(prefers-color-scheme: light)" srcset="docs/readme/stats/cheaper-light.svg"><img alt="30% cheaper" src="docs/readme/stats/cheaper-light.svg" width="200"></picture><br>Editing tools come built in. Across 11 benchmark jobs, the whole job cost 0.69x of Claude Code alone.<br><a href="https://assemblypro.app/#money">Where the money goes &rarr;</a></td>
<td align="center" valign="top" width="25%"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/stats/faster-dark.svg"><source media="(prefers-color-scheme: light)" srcset="docs/readme/stats/faster-light.svg"><img alt="11x faster" src="docs/readme/stats/faster-light.svg" width="200"></picture><br>Renders a minute of video in about 14 seconds, on your graphics chip. Claude Code alone took 161.<br><a href="https://assemblypro.app/#speed">Watch the render &rarr;</a></td>
<td align="center" valign="top" width="25%"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/stats/smaller-dark.svg"><source media="(prefers-color-scheme: light)" srcset="docs/readme/stats/smaller-light.svg"><img alt="5x smaller" src="docs/readme/stats/smaller-light.svg" width="200"></picture><br>One 165 MB program. Others need up to 771 MB.<br><a href="https://assemblypro.app/#size">Compare sizes &rarr;</a></td>
<td align="center" valign="top" width="25%"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/stats/free-dark.svg"><source media="(prefers-color-scheme: light)" srcset="docs/readme/stats/free-light.svg"><img alt="$0, free and open source" src="docs/readme/stats/free-light.svg" width="200"></picture><br>Free and open source. Go try it for yourself.<br><a href="#quickstart">Try it &rarr;</a></td>
</tr>
</table>

<a name="launch-video"></a>

https://github.com/user-attachments/assets/81b24c9b-5a9e-4ed2-8825-126d31ab9773

---

| Start | See it | Why it | Details |
|---|---|---|---|
| [Quickstart](#quickstart)<br>[Ways to use it](#ways-to-use-it)<br>[Docs](https://assemblypro.app/docs/) | [What you can make](#what-you-can-make) | [Why](#why)<br>[What it is not](#what-it-is-not) | [Platforms](#platforms) · [Build from source](#build-from-source)<br>[Community](#community) · [Contributing](#contributing)<br>[License](#license-and-credits) |

---

## Quickstart

Install, check your machine, ask for a video.

**1. Install.** macOS and Linux (installs `assembly` into `~/.local`, no sudo; puts `~/.local/bin` on your PATH
with one line in your shell's startup file, which `| ASSEMBLY_NO_MODIFY_PATH=1 sh` skips; adds the Claude Code
skill when Claude Code is installed):

```sh
curl -fsSL https://github.com/Assembly-Pro/engine/releases/latest/download/install.sh | sh
```

<details>
<summary>Homebrew, Windows (beta), and downloads by hand</summary>

macOS with Homebrew:

```sh
brew install assembly-pro/tap/assembly-engine
```

Windows (beta), in PowerShell:

```powershell
irm https://github.com/Assembly-Pro/engine/releases/latest/download/install.ps1 | iex
```

Or download a package from [Releases](https://github.com/Assembly-Pro/engine/releases), unpack it and run its
`install.sh` (Windows: the `.msi`, or the zip's `install.ps1`).

The source of the one-line installers is in [`install/`](install/).

| Your machine | File on the [releases page](https://github.com/Assembly-Pro/engine/releases/latest) |
|---|---|
| Mac, Apple silicon | `assembly-engine-0.3.0-macos-arm64.tar.gz` |
| Mac, Intel | `assembly-engine-0.3.0-macos-x86_64.tar.gz` |
| Linux, x86_64 | `assembly-engine-0.3.0-linux-x86_64.tar.gz` |
| Linux, ARM64 | `assembly-engine-0.3.0-linux-aarch64.tar.gz` |
| Windows (beta) | `assembly-engine-0.3.0-windows-x64-unsigned.msi`, or the portable `.zip` |

```sh
tar -xzf assembly-engine-0.3.0-linux-x86_64.tar.gz
cd assembly-engine-0.3.0-linux-x86_64 && ./install.sh
```

The Mac builds are not notarized yet. The curl and Homebrew installs run without a prompt; a file downloaded
in a browser needs `xattr -dr com.apple.quarantine assembly-engine-*` once before it runs. The Windows files
are unsigned: SmartScreen asks once ("More info" > "Run anyway").

Mac only: the optional 3D helper (`assembly-engine-3d-helper-*`) adds 3D scenes and models. The curl install
adds it with
`curl -fsSL https://github.com/Assembly-Pro/engine/releases/latest/download/install.sh | ASSEMBLY_3D=1 sh`.

The skill without the installer:

```sh
claude plugin marketplace add ~/.local/share/assembly-engine/claude-code-plugin
claude plugin install assembly-pro-engine@assembly-pro-engine-local
```

More: [Install](https://assemblypro.app/docs/engine/install) · [Troubleshooting](https://assemblypro.app/docs/engine/troubleshooting)
</details>

**2. Check the machine.** One call says what is there and prints the fix for anything missing:

```sh
assembly doctor
```

**3. Ask for a video.** Start Claude Code in a folder (restart it once after installing, so it loads the skill)
and paste:

```text
Make a 10-second vertical stat card that says 2.4M downloads, number in #3FCF8E on a dark background. Save the project, then show me a contact sheet of stills. Don't export a video.
```

Claude writes the card as a small HTML page, places it in a new project, checks it and renders a contact sheet
of stills. Have footage? Put it in the folder and ask in plain words:

```text
Cut this interview into a 3-minute episode: take out the dead air and the ums, and add captions.
```

**By hand, with the command line:**

```sh
assembly exec guide            # pick your job
assembly exec guide cut        # then read one page
assembly mcp                   # or serve the same commands to any MCP agent
```

Next: [Quickstart in the docs](https://assemblypro.app/docs/engine/quickstart) ·
[Commands](https://assemblypro.app/docs/engine/commands) · [Your first render](https://assemblypro.app/docs/engine/first-render) ·
[FAQ](https://assemblypro.app/docs/engine/faq)

---

## What you can make

Six common jobs. Each has a one-page guide your agent reads before it starts.

<table>
<tr>
<td valign="top" width="33%"><img src="docs/readme/icons/cut.svg" width="40" alt=""><br><b><a href="https://assemblypro.app/docs/engine/recipe-talking-head">Podcast and talk cuts</a></b><br>Dead air and fillers out, a camera per person.<br><code>assembly exec guide cut</code></td>
<td valign="top" width="33%"><img src="docs/readme/icons/shorts.svg" width="40" alt=""><br><b><a href="https://assemblypro.app/docs/engine/recipe-vertical">Shorts from a long video</a></b><br>Vertical clips with captions, ready to post.<br><code>assembly exec guide shorts</code></td>
<td valign="top" width="33%"><img src="docs/readme/icons/clips.svg" width="40" alt=""><br><b><a href="https://assemblypro.app/docs/engine/imports">A video from phone takes</a></b><br>A vertical video from a folder of takes, best take of each line.<br><code>assembly exec guide clips</code></td>
</tr>
<tr>
<td valign="top"><img src="docs/readme/icons/graphics.svg" width="40" alt=""><br><b><a href="https://assemblypro.app/docs/engine/recipe-motion-graphic">Motion graphics</a></b><br>Titles, lower thirds and animated graphics your agent writes as code.<br><code>assembly exec guide graphics</code></td>
<td valign="top"><img src="docs/readme/icons/captions.svg" width="40" alt=""><br><b><a href="https://assemblypro.app/docs/engine/recipe-captions">Captions and a consistent look</a></b><br>Color, captions and type, placed clear of faces.<br><code>assembly exec guide looks</code></td>
<td valign="top"><img src="docs/readme/icons/revise.svg" width="40" alt=""><br><b><a href="https://assemblypro.app/docs/engine/recipe-notes">Revision notes</a></b><br>Notes on an existing project, one call per note.<br><code>assembly exec guide revise</code></td>
</tr>
</table>

Each guide is one short page: your agent picks the job, reads one page and starts.

<details>
<summary>More guides, by job</summary>

**By job:** [remove silences](https://assemblypro.app/docs/engine/remove-silences-from-video) ·
[remove filler words](https://assemblypro.app/docs/engine/remove-filler-words) ·
[add captions with Claude Code](https://assemblypro.app/docs/engine/add-captions-with-claude-code) ·
[SRT subtitles](https://assemblypro.app/docs/engine/make-srt-subtitles-from-video) ·
[transcribe locally](https://assemblypro.app/docs/engine/transcribe-video-locally) ·
[find a quote](https://assemblypro.app/docs/engine/find-quote-in-video) ·
[supercut a word](https://assemblypro.app/docs/engine/supercut-every-time-a-word-is-said) ·
[long video to shorts](https://assemblypro.app/docs/engine/turn-long-video-into-shorts) ·
[horizontal to vertical](https://assemblypro.app/docs/engine/convert-horizontal-video-to-vertical) ·
[cut to length](https://assemblypro.app/docs/engine/cut-video-to-length) ·
[lower thirds](https://assemblypro.app/docs/engine/add-lower-third-with-claude-code) ·
[animated charts](https://assemblypro.app/docs/engine/animated-chart-video-with-code) ·
[music with ducking](https://assemblypro.app/docs/engine/add-background-music-ducking) ·
[loudness (LUFS)](https://assemblypro.app/docs/engine/normalize-audio-loudness-lufs) ·
[thumbnail cut-outs](https://assemblypro.app/docs/engine/cut-out-a-person-for-a-thumbnail) ·
[many versions from a list](https://assemblypro.app/docs/engine/make-many-video-versions-from-a-list)
</details>

---

## Ways to use it

Use it from Claude Code, any MCP agent, or the command line.

| | Best for | Start |
|---|---|---|
| **Claude Code** | Ask for a video in plain words. The skill teaches Claude when to use the engine and how to drive it. | The [installer](#quickstart) adds it. [Quickstart](https://assemblypro.app/docs/engine/quickstart) |
| **Codex, Cursor and other MCP agents** | Any agent that speaks MCP gets the same commands. | `assembly mcp` · [MCP tools](https://assemblypro.app/docs/engine/mcp) |
| **The command line** | Scripts, pipelines and doing it by hand. | `assembly exec guide` · [CLI reference](https://assemblypro.app/docs/engine/cli) |

---

## Why

Your agent calls tested editing tools on one project file, instead of writing a video pipeline from scratch every run.

<table>
<tr>
<td valign="top" width="50%"><img src="docs/readme/icons/clips.svg" width="36" alt=""><br><b>Cuts footage like an editor.</b><br>
One call builds a first cut from a talk, a multicam interview, a folder of takes or a long video. Dead air,
fillers, repeats and cut-off takes come out; every cut snaps to a safe point in the sound.</td>
<td valign="top" width="50%"><img src="docs/readme/icons/speed.svg" width="36" alt=""><br><b>Native speed. No browser in the loop.</b><br>
Exports composite on the GPU and encode in hardware on the Mac. Graphics your agent writes as code are recorded
once and replayed as native layers.</td>
</tr>
<tr>
<td valign="top"><img src="docs/readme/icons/checks.svg" width="36" alt=""><br><b>Pro-grade underneath.</b><br>
A real multi-track timeline with multicam, trimming, speed and nesting. Captions placed clear of faces. Sound
repair, loudness and ducking. Built-in checks catch the agent's mistakes.</td>
<td valign="top"><img src="docs/readme/icons/imports.svg" width="36" alt=""><br><b>Brings everything in.</b><br>
Camera, phone and screen recordings, design files as layers, and 3D models. <code>assembly doctor</code> says
what is missing on your machine.</td>
</tr>
</table>

<details>
<summary>The details: cuts, speed, captions, formats</summary>

- **Cuts.** The best take of each line stays. Joins don't click or clip a word. Any spoken moment is one
  search away (`transcript.search`).
- **Speed.** Stills, contact sheets and image exports render on the CPU. Code graphics can be a web page with
  CSS, SVG, GSAP or a `renderAt(t)` function, a canvas script, Remotion and other animation projects, or Python
  charts as SVG frames; exports don't screenshot a browser frame by frame.
- **Captions.** One call: placed inside the phone apps' safe zone, sized to read, checked on every page.
- **Formats.** Common camera, phone and screen-recording formats (including iPhone Dolby Vision and long
  recordings with uneven frame timing), Dolby Digital Plus sound, pictures from SVG and PDF to EXR and AVIF,
  design files (Lottie, SVG, PDF, AI, EPS, PSD) as layers, and 3D models (glTF, OBJ) with a keyable camera.
  More: [Imports](https://assemblypro.app/docs/engine/imports).
</details>

### Built for the next note

Video work is a first cut and then a list of notes. The engine is built for that loop:

- **A note is one call.** `apply note.txt` runs the change, saves only if every line worked, re-renders only
  the stills that changed and prints what changed plus any new problems.
- **The project remembers.** Every save writes a short project note next to the project file, so the next
  session reads it instead of re-learning the tools.

<p align="center"><img src="docs/readme/terminal-note.svg" width="820" alt="Terminal: assembly apply note1.txt prints applied 2 lines, saved; the new length 0:25.87 to 0:16.50; the words removed; check: no new problems from this change"></p>

Read more: [Apply revision notes](https://assemblypro.app/docs/engine/recipe-notes) ·
[Change one thing in an AI edit](https://assemblypro.app/docs/engine/change-one-thing-in-an-ai-edit) ·
[How the engine checks its work](https://assemblypro.app/docs/engine/check-your-work)

---

## What it is not

Three things people expect that it does not do.

- Not an AI video generator: no generated footage or images.
- Not a visual editor for people. That is the Assembly Pro app.
- Not a hosted API. It runs on your machine.

---

## Platforms

Where it runs today. The engine is young and moving fast.

| Platform | Status |
|---|---|
| macOS, Apple silicon | **Supported** |
| macOS, Intel | Built, tested under Rosetta only (its own download; not yet run on a real Intel Mac) |
| Windows | **Beta, untested** (it builds and packages, but has not run on a real Windows PC yet) |
| Linux | **Beta**: x86_64 and ARM64 command line, glibc 2.31 or newer (ARM64 tested on Ubuntu 24.04 in a virtual machine, x86_64 run only under Rosetta there) |

Editing, captions, motion graphics, color, effects, mixing, codecs and export work today on macOS (Apple
silicon). Projects use the `.assembly` extension; project files from earlier builds (`.fcproj`, `.ecproj`) keep
opening unchanged.

---

## Build from source

Requires Rust 1.95 or newer.

The engine is two folders in one repository: `core/` (editing, codecs, export, the command-line tool and the MCP
server) and `motion/` (motion graphics). Build from `core/`; it uses `motion/` directly.

```sh
cd core
cargo build --release -p assembly        # the command-line tool
target/release/assembly --help
target/release/assembly doctor           # what this machine has: GPU, capture tools, Python
target/release/assembly exec guide       # pick your job, then read one page
```

<details>
<summary>Packaging, the skill, transcription and agent docs</summary>

The release packages are built by `core/packaging/macos-cli/build-public.sh` (macOS; `--linux` for Linux)
and `core/packaging/windows/build-engine-from-mac.sh`. The Claude Code skill is in
`core/packaging/claude-code-plugin/`. Agents that speak MCP can use `assembly mcp` instead. Graphics written
as HTML or SVG pages record with the engine's own page renderer, no Node or browser needed; pages with WebGL,
video or iframes, URLs and code projects such as Remotion need Node and the capture tools
(`install.sh --setup-replay`, or `npm install` in `core/tools/capture/` for a source build).

The engine transcribes with `media.transcribe` (a local model, a one-time download of about 680 MB, then offline), or
imports a transcript (Deepgram, Whisper, SRT, VTT or plain sentences).

Agent docs: [core/docs/agents.md](core/docs/agents.md), [core/docs/replay.md](core/docs/replay.md),
[core/docs/agents-mcp.md](core/docs/agents-mcp.md).
</details>

<details>
<summary>Repository layout</summary>

| Folder | What is in it |
|---|---|
| `core/crates/` | Codecs, containers, timeline, color, audio, captions, render, export, the engine and its command registry |
| `core/apps/` | The command-line tool and MCP server |
| `core/tools/capture/` | Browser capture for the agent-written graphics the built-in page renderer does not cover (Node + a headless browser) |
| `motion/crates/` | Compositions, layers, keyframes, effects, expressions, cameras and lights |
| `core/docs/`, `motion/docs/` | Architecture, file format, testing and agent docs |
</details>

---

## Community

Where to report bugs, ask for help and follow along.

- **Bugs:** [open an issue](https://github.com/Assembly-Pro/engine/issues/new/choose). The form asks for a
  minimal reproduction and your `assembly doctor` output.
- **Ideas:** [request a feature](https://github.com/Assembly-Pro/engine/issues/new/choose).
- **Help:** [Docs](https://assemblypro.app/docs/) · [FAQ](https://assemblypro.app/docs/engine/faq) ·
  [Troubleshooting](https://assemblypro.app/docs/engine/troubleshooting)
- **Follow:** [X](https://x.com/AssemblyPro_) · [YouTube](https://www.youtube.com/@AssemblyProapp) · [Instagram](https://www.instagram.com/assemblypro.mp4/)
- **Anything else:** [hello@assemblypro.app](mailto:hello@assemblypro.app). Security reports go to
  [SECURITY.md](SECURITY.md).

Built something with the engine? Add the badge to your README:

```md
[![Built with Assembly Pro Engine](https://img.shields.io/badge/built%20with-Assembly%20Pro%20Engine-ff5c38)](https://github.com/Assembly-Pro/engine)
```

---

## Contributing

How to send a change.

See [CONTRIBUTING.md](CONTRIBUTING.md), [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md),
[SECURITY.md](SECURITY.md) and [TRIAGE.md](TRIAGE.md).

---

## License and credits

Open source under the AGPL-3.0. Your videos are yours.

Assembly Pro Engine is open source under the [GNU AGPL-3.0](LICENSE) (`AGPL-3.0-only`), with a plug-in
exception ([LICENSE-PLUGIN-EXCEPTION](LICENSE-PLUGIN-EXCEPTION)). Required
notices are in [NOTICE](NOTICE). In plain words ([more](https://assemblypro.app/docs/engine/license)):

- **Your videos are yours.** Projects, renders and anything else you make with the engine are not
  covered by the AGPL. Use them however you like, commercially too.
- **Using the engine as it is** (on your machine, in your own scripts, by your agent) asks nothing of you.
- **If you change the engine or build a product on it,** and then give it to others (for example in
  an app) or let people use it over a network (a hosted service), you must publish the source of that
  version under the AGPL-3.0 too. Passing on the unmodified engine means passing on its license and
  source with it.
- **Plug-ins can be closed.** Effect plug-ins that talk to the engine only through its WebAssembly
  plug-in interface ([motion/docs/plugins.md](motion/docs/plugins.md)) do not have to be AGPL. That is
  the plug-in exception in [LICENSE-PLUGIN-EXCEPTION](LICENSE-PLUGIN-EXCEPTION), standard wording from
  the Free Software Foundation. Plug-ins that link the engine's code (Rust plug-ins) are not covered.

The project file format specification ([core/docs/format/](core/docs/format/)) is licensed separately
under Apache-2.0, so anyone may read and write project files in any program, open or closed.

Contributions are submitted under MIT OR Apache-2.0, with nothing to sign; see
[CONTRIBUTING.md](CONTRIBUTING.md).

It is built on FilmCraft and EffectCraft, open-source projects by the ArtCraft Team and their
contributors, used under the MIT OR Apache-2.0 license; their license texts are kept in
[LICENSE-MIT-upstream](LICENSE-MIT-upstream) and [LICENSE-APACHE-upstream](LICENSE-APACHE-upstream).
Assembly Pro Engine is an independent project and is not affiliated with or endorsed by
the ArtCraft Team. Bundled fonts, icons and other assets keep their own licenses, listed in `core/ATTRIBUTION.md`
and `motion/ATTRIBUTION.md`.

Made something with the engine? We'd love a "Built with Assembly Pro Engine" line or badge in your
credits or README. It's a request, not a requirement.

Not affiliated with or endorsed by Anthropic. Claude and Claude Code are trademarks of Anthropic.

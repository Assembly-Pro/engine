# Changelog

What changes in each release of Assembly Pro Engine, in plain words. Newest first.

## 0.3.1 (2026-12-27)

- **Speech-to-text works on a new machine again.** The address 0.3.0 downloads the speech model from
  stopped working, so the first `transcript=auto` failed with a 404. The model now comes from a copy
  this project keeps, and from its original publisher when that copy cannot be reached. Every file is
  still checked against its known checksum. Machines that already have the model download nothing.
- The model download no longer fails on a slow connection (0.3.0 gave up when the large file took
  over two minutes), and goes on where it stopped when the connection drops. When it does fail, the
  message says what to do.
- `check loudness=online` no longer lists clipping that the exported sound does not have.
- `version open v1` and `version compare v1 v2` find the version again after it got options ("v1 A",
  or the option you picked as the main one).
- `version option name="..."` keeps the name.
- `check` only suggests a pause (`pause=0.2`) that leaves the join clean.

## 0.3.0 (2026-12-19; first public release)

The first public release of Assembly Pro Engine: an open-source video engine an AI agent (or a
person at a terminal) drives to edit footage, build motion graphics, mix sound and render, all in
one project file that stays editable.

### What you get

- **One command, `assembly`.** Run it from a terminal, a script, or an AI agent. `assembly help`
  shows the commands; `assembly exec guide` lists the jobs it is built for (a long talk, an
  interview, many takes, shorts, narration, revising, looks) and gives one page per job.
- **An MCP server** (`assembly mcp`), so AI agents that speak MCP can use every engine command
  directly.
- **About 800 engine commands**, each with typed parameters and a "did you mean" when a name is
  mistyped. `assembly commands <word>` finds them; `assembly describe <command>` explains one.
- **Neutral names.** Colour commands are `color.*`, sound cleanup commands `soundCleanup.*`, the
  editing-project XML export `file.exportXmeml`, the edit log export `file.exportEditLog`, vertical
  copies `sequence.reframe`; the effects are Color Grade, Chroma Key, Stabilizer, Reframe and the
  Morph Transition. Projects, scripts and agents that use the earlier names keep working: the old
  names run the new commands and load as the new effects (the list is in
  `crates/project/src/renamed.rs`).
- **`assembly doctor`** says what your machine gives the engine: the GPU video exports use, whether
  the tools for code graphics are ready, and which optional tools (Python, ffmpeg) it found. It only
  looks; it never installs anything.

### Editing

- Cuts, trims (ripple, roll, slip, slide), speed changes, multicam, nesting, markers and unlimited
  undo, on exact time: every edit is computed on whole ticks, so 23.976, 29.97 and 59.94 fps stay
  exact.
- One-call first cuts for a talk, an interview, a folder of takes or a set of shorts; every cut lands
  on a safe point in the sound (never mid-word).
- A note is one call: `assembly apply note.txt` makes the change, saves only if every line worked, and
  re-renders the stills that changed.
- Built-in checks for cut-off words, captions out of sync, loudness against a platform target and
  text outside a phone's safe zone.

### Motion graphics

- Shape, text and footage layers with keyframes, easing, masks, track mattes, blend modes and
  expressions; 2.5D layers with cameras, lights, shadows and depth of field; a large effects
  library.
- Graphics written as code (HTML, SVG, canvas) are captured once and brought in as native, editable
  layers (`assembly replay`). This needs Node.js and a headless browser on your machine.
- Optional 3D helper (a separate download) for 3D code clips running three.js.

### Sound, color, titles

- Loudness to broadcast standards (EBU R128), clip effects (EQ, dynamics, limiter, noise and hum
  removal and more), mixing with automation, and automatic music ducking under speech.
- A nested sequence plays its sound at the right speed and pitch whatever its own sample rate: a
  44.1 kHz sequence inside a 48 kHz one no longer comes out 8.8 % fast, sharp and drifting ahead of
  the picture.
- A full grading panel (basic correction, looks, curves, wheels, secondary keys), in 32-bit float.
- A real text engine with bundled open fonts, so a project renders the same on any machine.
  Captions in and out as SRT, WebVTT and SCC, and word-by-word captions for shorts.

### Files, formats, export

- Projects are saved as `.assembly` files. Project files from earlier internal builds
  (`.fcproj`, `.ecproj`) open unchanged and are saved as `.assembly`.
- The `.assembly` file format specification is open (Apache-2.0), so any tool may read and write it.
- Our own decoders and encoders, written in Rust (no FFmpeg inside): H.264, HEVC, ProRes, DNxHR,
  AAC and more, in MP4, MOV, Matroska / WebM and MXF; common still formats in and out.
- Exports: H.264 or HEVC MP4, ProRes 422 HQ, DNxHR, MXF, PNG sequences, animated GIF and WAV. Video
  exports use the GPU and hardware encoding on a Mac; stills and PNG / TIFF / GIF exports render on
  the CPU.
- Exported audio never goes over -1 dBTP true peak: a transparent look-ahead limiter on the final
  mix holds it there, with extra headroom for AAC so the encoded file stays under too. Quieter audio
  passes untouched. Set another ceiling (a broadcast -2) with `settings: {audio:
  {true_peak_ceiling_dbtp: -2}}`, or `null` for none.
- Timelines move to and from other editors and audio post through FCP 7 XML, FCPXML,
  OpenTimelineIO, CMX 3600 EDL, AAF and OMF.

### Platforms and install

- **macOS on Apple silicon** (macOS 11 or later): a download (`.tar.gz`) with an install script and
  an install check, and a Homebrew formula. Not yet signed by Apple: a copy downloaded in a browser
  needs one extra step the first time (see the install notes).
- **macOS on Intel: built, tested under Rosetta only.** Its own download (`macos-x86_64`, same macOS 11
  or later); the Homebrew formula picks the right one. Tested on an Apple silicon Mac through Rosetta 2,
  not yet on a real Intel Mac.
- **Windows: beta, untested.** It builds and packages from the same code but has not run on a real
  Windows machine yet.

### License

Open source under the GNU AGPL-3.0 (`AGPL-3.0-only`). The videos and projects you make are yours.
With a plug-in exception (`LICENSE-PLUGIN-EXCEPTION`): effect plug-ins that use only the WebAssembly
plug-in interface do not have to be AGPL, so closed plug-ins are allowed.
Built on two open-source projects (MIT OR Apache-2.0); their names, credits and notices are in `NOTICE`.

### Known limits

- No AV1 export, no camera RAW, no DTS or Dolby TrueHD audio yet.
- Hardware decoding and encoding on macOS only; Windows and Linux use the slower software path.
- No VST3, Audio Units or OpenFX plug-in hosting.

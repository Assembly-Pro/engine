# Capture and native replay of agent graphics

An agent often writes motion graphics as code: an HTML page animated with CSS, GSAP, SVG or a
`renderAt(t)` function. Native replay turns that page into ordinary graphic clips, rendered by the
engine's own compositor, without running a browser per frame at export time.

## Overlays: titles and cards over footage (start here)

A title, lower third, hook or end card is one HTML page at the frame size, animated with CSS or a `renderAt(t)`
function. A page whose `html` or `body` declares `background: transparent` (inline or in its own style sheet)
and paints no page colour replays with no "Page background" layer, so titles, lower thirds and cards sit over the
footage below them. A three.js page whose html and body paint no colour is an overlay the same way. Any other page
that sets no background keeps the browser's white page as its background, as before.

```
assembly --project /abs/p.assembly --save replay titles/open/index.html --seconds 3 --at 4
```
`--at` = where it starts on the sequence (seconds), `--seconds` = how long. Replaying the same page after a fix
replaces its clip in place (below). A safe-by-default example (text 10% in, a shaded backdrop), the rebuild script
and the check: `assembly exec guide graphics`.

Every other format (a Node canvas or SVG-per-frame module, Python and matplotlib charts, Manim, Pillow, PostScript,
an ffmpeg filtergraph, an SVG file, PNG frames, Remotion, Lottie, Motion Canvas, HyperFrames, three.js / WebGL and
Canvas 2D pages): [replay-formats.md](replay-formats.md).

## The two steps

1. **Capture.** A local HTML or SVG page (a file, or a folder whose page the capture tools find) is recorded by
   the engine itself: its built-in page renderer (`crates/html`: Blitz for style, layout and paint, Boa for the
   page's scripts) runs the same capture script, `tools/capture/capture-page.js`, and writes the same files, so
   `assembly replay` needs no Node and no browser for it. A page it does not support (WebGL, video, an
   `<iframe>`, a canvas `toDataURL`, an image it cannot decode drawn into a canvas) goes to the capture
   tools instead (`tools/capture/capture.mjs`, Node + Playwright's headless Chromium), and the capture's
   flags say why (`no-browser renderer: <reason> (recorded with the browser)`). URLs and code projects
   (Remotion, Motion Canvas, canvas / SVG frame modules...) always go there. A local **three.js page** goes to
   the 3D scene helper first when it is installed (the optional 3D download; `crates/engine/src/page3d.rs`): its
   one script runs in the helper (V8 + WebGPU, three.js r186 with the WebGL shims) and its canvas becomes one
   image sequence with alpha; HTML of the page's own (a title, a page background) is recorded by the built-in
   renderer without the script and goes over it. What the helper can't draw (a script that changes or adds page
   HTML, other scripts from the web, CSS 3D, `onBeforeCompile` shader edits or `gl_PointSize` points, a script error (a file loaded from the
   web counts as one), frames that come out one flat colour, no helper installed) goes to the browser with one line saying why (`3D page recorded with the browser: <why>`, also in
   the `page` reply as `browser`). Raw WebGL without three.js stays on the browser route. `APPA_NOBROWSER=0`
   sends every page to the browser. Either way the page runs once
   under a virtual clock: `requestAnimationFrame` (one batch per frame, as in a browser), timers, `Date`,
   `performance.now`, CSS and Web Animations and SVG SMIL animations all follow it, and `Math.random` is
   seeded, so the same page always captures the same frames. Time is set with a page function
   (`renderAt`, `seek`, `__seek`, `setTime`, `renderFrame` or `render`), GSAP's global timeline, or the
   clock itself (`--control` picks one): a page that only runs its own animation loop needs no changes
   (a function the page hands to `requestAnimationFrame`, or a no-argument `render()`, is its loop, not a
   time function).
   A local page is served from its own folder over http (module scripts, `fetch` and model / texture
   loaders work as on a dev server; CDN imports load as usual; a package imported from `./node_modules`
   that is not installed there comes from the nearest `node_modules` up the folder tree, else the npm
   CDN at the `package.json` version), and capture waits for its downloads before frame 0. WebGL draws on the software rasterizer, the same pixels on every machine.
   Every frame, every painted element is recorded as a flat record keyed by a **stable element id**
   (its DOM path): geometry, transform matrix, opacity, colours, text, SVG paths, filters.
   Screen-reader-only content (the usual visually-hidden patterns) is skipped. A canvas or video whose
   pixels change is saved every frame (a file only when they changed) and replays as an image
   sequence. A background image (gradient) on `html` or `body` paints the whole frame. A page using CSS
   3D (`perspective`, `preserve-3d`, 3D transforms) has no flat layer form: it is kept whole, one
   screenshot per frame, as one full-frame image sequence. **Sound**: every `<audio>` / `<video>` the page
   plays or seeks (in the page or made in script, `new Audio(src).play()`; Remotion's `<Audio>` /
   `<Html5Audio>` / video sound) follows the virtual clock (`play`, `pause`, `currentTime`, `ended`), and each
   run of it becomes an audio clip in `capture.json` `audio`: page time, media in-point, length, volume (with
   keys when it changes, e.g. a fade) and rate; each source file is saved once as `audio_<n>.<ext>`.
   CSS effects map to native ones where CSS
   defines an exact form: colour filters (`brightness`, `contrast`, `saturate`, `grayscale`, `sepia`,
   `hue-rotate`, `invert`) to one Channel Mixer, `blur` to Gaussian Blur, `opacity()` to Opacity (a
   filtered container passes its filter to each layer inside it); `clip-path` basic shapes (`inset`,
   `circle`, `ellipse`, `polygon`, keyed when they move) and an SVG `<clipPath>` that is one plain `<rect>`
   (chart axes, matplotlib) to masks; one full-size gradient `mask-image`
   to an alpha track matte; `backdrop-filter` to an adjustment layer under the box. An element whose
   effect has no native form (an SVG `filter`/`clip-path`/`mask` `url()`, an image or sized/moving
   mask) is shot in place each frame, everything inside it included, and replays as a flat image
   (`flat_<n>_<frame>.png`, one still when it never changes). Other raster elements (images, unchanging canvases, unsupported backgrounds) are saved
   once as a still. Output, in the capture folder:
   - `capture.json`: the per-frame draw state (`format: appa-capture-1`).
   - `source.json`: the agent's code: page or module path + sha256 (or the URL; for a Remotion
     project, its folder and one sha256 over its own source files).
   - `raster_<n>.png`: the stills; `frames_<n>_<frame>.png`: a changing canvas or video, frame by frame
     (its `rasters` entry lists the file of every frame); `ref_<n>.png` with `--refs N` (the page's own
     frames, for checking).
   - Fonts: the engine's own font library is offered to the page (loaded only if used), so a family the
     page names without loading it (`font-family: "Oswald"` with no web font) lays out in the font the
     engine draws, not the browser's fallback. The page's own web fonts still come first in `webFonts`.
     Found at `$APPA_FONT_LIBRARY`, else the repo's `assets/fonts/library`.
   - Libraries on the page clock need nothing special: anime.js, d3 transitions, lottie-web (SVG
     renderer editable, canvas renderer flat), Konva, PixiJS and p5.js (canvas, flat) follow the virtual
     clock. A loop that steps per animation frame instead of by time runs at the capture fps (30), not
     the display's 60 Hz.
2. **Replay** (`tools/capture/replay.mjs`: run inside the engine after a built-in capture, with Node after a browser one; the same file either way). The capture becomes one comp spec (`spec.json`,
   [comp-spec.md](comp-spec.md)) of native layers (shapes, text, solids, stills) with **a key on every
   frame** (except inside runs of identical values, and, for position, scale, rotation, opacity and blur, frames
   that the straight line between the kept keys gives within a tenth of the property's tolerance: a steady move
   keeps its two ends). Nothing is fitted, named or simplified, so the result matches the page on every frame of
   the grid. `replay-stats.json` links each layer to the
   element id it came from. The page's sound goes to `audio.json` (one entry per audio clip).

Then `podcast.graphic.replay {capture}` places the spec as graphic clips. A capture too big for one
graphic (64 MB / 1024 layers per composition / 16 MB spec) is cut into back-to-back time windows; each
window keeps only the layers alive in it and only its own keys (plus one neighbour on each side), and
windows over 1000 layers keep them in full-frame precomps of 800; an image sequence keeps showing the capture's
own frame in every window (footage and code layers start earlier and keep their keys in their own layer time, so
a raster moved by keys sits where the one-piece capture puts it). The page's sound is placed as ordinary audio clips (its files imported once) at
their page time under the graphic, each on the first free audio track (a new one when none is), with its
in-point, volume (Volume level keys for a fade) and speed. The whole placement is one undo step.

**Replaying again replaces.** Replay the same graphic again (same page, module, project folder or URL, plus the same
`--composition` and `--start`) after fixing its code, and the new clip takes the earlier one's place: same track,
same start (unless `--at` / `time` is given), with the earlier clip's Motion, opacity and effects, and its trims when
the graphic kept its length. The earlier clips, their page sound and their project items are removed. If the earlier
graphic's layers were edited by hand since it was placed (or it was placed by an older engine that did not record
them), nothing is removed: the earlier clips stay where they are, disabled, the new one goes above them, and the
answer's `replaced.note` says so. Only the latest earlier placement is replaced; `--new` (`new: true`) always adds
the replay as another clip.

## What the project keeps

Each placed graphic is a **captured graphic**: its project item's metadata holds `capture.dir` (the
capture folder), `capture.source` and `capture.sha256` (the agent's code), `capture.identity` (which
graphic of that code it is), `capture.layers` (a hash of its layers as placed, so a later replay can tell they were
edited), `capture.window` (`i/N`) and `capture.start` (the window's start in the capture, seconds). The capture folder sits next to the
project (`<project folder>/captures/<name>`), which is also what lets the engine use its stills.
A page captured again with nothing changed (every file in its folder, the options, the route (built-in renderer
on or off), the engine with its renderer and the capture tools the same, e.g. a rebuild script that replays every
page after one of them changed) takes the earlier capture's files instead of recording it again, on either route
(`.capture-key.json` in each capture folder; the reply's first line says `"reused"`), since the same page always
captures the same frames. Files the page loads from outside its folder (`../img/photo.png`, an absolute path, a
`file:` URL) count too: the built-in renderer lists every local file it read (`loaded.json` in the capture folder)
and their hashes are checked again before a capture is reused, so a changed image outside the page folder records
again.

The capture format is the one a full editable conversion reads too (tracking, keyframe fitting,
naming, controls): that conversion lives outside the engine and can upgrade a captured graphic in
place from `capture.dir`, keeping its time and position.

Converted before placing (`graphics.code.capture`, Chat's code graphics): when the editor's converter is
on disk (`$APPA_CONVERTER`, the folder holding `auto.mjs`; else `converter/` next to the executable,
`../Resources/converter`, or the editor's own `apps/editor/converter` when the engine is its vendored
copy), the capture step also runs `node auto.mjs --capture <capture folder> --name <name>` (at most
120 s), which writes `<capture folder>/editable/spec.json`. Its result carries `editable` (that spec) or
`not_editable` (why), and `podcast.graphic.replay` with the same field places the editable layers
(item marked `convert.dir` / `convert.route` / `convert.sha256`) or the replay labelled
"<name> - Not editable yet" (`convert.error`), in one undo step either way. The converter's watcher only
converts items with none of those fields, so it never adds a second step an Undo would take away.

## Where capture lives

Pages need nothing installed: the renderer and the capture tools' own JavaScript steps (the snapshot script,
`nbpost.mjs`, `replay.mjs`) are built into the engine, which runs them in its JavaScript runtime.
The browser route (the pages and formats above that need it) is a small Node package in
`tools/capture` that the CLI runs. The CLI finds it at `$APPA_CAPTURE_TOOLS`, then `capture/` next to
`assembly`, then `../Resources/capture` (macOS app bundle), then the repo's `tools/capture`.
Node is `$APPA_NODE` or `node` on the `PATH` (Node.js 20 or newer). An installed engine sets it up in one
step: `install.sh --setup-replay` on macOS, `install.ps1 -SetupReplay` on Windows (both next to the
engine; `assembly doctor` prints the exact line). In a source tree: `npm ci` in that folder, then
`npx playwright install chromium`. `npm test` runs its tests.

## Limits

- A canvas replays as pixels (an image sequence at the capture size), not as editable layers;
  replaying at a bigger size means capturing again at that size. Capture runs the page in real time
  per frame: a heavy WebGL scene at 1920x1080 on the software rasterizer can take a second per frame.
- Pages, Node canvas modules (`@napi-rs/canvas` only), SVG-per-frame modules, Remotion, HyperFrames,
  Motion Canvas, Revideo and Lottie projects, Elm workers, PostScript programs, Manim and Pillow render scripts,
  drawbox / drawtext ffmpeg filtergraphs.
  Other programs that draw frames: SVG frames through `svgframes.py` (above), else a small page that
  exposes `renderAt(t)`, else a folder of their PNG frames (flat). A Node canvas capture records draw calls and pixels but replays the pixels (like
  a page canvas); Canvas 2D draw calls inside a browser page are not recorded.
- The built-in page renderer draws Canvas 2D natively (2026-12-18, `crates/html/src/canvas.rs`): each canvas is a
  pixel buffer at its own size, drawn call by call (paths, text, gradients, patterns, clip, shadows, `filter:
  blur()`, composite modes, `putImageData` / `getImageData`, `drawImage` of a canvas or a PNG / JPEG / WebP `<img>`,
  `imageSmoothingEnabled`, `Path2D` built with calls). A canvas scaled up with `image-rendering: pixelated` stays
  pixel-sharp. A few µs a draw call: ~18,000 `fillRect` a frame take ~0.05-0.13 s. The page's own JavaScript still
  runs in an interpreter (~2.5-5 M simple loop steps a second), so a full-HD per-pixel loop is 1-2 s a frame: draw
  per-pixel art at a low resolution and scale it up. `toDataURL`, a conic gradient, `Path2D` from SVG path data,
  a WebGL canvas, a `<video>` or `<iframe>` go to the browser route. Its text uses the engine's bundled
  fonts and the system's; a font the page loads with `@font-face` from the web is downloaded once into
  `~/.cache/assembly-pro/web` (so are CDN scripts), after which the page records offline.
- CSS 3D (2026-12-17; before, it went to the browser route): `perspective`, `perspective()`, `preserve-3d`, 3D
  transform functions, the 3D `translate` / `rotate` / `scale` properties and `backface-visibility` are drawn by the
  built-in renderer. Each 3D scene (an element with `perspective`, or a 3D-transformed element without one) becomes
  a composition of 3D layers seen by a camera at the perspective origin, `perspective` in front (far away when there
  is none), placed where the scene is; depth order is the motion engine's per-pixel sort. A scene where nothing
  leaves the page plane stays 2D. Not drawn, each named in the capture's flags: a perspective inside another 3D
  scene (drawn flat in it), an overflow clip across 3D planes, a mask-image in a 3D scene. Each plane is two 3D nulls
  (a tilt: position, stretch, X/Y/Z rotation; a turn in the page plane, so even a sheared plane is exact) with the
  layers drawn on it parented to them in their flat 2D transforms;
  elements that `preserve-3d` does not keep in 3D in a browser (opacity, filters, overflow on the container) are
  still treated as 3D. The browser route still flattens CSS 3D.
- Exports of captured graphics alone run on the GPU like any other export (2026-12-15; before, they ran on the CPU:
  a replay is many small shape and text layers, and each one split the GPU's compute pass). They export as fast as
  on the CPU or faster, with a fifth to a seventh of the CPU time; `--gpu off` keeps the CPU reference.
- Web Audio sound (oscillators, `AudioBufferSourceNode`, Tone.js, Howler's Web Audio mode) is not
  captured; the capture flags it (`web audio (not captured)`). `@remotion/media` audio is not captured either.
  Muted media and media at volume 0 make no clip.
- Dense keys make specs 2-4x bigger than fitted ones; windowing keeps each graphic under the caps. A replayed graphic's
  motion project is stored on one line (not pretty-printed), a third of the size.

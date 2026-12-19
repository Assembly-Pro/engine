# Replay: other formats

[replay.md](replay.md) covers the usual case (an HTML page placed over footage) and how capture and replay work. This
page lists every other kind of code graphic `replay` takes. Each one is captured into the same format as a page, so
replay and the editor's editable conversion read it the same way.

```
assembly --save-as show.assembly replay chart/index.html --seconds 10 --at 2
assembly --project show.assembly replay chart/draw.js --seconds 10        # a Node canvas or SVG-per-frame module
assembly --project show.assembly replay my-remotion-video --composition Intro   # a Remotion project folder
assembly --project show.assembly replay my-hyperframes-video              # a HyperFrames project folder
assembly --project show.assembly replay my-motion-canvas-video            # a Motion Canvas / Revideo project
assembly --project show.assembly replay my-lottie-folder                  # a Lottie JSON next to lottie-web
assembly --project show.assembly replay my-manim-folder --seconds 8       # Manim, PostScript, an Elm worker (below)
```

## Code graphics that are not pages

They get the same capture format (`capture.json` says which in `route`;
`page` otherwise), so replay and a full editable conversion read the same capture:
- **Node canvas module** (`route: canvas-node`; a `.js`/`.mjs` file, or its folder, exporting
  `drawFrame(ctx, t)`, or `renderFrame(t)` that makes its own `@napi-rs/canvas` canvas): no browser.
  The module runs once per frame (seeded `Math.random`) against a recording Canvas 2D context on the
  module's own `@napi-rs/canvas`. Every draw call is recorded per frame in `calls.json`, keyed by its
  draw class (call, path shape, text, style kind) plus its index in that class: the **stable id** of
  each drawn thing (a class with more than 30 calls in a frame keeps only class + index). The canvas
  pixels are saved per frame (`frames_0_<frame>.png`) and replay as one image sequence. Fonts the
  graphic's own files register (`GlobalFonts.registerFromPath`, or font files a sibling render script
  names) are registered first, so text draws as in the original.
  `capture.json` keeps the module settings in `scene`.
- **SVG per frame** (`route: svg-frames`; a module exporting a function that returns an SVG string
  for a time, e.g. `frameSVG(t)`): every frame's SVG is kept in `svg/`, shown in a small page with
  `renderAt(t)` and captured like any page (each SVG element per frame, keyed by its element path).
  The same route takes three programs that draw vectors without a page (`capture.json` `route:
  svg-frames`, the editor converts them to editable layers):
  - **an Elm worker**: a compiled Elm program (`elm make --output build/elm.js`) that is a headless
    `Platform.worker` with an outgoing port; it is started once per frame with the time as its flags
    (`flags: t`, else `{ t }`) and the SVG string its port sends is that frame.
  - **a PostScript program** (`%!PS`, `.ps` / `.eps`) that reads the time from a parameter with a default
    (`/T where { pop } { /T 0 def } ifelse`, any name: every such parameter gets the time): Ghostscript
    (`gs` on the PATH, or a copy inside the project such as `.tools/env/bin/gs`) writes each frame as PDF
    and poppler's `pdftocairo -svg` turns it into SVG, 1 point = 1 pixel. Needs both tools, else the folder
    is not recognised (render PNG frames instead).
  - **a Manim (Community) scene** with a one-frame render script taking `--time <s> --out <png>`: the
    script runs once per frame in one Python process (the project's `.venv` when there is one) with
    Manim's Cairo drawing sent to an SVG surface (`tools/capture/manim_svg.py`; the camera background is
    the first rect). Images Manim pastes as pixels (`ImageMobject`) are not in the SVG.
  - **a Pillow (PIL) render script** taking `--time <s> --out <png>`: run once per frame in one Python
    process (the project's `.venv` when there is one) with Pillow watched (`tools/capture/pillow_svg.py`):
    what `ImageDraw` draws (rectangles, ellipses, lines, polygons, single-line text), images composited or
    pasted at a place, cropped, scaled or faded (`getchannel("A").point(...)` + `putalpha`), and a solid colour
    painted through a drawn mask become SVG; what has no vector form (filters such as blur, pixel edits,
    `Image.composite`) stays that image's pixels, a PNG next to the frames (one per distinct picture).
  - **an ffmpeg filtergraph** (a `.ffgraph` / `.txt` file of `color` + `drawbox` / `drawtext`, animated with
    expressions of `t` and `sendcmd` commands, `[expr]` with `TI`): evaluated here frame by frame
    (`tools/capture/ffgraph.mjs`, written from ffmpeg's documented expression and filter syntax; ffmpeg is
    never run), text measured in the browser with the graph's own font files. The background is the graph's
    color source, else the first `color=c=` in the folder's text files (the source on the command line).
    A graph with other filters (blur, blend, split, overlay ...) is not recognised: render PNG frames.
- **A folder of SVG frames** (Python and other tools): `python3 tools/capture/svgframes.py <frames>
  --fps F --size WxH` turns one SVG per frame (natural file-name order) into an SVG-per-frame module
  folder (`<frames>-capture/`: `frames.cjs` + the frames sized to `--size`), then `replay` that
  folder. Standard library only. See "Python graphics" below.
- **An SVG file** (or a folder whose only drawing is an animated SVG: SMIL `<animate>` / `<set>`): shown
  inline in a page served from the SVG's folder (an SVG document would not run the capture script) and
  captured like any page; SMIL is seeked.
- **A folder of PNG frames** (`route: frames`; what a program the engine cannot run renders: Processing, ffmpeg graphs with other filters, Manim or Ghostscript without the setup above): the folder's own `<prefix><number>.png` files (one shared
  prefix, number order; other files may sit next to them), frame k = time k / fps, the last one holds.
  Without `--seconds` the files are the length. Pixels only: replays as one image sequence, and the
  editor's converter labels the graphic "Not editable yet".
- **Remotion project** (`route: remotion`; a folder whose `package.json` depends on `remotion`):
  its first composition is drawn by Remotion's own player (`@remotion/player`, from the project's
  `node_modules`) in a page with `renderAt(t)` (bundled with esbuild into `page/`), then captured
  like any page. `--composition <id>` picks the composition (else the one named like `--name`, else
  the only one; several and none named is an error that lists them). Its own size, fps and length
  are used (`--seconds` optional; `--fps` / `--seconds` still override); `capture.json` keeps
  `composition` and the full `compositions` list.
- **Lottie animation** (`route: lottie`; a folder with a Bodymovin JSON file: `v`, `fr`, `ip`, `op`, `w`,
  `h`, `layers`; the one with most layers when there are several): drawn by lottie-web's SVG renderer
  (the project's installed `lottie-web`, else the npm CDN) in a page (`page/`) with `renderAt(t)` =
  frame `t * fr`, clamped to the last frame, then captured like any page (editable layers). Size, fps and
  length come from the JSON (`--seconds` optional). lottie-web's off-screen font probes are hidden.
- **Motion Canvas / Revideo project** (`route: motion-canvas`; a folder whose `package.json`
  depends on `@motion-canvas/core` or `@revideo/core`): `src/project.ts` is bundled the way its Vite
  plugin would (`?scene` imports, `.meta` files read, never written) and drawn by the framework's own
  `Renderer.renderFrame` onto its canvas: frame-exact, replayed as an image sequence (flat). Size,
  fps and length come from the project's settings (`--seconds` optional). The page keeps the renderer
  as `window.__mcRenderer`, so the editor's converter can re-run it drawing straight onto the visible
  canvas and record its Canvas 2D draw calls (editable layers).
- **HyperFrames project** (route stays `page`; a page with `data-composition-id` that registers
  `window.__timelines`): the HyperFrames runtime is loaded before the page's scripts (from
  `node_modules/hyperframes` up the folder tree, else the npm CDN at the project's version), clips
  load from `data-composition-src`, and time is set with the runtime's own `renderSeek(t)`
  (`control: hyperframes`). The root's `data-width` / `data-height` / `data-duration` are the default
  size and length. Editable layers, like any page.

## Whole web pages

Any page an agent writes for a browser (three.js / WebGL scenes, Canvas 2D, CSS and SVG animation,
HTML overlays) is taken as it is: `assembly replay <page>/index.html --seconds D --size WxH`.
WebGL and Canvas 2D drawings become image-sequence footage under the page's native text and shape
layers. The script engine's drop-in corpus scores exactly this route in its `page` column
(`crates/script-engine/compat/dropin/run.sh`).
Every frame is drawn at exactly its time: the clock (`performance.now`, `Date`, `THREE.Clock`) reads the frame time,
and `requestAnimationFrame` runs at a 60 Hz display rate between frames, so a loop that steps per call
(`rotation.y += 0.01`, p5 `frameCount`, `x += 2`) moves at the speed it had in the browser at any `--fps`; this holds
for every page, three.js or not, and for loops that await before asking for the next frame (p5 2.x). A WebGL canvas keeps its alpha
(transparent clears stay transparent over the page background layer) and is grabbed at its page size.
A three.js renderer clears to transparent (as `alpha: true` does), and a three.js page whose html and body paint no
colour has no page background layer, so the 3D graphic sits over the footage; a scene background, a clear colour
(`setClearColor`) or an html/body background colour stays as the page drew it.

## Python graphics

Prefer SVG frames: they come in as editable shapes and text. matplotlib:

```python
plt.rcParams["svg.fonttype"] = "none"   # text stays text, not glyph outlines
plt.rcParams["svg.hashsalt"] = "fixed"  # the same ids in every frame
for i in range(n):
    update(i)                            # redraw the frame
    fig.savefig(f"frames/f{i:04d}.svg")
```

```
python3 tools/capture/svgframes.py frames --fps 30 --size 1920x1080
assembly --project /abs/p.assembly replay frames-capture --seconds <n/30> --fps 30 --size 1920x1080
```

Manim scenes and Pillow scripts with a `--time` / `--out` render script replay as SVG frames on their own (see
svg-frames above). Other Python drawing: render PNG frames (`img.save("frames/f0001.png")`) into a folder and
`replay` that folder (a captured graphic, flat but correct), or import a video as footage. matplotlib's axes clip (one rectangle) replays as a
mask, so the chart stays editable.


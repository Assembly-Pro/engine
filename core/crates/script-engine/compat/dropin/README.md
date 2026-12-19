# Drop-in corpus (compat corpus v2)

The scoreboard for "Assembly Pro is as capable as Claude Code alone". Each scene is what Claude
Code writes, **unmodified**, when asked for a video or explainer piece without Assembly Pro: an
`index.html` with an import map to a three.js CDN, `WebGLRenderer`, `OrbitControls`, an
`animate()` / `requestAnimationFrame` loop, GLSL `ShaderMaterial`s, `EffectComposer` passes,
CSS2D/CSS3D and hand-positioned HTML labels, canvas-texture text, plain Canvas 2D motion graphics,
SVG line animations (CSS, SMIL and JS), loaders by URL (HDR, glTF, fonts, textures), and whole
explainers. The `b01`-`b05` scenes are the real Claude Code alone runs of the espresso-v1 and
breville-v1 benchmarks, copied without edits; `b06` is the
phone-photo-v1 brief written the same way.

The old corpus (`compat/scenes`, `COMPAT.md`) is clip-contract-shaped code. This one is not: a
scene passes only when Assembly Pro takes the page as it is.

## Run

```sh
. <lane worktree>/env.sh      # toolchain + target dir
cd crates/script-engine
CARGO_TARGET_DIR=$SCENE_TARGET_DIR compat/dropin/run.sh [out_dir] [scene ...]
```

`run.sh` builds the `compat` binary and runs `compat dropin <out_dir>` (default
`compat/dropin/out`, ignored by git). It prints one line per scene and the pass count, and writes
`results.md`, `<scene>.png` (APPA frame), `<scene>.script.png` and `logs/`. Each scene runs in its
own child process. The page column takes about 2-5 s per scene (the 1080x1920 briefs up to ~30 s).

## Format

- `scenes/<name>/index.html` plus whatever files the page uses, at the paths it uses them
  (`src/main.js`, `models/phone.glb`, `textures/...`, `kit/cues.json`). The scene folder is the
  project folder.
- `manifest.json`: `fps` (30), `last` (60: frames 0..=60 are rendered in order and frame 60, at
  2.0 s, is scored), and per scene `covers` (what it exercises), optional `size`
  (default 640x360; the vertical briefs use 360x640) and `random: true` for scenes whose layout
  comes from unseeded `Math.random()` (similarity is reported but not required).
- `ref/<name>.png`: the browser reference for frame `last` (see below).

## Scoring

Columns in `results.md`:

- **page**: the page loaded as a page, the way the engine takes any web page: `assembly replay
  <scene>/index.html --seconds 61/30 --size WxH` captures it in headless Chromium (virtual clock,
  frames 0..=60, see `docs/replay.md`) and places it as native graphic clips (canvases as image
  sequences) in a new project under `<out>/<scene>.page/`; `assembly render` draws frame 60
  (twice, for the determinism check). Needs Node, `npm install` in `tools/capture`, network for CDN
  imports; `run.sh` builds `assembly` (or set `APPA_ENGINE_CLI`). This is the score.
- **script**: diagnostic only. The page's main script (its first `<script type="module">`, else
  its first inline `<script>`) loaded directly as the clip. It shows whether the code itself runs
  once the page wrapper is handled, so lanes that fix the code but not the page still show progress.
- **similarity**: the page's similarity to the reference, or the script's (marked `script`).

Status, worst first: `crash` (child died), `fail` (error, or frame 60 is one flat color),
`partial` (rendered but three.js logged `console.error`), `nondeterministic` (frame 60 differs
when re-rendered after frame 30), `mismatch` (similarity below 0.7, unless `random`), `pass`.

Similarity, on 10x10-pixel cell means (APPA frame composited over black): the lower of the
fraction of all cells that match within 0.12 and the fraction of "content" cells (cells unlike
their image's most common color, in either image) that match. A frame that only gets the
background right scores low. Checked by hand: an exact WebGPU port of `w01` scores 1.00 against
the WebGL reference; the same port with the cube moved sideways scores 0.13. `MIN_SIMILARITY`,
`CELL` and `CELL_TOLERANCE` in `src/bin/compat.rs` are the calibration knobs; re-check them once
real scenes pass (text rendering and anti-aliasing will differ from Chromium).

## Reference renders

`node compat/dropin/reference.mjs [scene ...]` regenerates `ref/` with headless Chromium
(needs the `playwright` and `three` npm packages next to it, or `PLAYWRIGHT` / `THREE_DIR` pointing
at them; the `chrome-headless-shell` 1223 in `~/Library/Caches/ms-playwright`, or `CHROME_PATH`; WebGL on
SwiftShader). It never shows a window. Each page runs on the APPA
clock: `performance.now()` = frame / 30 s, `Date` = 2026-01-01 + clip time, `requestAnimationFrame`
batches on a 60 Hz grid (as the capture runs them), CSS/Web Animations and SVG SMIL seeked to the frame time,
seeded `Math.random`. There is no network: three.js URLs (any CDN or `./node_modules/three`) are
served from a local three.js 0.187 (APPA vendors r186), files next to the page from the scene
folder, everything else (narration audio, web fonts) is aborted. A scene that throws or logs an
error in the browser is reported as broken and the command exits non-zero: every reference is a
working page. `ref/chromium.txt` records the browser and three.js version. The 640x360 scenes take
a few seconds each; the 360x640 briefs (1080x1920 canvases on SwiftShader) up to a minute.
`CORPUS=<dir>` renders another folder of the same shape (`manifest.json`, `scenes/`, `ref/`): the
addon fidelity stills in `tests/fidelity/` are made that way (with `THREE_DIR` at a three 0.186.1
package, the vendored version).

## Adding a scene

Write it the way Claude Code writes it when it has no Assembly Pro, then do not fix it for APPA.
Add a `manifest.json` entry, run `reference.mjs <name>`, look at the PNG, add an attribution
sidecar for any image/font/model and the PNG (see `ATTRIBUTION.md`, "Script engine drop-in
corpus"), and rerun `run.sh`.

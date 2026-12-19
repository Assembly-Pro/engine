# Drop-in corpus after the ceiling integration (2026-11-14)

Build: `ceiling/integrate` (all 9 lanes + review fixes + integration fixes), script engine release
binaries. Command: `CARGO_TARGET_DIR=$SCENE_TARGET_DIR compat/dropin/run.sh`. Compare with
[`BASELINE.md`](BASELINE.md) (the `ceiling/base` build).

**Result: page 0 of 51 pass (unchanged). Script (the page's main code loaded alone): 27 pass,
10 mismatch, 11 fail, 3 have no script. Baseline: 0 pass, 48 fail.** No crashes.

## The page column: still the first wall

All 51 pages still fail with `SyntaxError: Unexpected token '<' at <scene>/index.html:1:1`.
No lane taught `Engine::load` to take an HTML page, so this was expected. The script column is the
measure of what the lanes fixed: once a page loader exists, most of these scenes have code that
already runs.

## Script column

| Status | Count | Scenes |
|---|---|---|
| pass | 27 | c03, c07 (random), c08, g01-g05, l04, p02, t01, t02, w01-w06, w08, w10-w17 (w05, w16 random) |
| mismatch | 10 | c01, c02, c04, c05, c06, l01, l02, l03, p01, w09 |
| fail | 11 | b01-b06, p03, s03, s04, t03, w07 |
| no script | 3 | s01, s02, s05 (CSS keyframes / SMIL only) |

Every baseline wall in the script column is gone except these:

| Count | First error | Scenes | What fixes it |
|---|---|---|---|
| 6 | `RoundedBoxGeometry.js` not vendored (`import blocked by sandbox`) | b01, b02, b03, b06, t03, w07 | vendor the addon |
| 2 | `location is not defined` (`location.search`) | b04, b05 | a `location` shim (page loader) |
| 1 | `OutlinePass` is not supported by the EffectComposer adapter | p03 | an outline node |
| 1 | `route.getTotalLength is not a function`: the SVG `<path>` lives in the page's HTML | s03 | page loader (page DOM) |
| 1 | `script never called canvas.getContext()`: draws into the page's inline `<svg>` | s04 | page loader (page DOM to SVG output) |

### Why the mismatches mismatch

Checked by eye against `ref/`: the code draws the right thing, and what is missing lives in the
page, not the script.

- c01, c02, c04, c05, c06, w09: the page's CSS `body` background (dark slate, white, gradient)
  is not in the frame, so the frame is the drawing over black. c01 also misses the big year
  label, which is a DOM element.
- l01, l02, l03: the labels' look comes from the page's `<style>` (`.card`, `.label` classes).
  Without it l03's cards have no background and black text, so nothing shows.
- p01: the scene and glow are there; the `BloomNode` glow is weaker and tighter than WebGL's
  `UnrealBloomPass` (similarity 0.54). This is a real fidelity gap, not the page.

## Full table

`compat/dropin/out/results.md` (not committed; regenerate with `run.sh`).

## 2026-11-19: webpage gaps lane

`engine/webpage-gaps-20261119`: `RoundedBoxGeometry.js` vendored, plus `location`, canvas
`prepend`/`append` and a renderer claiming the looked-up output canvas. Script column 27 -> 29 pass
(t03, w07); b01-b06 now stop at later walls (see `docs/ceiling/WEBPAGE-GAPS-20261119.md` in git history, removed 2026-11-25).

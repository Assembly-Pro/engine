# Pinned Blitz copy (no-browser renderer)

Source: DioxusLabs/blitz @ aae6e816f8d5acca1d7e0c75982b13c6cd744d8e (0.3.0-beta.6), MIT OR Apache-2.0
(LICENSE-MIT, LICENSE-APACHE here). Only the packages the renderer uses are kept. Every change below is
marked "no-browser patch" in the code and is small enough to offer upstream.

| File | Change | Why |
|---|---|---|
| blitz-vibey-script/src/runtime/bootstrap/window.js | `document.baseURI` / `documentURI` / `URL` | `new URL(x, document.baseURI)` threw (HyperFrames sub-compositions) |
| blitz-vibey-script/src/runtime/bootstrap/nobrowser.js (new) | Event / CustomEvent constructors, script-level `dispatchEvent` + capture/bubble, `importNode`, `adoptNode`, `getRootNode`, `insertAdjacentHTML/Element/Text`, `createTreeWalker` / `createNodeIterator` / `NodeFilter`, `checkVisibility`, `requestIdleCallback`, tag interfaces for `instanceof` | runtimes (HyperFrames) and loaders use them |
| blitz-vibey-script/src/runtime/bootstrap/style.js | `style.getPropertyPriority()` | HyperFrames clip visibility logic reads it |
| blitz-dom/src/resolved_style.rs | `setProperty` replaces an existing `!important` declaration | CSSOM; a later normal `visibility: visible` was ignored, so clips stayed hidden |
| blitz-paint/src/render.rs + render/box_shadow.rs | an empty element whose only paint is a solid background with `filter: blur(r)` (a "glow") is drawn as a native Gaussian-blurred rounded rect, like a box-shadow | the generic filter layer in Vello CPU cut the blur at the box's top and left edges, and is slow |
| blitz-vibey-script/src/dom/mod.rs | per-tag wrapper prototypes from script (`__blitz_tag_protos`) | `<audio>` / `<video>` / `<canvas>` need their own interface (`play()`, `instanceof HTMLMediaElement`); HyperFrames seeks threw without it |
| blitz-vibey-script/src/runtime/bootstrap/nobrowser.js | `MessageChannel` / `MessagePort` (delivered from the job queue) | capture-page.js yields between animation batches with it; seeks never settled |
| blitz-dom/src/document.rs | `BaseDocument::font_context()` accessor | the native snapshot measures SVG text (text-anchor) in the document's fonts |
| blitz-dom/src/document.rs + resolve.rs, blitz-vibey-script (24 call sites) | script-triggered style / layout flushes (`getComputedStyle`, `getBoundingClientRect`...) resolve at the last animation time (`anim_time`, `resolve_current()`) instead of 0 | every read reset CSS animations to time 0 mid-seek |
| blitz-vibey-script/src/runtime/css.rs + bootstrap.rs | `__blitz_measure_text(text, family, size, weight, spacing, style)` (Parley, the document's fonts) | SVG text geometry (`getComputedTextLength`, `getStartPositionOfChar`, `getBBox`) and canvas `measureText` were estimates |
| blitz-vibey-script/src/dom/element/attributes.rs | `getAttribute` / `setAttribute` / `removeAttribute` / `hasAttribute` keep the name's case on SVG elements | camelCase SVG attributes (`attributeName`, `viewBox`, `stdDeviation`) could not be read or set from script |

| blitz-paint/src/text.rs + lib.rs | `-webkit-text-stroke`: a stroke pass over glyph runs from the custom properties `--nb-text-stroke(-width/-color)`; `text_stroke()` exported | Stylo parses the real property only in Gecko builds; the embedder rewrites it to these custom properties |
| blitz-vibey-script/src/runtime/css.rs + bootstrap.rs | `__blitz_path_geometry(d, length)`: exact path length / point at length (kurbo) | `getTotalLength` / `getPointAtLength` were estimates (arcs as chords) |
| blitz-dom/src/layout/inline/layout.rs | content within 3 % of fitting its shrink-to-fit box keeps its lines | the box is sized from one text measure and broken with another that counts letter-spacing differently, so "we can" wrapped; a tolerance, not the root fix |
| blitz-dom/src/resolve.rs + blitz-vibey-script/src/dom/style.rs | `getComputedStyle` reads resolve only when something is dirty (`resolve_current_if_dirty`) | each read re-resolved the whole document; SVG-heavy pages painted at 0.2-7 s per frame |

Also patched, outside Blitz: `../patched/anyrender_vello_cpu` (anyrender_vello_cpu 0.19.0, MIT OR Apache-2.0, via
`[patch.crates-io]`): an SVG filter graph that combines results (blur merged with the source, a glow) is skipped
instead of drawing only its first step (a blurred copy without the sharp original).

Added in the finish run (2026-12-02, `feature/nobrowser-final-20261202`):

| File | Change | Why |
|---|---|---|
| blitz-dom/src/node/serialize.rs | an inline `<svg>`'s markup also carries the elements it references by id from elsewhere in the page (`href="#id"`, `url(#id)`), in a `<defs>` | a `<use>` of a path kept in another `<svg>` (a shared hidden `<defs>`) drew nothing |
| blitz-dom/src/node/svg.rs | an SVG without `viewBox` is not scaled to its box | an inline `<svg>` sized by CSS whose content reaches past its box came out squeezed |
| blitz-dom/src/mutator.rs | only a `<style>` in the document applies | styles in a detached tree (a DOMParser result, a `<template>`'s contents) leaked into the page (HyperFrames compositions) |
| blitz-dom/src/layout/inline/layout.rs | the 3 % line-break tolerance is removed | its cause (letter-spacing after inline-blocks in one of two measures) is fixed in parley |
| blitz-dom/src/document.rs | `svg_solo`: an `<svg>` parsed with one of its elements alone | flat SVG shots |
| blitz-dom/src/node/serialize.rs | `svg_solo_source`: an `<svg>` with only one of its elements drawn | flat SVG shots with no change to the document |
| blitz-paint/src/lib.rs + render.rs | `paint_scene_solo`: one element painted alone (in place, or untransformed for its own pixels), the document untouched | isolating by restyling the page started and stopped CSS transitions, and re-laid out the page per shot |
| blitz-dom/src/document.rs | `forget_images`: drop cached images by URL (2026-12-04) | the renderer drops each frame's canvas drawing (a new `data:` SVG image per frame); cached forever, a long canvas animation grew without bound |
| blitz-vibey-script/src/runtime/css.rs + bootstrap.rs | `__blitz_png_data_url(w, h, rgba)` | canvas `putImageData` pixels |
| blitz-vibey-script/src/dom/element/markup.rs | `template.innerHTML` fills `template.content` | runtimes that parse markup through a template |
| blitz-paint/src/gradient.rs | an angled linear gradient is centred on its tile, not on the element's box | tiled `linear-gradient(90deg, ...)` grid lines filled whole tiles |

Outside Blitz: `../parley_engine` (parley_engine 0.13.0, MIT OR Apache-2.0): on macOS the system's Times, Helvetica and
Courier get the 15 % taller ascent WebKit and Blink give them, so text in the default sans-serif sits where a browser
puts it.

Added by the framework lane C (2026-12-03, `feature/fw-c-layout-20261203`):

| File | Change | Why |
|---|---|---|
| blitz-paint/src/lib.rs | `paint_scene_solo` (raster / box shots): when the element's untransformed layout box is outside the frame, the view is moved onto it | an image laid out off the frame and brought in by a transform (an end card that slides up) was culled in every shot and dropped from the capture |

Added in the security round (2026-12-17, `feature/fix-security-20261217`):

| File | Change | Why |
|---|---|---|
| blitz-vibey-script/src/fetch.rs + runtime/fetch.rs | `ScriptFetcher::fetch_data` (default: `fetch`), used by `__blitz_fetch_sync` (`fetch()` / `XMLHttpRequest`) | an embedder can let a page run scripts from anywhere but read as data only its own folder |
| blitz-vibey-script/src/runtime/fetch.rs + bootstrap.rs | `__blitz_load_script(url)`: fetch with the script rule and run it natively | a script added from script (`<script src>` inserted later) runs without its text passing through page script |

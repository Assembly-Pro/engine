# Three.js compatibility corpus (step 1, compat lane, 2026-11-11)

What happens when ordinary Three.js code, the kind people and AI skills actually write, runs in the
APPA script engine (three.js r186.1 `WebGPURenderer`, V8 via deno_core, WebGPU via deno_webgpu on
wgpu 29, headless, Metal on this Mac).

**Result (ceiling/integrate, all 9 lanes, measured 2026-11-14): 43 of 43 scenes pass**, every one
deterministic, in about 15 s. Before the ceiling lanes: 17 of 26 (`ceiling/base`). The per-scene
notes below were written by each lane; `out/results.md` is the integrated run.

These scenes are already shaped for the clip contract (`setup`/`render` exports, `WebGPURenderer`).
What Claude Code writes unmodified (an `index.html` with `WebGLRenderer`, GLSL, `EffectComposer`,
DOM labels, Canvas 2D, SVG) is scored by the **drop-in corpus**: [`dropin/README.md`](dropin/README.md),
baseline 0/51 in [`dropin/BASELINE.md`](dropin/BASELINE.md), after integration still 0/51 pages
(27/51 of the pages' scripts pass alone) in [`dropin/AFTER.md`](dropin/AFTER.md).
The core of real-world 3D works unmodified: standard and physical materials, shadows, IBL, glTF
with textures and animations, skinning and morphs, 3D text, instancing, points, fog, TSL node
materials, compute shaders, and WebGPU post-processing (bloom, depth of field).

## How to run

```sh
export TC=<editor checkout>/apps/editor/local/toolchain
export CARGO_HOME=$TC/cargo RUSTUP_HOME=$TC/rustup PATH=$TC/cargo/bin:$PATH
cd crates/script-engine && cargo build --release --bin compat
<target>/release/compat compat/out      # about 20 s for 28 scenes
```

Each scene runs in its own child process, so a GPU or V8 crash cannot take the run down (none
crashed). For each scene the runner does setup, then frames 0..=30 in order at 640x360 and saves
frame 30 as `out/<scene>.png`. It then renders frame 15 and frame 30 again and compares bytes.

- **pass**: no error, no `console.error`, and frame 30 is not one flat color. The re-rendered
  frame 30 is byte-identical.
- **partial**: rendered, but three.js logged an error. This usually means it skipped an object it
  cannot draw.
- **nondeterministic**: rendered, but the result depends on the order frames were rendered in.

Raw output: `out/results.md`. Per-scene logs go to `out/logs/`, which is not committed.

## Matrix

ms/frame includes GPU readback. About 10 ms of it is the fixed `mapAsync` sleep that the wgpu30
lane is removing, so the real cost is about 5-10 ms per frame at 640x360.

| # | Scene (what it covers) | Result | Setup ms | ms/frame | Class / note |
|---|---|---|---|---|---|
| 01 | Standard materials, ambient + directional + spot + point lights, shadow maps | pass | 44 | 16.8 | Warning only: `PCFSoftShadowMap` was removed in WebGPU, so three falls back to `PCFShadowMap` |
| 02 | Basic, Lambert, Phong, Toon, Normal and wireframe materials | pass | 42 | 16.3 | |
| 03 | `MeshPhysicalMaterial` (clearcoat, transmission, iridescence, sheen), `RoomEnvironment` via PMREM, ACES | pass | 94 | 16.5 | |
| 04 | Textured PBR glTF (Avocado) with IBL, transparent background | pass | 138 | 15.2 | Uses `appa/gltf` (native image decode) |
| 05 | glTF animation clip (rotation, translation, scale) through `GLTFLoader.parse` and `AnimationMixer` | pass | 44 | 15.8 | GLB built in memory, no asset file |
| 06 | `SkinnedMesh` (3 bones) + morph target, driven by `AnimationClip`s | pass | 41 | 15.8 | |
| 07 | Float equirect texture as background + environment (auto PMREM), `backgroundBlurriness` | pass | 44 | 16.8 | `.hdr`/`.exr` file loading is the assets lane |
| 08 | 3D text: `FontLoader.parse` + `TextGeometry` with bevel | pass | 60 | 15.7 | Font: Droid Sans Bold typeface JSON (Apache-2.0) |
| 09 | `InstancedMesh`, 5000 instances, per-instance matrices + colors | pass | 43 | 17.2 | |
| 10 | `Line`, `LineLoop`, `LineSegments`, dashed lines, fat lines (`Line2` + `Line2NodeMaterial`) | pass | 47 | 2.5 | **browser-loop lane:** `LineLoop` (skipped by the WebGPU renderer) now draws as a `Line` through an index back to the first point (`js/contract.js`) |
| 11 | `Points` galaxy (20k points, vertex colors, additive blending, seeded `Math.random`) | pass | 45 | 15.0 | |
| 12 | Text drawn on `document.createElement('canvas')`, used as a `CanvasTexture` on a `Sprite` | pass | 67 | 9.6 | canvas2d lane: extra canvases are real 2D canvases, text uses the app's fonts, canvases upload as textures |
| 13 | `Fog` and `FogExp2` | pass | 33 | 21.0 | |
| 14 | `RenderPipeline` + `pass()` + `BloomNode` | pass | 37 | 16.4 | |
| 15 | `RenderPipeline` + depth of field (`DepthOfFieldNode`, viewZ) | pass | 44 | 16.1 | |
| 16 | Legacy `EffectComposer` + `RenderPass` + `UnrealBloomPass` | pass | 51 | 4.3 | **webgl-compat:** the composer builds a `RenderPipeline` (`BloomNode`). Before: "THREE.UniformsUtils.clone is WebGL-only ..." |
| 17 | `OrbitControls` on the renderer canvas, damping + autoRotate | pass | 44 | 2.5 | **Shim added**: before it, "Cannot read properties of undefined (reading 'removeEventListener')". **browser-loop lane:** autoRotate makes the script sequential (frames render in order, seeking back replays), so it is deterministic |
| 18 | TSL node material: noise displacement + animated color with the `time` node | pass | 63 | 19.6 | The `time` node follows the frame clock, so it is deterministic |
| 19 | GLSL `ShaderMaterial` (uniform time, varyings, built-in matrices) | pass | 61 | 8.5 | **glsl-shaders lane (2026-11-14):** GLSL is translated to WGSL by naga in the helper and wired into a node material (`vendor/appa/glsl.js`, `src/glsl.rs`). Before: "Material ShaderMaterial is not compatible" and the mesh drew **black** |
| 19b | GLSL noise background: fbm, `#include <common>`, `defines` loop count, `Color` uniforms | pass | 63 | 9.9 | glsl-shaders lane |
| 19c | GLSL displaced sphere: vertex displacement, `normalMatrix`, `modelMatrix`/`viewMatrix`, `cameraPosition`, next to a lit standard mesh | pass | 105 | 8.6 | glsl-shaders lane |
| 19d | Shadertoy port: `RawShaderMaterial` GLSL3 (`in`/`out`), `iTime`/`iResolution`, `mainImage` on `gl_FragCoord` | pass | 56 | 5.2 | glsl-shaders lane; `gl_FragCoord.y` counts from the bottom, as in WebGL |
| 19e | ShaderPass-style vignette: scene to a `RenderTarget`, GLSL pass samples `tDiffuse` on `FullScreenQuad` | pass | 61 | 9.6 | glsl-shaders lane; render-target textures keep GL orientation |
| 20 | `CSS2DRenderer` labels | pass | 52 | 4.5 | **DOM labels lane** (2026-11-14): drawn over the frame (see "HTML labels" below) |
| 21 | `CSS3DRenderer` | pass | 37 | 1.2 | **DOM labels lane**: perspective quad on a transparent frame (no canvas in the scene) |
| 22 | `WebGLRenderer` | pass | 51 | 2.4 | **webgl-compat:** a self-initializing `WebGPURenderer`. Before: "THREE.WebGLRenderer is WebGL-only" |
| 23 | Browser boilerplate: `new WebGPURenderer()` with no canvas, `window.innerWidth`, `devicePixelRatio`, `document.body.appendChild`, resize listener, `Clock`, `setAnimationLoop` | pass | 33 | 15.0 | **Shims added**: before them, "window is not defined" |
| 24 | `TextureLoader.loadAsync('texture.png')` | pass | 54 | 6.8 | assets lane (2026-11-14): `texture.png` sits next to the script; the sandbox falls back to the script's folder |
| 25 | TSL compute: 50k particles (`instancedArray`, `Fn().compute()`, `SpriteNodeMaterial`) | pass | 34 | 14.9 | |
| 26 | `GLTFLoader.loadAsync('Avocado.glb')` (load by URL) | pass | 136 | 7.2 | Sandboxed `fetch`/`Request` (`js/assets.js`) |
| 27 | `HDRLoader.loadAsync('./sky.hdr')` as `scene.environment` + blurred background, metal and rough spheres | pass | 62 | 10.7 | assets lane. `sky.hdr` is a 64x32 fixture from `compat/make_fixtures.py` |
| 28 | `.gltf` + external `.bin` + external PNG in `crate/`, `GLTFLoader.load(url, onLoad)` callback style | pass | 56 | 8.2 | assets lane. Dependencies resolve against the model's folder |
| 29 | Pasted browser code: no exports, top-level scene, `requestAnimationFrame(animate)` + `animate()`, `OrbitControls` damping + autoRotate, `Clock.getDelta`, `x += 0.01`, draw before `init()` | pass | 77 | 1.7 | browser-loop lane: sequential mode (CLIP-CONTRACT.md "Pasted browser code") |
| 30 | Pasted classic script: no imports, global `THREE`, `var`s, random starfield, `setAnimationLoop` with `performance.now()` / `Date.now()` deltas | pass | 47 | 2.5 | browser-loop lane |
| 31 | Pasted: `setAnimationLoop` + `AnimationMixer.update(timer.getDelta())` + `THREE.Timer`, OrbitControls autoRotate, `setInterval` spawning random cubes | pass | 43 | 3.0 | browser-loop lane |
| 32 | Pasted Canvas-2D loop: `createElement('canvas')`, bouncing balls, trails from a translucent `fillRect`, `requestAnimationFrame(loop)` | pass | 27 | 0.7 | browser-loop lane: the 2D canvas is kept between frames in browser loops |
| 33 | Bar chart drawn on a 2D canvas every frame (gradients, `roundRect`, `fillText`), `CanvasTexture` with `needsUpdate` per frame on a 3D plane | pass | 55 | 11.0 | canvas2d lane |
| 34 | 2D code: kinetic type (transforms, `globalAlpha`, `letterSpacing`, shadows, `strokeText`, gradient background) | pass | 31 | 20.6 | canvas2d lane |
| 35 | 2D code: 3000 dots, `lighter` blending, radial-gradient sprites from an `OffscreenCanvas` via `drawImage` | pass | 36 | 7.6 | canvas2d lane |
| 36 | 2D code: image compositing (decoded PNG `drawImage`, circle `clip`, `filter: blur() saturate()`, `multiply`, `getImageData`/`putImageData`, `no-repeat` pattern) | pass | 38 | 11.5 | canvas2d lane |
| 37 | Claude-Code-style WebGL boilerplate, no `await`: `WebGLRenderer` + pixel ratio + `PCFSoftShadowMap` + ACES/sRGB + `RoomEnvironment` via `PMREMGenerator.fromScene` + `CubeCamera` with `WebGLCubeRenderTarget` + `EffectComposer` (`RenderPass`, `UnrealBloomPass` with per-frame strength, `OutputPass`) | pass | 281 | 34.2 | Warning only: `PCFSoftShadowMap` -> `PCFShadowMap` |
| 38 | `WebGLRenderer` + `EffectComposer` with `BokehPass`, `ShaderPass(FXAAShader)`, `RGBShiftShader` (per-frame amount), `VignetteShader`, `FilmPass`, `SMAAPass`, `GammaCorrectionShader` | pass | 49 | 37.3 | |
| 39 | `SVGLoader.parse` of an SVG logo (CSS class fills, transformed group) + `ExtrudeGeometry` | pass | 40 | 16 | svg-code lane (2026-11-14): `SVGLoader` vendored, runs on the XML-only `DOMParser` shim (`js/svg.js`) |

No scene crashed the process or hit the watchdog. The spike's own probes still behave the same
after these changes: `spike sandbox` shows `fetch`/`crypto`/... as undefined, the
runaway/broken/blank errors are unchanged, and 3D/2D frame 60 is byte-identical.

## Shims added (all in this lane's own files)

- **`js/compat.js`** (`installBrowserShims`), installed by the host before the script is imported:
  - `window` (= `globalThis`), `innerWidth`/`innerHeight` (= frame size), `devicePixelRatio = 1`,
    and no-op `addEventListener`/`removeEventListener`. Resize and input events never fire.
  - `document` with `body.appendChild`/`removeChild` (no-ops), no-op listeners,
    `getElementById`/`querySelector` (both return the output canvas: browser-loop fix round),
    `createElement`/`createElementNS`. `DOMContentLoaded`/`load` listeners and `window.onload`
    run after the script's top level (browser loops).
  - The output canvas gets the DOM bits that controls touch: `getRootNode`, `ownerDocument`,
    `getBoundingClientRect`, `clientWidth`/`clientHeight`, `set`/`release`/`hasPointerCapture`,
    `focus`.
  - `document.createElement('canvas')` hands out the engine's output canvas once, as long as the
    script has not read `api.canvas`. This makes `new WebGPURenderer()` with no canvas work. Every
    other canvas is a new 2D canvas (canvas2d lane, `js/canvas2d.js`); `img` loads from the assets
    folder; `video` plays attached footage;
    any other element is a small DOM element (DOM labels lane, `js/dom.js`).
- **`vendor/appa/three-compat.js`**: `import 'three'` now resolves here. It is
  `export * from three.webgpu.js`, `WebGLRenderer` / `WebGLCubeRenderTarget` from
  `vendor/appa/webgl.js` (WebGL section), plus throwing stand-ins for the 5 names that exist only
  in the WebGL build: `WebGLUtils`, `ShaderChunk`, `ShaderLib`, `UniformsLib`, `UniformsUtils`.
  Imports no longer fail with "does not provide an export named ...". Use fails with "THREE.X is
  WebGL-only. ...". `three/webgpu` still maps straight to the build.
- **`three/tsl`** now maps to the vendored `three.tsl.js`. The spike did not map it, and every TSL
  example and post-processing node imports it.
- **Vendored addons** (unmodified r186.1, with their relative-import closure):
  `controls/OrbitControls`, `environments/RoomEnvironment`, `geometries/TextGeometry`,
  `loaders/FontLoader`, `lines/` (`webgpu/Line2`, `LineGeometry`, ...),
  `tsl/display/BloomNode`, `DepthOfFieldNode`, `GaussianBlurNode`, `renderers/CSS2DRenderer`,
  `CSS3DRenderer`. webgl-compat added `tsl/display/FXAANode`, `SMAANode`, `AfterImageNode`,
  `FilmNode`, `RGBShiftNode`, `DotScreenNode`, `Sepia` and the whole `shaders/` folder (WebGL code
  imports e.g. `FXAAShader` to hand to `ShaderPass`; a custom-GLSL translator can use the rest).
  The WebGL `postprocessing/` files are gone: those imports resolve to the adapter.
- Tests: `tests/compat_shims.rs` covers boilerplate with no canvas, OrbitControls, a second canvas
 the WebGL-only names failing clearly, and (webgl-compat)
  `WebGLRenderer` without `init()` (opaque clear, capability stubs), `PMREMGenerator.fromScene`
  before init, bloom with live strength, `ShaderPass` shader mapping with live uniforms,
  FXAA/film/afterimage, and clear errors for custom GLSL, custom `Pass` subclasses and
  unsupported passes. Fix round: a `RenderPass` camera cut, the first DOF frame (after bloom)
  matching a re-render, an oversized render target failing the frame, `fromEquirectangular` and
  setup-time draws without `init()`, and clear errors for `readRenderTargetPixels`, a second
  `WebGLRenderer` and the composer's render targets.
  DOM elements work: `tests/dom_labels.rs`.

## HTML labels (DOM labels lane, 2026-11-14)

`document.createElement` for anything but `canvas`/`img` returns a small DOM element (`js/dom.js`).
`three/addons/renderers/CSS2DRenderer.js` and `CSS3DRenderer.js` (also `three/examples/jsm/...` and
the extensionless spellings, which the loader maps onto `three/addons/...js`) resolve to
`vendor/appa/css-renderers.js`: the unmodified renderers, which also tell the host which root they
rendered. After `render(frame)` the host lays those roots out (CSS subset: `CLIP-CONTRACT.md`) and
`src/dom.rs` draws the boxes and text over the frame with tiny-skia, each through its own projective
matrix, so CSS3D quads keep their perspective. Fonts come from `assembly-text`'s bundled faces only
(deterministic). Tests: `tests/dom_labels.rs` (position, follow, visibility/opacity, text color,
CSS3D on transparent with perspective, outline `label` data, every CSS color form, `<style>` only
once appended, margins and right/bottom offsets, import spellings).

## Canvas 2D (canvas2d lane)

- `js/canvas2d.js` + `src/canvas2d.rs`: `HTMLCanvasElement` / `OffscreenCanvas` with a full
  `CanvasRenderingContext2D` on tiny-skia (paths, strokes, dashes, gradients, patterns, clip,
  composite modes, shadows, filters, `drawImage`, image data, `Path2D`, text with real fonts). The
  API and its limits are listed in `CLIP-CONTRACT.md`, "2D code".
- Canvases upload as WebGPU textures through the same `copyExternalImageToTexture` shim as decoded
  images (`js/assets.js`), so `CanvasTexture` / `Texture(canvas)` and `needsUpdate` work unchanged.
  `createImageBitmap(canvas)` works too.
- Each canvas is owned by the V8 heap (cppgc), so dropped canvases are freed; near the 2 GB cap a
  full GC runs before allocating.

## WebGL-style code (ceiling/webgl-compat lane)

Most tutorials and AI output (Claude Code included) write `WebGLRenderer` + `EffectComposer`. That
code now runs unmodified on the WebGPU engine.

- **`new THREE.WebGLRenderer(opts)`** (`vendor/appa/webgl.js`) is a `WebGPURenderer` subclass whose
  constructor starts `init()`. The host awaits every pending init after `setup` (`settle()` in
  `host.js`), so WebGL code that never awaits renders from frame 0. Options: `canvas`, `antialias`,
  `alpha` (default **false**, as in WebGL: an opaque black clear), `depth`, `stencil`,
  `logarithmicDepthBuffer` pass through; `context`, `preserveDrawingBuffer`, `powerPreference` and
  `precision` are ignored. `toneMapping`, `toneMappingExposure`, `outputColorSpace`,
  `shadowMap.enabled/type`, `setSize`, `setClearColor`, `setAnimationLoop`, `render`, `dispose`
  are the WebGPURenderer's own. `PCFSoftShadowMap` falls back to `PCFShadowMap` (three warns).
  `setPixelRatio` is a no-op: the output is always the clip size. `capabilities`
  (`getMaxAnisotropy()` = 16, `isWebGL2`, `maxTextures`, ...) and `extensions` (`get` -> null)
  are stubs.
- **`PMREMGenerator.fromScene` / `fromEquirectangular` / `fromCubemap`** called right after
  `new WebGLRenderer()` (the RoomEnvironment pattern) return their render target at once and fill
  it when the backend is ready, before frame 0.
- **Draws inside a synchronous `setup`** (the `render()` many `init()`s end with): a draw to the
  clip before the backend is up is dropped (frame 0 draws again); a draw into a render target (a
  one-off bake) waits for the backend and lands before frame 0.
- **WebGL-only renderer calls fail clearly:** `readRenderTargetPixels` names
  `await renderer.readRenderTargetPixelsAsync(...)`; a second `WebGLRenderer` says to reuse the
  first (one renderer draws a clip).
- **Render targets:** `WebGLRenderTarget`, `WebGL3DRenderTarget`, `WebGLArrayRenderTarget` are
  three's core classes and work as is; `WebGLCubeRenderTarget` is `CubeRenderTarget` (`CubeCamera`
  reflections work, scene 37).
- **`EffectComposer`** (`vendor/appa/postprocessing.js`): every `three/addons/postprocessing/*` and
  `three/examples/jsm/postprocessing/*` import resolves to this one adapter module. The composer
  keeps the pass list and builds a `RenderPipeline`; the pipeline always ends with tone mapping +
  output color space (what `OutputPass` does). Pass parameters are TSL uniforms, so
  `bloomPass.strength = x` and `pass.uniforms.amount.value = x` work per frame, and so do
  `renderPass.camera = otherCamera` (a cut) and `renderPass.scene = other`. The composer's own
  targets (`readBuffer`, `writeBuffer`, `renderTarget1/2`, used to mix two composers for
  selective bloom) do not exist and fail with a clear error.

| Pass | Becomes |
|---|---|
| `RenderPass(scene, camera)` | `pass(scene, camera)`; a second one draws over the first (alpha) |
| `UnrealBloomPass(res, strength, radius, threshold)` | `input + bloom(...)`, added as WebGL does (glow x glow alpha; `tests/bloom_fidelity.rs`) |
| `BloomPass(strength, kernelSize, sigma)` (the old one) | WebGL's own math in TSL: a separable gaussian 1/512 of the frame per tap, added as strength^2 x blur x blurred alpha (`tests/code3d_fidelity.rs`) |
| `OutlinePass(res, scene, camera, selectedObjects)` | three's `OutlineNode` with WebGL's half-float buffers and quarter-resolution glow blur; `edgeStrength`, `edgeGlow`, `edgeThickness`, `pulsePeriod`, `visibleEdgeColor`, `hiddenEdgeColor` live (`tests/code3d_fidelity.rs`). `usePatternTexture` fails with a clear error |
| `OutputPass`, `ShaderPass(CopyShader / GammaCorrectionShader / OutputShader)` | nothing (the pipeline's output transform) |
| `BokehPass(scene, camera, {focus, aperture, maxblur})` | `dof(input, viewZ, focus, maxblur / aperture, maxblur * 100)` (approximate look) |
| `FXAAPass`, `ShaderPass(FXAAShader)` / `SMAAPass` | `fxaa()` / `smaa()` |
| `AfterimagePass(damp)` | `afterImage()`: frame-history effect, so scrubbing gives a different result than playing |
| `FilmPass(intensity, grayscale)` | `film()` (+ luminance when grayscale) |
| `DotScreenPass`, `ShaderPass(DotScreenShader)` | `dotScreen()` |
| `ShaderPass(RGBShiftShader / SepiaShader / LuminosityShader / VignetteShader)` | `rgbShift()`, `sepia()`, luminance, a TSL vignette |

  Everything else fails with a clear error that lists what is supported: custom `Pass` subclasses that draw with
  `render(renderer, writeBuffer, readBuffer)`, and `GlitchPass`, `SSAOPass`,
  `GTAOPass`, `SAOPass`, `SSRPass`, `TAARenderPass`, `SSAARenderPass`, `HalftonePass`, `LUTPass`,
  `MaskPass`, `ClearPass`, `TexturePass`, `SavePass`, `CubeTexturePass`, `RenderPixelatedPass`,
  `RenderTransitionPass`.
- **`ShaderPass` with custom GLSL** (ceiling/integrate, joining the glsl-shaders lane): an unknown
  shader object or a `ShaderMaterial` runs as in WebGL. The shader becomes a GLSL `ShaderMaterial`
  (`vendor/appa/glsl.js`, uniforms cloned like `UniformsUtils.clone`), drawn on a full-screen
  triangle into its own target once per frame; the previous pass is bound to `textureID`
  (`tDiffuse`), sampled with GL's bottom-up v. `pass.uniforms.x.value = ...` is live. Three's
  `FullScreenQuad` (`postprocessing/Pass.js`) is exported too, for hand-written passes. Test:
  `effect_composer_shader_pass_runs_custom_glsl`.
- **Determinism / GPU errors (all Three.js code, not only WebGL-style):** a `RenderPipeline` sizes
  its `pass()` and auto-resize RTT targets before its first draw (`contract.js`). Before, the
  first frame after load or a scrub with `dof()` / `BokehPass` was blurred with the 1x1 start size
  and differed from the same frame rendered again. Every frame runs in a GPU validation error scope
  (`host.js`): a render target over the 8192 px limit fails the frame ("the GPU rejected a draw:
  ...") instead of drawing black.
- **Still not WebGL:** `renderer.getContext()` returns the WebGPU canvas context, so raw `gl.*`
  calls fail; GLSL `ShaderMaterial` / `RawShaderMaterial` / `onBeforeCompile` are the glsl-shaders
  lane.

## What skill authors (and the AI) must avoid

1. **Prefer `WebGPURenderer`** (`new THREE.WebGPURenderer({ canvas: api.canvas })` and
   `await renderer.init()` in `setup`). `WebGLRenderer` works too (see the WebGL section), including GLSL
   `ShaderMaterial`.
2. **GLSL `ShaderMaterial` / `RawShaderMaterial` work** (glsl-shaders lane; rules and limits in
   CLIP-CONTRACT.md, "GLSL shaders"). `onBeforeCompile` still does nothing; TSL stays the better
   choice for new code that mixes custom shading with three's lighting.
3. **Prefer `THREE.RenderPipeline`** with `pass()` and the `three/addons/tsl/display/*` nodes
   (bloom, dof, ...). `PostProcessing` was renamed `RenderPipeline` in r183. The legacy
   `EffectComposer` works for the passes in the WebGL section, and `ShaderPass` with custom GLSL (ceiling/integrate).
4. **No DOM beyond labels:** HTML labels via `CSS2DRenderer` / `CSS3DRenderer` work (DOM labels
   lane; the CSS subset is in `CLIP-CONTRACT.md`, "HTML labels"), other DOM is not drawn. Extra
   `<canvas>` elements and `CanvasTexture` from a drawn canvas work (canvas2d lane): draw text or
   charts on a canvas and use it as a texture, or use `TextGeometry` for 3D text. `DOMParser` exists for XML/SVG only
   (SVGLoader); SVG images load as textures and draw with `drawImage`.
5. **Loading by URL works, inside the project only** (assets lane, 2026-11-14): `fetch`, every
   three.js loader, `new Image()`, `<video>` of attached footage. Paths are relative to the assets
   folder (`x.png`, `./x.png`, `/assets/x.png`), then the script's folder (which must be a folder of
   its own: not home, `/tmp` or a drive root); `import.meta.url`-relative
   URLs work. `http(s)` fails with "no network in Assembly Pro code; copy the file into the project
   ...". Rules: CLIP-CONTRACT.md "Files and URLs".
6. `LineLoop` works (browser-loop lane: drawn as a closed `Line`).
7. **Prefer render as a function of the frame** (random access, fast seeking). Accumulating code
   (`mixer.update(delta)`, `Clock.getDelta()`, `Timer`, OrbitControls autoRotate, pasted
   `requestAnimationFrame` loops) works too, but renders sequentially: seeking back replays from
   frame 0 (CLIP-CONTRACT.md "Pasted browser code"). For a fast clip:
   - Use `mixer.setTime(t)`, not `mixer.update(delta)`.
   - Set the camera from `api.time` instead of OrbitControls autoRotate. OrbitControls themselves
     are harmless but inert: no input ever arrives.
   - The TSL `time` node and `performance.now()` already follow the frame clock.
   - `Math.random` is seeded per frame. Build random layouts in `setup` (fixed seed).
8. `PCFSoftShadowMap` silently becomes `PCFShadowMap`. Use `PCFShadowMap` or `VSMShadowMap`.

## Open issues found (for other lanes)

- **contract:** three.js reports unsupported features (GLSL materials, `LineLoop`) with
  `console.error` and keeps going, so a frame can look "successful" but be wrong (scene 19 renders
  a black quad). Consider promoting three's `console.error` during render to a frame error, or a
  warning surfaced in the UI.
- **contract (done, browser-loop lane):** pasted browser code no longer needs `setup`/`render`
  (scenes 29-32).
- **assets (done 2026-11-14):** loading by URL works (scenes 24, 26, 27, 28). Still open: KTX2
  (`KTX2Loader` needs its wasm transcoder; not vendored), and `<video src>` only plays footage the
  host attached by name (`add_video`); the app attaches none today (comp textures were removed in V1), so a video file
  dropped in the assets folder is not decoded for code layers yet.
- The vendored typeface JSON needs an `ATTRIBUTION.md` entry (sidecar added). `ATTRIBUTION.md` was
  left alone to avoid a conflict with other lanes.

# 3D clip contract

How a Three.js scene script becomes a clip in Assembly Pro. Write to this and
`clip-check <script.js>` will accept it. Examples that pass: `clips/logo-text.js`,
`clips/turntable.js`, `clips/flythrough.js`.

## The one rule

**A frame is a function of the frame number and the controls.** The app renders any frame,
in any order, in any process, and caches the results. Frame 90 must look the same
whether it is rendered right after frame 89, after frame 200, or first.

So: compute the scene from `ctx.time` (or `frame`) every frame. Do not accumulate state
from frame to frame (`x += speed`, `clock.getDelta()`, `mixer.update(dt)`).

Stateful code still renders correctly, only slower to seek: see
[Pasted browser code](#pasted-browser-code). A setup/render script that calls `getDelta()`,
`Timer.update()`, `mixer.update(dt)` or updates `OrbitControls` with `autoRotate` becomes
sequential the first time it does.

## Shape of a script

An ES module with three exports.

```js
import * as THREE from 'three';

export const controls = {                 // optional
  turns: { type: 'number', default: 1, min: 0, max: 10, label: 'Turns per clip' },
};

let renderer, scene, camera, mesh;

export async function setup(ctx) {        // optional, runs once, may await
  renderer = new THREE.WebGPURenderer({ canvas: ctx.canvas, antialias: true });
  await renderer.init();
  scene = new THREE.Scene();
  camera = new THREE.PerspectiveCamera(35, ctx.aspect, 0.1, 100);
  camera.position.z = 5;
  mesh = new THREE.Mesh(new THREE.TorusKnotGeometry(1, 0.3), new THREE.MeshNormalMaterial());
  scene.add(mesh);
}

export function render(frame, ctx) {      // required, may be async
  mesh.rotation.y = (frame / ctx.durationFrames) * ctx.controls.turns * Math.PI * 2;
  renderer.render(scene, camera);
}
```

- `setup(ctx)`: build the renderer, load models, create the scene. Runs at clip time 0.
- `render(frame, ctx)`: pose the scene for this frame and call `renderer.render(scene, camera)`
  (or draw a 2D canvas, or return SVG markup: see "SVG output"). With motion blur on, a 3D Scene
  layer is also drawn between frames: `frame` is then fractional (n + 0..1) and `ctx.time`
  matches; use `Math.floor(frame)` where you index by frame.

Porting a three.js example: move the init code into `setup`, move the body of `animate()`
into `render`, replace `clock.getElapsedTime()` with `ctx.time` (a `THREE.Clock` also works:
it reads clip time), replace `mixer.update(clock.getDelta())` with `mixer.setTime(ctx.time)`,
and prefer `ctx.width / ctx.height` over `window.innerWidth / innerHeight` (a minimal `window` /
`document` shim exists for pasted browser code; see `compat/COMPAT.md`).
WebGL-style code also runs unmodified: `new THREE.WebGLRenderer(...)` is a WebGPURenderer that
initializes itself (the engine waits for it after `setup`, so no `await renderer.init()` is
needed), and the legacy `EffectComposer` passes (bloom, output, bokeh, FXAA/SMAA, film,
afterimage, three's common `ShaderPass` shaders) are built as a `RenderPipeline`
(`renderPass.camera = other` cuts work). Custom GLSL (`ShaderMaterial`, a `ShaderPass` with your
own shader) is not supported yet. A GPU error in a frame (say a render target over 8192 px)
fails that frame with "the GPU rejected a draw: ..." instead of drawing black.

## Code layers (motion graphics compositions)

The same script can be a **code layer** in a composition (`compose3d.addCodeLayer {code}` in
Assembly Pro, `layer.newCode` inside the graphic). There `ctx.width` x `ctx.height` is the comp's
size, `ctx.fps` the comp's rate and `ctx.durationFrames` the layer's length; frame 0 is the
layer's start. The canvas is transparent and composites over the layers below. Draw with
`ctx.canvas.getContext('2d')` (call it in `setup`; the full Canvas 2D API, "2D code"), Three.js, or
return SVG markup from `render` ("SVG output"). Pasted browser loops run too (sequentially). Controls are the same; their
keyframes are layer frames (`code.keyframe {item, layer, control, frame, value}`). The layer
reads files only from its `assets` folder, when it has one (comp spec `code: {code, why, assets}`,
an absolute folder inside an approved import folder): `fetch`, `new FontFace(name, 'url(font.ttf)')`
and `assets.read` work as in "Files and URLs"; without one they find nothing. A failing frame shows a "Code layer failed
at 0:12" card for that frame, with the error and a plain line for the user ("Ask Chat to fix it").

Code layers are the last resort (the engine-first rule): `compose3d.addCodeLayer` / `layer.newCode`
require `why`, what the layers, animators and effects can't do here; it is kept on the layer and
shown in Properties. Chat reads `code.guide` first (which effects to try, and six tested example
effects in `clips/effects/`: particles, physics, glitch, data-series, audio-rings, epicycles). A
code layer can't hear the audio: declare a number control and key it from the sound under the
graphic with `code.audioToControl {item, layer, control}` (one key per layer frame).

## `ctx`

| Field | Meaning |
|---|---|
| `canvas` | The clip's canvas. Pass it to `WebGPURenderer({ canvas })`. |
| `width`, `height`, `aspect` | Clip size in pixels, set by the app. |
| `fps`, `durationFrames`, `duration` | Frame rate, clip length in frames and in seconds. |
| `frame`, `time` | Current frame and its time in seconds (`frame / fps`). |
| `controls` | Current control values (read-only). Read them in `render`: they can be keyframed. |
| `assets.read(name)` | Bytes (`Uint8Array`) of a project file, by plain name. |
| `decodeImage(bytes)` | PNG/JPEG/WebP/SVG bytes to `{ width, height, data }` (RGBA8). |
| `svg`, `svgAt(svg, time)` | SVG output: set `ctx.svg` (or return markup) to draw the frame as SVG; `svgAt` = an animated SVG's static SVG at `time`. See "SVG output". |

glTF/GLB models: `import { loadGLTF } from 'appa/gltf'`, then `await loadGLTF(ctx, 'Model.glb')`.

### Files and URLs

Ordinary loading code works, but only against the project: `fetch`, `TextureLoader`,
`CubeTextureLoader`, `GLTFLoader` (with external `.bin` and textures), `FontLoader`, `TTFLoader`,
`FileLoader`, `HDRLoader`/`RGBELoader`, `EXRLoader`, `ImageBitmapLoader`, `new Image()` (`onload`,
`decode()`) and `createImageBitmap` all read the clip's assets folder.

- A URL is a path inside the assets folder: `tex.png`, `./tex.png` and `/assets/tex.png` are the
  same file. A file not in the assets folder is looked up next to the script (where browser code
  keeps its files). `new URL('tex.png', import.meta.url)` works too.
- `data:` and `blob:` (`URL.createObjectURL`) URLs work.
- Network URLs fail: `asset access denied: "https://..." (no network in Assembly Pro code; copy the
  file into the project assets folder and load it by its relative path)`. `..`, other absolute
  paths, `file:` URLs outside the two folders and symlinks that lead out are denied too.
- `<video>` + `THREE.VideoTexture`: `video.src` names footage the host attached to the clip
  (`ctx.video(name)`); frame n always shows that footage's frame n. A name with no attached footage
  fails clearly; the engine does not decode video files itself. Changing `video.src` inside
  `render` shows the new footage's frame n in that same frame. `video.duration` is `Infinity` (the
  clip clock drives the picture), `currentTime` is the clip time, and seeking is ignored.
- `fetch` of a missing file resolves with a 404 response (`ok` false, the reason in `statusText`);
  denied URLs reject (a `file:` URL outside the project is denied whether or not the file exists).
  One file may be at most 2 GB, and one `setup` or frame may read at most 4 GB of assets in all.
- The script's folder is readable like the assets folder, so a project may not keep a script in
  the home folder, `/tmp`, a drive's root or a system/hidden folder (`Scene3d::check`).
- `ctx.width` / `ctx.height` are read-only: every frame is drawn at the clip size the app sets.

## Rendering rules

- **Size comes from the app.** Do not change it. If you call `renderer.setSize`, use
  `ctx.width, ctx.height` with `setPixelRatio(1)`.
- **Transparent by default.** The renderer clears to transparent; the clip composites over
  the tracks below. Set `scene.background` only if you want an opaque clip.
- **The shot camera.** Each frame draws exactly one picture: whatever the last
  `renderer.render(scene, camera)` to the canvas shows. That camera is the shot camera. Its
  `aspect` must equal `ctx.aspect` (call `camera.updateProjectionMatrix()` after changing it).
  `render` must draw every frame; skipping a frame is an error, not a repeat of the last one
  (pasted browser loops excepted, see below).

## 2D code

A 2D code layer is the same kind of script that draws with the browser's Canvas 2D API instead of
Three.js: `render` gets the clip's canvas and draws on `ctx.canvas.getContext('2d')`. The same
context backs extra canvases in 3D scripts (labels, charts and other `CanvasTexture`s).

```js
export const controls = { title: 'Hello', accent: '#ff7a45' };

export function render(frame, ctx) {
  const g = ctx.canvas.getContext('2d');      // same object every frame
  g.fillStyle = ctx.controls.accent;
  g.fillRect(0, 0, ctx.width * Math.min(1, ctx.time), 8);
  g.font = 'bold 64px sans-serif';
  g.fillStyle = 'white';
  g.fillText(ctx.controls.title, 40, ctx.height / 2);
}
```

- **Every frame starts blank.** Before `render(n)` the output canvas is cleared and its state
  (styles, transform, clip, font, ...) is reset, so frame N never depends on frame N-1 (also when
  frame N-1 threw or ran out of time). Draw the whole picture every frame. Its size is the clip's: do not change `canvas.width`/`height`.
- **Extra canvases** (`document.createElement('canvas')`, `new OffscreenCanvas(w, h)`) keep their
  pixels between frames like in a browser. Build sprites, tiles and offscreen layers in `setup`;
  anything drawn per frame must be drawn from the frame number. Canvases a script drops are freed by
  the garbage collector; keeping more than 2 GB of canvases alive fails the frame.
- **Supported** (`CanvasRenderingContext2D`, also as `OffscreenCanvasRenderingContext2D`): rects,
  paths (`moveTo`, `lineTo`, `quadraticCurveTo`, `bezierCurveTo`, `arc`, `arcTo`, `ellipse`, `rect`,
  `roundRect`, `closePath`), `fill` (nonzero / evenodd), `stroke`, `clip`, `Path2D` (including SVG
  path strings and `addPath`); `fillStyle` / `strokeStyle` as CSS colors (names, hex, `rgb()`,
  `hsl()`), linear / radial / conic gradients and patterns; `lineWidth`, `lineCap`, `lineJoin`,
  `miterLimit`, `setLineDash`, `lineDashOffset`; `translate`, `rotate`, `scale`, `transform`,
  `setTransform` (numbers or a matrix), `getTransform`, `save` / `restore`, `reset`; `globalAlpha`;
  every `globalCompositeOperation` (Porter-Duff modes, `lighter`, `multiply` ... `luminosity`);
  shadows (`shadowColor`, `shadowBlur`, `shadowOffsetX/Y`); `filter` (`blur`, `brightness`,
  `contrast`, `grayscale`, `hue-rotate`, `invert`, `opacity`, `saturate`, `sepia`, `drop-shadow`);
  `drawImage` (a canvas, `Image`, `ImageBitmap`, `ImageData`, an `api.video()` frame) with
  `imageSmoothingEnabled` / `Quality`; `getImageData`, `putImageData`, `createImageData`;
  `createImageBitmap(canvas)`, `OffscreenCanvas.transferToImageBitmap`.
- **Text:** `fillText`, `strokeText` (with `maxWidth`), `measureText` (width and bounding boxes),
  `font` (CSS shorthand: style, weight, size in px/pt/em, family list), `textAlign`, `textBaseline`,
  `letterSpacing`. Text is shaped by the app's text engine (kerning, ligatures, fallback for missing
  characters). Fonts, in order: `FontFace` fonts, the CSS generic families (`sans-serif` and
  `system-ui` = Inter, `serif` = Noto Serif, `monospace` = JetBrains Mono), fonts in the project
  assets folder by family name, then installed system fonts; unknown families fall back to Inter.
  Load a font file by its own name: `const f = new FontFace('Brand', 'url(fonts/Brand.ttf)');
  await f.load(); document.fonts.add(f);` (or pass the bytes: `new FontFace('Brand',
  ctx.assets.read('Brand.ttf'))`).
- **Canvas as a texture:** `new THREE.CanvasTexture(canvas)` (or `new THREE.Texture(canvas)`) uploads
  the canvas; set `texture.needsUpdate = true` after drawing on it in `render`. Set
  `texture.colorSpace = THREE.SRGBColorSpace` for colors that match the 2D drawing.
- **Not available:** `isPointInPath` / `isPointInStroke` (no pointer input; they throw),
  `toDataURL` / `toBlob` / `convertToBlob` (throw), drawing a `'webgpu'` canvas into a 2D one,
  right-to-left `direction` (accepted, drawn left-to-right). `repeat-x` / `repeat-y` patterns repeat
  both ways; faux bold (a weight the family lacks) is a thin outline.
- **Limits:** canvases and `ImageData` up to 16384 px per side and 8192 x 8192 pixels. Coordinates
  of any size draw as in a browser (a `fillRect(-1e10, ...)` background, a far-off vertex). The time
  limit can only stop a script between drawing calls, so one call is bounded: a `fill` / `stroke` /
  `clip` of at most 262,144 path points and a `fillText` / `measureText` of at most 131,072
  characters; longer ones throw a `RangeError` (split them into several calls).

## SVG output (2D code layers)

A script can draw a frame as **SVG markup** instead of a canvas: `render` returns the SVG string
(or sets `ctx.svg`). It is the 2D code layer's SVG mode: same contract, same controls, same errors,
no canvas and no renderer. SVG output wins over anything drawn on the canvas that frame.

```js
export const controls = { grow: 1 };
export function render(frame, ctx) {
  const w = Math.min(ctx.time / 2, 1) * ctx.controls.grow * 400;
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${ctx.width} ${ctx.height}">
    <rect x="40" y="40" width="${w}" height="60" rx="8" fill="#33aaff"/></svg>`;
}
```

- **Size:** the SVG is scaled to fit the clip and centered (like `preserveAspectRatio` meet); outside
  it is transparent. `viewBox="0 0 ${ctx.width} ${ctx.height}"` maps 1:1 to clip pixels.
- **Drawn:** `path` (all commands), `rect`, `circle`, `ellipse`, `line`, `polyline`, `polygon`, `g`,
  nested `svg`, `use`/`symbol`/`defs`, `transform`, fill/stroke (width, caps, joins, dashes, opacity),
  linear and radial gradients, `<style>` sheets and `style` attributes, CSS custom properties
  (`var(--x, fallback)`; declared anywhere, not scoped per element), and **`text`/`tspan`**
  (x/y/dx/dy, `font` shorthand, family/size/weight/style, `text-anchor`, approximate
  `dominant-baseline`) as glyph outlines: `sans-serif`/`system-ui` = Inter, `serif` = Noto Serif,
  `monospace` = JetBrains Mono, a named family = the installed font, else Inter. No `textPath`,
  `letter-spacing` or per-glyph x lists. **Not drawn** (a one-time warning names it): `image`,
  filters, masks, clip paths, patterns, markers.
- A document whose `use` references expand to more than 200 000 elements fails the frame
  (`... expands to more than 200000 elements`) instead of hanging.
- Invalid markup fails that frame (`failed at frame 3: TypeError: svg output: invalid SVG: ...`).
- Examples: `clips/svg-chart.js` (a bar chart drawn from code), `clips/svg-animation.js` (an
  animated SVG file as a clip).

### Animated SVG files: `ctx.svgAt(svg, time)`

`ctx.svgAt(svg, time = ctx.time)` takes an animated SVG (a string or the bytes from
`ctx.assets.read`) and returns the static SVG at `time` seconds, so CSS and SMIL animation become a
function of the frame. `clips/svg-animation.js` is the three-line wrapper:
`return ctx.svgAt(ctx.assets.read(file), ctx.time)`. Supported subset:

- **CSS `@keyframes`** on `animation` / `animation-*` (name, duration, timing function, delay,
  iteration count incl. `infinite`, direction, fill mode, play state; several animations per
  element). Keyframes `from`/`to`/`%`; a missing `0%`/`100%` uses the element's own value
  (`to { stroke-dashoffset: 0 }` works). Per-keyframe `animation-timing-function`. Timing:
  `linear`, `ease*`, `cubic-bezier()`, `steps()`.
- Animatable properties: `opacity`, `fill-opacity`, `stroke-opacity`, `stroke-dashoffset`,
  `stroke-dasharray`, `stroke-width`, `fill`, `stroke`, `color`, `stop-color`, `stop-opacity`,
  `visibility`, `display`, and `transform` (2D `translate*`, `scale*`, `rotate`, `skew*`,
  `matrix`; with `transform-origin` in keywords, `%` or `px` and `transform-box: view-box`
  (the CSS default) or `fill-box`).
- Selectors: tags, classes, ids, descendant and child combinators, `:nth-child(An+B)`,
  `:first-child`, `:last-child`. `:hover`/`:focus` rules never apply. `@media` blocks are ignored
  (so `prefers-reduced-motion` does not stop the animation).
- **SMIL** `<animate>`, `<set>`, `<animateTransform>` (`type` translate/scale/rotate/skewX/skewY,
  `additive="sum"`), targeting the parent or `href="#id"`: `begin` (time offsets, `;` lists,
  syncbases `id.begin`/`id.end` with a `+`/`-` offset, resolved against that animation's first
  interval),
  `dur`, `repeatCount` (incl. `indefinite`), `fill="freeze"`, `values` / `from`+`to` / `to`,
  `keyTimes`, `calcMode` linear/discrete/spline (`keySplines`) and paced (as linear).
  `<animateMotion>` along `path`, `<mpath href>`, `values` or `from`/`to` points, at constant
  speed (paced; `linear` is treated as paced), with `rotate` auto/auto-reverse/degrees, outside
  the element's own `transform` (2026-11-19).
- Interpolation: colours in RGB; values with the same shape number by number (lengths, dash
  arrays, point lists, transform arguments, **path data**: icon morphs between paths with the same
  commands); anything else switches at the midpoint.
- **Unsupported is an error naming it:** event begins (`begin="click"`, `x.repeat(1)`), `end`,
  `repeatDur`, `by`, `accumulate`, `keyPoints` on `<animateMotion>`, other animated properties (`filter`, ...),
  `var()`/`calc()` in animation values, sibling/attribute selectors on animation rules, 3D
  transforms, `linear()` easing.

### SVG as images and in Three.js

- SVG bytes decode like PNG/JPEG everywhere images load: `ctx.decodeImage(bytes)`, `new Image()`
  with `src` a project `.svg` or a `data:image/svg+xml,...` URL, `TextureLoader`. They rasterize at
  the SVG's own `width`/`height` (scaled down so neither side exceeds 4096 pixels); set a larger size
  on the root `<svg>` for a sharper texture. (The 2D context has no `drawImage` on this branch; the
  canvas2d lane's `drawImage` gets SVG `Image`s if it reads their pixels through the same decode.)
- `import { SVGLoader } from 'three/addons/loaders/SVGLoader.js'` works (`parse(text)` or
  `load(url)` from the project assets): paths, CSS classes, `use`, transforms, solid colours.
  `SVGLoader.createShapes` + `ShapeGeometry`/`ExtrudeGeometry` give SVG logos in 3D. Gradient fills
  need a second canvas (2D canvas lane). It runs on an XML-only `DOMParser`
  (`parseFromString(text, 'image/svg+xml')`), available to any script.

## Controls

Declared in `export const controls`. Each control becomes a field in the inspector.

| Type | Spec | Value | Keyframes |
|---|---|---|---|
| `number` | `default`, optional `min`, `max`, `step` | number (clamped to min/max) | interpolated |
| `color` | `default: '#rrggbb'` | `'#rrggbb'` | interpolated |
| `point` | `default: [x, y]` or `[x, y, z]` | array of 2 or 3 numbers | interpolated |
| `toggle` | `default: true/false` | boolean | hold |
| `choice` | `default`, `options: ['a', 'b']` | one of `options` | hold |
| `text` | `default: 'Hello'` | string | hold |
| `file` | `default: 'Model.glb'` (or `''`), optional `accept: ['glb']` | project file name | no; fixed at load, read it in `setup` |

Every spec needs a `default`; `label` is optional (defaults to the name). `animatable: false`
on a number/color/point marks a value only `setup` reads (for example a ring count that
builds geometry), so the app does not offer keyframes for it.

Shorthand: `speed: 1` (number), `on: true` (toggle), `tint: '#ff8800'` (color),
`title: 'Hi'` (text), `at: [0, 1, 0]` (point).

Unknown types, unknown fields (typos like `defualt`), defaults outside `min`/`max` or not in
`options`, and bad names reject the script.

## Time and randomness

All clocks run on clip time, not wall time:

- `performance.now()` = `ctx.time * 1000`; `Date.now()` / `new Date()` = 2026-01-01T00:00:00Z
  plus clip time.
- `THREE.Clock.getElapsedTime()` = clip time. TSL `time` = clip time and TSL `deltaTime`
  = one frame, so time-based shaders are deterministic.
- `requestAnimationFrame(cb)` runs `cb` once, at the start of the next frame rendered, with the
  frame's time in ms (so a `requestAnimationFrame(animate)` loop runs `animate` once per frame).
- `setTimeout` / `setInterval` delays count in clip time. A timer due now runs within the
  current `setup`/`render` call (which waits for it). Use timers for loader plumbing only,
  never for animation.
- `Math.random()` is seeded per frame (and separately for `setup`) from the clip seed. The
  same frame gets the same numbers. Random layouts belong in `setup`.

## GLSL shaders (ShaderMaterial, RawShaderMaterial)

`new THREE.ShaderMaterial({ uniforms, vertexShader, fragmentShader, defines })` and
`RawShaderMaterial` (GLSL 1 or `glslVersion: THREE.GLSL3`) render under WebGPURenderer as in
WebGL. `import ... from 'three'` and `from 'three/webgpu'` both get them from
`vendor/appa/glsl.js`: each stage is rewritten to GLSL 450, translated to WGSL by naga in the
helper (`src/glsl.rs`), and wired in as a node material (`wgslFn`).

- Uniforms are read from `material.uniforms[name].value` before every draw: numbers, booleans,
  `Vector2/3/4`, `Color`, `Matrix3/4`, `Texture` (`sampler2D`), and arrays of those sized by a
  number or a `defines` entry (`uniform float w[KERNEL];`). `null` unbinds a texture. Each draw
  reads the uniforms of the material being drawn, so materials sharing a shader (and
  `material.clone()`, which deep-clones `uniforms` as in WebGL) keep their own values.
- Built-ins as in WebGL: `modelMatrix`, `modelViewMatrix`, `projectionMatrix`, `viewMatrix`,
  `normalMatrix`, `cameraPosition`, `isOrthographic`; attributes `position`, `normal`, `uv`,
  `color` with `vertexColors: true` (which also defines `USE_COLOR`), any
  custom (also instanced) attribute, `instanceMatrix`/`instanceColor` on an `InstancedMesh`;
  `gl_FragCoord` (origin bottom-left), `gl_FrontFacing`, `gl_VertexID`, `gl_InstanceID`,
  `discard`, derivatives. `#include <common>`, `<begin_vertex>`, `<project_vertex>`,
  `<worldpos_vertex>`, `<beginnormal_vertex>`; the output, fog and dithering chunks are no-ops.
- Colors match WebGL: `gl_FragColor` goes to the frame unconverted. With
  `#include <colorspace_fragment>` (or `linearToOutputTexel`) the output is linear and the frame
  is sRGB-encoded, as in WebGL.
- Textures sample with GL's v (bottom-up), render-target textures included. Nearest-filtered and
  unfilterable textures (bound without a sampler) are read with `texelFetch`.
- A shader error fails the frame with the user's GLSL line:
  `failed at frame 0: Error: GLSL fragment shader line 3: Unknown variable: nope` followed by
  `  3 | gl_FragColor = vec4(nope, 0.0, 0.0, 1.0);`. Type errors (`float b = someVec3;`) name the
  statement's line and the reason.
- A frame whose GPU work macOS aborts (a shader loop too heavy to finish, usually far beyond
  1e9 iterations per frame) fails with "the GPU stopped this frame before it finished" instead of
  returning a stale or blank frame (a token copied with the readback, `js/host.js`). The abort can
  also cut short other GPU work in flight at that moment (another clip rendering at the same
  time); that is caught only when its readback is among the aborted work.
- Not supported (clear error): `samplerCube`/`sampler3D`, `mat2` and struct uniforms, uniform
  blocks, varying arrays, expressions nested deeper than 256 levels, `#include` of the lighting/shadow/skinning chunks. `lights: true` is ignored.
  `onBeforeCompile` (patching three's built-in materials) does nothing. `gl_PointCoord` is
  `vec2(0.5)` (WebGPU points are 1 pixel). `instanceMatrix` is uploaded once (changes after the
  first draw are not seen).

**Full-screen passes (ShaderPass path).** `FullScreenQuad` from
`three/addons/postprocessing/Pass.js` plus this `ShaderMaterial` is a working GLSL pass:
`material.uniforms.tDiffuse.value = readTarget.texture; renderer.setRenderTarget(writeTarget);
quad.render(renderer)`. three's `ShaderPass.js`, `UnrealBloomPass.js` and the GLSL shaders in
`addons/shaders/` need nothing else from this side; they also import `UniformsUtils` (the
WebGL-compat lane's shim). Measured: `UnrealBloomPass` renders unmodified once `UniformsUtils.clone`
exists.

## HTML labels (CSS2DRenderer / CSS3DRenderer)

Pasted label code works unchanged: `three/addons/renderers/CSS2DRenderer.js` and `CSS3DRenderer.js`
(also spelled `three/examples/jsm/...` or without `.js`) are the stock renderers, and whatever they render in a frame is drawn over that frame (on top of the
3D picture, never hidden by meshes, like a browser overlay). A page with only `CSS3DRenderer` draws on
a transparent frame. `document.createElement` gives a small DOM (`js/dom.js`): text nodes,
`className`/`classList`/`id`, inline `style` (properties, `cssText`, `setProperty`), `innerHTML` with
simple tags and `<br>`, and `<style>` sheets (once appended to `document.head`/`body`) with tag/`.class`/`#id` selectors (no specificity: rules
in source order, inline style last). CSS honoured: `color`, `font` / `font-family` / `-size` /
`-weight` / `-style`, `line-height`, `letter-spacing`, `text-align`, `background(-color)`, `padding`,
uniform `border` and `border-radius`, `width`/`height`, `margin` (no collapsing), `left`/`top`/
`right`/`bottom` on absolute boxes (inside the parent's padding box; `left` + `right` stretches),
`opacity`, `visibility`, `display`, `z-index`,
`transform` (2D and 3D, `perspective()`) with `transform-origin`, `white-space: pre`. Fonts are the
bundled ones only: sans-serif families draw in Inter, monospace in JetBrains Mono, serif in Noto
Serif, with no fallback: scripts and emoji those faces lack (CJK, Arabic, emoji) draw as boxes.
Colors: every CSS Color 3 form, in any case: names (plus `rebeccapurple`), `#rgb`, `#rgba`,
`#rrggbb`, `#rrggbbaa`, `rgb()`/`rgba()`/`hsl()`/`hsla()` with commas or spaces and `/ alpha`,
`transparent`, `currentColor`; anything else (e.g. `oklch()`, `color-mix()`) draws nothing. Cost:
roughly 0.05 to 0.1 ms per label per frame (3000 labels at 640x360: 150 to 250 ms a frame). Not drawn: line wrapping, gradients, shadows, images, and DOM that no CSS renderer
renders (e.g. a title `div` appended to `document.body`). Each `CSS2DObject` is listed in the scene
outline with its text (`docs/scene-introspection.md`); a page with only `CSS3DRenderer` (no WebGPU
renderer) has no outline.

## Not allowed

`clip-check` rejects these before anything runs (the sandbox also removes them at runtime):

(`document` / `window` are not on this list: a minimal shim covers the canvas, sizes and no-op
events that pasted browser code touches, plus a small DOM for HTML labels (below); extra canvases
throw a clear error at runtime.)

- network: `XMLHttpRequest`, `WebSocket`, `EventSource`, `importScripts` (`fetch` is allowed: it
  only reads the project assets folder, see "Files and URLs");
- storage: `localStorage`, `sessionStorage`, `indexedDB`;
- runtime access: `Deno`, `process`, `require()`, `Worker`, `crypto`;
- code generation: `eval()`, `new Function()`;
- imports other than `'three'`, `'three/...'`, `'appa/...'` and relative files next to the script.

## Errors

One line, always naming where it happened:

- `script rejected: logo.js:3:19: XMLHttpRequest: network access is not available ...` (one line per problem)
- `failed during setup: Error: <message> (logo.js:12:5)`
- `failed at frame 42: TypeError: Cannot set properties of undefined (setting 'visible') (logo.js:30:52)`
- `failed at frame 3: script exceeded the 2000 ms time limit and was stopped`

The location is the innermost line of the script (not three.js). After a failed frame the
clip keeps working; the next frame renders normally.

## Pasted browser code

Code written for a browser page (what Claude Code puts in an `index.html`) runs as is, with no
`setup`/`render` exports. A script that exports neither is a **browser loop**:

```js
import * as THREE from 'three';            // or no import at all: a global THREE exists
import { OrbitControls } from 'three/addons/controls/OrbitControls.js';

const renderer = new THREE.WebGPURenderer({ antialias: true });   // no canvas: gets the clip's
renderer.setSize(window.innerWidth, window.innerHeight);           // = the clip size
document.body.appendChild(renderer.domElement);
const scene = new THREE.Scene();
const camera = new THREE.PerspectiveCamera(60, innerWidth / innerHeight, 0.1, 100);
const controls = new OrbitControls(camera, renderer.domElement);
controls.autoRotate = true;
const clock = new THREE.Clock();
// ... meshes, lights ...
function animate() {
  requestAnimationFrame(animate);
  mesh.rotation.y += clock.getDelta();       // accumulating state is fine here
  controls.update();
  renderer.render(scene, camera);
}
animate();
```

- **Top level = load.** The module's top-level code runs once when the clip loads (clip time 0),
  then its `DOMContentLoaded` / `load` listeners and `window.onload` (`document.readyState` is
  `"loading"` until then).
  Renderer inits it did not await (WebGPU's `init()` is async) are awaited by the engine; a draw made
  before init completes is made right after it.
- **The loop runs once per frame**, at the frame's time: `requestAnimationFrame` callbacks,
  `renderer.setAnimationLoop`, and `setTimeout` / `setInterval` timers due by then (an interval runs at
  most once per frame). `performance.now()`, `Date`, `THREE.Clock`, `THREE.Timer` and the rAF
  timestamp all read the virtual clip clock; `Math.random()` is seeded as above.
- **A page's own seek function.** When the script defines `window.renderAt(t)` (the seek hook the browser
  capture calls), each frame calls `renderAt(time)` instead of running the `requestAnimationFrame` callbacks
  (timers still run).
- **Web pages** (`SceneLoad::page`, the engine's native three.js page route, `crates/engine/src/page3d.rs`): every
  three.js renderer starts clearing to transparent (the devtools `observe` hook, as tools/capture does in the
  browser); HTML the script adds to the page and that shows something is reported once on stderr
  (`[script] page html: ...`), since it is not drawn here.
- **Sequential rendering.** The engine renders such a script's frames in order. Asked for a later
  frame, it runs the frames in between without reading them back; asked for an earlier one (or the
  same one again), it disposes the script's renderers, drops what the script added to (or changed
  on) `window`, re-imports the module and its own relative imports (`./state.js`) as fresh modules,
  and replays from frame 0. So frame N is the same picture whatever order the app asks in; only
  seeking backwards costs time: about 1.5-3 ms per replayed frame at 640x360, ~13 ms for a heavy
  1080p scene. There are no checkpoints (one V8 isolate per helper process, and V8 cannot snapshot a
  live heap); during a long replay the helper reports progress, so the app waits instead of taking
  it for a hang, for up to 30 frame timeouts in all (5 min); then the helper is restarted.
- **Keyframed controls.** The app sends every frame's control values up front
  (`Engine::set_controls_track`, helper `ControlsTrack`) when any control is keyframed; a replay runs
  each earlier frame with its own values, then the requested frame with the values sent for it.
- **Editor introspection** (outline, pick, convert) at frame N brings the script to "frames 0..N
  ran" and describes the scene without running frame N again: describing the frame just drawn costs
  nothing, and drawing frame N + 1 after it is the next frame in order (the host draws first,
  then outlines and picks).
- **The canvas keeps its picture.** A frame whose loop draws nothing shows the last picture (a script
  that renders once at top level and has no loop is a still). A 2D canvas is not cleared between
  frames, so trails drawn with a translucent `fillRect` work as in a browser.
- An error thrown by the loop at frame K fails frame K and every later frame asked for (each replay
  hits it again): fix the script.
- Still not available: `WebGLRenderer`, GLSL `ShaderMaterial`, `EffectComposer`, DOM overlays (see
  `compat/COMPAT.md`; other lanes are closing these), input and resize events (they never fire).
- `document.getElementById` / `querySelector` return the output canvas whatever is asked for (the
  page's HTML is not here): `<canvas id="c">` lookups and container `<div>`s (`appendChild`) both
  work; reading another element's state (an `<input>`'s `value`) gets `undefined`.

Corpus: `compat/scenes/27-30` (rAF + OrbitControls + Clock, a classic script with a global `THREE`,
`setAnimationLoop` + `AnimationMixer` + `Timer` + `setInterval`, a Canvas-2D bouncing-balls loop).
Tests: `tests/browser_loop.rs`.

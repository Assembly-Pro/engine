# Writing a 3D clip

A 3D clip is a Three.js ES module that the app renders one frame at a time, like a video clip.
It is sealed: there is no 3D editor and no inspector. **Write Three.js; the user edits it by
asking you.** To change one, read its script, rewrite it and save it (steps below). Full
contract: `crates/script-engine/CLIP-CONTRACT.md`.

## First: should this be a 3D clip at all?

Use the normal tools for everything they can do. They are faster, editable layer by layer and
match the show's style:

| What you are making | Use |
|---|---|
| Flat text, charts, UI, kinetic type, lower thirds, logos sliding or fading | motion graphics 2D layers (`podcast.graphic.command`: `layer.newText`, `layer.newShape`, ...) |
| Flat things floating in space, parallax, camera moves through layered cards | motion graphics 3D layers (`layer.setSwitch {"switch": "threeD", "value": true}` and a comp camera: `layer.newCamera`) |
| Particles, generative patterns, Canvas-2D or SVG-style animation | the motion graphics effects first; else a 2D code layer (read `code.guide`) |
| Real 3D: a 3D model (glTF/GLB), a mechanism, an environment, a camera moving through a 3D world | a **3D clip** (this guide) |

When in doubt, use motion graphics. A 3D clip is one-off: there are no 3D workflows or skills.

## Steps

1. Start from a template when one is close: `scene3d.guide {"template": "<name>"}` returns its `code`
   (and the `assets` folder for the turntable's model).
2. Write the script. Test it with `scene3d.check {"code": "..."}` (renders a few frames in the 3D
   engine and returns the first error and empty-frame warnings) and fix it until `ok` is true.
3. Create the clip: `scene3d.add {"code": "...", "name": "...", "place": true}` (`duration` in
   seconds or `frames`; `assets` = the folder holding its models, textures and fonts).
4. To change or fix a clip (the user asks, or it shows "3D clip failed at 0:12"):
   `scene3d.check {"clip": id}` (or `{"item": id}`) returns its script and the error, if any. Edit
   the script, check it with `scene3d.check {"item": id, "code": "<new>"}`, then save it with
   `scene3d.setCode {"item": id, "code": "<new>"}` (one Undo). A value the script declares as a
   control can also be set with `scene3d.setControl {"clip": id, "name": ..., "value": ...}`.
5. To put a 3D clip inside a composition with other layers: `compose3d.convertClip {"clip": id}`.

A scene made with the old editable 3D editor (a V2 feature) shows a placeholder card; it cannot be
changed in this version. Offer to write a new 3D clip instead.

## Shape of a script

```js
import * as THREE from 'three';

export const controls = {                 // optional: values you (or setControl) can change later
  turns: { type: 'number', default: 1, min: 0, max: 10, label: 'Turns per clip' },
  color: { type: 'color', default: '#4f8cff', label: 'Color' },
};

let renderer, scene, camera, mesh;

export async function setup(ctx) {        // optional, runs once, may await
  renderer = new THREE.WebGPURenderer({ canvas: ctx.canvas, antialias: true });
  await renderer.init();
  scene = new THREE.Scene();
  camera = new THREE.PerspectiveCamera(35, ctx.aspect, 0.1, 100);
  camera.position.z = 5;
  mesh = new THREE.Mesh(new THREE.TorusKnotGeometry(1, 0.3), new THREE.MeshStandardMaterial());
  scene.add(mesh, new THREE.HemisphereLight(0xffffff, 0x334455, 2));
}

export function render(frame, ctx) {      // required: pose the scene for THIS frame, then draw it
  mesh.rotation.y = (frame / ctx.durationFrames) * ctx.controls.turns * Math.PI * 2;
  mesh.material.color.set(ctx.controls.color);
  renderer.render(scene, camera);
}
```

## The rules that matter

- **A frame is a function of the frame number and the controls.** Frames render in any order.
  Compute everything from `frame` or `ctx.time` every frame; never accumulate (`x += speed`,
  `clock.getDelta()`, `mixer.update(dt)`). For glTF animations use `mixer.setTime(ctx.time)`.
- Read controls in `render`. `file` controls are read in `setup` only.
- Size comes from the app (`ctx.width`, `ctx.height`, `ctx.aspect`); the shot camera's aspect must
  equal `ctx.aspect`. `render` must draw every frame. The background is transparent (the clip sits
  over the tracks below); set `scene.background` only for an opaque clip.
- `Math.random()` is seeded: same frame, same numbers. Put random layouts in `setup`.
- Browser-style code (a top-level scene driven by `requestAnimationFrame` / `setAnimationLoop`, no
  `setup`/`render` exports) runs as is but renders frames in order, so seeking back is slower; for a
  clip people will scrub, prefer `setup`/`render` driven by `ctx.time`.
- WebGL-style code runs as is: `new THREE.WebGLRenderer()` (no `await renderer.init()`),
  `PMREMGenerator`, and `EffectComposer` with RenderPass / UnrealBloomPass / OutputPass / BokehPass /
  FXAA / SMAA / Film and three's `ShaderPass` shaders, or your own GLSL in a `ShaderPass` (the list:
  `crates/script-engine/compat/COMPAT.md`, WebGL section). Not supported: `readRenderTargetPixels`
  (use `await readRenderTargetPixelsAsync`), a second renderer, the composer's
  `readBuffer`/`renderTarget2`.
- **Files load by URL** the browser way (`TextureLoader`, `GLTFLoader` with external `.bin` and
  textures, `HDRLoader`/`EXRLoader` for `scene.environment`, `FontLoader`, `fetch`, `new Image()`):
  `"tex.png"`, `"./tex.png"` and `"/assets/tex.png"` all mean the assets folder. There is no network:
  copy a file into the assets folder instead of linking to it.
- **Need an HDRI, texture or model?** `assets.search {"kind": "hdri"|"texture"|"model", "query": "..."}`
  (CC0; tell the user its `credit`), then `assets.import {"ids": [...]}`: pass the returned `folder` as
  `assets` and load each file by its name (`main`, `files`).

## What renders

Standard, physical, Lambert, Phong, Toon and Normal materials; lights and shadow maps; environment
maps (`RoomEnvironment`, HDR/EXR); glTF/GLB models with textures, animations, skinning and morphs;
`InstancedMesh`, `Points`, lines, fog; TSL node materials and compute; WebGPU post-processing
(`RenderPipeline` with bloom or depth of field); GLSL `ShaderMaterial` / `RawShaderMaterial`;
`SVGLoader` shapes; text and charts drawn on a 2D canvas shown as a `CanvasTexture`
(`CLIP-CONTRACT.md`, "2D code"). Imports: `three`, `three/...` (addons), `three/tsl`, `appa/...`.

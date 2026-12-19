# 3D Scene layers in compositions (contracts, Wave 0)

Base: `compose/base` in both repos (Assembly Pro Engine = appa-core, the motion engine = the motion graphics
engine in the sibling motion repository). Lanes branch from it. This page is the contract: change a contract
only by saying so in your lane report (and in this page), never silently.

**V1 (2026-11-14): editable 3D is V2.** Removed from both repos (code kept on the
`archive/editable-3d-20261114` tag): labels attached to 3D parts (`Layer::attach`,
`layer.attachToPart` / `attachOptions` / `detachFromPart`, leader lines, `compose3d.addLabel`, the
`qc.motion` hidden-label check), compositions as material textures (`Scene3dLayer::textures`,
`layer.scene3d.setTexture`, `compose3d::comp_texture`), editing a layer's scene in the 3D editor
(`compose3d.openSceneLayer`, Edit 3D Scene, double-click), the 3D composition guide and validator
(`compose3d.guide`, `compose3d.validate`, the product-labels example) and structured scene data.
What stays: a 3D Scene layer is a sealed Three.js code scene (`compose3d.addSceneLayer {code |
example | scene | clip}`, changed by asking Chat: `code.setCode`, `code.setControl`; Properties shows only its length
and Use composition camera, no script Controls), Use
composition camera, Convert to Composition, finishing and 2D code layers. Files from before open:
The motion engine ignores `attach` / `textures` but keeps them unchanged on save (test
`scene3d_layer_round_trips_and_old_attach_and_textures_are_kept_as_data`), and a layer holding
structured data stays in the graphic and draws the failure placeholder (test
`a_graphic_from_the_3d_editor_opens_with_a_placeholder`). Sections below that describe the removed
parts are history.

## 1. The agreed design (product decision, 2026-11-13)

1. The motion graphics **composition** is the single container for graphics. A **3D Scene layer**
   lives inside comps, stacked with 2D layers, industry-standard 3D layers and (later) code
   layers. A timeline 3D scene clip stays valid as shorthand for "a comp with one 3D Scene layer"
   (**Convert to Composition**). Old projects open unchanged.
2. **Attach to 3D part:** any 2D layer (text, shape, arrow, callout) can be attached to a named part
   of a 3D Scene layer in the same comp and follows that part's projected on-screen position every
   frame. Options: offset, leader line from label to part, hide or fade when the part is behind
   something or behind the camera. The label stays a normal 2D layer edited in the motion
   timeline; the link is visible and editable in the motion timeline and in the 3D editor.
3. **Camera:** a 3D Scene layer uses its own scene camera by default; **Use composition camera**
   makes the comp's camera drive the Three.js view so industry-standard 3D layers and the scene
   move as one world. v1: layers stack in layer order, no per-pixel depth mixing.
4. **Comp as texture (v1):** a composition can be the texture of a 3D material (phone and laptop
   screens), rendered per frame at a chosen resolution, time-synced, no recursion loops.
5. **Finishing:** composition-level effects (grade, glow/bloom, blur/depth of field, grain) apply
   over the 3D layer and the 2D layers together.
6. **Editing:** double-click a 3D Scene layer opens the 3D editor; labels and other 2D layers are
   edited in the motion timeline.
7. **Which tool when** (for the AI guide): flat text, charts, UI and kinetic type = 2D layers; flat
   things floating in space and extruded titles = 3D-style layers; real objects, mechanisms and
   environments = 3D Scene layer; labels on 3D = 2D layers attached to parts; particles and
   generative = code layers (`compose3d.addCodeLayer`, see the code-layer-2d lane notes).

Choices made in Wave 0 (inside the design):
- **Time offset and trim** are the layer's own `start_time` / `in_point` / `out_point` (the reference
  motion graphics app's convention). Layer time 0 = scene frame 0. No extra fields.
- **The scene lives in the layer** (like a text layer's text), not in a project item: duplicating
  the layer duplicates the scene. The motion engine never reads it; it is Assembly Pro Engine's `Scene3d` JSON.
- **A 3D Scene layer is comp-sized** (its source size is the comp's size; anchor at the centre).
- **Attach drives position only**; the attached layer's own position value is ignored while
  attached (industry-standard "expression on position" semantics), its Z is kept.

## 2. Data model (the motion engine `crates/project/src/scene3d.rs`, schema 2)

```rust
LayerSource::Scene3d(Box<Scene3dLayer>)        // JSON: {"type": "Scene3d", "scene": {...}, ...}

struct Scene3dLayer {
    scene: Arc<serde_json::Value>,             // Assembly Pro Engine Scene3d JSON (structured or code), opaque here
    use_comp_camera: bool,                     // default false, omitted when false
    textures: Vec<CompTexture>,                // omitted when empty; at most MAX_TEXTURES (16), extra dropped on read
}
struct CompTexture { material: String, comp: ItemId, width: u32, height: u32 }   // sides clamped 1..=4096 on read

Layer.attach: Option<Box<Attach>>              // omitted when None
struct Attach {
    layer: LayerId,                            // the 3D Scene layer (same comp)
    part: String,                              // outline object id (uuid for structured scenes)
    offset: [f64; 2],                          // comp pixels
    leader: Option<Leader>,                    // Leader { color: [f32; 4] linear RGBA, width: f64 comp px }, default white 2 px
    when_hidden: WhenHidden,                   // Hide (default) | Fade | Show
}
```

Versioning:
- The motion engine `SCHEMA_VERSION` 1 → **2** (no-op data step, `Project::migrate`, run by
  `Project::from_json`). Assembly Pro Engine's `podcast_composition::decode` does not bump the embedded
  schema on read (so untouched graphics keep their exact text); the motion engine writes 2 on save.
- Assembly Pro Engine project format **v20 → v21** (`crates/format`, no-op step): older builds refuse files
  that may hold 3D Scene layers instead of dropping attach links when they save a graphic.
- Tests: `assembly-motion-project` `schema_1_projects_open_unchanged`, `newer_schema_is_refused`,
  `scene3d_layer_and_attach_round_trip_and_repair_hostile_sizes`; `assembly-format`
  `v20_graphics_open_unchanged_as_v21`.

## 3. Render bridge (the dependency boundary)

The motion engine never depends on Assembly Pro Engine. The compositor asks its host through two default methods
on the existing host trait `assembly_motion_render::FootageSource` (default = nothing, so the
stand-alone the motion engine app, WASM and tests draw an empty layer):

```rust
fn scene3d_frame(&self, req: &scene3d::SceneRequest) -> Option<Arc<Image>>;              // premultiplied, req.width x req.height

struct SceneRequest<'a> {
    comp: ItemId, layer: LayerId,              // stable keys for host caches
    scene: &'a Scene3dLayer,
    time: Tick,                                // LAYER time (time remap honoured)
    comp_size: (u32, u32),                     // the frame covers the whole comp
    width: u32, height: u32,                   // pixels to render = comp size x render scale
    camera: Option<CameraState>,               // Some = comp camera (comp space: x right, y down, z in, pixels)
}
```

- The motion engine side: `crates/render/src/scene3d/` (`mod.rs` builds the request in
  `Renderer::scene3d_source`, called from `Renderer::source`; `camera.rs` is the camera hook).
- Assembly Pro Engine side: `podcast_composition::Footage` (the `FootageSource` of every motion graphic)
  forwards the call to `crates/engine/src/compose3d/render_bridge.rs`.
- Tests: `assembly-motion-render` `scene3d::tests` (host frame drawn at comp size and layer time,
  comp camera passed only when asked, empty without a host).

## 4. Commands

The motion engine (`crates/engine/src/commands/compose3d/`), run inside an Assembly Pro Engine graphic through
`podcast.graphic.command` (they are in `ALLOWED`, except `layer.newScene3d`). Property paths in
these commands (`prop.set`, `prop.addKey`, `prop.removeGroup` ...) are readable names, no uid
lookups: `transform/pointOfInterest`, `camera/zoom`, `effects/Gradient Ramp/startColor`,
`fill/color`, `masks/1/path`; the grammar is in the motion engine `docs/agents.md` ("Property path
grammar"). Colours take `#hex` (also `leader.color`).

| Id | Params | Lane | State |
|---|---|---|---|
| `layer.newScene3d` | `{scene: host scene document (object, <= 16 MB), name?, comp?}` → `{layer}` | layer-model | works |
| `layer.scene3d.useCompCamera` | `{layer?, on: bool}` | camera | works (data + request) |
Assembly Pro Engine (`crates/engine/src/compose3d/`):

| Id | Params | Lane | State |
|---|---|---|---|
| `compose3d.addSceneLayer` | `{item?, compPath?, example?\|code?\|scene?\|clip?, name?}` → `{item, layer}` | layer-model | works |
| `compose3d.convertClip` | `{clip?}` → `{item, clip, layer}` | shorthand | works (lands with or after render-bridge) |

## 5. Lane ownership

"Owns" = edits freely. "Append" = may add (match arms, `mod` lines, list rows, doc sections) but
not change or reorder. Contracts above change only with a note in your report and this page.
EC = the motion engine (sibling motion repository), FC = Assembly Pro Engine (this repository).

| Lane | Owns | Append only |
|---|---|---|
| layer-model | EC `crates/project/src/scene3d.rs`, `crates/engine/src/commands/compose3d/layer.rs`, `crates/engine/src/tests_compose3d.rs`; FC `crates/engine/src/compose3d/layer.rs` | EC `project/src/lib.rs` (`LayerSource`, `Layer`), FC `podcast_composition.rs` (`decode` checks) |
| render-bridge | EC `crates/render/src/scene3d/mod.rs`, `scene3d/tests.rs`; FC `crates/engine/src/compose3d/render_bridge.rs` | FC `podcast_composition.rs` (`Footage` fields), `crates/render/src/scene3d.rs` (reusable helper calls) |
| attach | EC `crates/render/src/scene3d/attach.rs`, `crates/engine/src/commands/compose3d/attach.rs`; FC attach UI in the motion timeline and 3D editor (new files) | EC `render/src/eval.rs` (`position`), `render/src/lib.rs` (leader drawing hook); FC `render_bridge.rs::scene_parts` (with render-bridge) |
| camera | EC `crates/render/src/scene3d/camera.rs`, `crates/engine/src/commands/compose3d/camera.rs` | FC `render_bridge.rs` (camera override → helper view) |
| comp-texture | EC `crates/render/src/scene3d/texture.rs`, `crates/engine/src/commands/compose3d/texture.rs`; FC `crates/engine/src/compose3d/comp_texture.rs`, `crates/ui-egui/src/panels/scene3d_mode/comp_texture.rs` | FC `podcast_composition.rs` (`decode`: texture comps join the nesting/loop check and the cost budget), `render_bridge.rs::scene_frame` (texture videos), `assembly_render::scene3d` (`LayerVideos` param of `layer_frame`), `scene3d_mode/properties.rs` (one row call; `row_label` made `pub(super)`), `script-engine/vendor/appa/structured.js` (comp-texture videos on materials) |
| shorthand | FC `crates/engine/src/compose3d/shorthand.rs` | FC `scene3d.rs` (menu / context entry), `ui-egui/src/panels/timeline.rs` (clip right-click entry), `podcast_graphic_convert.rs` (`native_kind` visibility), `docs/scene3d.md` |
| ai-authoring | FC `crates/engine/src/scene3d_guide.md` (the "which tool when" section), assistant recipe text | FC `assistant_kinds.rs`, `assistant_capabilities.rs` rows |
| finishing | FC/EC comp-level effects over 3D + 2D (adjustment-layer path, new files) | EC `render/src/lib.rs`, FC `podcast_composition.rs` `ALLOWED` |

Shared, append-only for everyone: EC `crates/engine/src/commands/compose3d/mod.rs` (`specs`),
EC `crates/engine/src/commands/mod.rs`, FC `crates/engine/src/compose3d/mod.rs` (`commands`),
FC `crates/engine/src/compose3d/tests.rs`, `ALLOWED` in FC `podcast_composition.rs`, this page
(append to your lane's section below).

## 6. Known gaps (Wave 0)

- FC `compose3d.addSceneLayer` is a stub (returns "not available yet"); `compose3d.convertClip`
  works (shorthand lane) but must land with or after render-bridge, else converted clips draw empty.
- The render bridge returns nothing yet: 3D Scene layers draw empty in Assembly Pro Engine.
- `attach::placement` and `texture::render` are stubs; leader lines are not drawn.
- FC `decode` does not yet validate attach targets or texture comps (loops are refused by the
  command; the comp-texture lane adds the decode check).
- No UI (layer icon only: the EC timeline shows 3D Scene layers with the 3D model icon).
- `source_size` finds a scene layer's comp by search (`Project::comp_of_layer`).

## 7. Lane notes

(append below)

### layer-model (done)

- `compose3d.addSceneLayer` works: `{item?, compPath?, scene?|clip?|example?|structured?|code?, name?}`
  → `{item, layer, compPath}`. `scene` / `clip` copy a project 3D scene (keeps its length, rate and
  name; resized to the comp); `example` defaults to `flythrough`. The layer's length is the scene's,
  capped at the comp's (EC `layer.newScene3d` gained `duration?` seconds). One Undo.
- **Contract addition:** `compose3d.openSceneLayer` `{item?, compPath?, layer, clip?}` →
  `{clip, item, layer, compPath}` (kind `show`); the app opens the 3D editor on the layer's scene
  (also from `engine.execute`).
- **Contract addition:** every 3D editor command (`scene3d.obj.*`, `scene3d.key.*`,
  `scene3d.setOverride`, `scene3d.keyframe`, `scene3d.material.*`, `scene3d.import.gltf`,
  `scene3d.convert`, ...) takes `item` = the motion graphic + `layer` (+ `compPath`) to edit a 3D
  Scene layer's scene (`compose3d::layer::SceneRef`). Each edit decodes the graphic, changes the
  scene, checks it and stores it back: one Undo. Imported models / fonts of a layer go to
  `3d-assets/scene-<graphic>-layer-<layer>`.
- Decode guard: `podcast_composition::decode` refuses a graphic whose 3D Scene layer holds an
  invalid the editing engine scene (`compose3d::layer::check_layers`).
- `podcast.graphic.inspect` layers carry `scene3d: {useCompCamera, textures, editable, frames, fps}`
  (null for other layers).
- Time: layer time = (comp time - start) x 100 / stretch, chained through precomps
  (`compose3d::layer::Opened::layer_time`); time remap is not followed in the 3D editor's frame.
- UI (`crates/ui-egui/src/panels/timeline_motion_scene3d.rs`): motion timeline toolbar **3D** button
  (`timeline.motion.add3d`, `.example.<name>`, `.scene.<item>`); layer rows show a `3D` badge;
  double-click a 3D Scene layer's name opens the 3D editor; Properties ▸ 3D Scene section
  (`graphics.prop.scene3d.about|edit|useCompCamera`), Appearance hidden for 3D Scene layers. The 3D
  editor header names the layer. Offset / trim / stretch / duplicate / delete / undo are the
  ordinary layer commands (tested in EC `scene_layer_times_duplicates_and_deletes_like_any_layer`).

### render-bridge

- `render_bridge::scene_frame` decodes the layer's scene (`assembly_project::Scene3d`), loads it
  at the comp's size (fitted into the helper's 8192 limit) and asks the helper for the frame at
  `req.width`x`req.height` (comp size x render scale). Preview and export are the same call
  (`GraphicSource::video_frame` → the motion engine `comp_frame`), so draft while scrubbing is just a
  smaller request; the helper draws any size without reloading.
- Helpers, cache and crash breaker are the timeline clips' (`assembly_render::scene3d`),
  keyed by `scene3d::layer_key(comp, layer)` (high bit set, never a project item id). Layer
  helpers survive the per-command sweep (`retain`) and stop when idle (5 min) or with the project.
  Same frame, same pixels: frames are cached per (key, scene, size, frame) and the helper renders
  deterministically (seeded); tested across a helper restart.
- A failed frame is an opaque "3D layer failed at frame N" card (capped at 1920 on its long side);
  the motion engine now stretches a host frame of another size over the comp (`scene3d_source`).
- An unreadable scene document draws nothing (logged).
- Not done here: `req.camera` is not sent to the helper yet (camera lane adds it in
  `scene_frame`; comp-texture added `req.textures`, see its notes); 3D layers inside graphics are not listed in
  `export_warnings`; two graphics with the same comp/layer ids share one helper (correct frames,
  reloads when both draw different scenes at once).
- Tests: FC `compose3d::render_bridge::tests` (fake helper: alpha over a 2D solid, cache,
  determinism across a restart, draft size, sweep survival, failure card; `#[ignore]` real-helper
  determinism + stills via `APPA_STILLS_DIR`), EC `scene3d::tests::a_smaller_host_frame_is_stretched_over_the_comp`.
- In-app check (release build, control port 30011, scratch copy of the demo project with a 3D
  Scene layer added to a motion graphic): `file.exportFrame` stills show the scene over the
  graphic's 2D layers with empty space see-through, two exports are pixel-identical, and a script
  that throws draws the "3D layer failed at frame 0" card with the script's error.

### camera (compose/camera)

**Use composition camera** now drives the Three.js view; conventions are a contract for the
render-bridge and attach lanes:

- Scene origin = comp centre on the z = 0 plane; **1 scene unit = 200 comp pixels**
  (`PIXELS_PER_UNIT`, fixed like Cinema 4D's 1 unit = 1 px, so resizing the comp does not
  rescale the scene); scene y is up and z towards the viewer:
  `scene = ((x − w/2)/200, −(y − h/2)/200, −z/200)`. Helpers: EC
  `render::scene3d::camera::{comp_to_scene, scene_to_comp, scene_camera, SceneCamera}`.
  A 3D-style layer at `scene_to_comp(part world position)` sits on the part.
- The comp camera (camera layer or the default 50 mm one, evaluated at **comp** time, its
  keyframes, Point of Interest, Z rotation/roll and Zoom) becomes a Three.js pose: eye, Euler XYZ
  rotation, vertical FOV `2·atan(h/2 / zoom)`. Exact when the frame is rendered at the comp's
  aspect (`req.width`×`req.height`), so the script's `camera.aspect` must be `w/h`.
- FC `render_bridge::comp_camera_overrides(scene_overrides, shot_camera_id, req)` returns the
  scene's overrides with the shot camera's `position` / `rotation` / `camera.fov` replaced
  (its `camera.target` dropped); `None` = no comp camera. **Render-bridge lane:** call it with
  the outline's `shot_camera` when `req.camera` is `Some` and send the result with `set_overrides`
  (it is `#[allow(dead_code)]` until then). **Attach lane:** with the comp camera, a part's screen
  position is `req.camera.project(w, h, scene_to_comp(world_pos))`.
- Limits (v1): the shot camera must be a child of the scene root (overrides are local); a script's
  `camera.zoom` ≠ 1 or view offset is not undone; orthographic cameras fall back to the scene
  camera. (Comp camera depth of field reaches the scene since 2026-11-19: "finishing" below.)
- Tests: EC `scene3d::camera::tests` (same pixel through both projections for four cameras incl.
  roll, keyframed camera at comp time with a layer offset, hostile zoom/eye refused); FC
  `compose3d::camera_tests` (ignored: real helper, moving rolled camera, two parts and two 3D
  cards within 1.5 px at three times; `APPA_CAMERA_STILLS=<dir>` keeps the stills).

### shorthand

- **Landing order: merge with or after `compose/render-bridge`, never before.** Without it the
  converted clip draws an empty picture (the Wave 0 bridge stub draws 3D Scene layers empty).
- `compose3d.convertClip` works (menu Clip ▸ Convert to Composition, and right-click a 3D scene
  clip ▸ Convert to Composition). Enabled only when the active sequence holds a 3D scene clip; a
  present `clip` param must be a clip id (`"abc"`, `[9]`, `null`, `-1`, `1.5` are refused, never
  replaced by the selection). The composition is the
  scene's size, exact rate and exact length; the layer is the comp's only layer, start 0, whole
  length, scene document = `serde_json::to_value(Scene3d)` (what render-bridge decodes). The graphic
  item is the same transparent generator `podcast.graphic` uses
  (`podcast_graphics::convert::native_kind`, made `pub(crate)`). Scenes larger than the comp
  limits (3840 px a side, 8.3 MP) are refused by `decode` with its error.
- Reverse: Undo only. Skipped a "Convert to 3D Clip" command (would bump the shared assistant
  count tests; add when asked).
- Fixture `crates/engine/tests/fixtures/keyboard-short-v19.assembly` (a real v19 project, five
  file-based Step 1 scenes): `keyboard_short_v19_opens_unchanged_and_converts`.
- `converted_clip_renders_the_same_picture` is `#[ignore]`d until render-bridge lands; run it with
  `APPA_SCENE_HELPER=… cargo test -p assembly-engine --lib converted_clip -- --ignored`.
  Verified on a scratch merge with `compose/render-bridge` (WIP 063a5ada / a937550): the
  full-resolution program frame is byte-identical before and after converting; the real keyboard
  short (scratch copy, port-driven app) gave byte-identical PNG stills at 5 frames before convert,
  after converting all five clips, and after Undo.
- For render-bridge: at a draft scale the pictures differ slightly at antialiased edges (the clip
  decimates a full-size helper frame, the layer asks the helper for the small size). Full
  resolution (export) is exact. Five converted graphics all use comp 1 / layer 2, so they share
  one `layer_key` helper (the known ponytail; frames stayed correct).

### finishing

- **Colour contract (fixed):** the host's `scene3d_frame` pixels are display-referred sRGB,
  premultiplied (what the helper's Three.js renders). The motion engine converts them into the comp's
  working space exactly like untagged footage (`Pipe::media_in(None)`, in `Renderer::source`), so
  a 3D Scene layer and a 2D layer of the same colour match in every colour mode (unmanaged,
  1.0-gamma blending, linearised sRGB, Rec. 2020, ACEScg) and adjustment layers grade both alike.
  Before, a linear working space showed scene frames washed out (sRGB values read as linear).
  No tone mapping happens on the motion engine side (only the project's own HDR output option), so
  the helper's tone mapping is the only one. Hosts must not linearise or tone map scene frames.
  Comp-texture lane: a comp handed to the helper as a texture is in working-space encoding; convert
  it to sRGB (`Pipe::output`) before upload when a working space is set.
- **Comp-level effects over 3D + 2D:** an adjustment layer above a 3D Scene layer runs on the comp
  below it, 3D pixels included (no special path needed). Tests: `assembly-motion-render`
  `tests_finishing::{scene_layer_round_trips_through_every_working_space,
  comp_effects_treat_3d_and_2d_layers_alike}` (colour grade exposure/contrast/vignette, Curves, Glow,
  Gaussian Blur).
- **Finish:** the motion engine `layer.newFinish {comp?, name?}` → `{layer}` adds one adjustment layer on
  top named "Finish": Colour grade (contrast 8, saturation 104), Glow (threshold 95%, radius 30,
  intensity 0.25), Add Grain (intensity 0.15). One undo step; each effect stays editable. Allowed
  inside Assembly Pro Engine graphics (`ALLOWED`). In the app: motion timeline Tools > Add Finish
  (`timeline.motion.tools.finish`; the motion engine's own menus have no entry yet). Tests: `finish_is_one_subtle_adjustment_layer_on_top` (EC),
  `compose3d::tests::finish_runs_inside_a_graphic` (FC).
- Known: in a linearised working space the same Finish reads stronger (contrast and grain act on
  linear light, as in the reference motion graphics app).
- **Comp camera depth of field on 3D parts (2026-11-19, `engine/finish-3d-20261119`):** with Use
  composition camera and a camera whose Depth of Field is on, the motion engine asks the host for the
  scene's camera depth (`FootageSource::scene3d_depth`, comp pixels) and blurs every part by its
  own depth with the same circle of confusion, iris and highlights as 3D layers
  (`assembly_motion_render::scene3d::depth_of_field`). Where the scene drew nothing: an opaque
  background counts as far away; see-through pixels take the largest blur that reaches them, so an
  out-of-focus part spreads past its edge and a sharp part grows no halo. The helper draws depth
  with an override material into a float target (`vendor/appa/scene.js` `hook.depth`; points,
  lines and sprites are left out and stay sharp). The scene's own camera (Use composition camera
  off) gets no comp depth of field, like footage in the reference motion graphics app.
- **Motion blur on 3D parts (same branch):** a 3D Scene layer whose motion blur switch is on (and
  the comp's) is drawn at Samples Per Frame instants across the shutter and averaged, like shape
  and text content (`SceneRequest::subframe`); each instant has its own comp camera, so a camera
  move blurs the scene like the 3D layers around it. The script sees a fractional `frame`
  (n + sub) and the matching `ctx.time`; scripts that keep state from frame to frame draw whole
  frames (no blur of their own motion). Cost: one helper frame per sample (4 in draft).
- Helper protocol 6: `Frame { sub, depth }` (`assembly_scene::Pass`). Tests: EC
  `scene3d::tests::{the_comp_camera_blurs_scene_parts_by_depth_like_3d_layers,
  motion_blur_draws_scene_layers_across_the_shutter, moving_comp_camera_blurs_a_still_scene_too}`;
  FC `compose3d::finish_tests` (ignored, real helper: DoF soft edge of the scene's card within 3 px
  of a 3D layer's at the same depth; a moving part smears about its shutter travel).

### integrate

- Lanes merged in order layer-model, render-bridge, attach, camera, comp-texture, shorthand,
  finishing, ai-authoring (the motion engine: no shorthand / ai-authoring commits).
- "Use composition camera" now drives the drawn frame too: `render_bridge::request_scene` (comp
  size + comp camera overrides) is shared by `scene_frame` and `attach::scene_parts`, so labels
  sit on the drawn parts. The shot camera id is cached per (layer, scene) (one outline per scene).
- `assembly_render::scene3d::with_helper` reuses the helper the frames loaded with the same scene
  (whatever comp-texture videos it holds) and only re-sends overrides, so part queries neither
  reload the scene nor draw an extra frame. One `layer_key` (render-bridge's).
- `compose3d.addLabel` is a Chat proposal; `compose3d.openSceneLayer` stays out of Chat routes like
  `scene3d.openEditor`.

### browser-loop (ceiling/browser-loop, 2026-11-14)

Pasted browser code renders as a code layer without porting: a script with no `setup`/`render`
exports runs its top level at load and its `requestAnimationFrame` / `setAnimationLoop` / timer loop
once per frame on the virtual clip clock. Such scripts (and setup/render scripts that call
`getDelta()`, `Timer.update()`, `mixer.update(dt)` or OrbitControls autoRotate) render in
**sequential mode**: the engine (`Engine::run_frame`) runs the in-between frames undrawn, and replays
from frame 0 for an earlier frame, so frame N is byte-identical in any request order. Stateless
scripts keep random access. Also: `LineLoop` draws, a top-level draw before the WebGPU init works,
a global `THREE` exists. Spec: `crates/script-engine/CLIP-CONTRACT.md` "Pasted browser code";
corpus scenes 29-32; tests `crates/script-engine/tests/browser_loop.rs`.
Known ceiling: no checkpoints (one V8 isolate per helper process, no live-heap snapshots), so a
backward seek to frame N costs N undrawn frames (~13 ms each for a heavy 1080p scene). Fix round:
the helper writes progress lines during a replay (protocol 4) and the client's timeout restarts at
each, so a long replay waits instead of failing (capped at 30 timeouts per request, security review); replays use each frame's own keyframed control
values (`ControlsTrack`, sent by the render lane); a replay also resets `window` state and sibling
modules; outline/pick/snapshot describe the frame just drawn without a replay (the 3D editor worker
draws first); `DOMContentLoaded`/`load` handlers run; `getElementById` returns the output canvas.
Upgrade path for fast backward seeks: a pool of helper processes parked at checkpoint frames.

### ceiling/glsl-shaders (2026-11-14)

GLSL `ShaderMaterial` / `RawShaderMaterial` render in code layers and script components (they drew
black before). GLSL is translated to WGSL by naga in `appa-scene-helper` and wired into three's node
materials; errors name the GLSL line. Contract and limits: `crates/script-engine/CLIP-CONTRACT.md`
("GLSL shaders"). Full-screen GLSL passes go through `FullScreenQuad` + `ShaderMaterial`, the path a
`ShaderPass`/`EffectComposer` adapter calls.
Fix round: `three/webgpu` imports get the GLSL materials too; clones and materials sharing a
shader keep their own uniforms; `vertexColors` declares `color`; `mat2`/struct uniforms and type
errors fail with the GLSL line; a frame whose GPU work macOS aborts (too-heavy shader loop) fails
instead of coming back stale (readback token in `js/host.js`, test `tests/gpu_abort.rs`).

### webgl-compat (ceiling/webgl-compat, 2026-11-14)

Code clips and script components can use WebGL-style Three.js unmodified: `new
THREE.WebGLRenderer(...)` (a self-initializing WebGPURenderer, `vendor/appa/webgl.js`) and the
legacy `EffectComposer` passes, built as a `RenderPipeline` (`vendor/appa/postprocessing.js`).
Nothing changes in the composition data model or render bridge. Mapping table and limits:
`crates/script-engine/compat/COMPAT.md`, WebGL section. ceiling/integrate joined this to the
glsl-shaders lane: `ShaderPass` with custom GLSL draws through the GLSL `ShaderMaterial`. Fix round (same day): `RenderPass` camera/scene changes are live (cuts), the first DOF frame
matches a re-render (pipelines pre-size their pass targets), GPU validation errors fail the frame,
and PMREM equirect/cubemap + setup-time draws work without `init()`.

### ceiling: dom-labels (2026-11-14, branch ceiling/dom-labels)

- Code scenes with `CSS2DRenderer` / `CSS3DRenderer` HTML labels now render them over the frame
  (helper: `js/dom.js`, `src/dom.rs`, `vendor/appa/css-renderers.js`; CSS subset in
  `crates/script-engine/CLIP-CONTRACT.md`, "HTML labels"). Compat scenes 20 and 21 pass.
- The outline marks them: `SceneObject.label` (`assembly_scene::LabelInfo`: renderer, text,
  class_name; `parent` = the part). Data only, for a later "convert to attached 2D label layers"
  step; nothing in the app reads it yet.

### svg-code (ceiling/svg-code, 2026-11-14)

SVG in code layers, all in the helper (`crates/script-engine`); contract: CLIP-CONTRACT.md
"SVG output". For the integrator:
- **SVG code layers are the code-layer-2d layer in SVG mode**, not a new layer type: a script whose
  `render` returns SVG markup (or sets `ctx.svg`) gets that SVG rasterized at the requested frame
  size (`op_appa_svg_frame`, the motion engine's `assembly-motion-svg` renderer, fit + centered). Nothing to
  wire beyond the 2D code layer itself.
- **Animated SVG files** (CSS keyframes, SMIL) render frame by frame through `ctx.svgAt(svg, t)`
  (`src/svg_anim.rs`). Importing an `.svg` as an animated layer = a code layer running
  `clips/svg-animation.js` with `{"file": "<name>.svg"}`.
- SVG bytes decode as images (`decodeImage`, `Image`, `TextureLoader`), so the canvas2d lane's
  `drawImage` gets SVG data URLs for free if it reads pixels through the same decode.
- `SVGLoader` vendored; XML-only `DOMParser` shim in `js/svg.js`. Compat scene 39.
- The motion engine fixes found on the way (both with tests): `@keyframes`/`@media` blocks made the SVG
  importer drop every CSS rule after them; a single-value `stroke-dasharray` ("520", the usual
  line-draw idiom) was ignored by `assembly-motion-path`.
- Fix r1: SVG `text`/`tspan` draw as glyph outlines (`assembly-motion-svg` now uses
  `assembly-motion-text`); static `var()` resolves; `use` fan-out capped at 200 000 elements (frame
  error, not a hang the watchdog cannot stop); SVG images cap each side at 4096 px; SMIL syncbase
  begins (`a.end+0.5s`). Integrate review: XML nesting is pre-scanned (512 levels) and capped at
  1M nodes before roxmltree parses it (`DOMParser`, `svgAt`); syncbase chains stop after 256 steps
  per animation (fan-out was exponential); one SVG draw refuses past 2 GB of images (nested
  offscreen groups); `ctx.width/height` are read-only and `__appaHost` needs the engine's key.
- Gaps: filters, masks, clip paths, `<image>` are not drawn (warning); event-driven SMIL is an
  error (`<animateMotion>` works since 2026-11-19). Wiring `drawImage` to SVG `Image`s belongs to the canvas2d lane.

### code-layer-2d (ceiling/code-layer-2d)

- **Data (EC `crates/project/src/code.rs`):** `LayerSource::Code(Box<CodeLayer>)`, JSON
  `{"type": "Code", "code": "...", "controls_schema"?: {...}, "controls"?: {name: SceneControl}, "assets"?: "/abs/folder"}`
  (`type_name` "Code"). The motion engine never runs it; Assembly Pro Engine runs it as an embedded
  `Scene3d` (`compose3d::code_layer::scene_of`: comp size, comp rate, layer length
  `out_point - start_time`, the layer's `assets` folder or none; comp specs check a new folder
  against the approved import folders, like footage). No schema bump: an older build refuses the unknown
  layer type instead of dropping data.
- **Render bridge (contract addition):** `FootageSource::code_frame(&code::CodeRequest)` (default
  `None` = empty layer), `CodeRequest {comp, layer, code, time (layer time), comp_size, rate,
  duration, width, height}`, drawn comp-sized like a 3D Scene layer (`Renderer::code_source`,
  same sRGB-in conversion, a smaller host frame is stretched). FC `code_layer::code_frame` ->
  `assembly_render::scene3d::code_layer_frame` (same helpers, cache, breaker, `layer_key`;
  failure card "Code layer failed at 0:12"). Preview and export are the same call.
- **Commands:** EC `layer.newCode {code (<= 1 MB), why, name?, comp?}` (in `ALLOWED`; `decode` checks
  every code layer converts to a valid scene). FC `compose3d.addCodeLayer {item?, compPath?, code,
  why, name?}` -> `{item, layer, compPath}` (one Undo; loads the schema in the background),
  `code.setCode` (a code layer's `why` required again and replaced), `code.setControl`, `code.keyframe` (`item` + `layer` (+ `compPath`); the same
  checks as `scene3d.setControl` / `scene3d.keyframe`, which now also take `item` + `layer`).
  `SceneRef` / `layer::open` / `store` accept code layers, so they also work on **code 3D Scene
  layers** (closes the "controls of code 3D Scene layers" follow-up). Chat: all four are
  `change` rows + NATIVE_EDITS (outer action catalog not regenerated in this lane).
- **Controls schema:** a scene whose schema is unknown takes the one the helper reported
  (`code_layer::fill_schema`, called when a layer scene is opened), so a frame or the background
  load is enough; edits store it.
- **Inspect / Properties:** layer rows carry `code` (`{kind: code|scene3d, loaded, controls:
  {name: {spec, value, keys, animatable, ease}}, frame, frames, fps, failure, codeBytes}`; null for
  other layers and structured scenes). Properties > Controls (`graphics.prop.code.<name>`,
  `.stopwatch`, `.key`, `.failure`) edits them; Appearance is hidden for code layers. The motion
  timeline shows the Code icon.
- **Code-scene parts (closes the attach follow-up):** `attach::code_parts` lists a code scene's
  outline parts (meshes/groups/text, not cameras/lights), cached per script; the render bridge
  learns them after a code scene's first good frame (so the Attach menu / `parts` show them), and
  `compose3d.validate` asks the helper, so `attach-missing-part` now covers code scenes.
- **Tests:** EC `project::tests::code_layer_round_trips`, `render::code::tests`,
  `commands::compose3d::code::tests`; FC `compose3d::code_layer::tests` (round trip; real helper:
  2D layer over a solid with alpha, keyframed control moves pixels, deterministic across restart,
  draft size, failure card then recovery; commands end to end with export frame == Program frame
  on the code rows, setCode + undo, code 3D Scene layer keyframe; Three.js code-scene parts in
  the snapshot and validate). Real-helper tests skip when the helper isn't built.
- **V1 item 2 (2D code effects, 2026-11-15):** engine-first rule enforced: EC `layer.newCode`
  (and so `compose3d.addCodeLayer`) requires `why` (12+ characters: what the layers and effects
  can't do), stored as `CodeLayer.why` (omitted when empty; older files load), shown in the
  inspect `code` row and Properties ("Why code"). `code.guide` (`compose3d/code_effects.rs`,
  `guides/code.md`): tools-first table (which effects to try per kind of effect) and six tested
  examples in `crates/script-engine/clips/effects/` (particles, physics, glitch, data-series,
  audio-rings, epicycles). `code.audioToControl {item, layer, compPath?, control, clips?}`: keys a
  number control from the loudness of the audio under the graphic (one key per layer frame; the
  loudest frame = the control's max, 36 dB below it = min, fixed 0.85 per-frame release; one Undo).
  Failure cards (clips and layers) add a plain line by error kind ("Ask Chat to fix it", "took too
  long", "isn't allowed", "could not start", "engine stopped"). Numbers: `docs/code-effects.md`.
- **Known / skipped:** no toolbar button to add a code layer (command / Chat only); layer length
  ignores time stretch; the Properties keyframe lane shows no diamonds (stopwatch + key toggle
  only); a still export's semi-transparent graphic pixels are matted differently from the
  Program view (pre-existing, not code-layer specific); 2D drawing is the helper's current
  `getContext('2d')` (canvas2d lane widens it).

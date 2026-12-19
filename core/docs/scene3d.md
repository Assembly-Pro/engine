# 3D scene clips (Step 2 contracts)

A 3D scene is a Three.js script (see `crates/script-engine/CLIP-CONTRACT.md`) that becomes a
clip on the timeline, like a video clip. The script runs in V8 + WebGPU inside a separate helper
process, `appa-scene-helper` (`crates/script-engine`, its own Cargo workspace). The app never
links V8: it talks to the helper through `assembly-scene`. This page lists the contracts the
Step 2 lanes build on. Step 1 results: `spike-out/STEP1-REPORT.md`.

**V1 (2026-11-14): a 3D clip is sealed Three.js code.** Preview only, no inspector, no 3D editor;
the only way to change one is asking Chat (`scene3d.setCode`, `scene3d.setControl`), and there are
no 3D workflows or skills. Removed for V1, kept on the `archive/editable-3d-20261114` tag
in this repo and in the motion engine (editable 3D is V2): the Blender-like 3D editor
(`scene3d.obj.*`, `scene3d.key.*`, `scene3d.material.*`, `scene3d.light.set`, `scene3d.camera.set`,
`scene3d.view.*`, `scene3d.import.gltf`, `scene3d.convert`, `scene3d.validate`), structured
(editable-part) scenes, the Step 2 3D editing mode (`scene3d.openEditor`, `scene3d.setOverride`,
`scene3d.outline`, object keyframes), labels attached to 3D parts and compositions as material
textures (`docs/compose-3d.md`), the 3D composition guide and its example, and the Effect Controls
control fields of a 3D clip. Old projects still open: a structured scene is kept as data
(`SceneSource::Structured`, opaque JSON) and plays as the failure placeholder with the reason
`assembly_project::REMOVED_EDITABLE_3D`; a 3D Scene layer holding one does the same inside its
composition (tests `old_structured_scenes_are_kept_but_refused`,
`a_graphic_from_the_3d_editor_opens_with_a_placeholder`). Stored object overrides of code scenes
still apply when they render. Helper protocol 5 drops structured loads and edits.

## Crate `assembly-scene` (`crates/scene`, L1, pure Rust, serde + serde_json only)

Usable from `project`, `render`, `export`, `engine` and the UI. `project → scene` is an allowed
same-layer edge. `crates/script-engine` depends on it by path and re-exports it, so the helper and
the app share one copy of the protocol and data types.

Helper client (`assembly_scene::helper`, main types re-exported at the crate root):

| Item | What it does |
|---|---|
| `helper_exe() -> Result<PathBuf, SceneError>` | Finds the helper: `$APPA_SCENE_HELPER`, then next to the running executable, then (dev) `<target>/script-engine/{release,debug}/appa-scene-helper`, where `<target>` is `$CARGO_TARGET_DIR` or the repo `target/`, then the same under the `$CARGO_TARGET_DIR` the binary was built with (a CLI copied out of a dev or bench build still finds it), then the macOS bundle's `../Resources/` and `../MacOS/` next to the executable |
| `vendor_dir(helper: &Path) -> PathBuf` | three.js + appa helpers: `$APPA_SCENE_VENDOR`, then `vendor/` next to the helper, then `../Resources/scene-vendor` (macOS bundle), then `crates/script-engine/vendor` of the source tree it was built from (no env var needed for dev builds) |
| `HelperConfig { exe, frame_timeout, load_timeout }`, `HelperConfig::locate()` | `locate` uses `helper_exe` with 10 s per frame, 60 s per load |
| `SceneHelper::start(cfg)` | Starts one helper process. One request at a time (not thread-safe) |
| `.load(SceneLoad)` | Loads or replaces the scene and runs `setup`. Afterwards `.controls_schema() -> Option<&str>` holds the script's normalized controls (JSON name -> spec) |
| `.frame(n, w, h) -> Result<Frame, SceneError>` | Renders scene frame `n` |
| `.frame_with_controls(n, w, h, controls_json)` | Applies this frame's evaluated control values first. They stay in effect, so a keyframed clip sends them with every frame |
| `.set_overrides(Overrides)` | Validates the overrides and replaces them all. They survive a helper restart |
| `.outline(n) -> Result<SceneOutline, SceneError>` | Lists the objects, transforms, materials, lights, cameras and shot camera at frame `n` |
| `.stop()`, `.pid()`, `.last_engine_ms()`, `.helper_version()` | Diagnostics |
| `self_test() -> SelfTest` | Finds the helper, handshakes, checks `vendor/`, renders one 16x16 three.js WebGPU frame. Backs `scene3d.selfTest` |
| `PROTOCOL`, `VERSION`, `SUPPORTED` | Wire protocol number, build version, and whether this platform can run the helper (unix only today) |

- `Frame { width, height, rgba: Vec<u8> }` is straight-alpha sRGB RGBA8. The render pipeline uses
  `assembly_frame::VideoFrame::rgba8(f.width, f.height, f.rgba)`.
- `SceneLoad { script, assets_dir, vendor_dir, controls_json, fps: u32, duration_frames, seed,
  width, height, frame_limit_ms, setup_limit_ms, overrides: Option<Overrides>, videos: Vec<RawVideo> }`.
- `SceneError::{Script(msg), Helper(msg), Invalid(msg)}`:
  - `Script`: the script failed and the helper is still alive. Messages start with
    `failed at frame N: ...` or `failed during setup: ...`. This is the text for the "failed at 0:12"
    placeholder and for Chat.
  - `Helper`: the helper crashed, hung or is missing. It was stopped, and the next request starts a
    new one and reloads the scene.
  - `Invalid`: the request was bad, for example a size of 0 or more than 8192, or bad overrides.
- Wire protocol: JSON lines. Every started helper first gets `hello` and must answer
  `protocol == PROTOCOL` (plus its `version`); otherwise the client stops it and returns
  `SceneError::Helper("... does not match this app ...")`. Helpers older than the handshake are
  refused the same way. `Request` is one of `hello`, `load`, `frame {n,width,height,controls_json?}`,
  `set_overrides` or `outline {n}`. `Reply` has `error?`, `width`, `height`, `engine_ms`,
  `controls_schema?`, `outline?`, `protocol?` and `version?`. Frame pixels go through a shared frame file.
  Protocol 4 adds `controls_track {track}` (every frame's control values, for sequential replays)
  and progress lines `{"progress":k}` the helper writes before a reply while it replays frames; the
  client skips them and restarts its timeout at each, up to `MAX_PROGRESS_WAITS` (30) timeouts
  for the whole request. When you add a
  request or change a shape, change `helper.rs` and `src/bin/appa-scene-helper.rs` together
  and bump `PROTOCOL`.
- Data types (the JSON shapes are documented in `crates/script-engine/src/scene.rs`):
  - outline: `SceneOutline`, `SceneObject`, `ObjectKind`, `MaterialInfo`, `LightInfo`, `CameraInfo`;
  - overrides: `Overrides { overrides: Vec<Override> }`, `Override { id, property: Property,
    value?: Value, keys?: Vec<(u32, Value)>, ease: Ease }`, `Overrides::{from_json, validate, resolve}`.

Build the helper. The shared target dir and the `RUSTY_V8_ARCHIVE` cache are optional:

```sh
cd crates/script-engine
cargo build --release --bin appa-scene-helper --target-dir "$CARGO_TARGET_DIR/script-engine"
cargo test -p assembly-scene -- --ignored   # from the repo root: client -> helper -> frame
```

## Project model (`assembly-project`, `crates/project/src/scene3d.rs`)

`ItemKind::Scene3d(Box<Scene3d>)` is a project item, the scene's "media". Track items reference
it like footage. Project schema **v19** (a no-op migration) makes older builds refuse files that
contain scenes, instead of failing to parse them. Projects without scenes serialize as before.

```text
Scene3d {
  version: u32                  // SCENE3D_VERSION = 1; the struct's own shape version
  source: SceneSource           // File { path } | Embedded { code }   (JSON: {"file":{"path":..}} / {"embedded":{"code":..}})
  assets_dir: String            // the only folder the script may read; "" = none
  width, height: u32            // scene render size (1..=8192)
  rate: FrameRate
  duration_frames: u32          // ctx.durationFrames; ProjectItem::duration() = rate.tick_of(duration_frames)
  seed: u32
  controls_schema: Json         // last schema reported by the helper (null = unknown); omitted when null
  controls: BTreeMap<String, SceneControl>   // user-set values; unset = script default
  overrides: assembly_scene::Overrides      // from the removed 3D editing mode; still applied, no longer edited
}
SceneControl { value: Json, keys: Vec<(u32 /*scene frame*/, Json)>, ease: Ease /*linear|ease_in_out*/ }
```

- **Time:** scene keyframes, for both controls and overrides, are **scene frame indices**, exact
  at `rate`. Scene frame `n` is media time `rate.tick_of(n)`. Because they are media time, trims
  never move them. The Tick ↔ frame mapping happens at the timeline boundary.
- **Interpolation:** controls follow `CLIP-CONTRACT.md`. Number, color and point controls
  interpolate with `ease`. Toggle, choice and text controls hold their value.
- `Scene3d::check()` validates hostile input: version, size, rate, duration, key order and the
  overrides. Call it on every scene that comes from a file, a command or Chat.
- The helper takes `fps: u32` for now. Round `rate` when you build a `SceneLoad`
  (Step 1 limitation).

## Controls (controls lane)

- `Scene3d::check_control_value(name, &v)`, `control_spec`, `control_animatable`
  (`crates/project/src/scene3d_controls.rs`) check values against `controls_schema`.
- `Scene3d::control_at(name, frame)` evaluates one control (keys interpolated per the contract,
  None = unset). `Scene3d::controls_json_at(frame, at_load)` is the whole object for the helper:
  every schema control (user value or default), file controls only with `at_load`; `{}` while
  the schema is unknown (user values are held back: the helper refuses unknown names). **Render
  lane:** pass `controls_json_at(0, true)` as `SceneLoad::controls_json` and
  `frame_with_controls(n, w, h, &controls_json_at(n, false))` for every frame.
- `scene3d.setControl {item, name, value}` sets a constant and drops the control's keys (the
  stopwatch off); `value: null` resets to the script default. While `controls_schema` is null,
  `setControl` and control `keyframe` are refused ("not loaded yet"), so a wrong name from Chat
  can't fail the clip.
- **Learning the schema without Reload**: whoever loads a script files the helper's schema with
  `assembly_scene::status::report_schema(Scene3d::schema_key(), json)` (render after each load;
  `scene3d.add` and `scene3d.setCode` start a background probe). `Session::poll_persistence`
  writes it into every scene of that script whose schema is still null and prunes rejected
  values. Derived data: not an undo step and a clean project stays clean (`bump_view`).
- `scene3d.keyframe {item, control, frame, value?, remove?, ease?}` adds / replaces / removes the
  key at a scene frame (`value` defaults to the value there); removing the last key keeps its
  value as the constant. `ease` is per control.
- **Status line contract** (`assembly_scene::status`): whoever loads or renders a scene calls
  `status::report(item_id, Err(msg))` with the `SceneError::Script` message, or `Ok(())` after a
  good frame. The Effect Controls status line reads `status::failure(item_id)` and shows
  "Failed at <timecode>: <message>" (the scene frame mapped through the clip), else "Loaded · N
  controls", "Loading 3D scene…" while a reload job runs, or "Not loaded yet" while
  `controls_schema` is null. Its Reload button runs `scene3d.reload {item, wait: false}`.
- **The UI thread never waits on the helper.** From the app, `scene3d.reload` (File > Import 3D
  Scene, Reload, and Chat's reload through `assistant_execute`) and `scene3d.selfTest` (Help) run
  with `wait: false` (`menus::helper_runs_as_job`): a status-bar job
  ("Loading 3D scene…", cancellable) whose result `Session::poll_persistence` applies when it
  finishes (self-test answers in a toast); a job finishing after another project opened is dropped
  (project epoch), and a reload whose scene's script changed meanwhile (setCode, undo) is dropped
  (`schema_key`). Chat's reload is always `wait: false`, even if Chat passes `wait: true`.
  3D scene changes
  have no Chat preview card: `preview_command` runs nothing for `scene3d.*` and answers without
  frames, so Chat shows its plain confirm card ("Preview not available"). `scene3d.check {item}`
  validates a File script path (`Scene3d::check`, `chat_may_read`) before reading it, reads only
  regular files, and reads at most 512 KiB + 1 byte. Chat's `scene3d.check` runs on the
  assistant pump's worker thread on a captured session.
  Headless CLI/MCP calls default to `wait: true` (synchronous).
- UI: `crates/ui-egui/src/panels/scene3d_controls.rs`, a "3D Scene" section at the top of Effect
  Controls: the status line, Reload and "Ask Chat to change this 3D clip" (V1: no control fields).
  Automation ids `effectControls.scene3d`, `.status`, `.reload`, `.hint`. Double-clicking a 3D clip
  says the same in the status bar (no editor opens).

## Commands (`crates/engine/src/scene3d.rs`)

The ids, labels, menu paths and params are final; every command is implemented (Step 2
integration). The assistant kind of every command is in
`assistant_kinds.rs`. That file is generated in the Assembly Pro app repository
(`generate-action-tree.mjs`), so add the same rows to its RULES when you merge.

| Id | Label / menu | Params (summary) | Kind | Lane |
|---|---|---|---|---|
| `scene3d.add` | File ▸ New ▸ 3D Scene… | `name?, code? \| script? \| example?, assets?, width?, height?, fps?, frames? \| duration? (s), seed?, place?` → `{item, clip?}` | change | clip |
| `scene3d.import` | File ▸ Import 3D Scene… | `path` (a `.js` scene, a folder, or a `.glb`/`.gltf`/`.obj` model: embeds `script-engine/clips/model.js` with the file as its `model` control and its folder as assets; camera controls `orbit`, `elevation`, `distance`, `fov`; an `.obj` gets its `.mtl` materials as the glTF path's standard material: `Kd`/`map_Kd` colour, `d`/`Tr` opacity, `Ns` (and `Ks`, `illum`, `Pr`, `Pm`) roughness/metalness, `Ke`/`map_Ke` glow, `map_d` alpha, `norm`/`map_Kn` normal map, `map_Bump`/`bump` bump map (a normal map when the file is named like one); texture paths relative to the `.mtl`, backslashes as `/`, else the bare name next to it), `assets?, name?, width?, height?, fps?, frames? \| duration? (s), seed?, place?` → `{item, clip?, warnings?}` (an `.obj`'s missing `.mtl` or textures; it still imports) | change | clip |
| `scene3d.reload` | Clip ▸ Reload 3D Scene | `item?` → `{controls, reset}` | change | clip |
| `scene3d.setControl` | (none) | `item \| clip, name, value` | change | controls |
| `scene3d.keyframe` | (none) | `item \| clip, control, frame, value?, remove?, ease?` | change | controls |
| `scene3d.selfTest` | Help ▸ 3D Scene Self-Test | `{}` → `{ok, supported, helper?, version?, protocol, vendor?, gpu, engine_ms?, error?}` (a failed check is `ok: false`, not an error) | ask | packaging |

`clip` (a clip on the active sequence) stands for its scene item where the table says `item \| clip`: Chat targets 3D scenes by clip.

Clip lane behaviour (implemented):

- `add` / `import` only build the model; they never start the helper. `script`/`path` is a `.js`
  file or a folder holding exactly one; the default assets folder is the script's folder (as in
  `clip-check`). Paths are stored absolute and referenced in place, like footage (no copy).
  With no `code`/`script`, `add` embeds a bundled example (`flythrough`, the default, or `turntable`; no extruded text or logos in V1). Size, rate
  and length default to the active sequence and 5 s. `place: true` adds and places in one undo step.
- `reload` starts a helper, loads the script with default controls, stores `controls_schema`,
  then `Scene3d::prune_controls` drops values the new declarations reject (`reset` lists them).
  The File ▸ Import 3D Scene… dialog runs it right after importing.
- Paths (review finding 3): `add` and `check` are Chat-allowed, so their `script`/`assets` must
  resolve (canonical, no `..`) inside the approved import folders, the project's folder or the
  helper's bundled `vendor/assets`; `import` (a path the user picked) is not limited. Chat's reads
  of a project scene (`check` with `item`) need the scene's assets folder and script
  file inside those folders too (`scene3d::chat_may_read`). A `File` script must be a `.js`/`.mjs`
  outside the same denied folders (`Scene3d::check`). The background schema probe runs `check` first.
  `Scene3d::check` refuses a stored `assets_dir` that is relative, has `..`, or is `/`, a top-level
  folder, home or above, `~/Library`, a hidden home folder or a system folder; such a scene loads
  as damaged and `reload`/`scene_load`/render refuse it. Embedded code is written alone to
  `$TMPDIR/appa-scene3d-<hash>/scene.js` (`assembly_scene::embedded_script`), so the loader's
  "script's own folder" import root holds nothing else.
- Model side for the controls lane: `Scene3d::control_value` (validation against the schema,
  number clamping, shape-only while the schema is unknown), `set_control`, `key_control`.
- Opening a project toasts scenes that fail `Scene3d::check()`; they stay in the project.

## Preview and export (render lane, `crates/render/src/scene3d.rs`)

- `base_layer` draws a scene clip from `scene3d::frame(item, &Scene3d, media_time)`: scene frame
  `rate.frame_at(t)` (clamped to the clip), rendered at the scene's own size and decoded like a
  footage frame, so Motion, effects, opacity, blend modes and other tracks apply as usual.
- One helper per scene item, started on the first frame and reused. Load-relevant fields (and the
  script file's mtime) reload the scene; overrides changes go through `set_overrides`; each frame
  sends `Scene3d::controls_json_at(n, false)` (file controls only at load; a changed file control
  reloads). Script failures go to `assembly_scene::status::report` for the Effect Controls status line. A helper that crashes fast is restarted and the frame retried once.
  Breaker: backoff 1 s then 2 s, tripped at 3 failures ("keeps crashing") until Reload; good frames
  clear the count only 60 s past the backoff; each request re-reads it once it holds the helper.
  Helpers exit with the app (stdin EOF).
- Frame cache: (item, hash of the scene + script mtime, frame), 256 MB, cleared when full.
- Failure: the frame becomes a placeholder, "3D clip failed at m:ss" plus the script message
  (script errors are cached; helper errors are retried on the next frame). The UI frame server
  remembers frames rendered during a helper failure (`scene3d::transient_failures`) and drops
  them once any scene renders again (`scene3d::recoveries`), so Program does not keep the card.
- Hostile sizes: a project file's scene width/height outside 1..=8192 is clamped on read (serde),
  and the placeholder clamps too, so no frame is sized from an unchecked value. The placeholder is
  drawn at most 1920 on its long side (scaled up like a proxy frame).
- Export: `spawn_export` logs and toasts `scene3d::export_warnings` (invalid scene, missing script,
  no helper, last frame failed) as warnings; the export still runs.
- Tests (ignored, need the helper): `cargo test -p assembly-render --test scene3d -- --ignored`,
  `cargo test -p assembly-engine --test scene3d_export -- --ignored`.

## Chat and MCP (chat lane, `crates/engine/src/scene3d_chat.rs`)

| Id | Kind | Params | What it does |
|---|---|---|---|
| `scene3d.guide` | look | `template?` | The AI guide (`crates/engine/src/scene3d_guide.md`: the contract condensed, what works, the engine-first rule) and the templates `turntable`, `flythrough` (Step 1's `clips/`); with `template`, its code and, for the turntable, the assets folder |
| `scene3d.check` | look | `code? \| item? \| clip?, frame?, frames?, assets?` | Runs the script (or the clip's script, or a fix with the clip's settings) in a fresh helper at 256 px for the first, middle and last frame. Returns `ok`, the first `error` with its `frame` and `time`, the clip's script as `code` when no new code was given (so Chat can edit a working clip), the controls schema, and warnings for empty frames |
| `scene3d.setCode` | change | `item \| clip, code` | Saves a fixed script into the scene as embedded code (one Undo). Drops control values whose names no longer occur in the code; clears `controls_schema` until the next load |

Chat reaches them through the action tree (`do`); MCP through `command_run`. The system prompt
(`ui-egui/src/workflows_preview/assistant-prompt.js`) sends real 3D to `scene3d.guide` and flat graphics
to motion graphics. Audited lists: the looks are in `assistant_capabilities.rs` NATIVE_QUERIES, the edits
(`add`, `keyframe`, `reload`, `setCode`, `setControl`) in NATIVE_EDITS; `import` stays
"ask" (it reads an arbitrary path).

Generated tables: `assistant_kinds.rs` and `assistant-actions.js` were regenerated with
`apps/editor/scripts/generate-action-tree.mjs` (its RULES must not list the removed editor ids).

## Lane ownership

| Lane | Owns |
|---|---|
| clip | `scene3d.add` / `import` / `reload`, placing scene items on the timeline, double-click routing, the Project panel icon (`ui-egui/src/panels/project_views.rs`) |
| render | Program preview and export frames for `ItemKind::Scene3d` (`crates/render/src/lib.rs` returns `None` today; `preview.rs` cost estimate), one long-lived helper per session, the "failed at 0:12" placeholder, the export warning |
| controls | `scene3d.setControl` / `keyframe` for controls, the per-frame evaluation of `SceneControl` into `controls_json`, the inspector fields from `controls_schema` |
| chat | Chat writes and fixes clips against `CLIP-CONTRACT.md`, using `SceneError::Script` messages and `scene3d.add {code}` |
| packaging | Shipping `appa-scene-helper` and `vendor/` next to the app (`helper_exe` / `vendor_dir` lookup order), the helper build in CI |

## Packaging (macOS)

`packaging/macos/scene-helper.sh <App.app> [--skip-build]` builds the helper in release
(`$CARGO_TARGET_DIR/script-engine`), then puts it in the bundle and signs it:

- `Contents/MacOS/appa-scene-helper`, stripped (`strip -x`), next to the app executable, so
  `helper_exe` finds it.
- `Contents/Resources/scene-vendor/{three,appa,opentype}`. `Contents/MacOS` may hold only code,
  so `vendor_dir` also looks in `../Resources/scene-vendor`. `vendor/assets` (Step 1 test models) is
  not shipped.
- Signing: the helper is signed first with hardened runtime and
  `packaging/macos/scene-helper-entitlements.plist` (`com.apple.security.cs.allow-jit` only), then
  the bundle is resealed with `--preserve-metadata`. Ad-hoc (`MACOS_SIGN_IDENTITY` unset) works the
  same way. The JIT entitlement is required: a hardened-runtime helper without it fails during
  setup (checked 2026-11-11). The app's own entitlements stay empty.
- `packaging/macos/package.sh` calls it before signing. The Assembly Pro app scripts
  (`package-*.py` in the app repository) can call it on their finished bundle.
- Host architecture only (arm64 today). A universal app runs without 3D on Intel, and the
  self-test says why.

Bundle size, measured on 2026-11-11 by adding the helper to a copy of an Assembly Pro review
bundle (Unified Final Review.app, 2026-10-25): 231 MB before, 292 MB after (+61 MB). The helper is
56 MB stripped (75 MB unstripped) and `scene-vendor` is 4.8 MB.

Check it with Help ▸ 3D Scene Self-Test (`scene3d.selfTest`), or with
`APPA_SCENE_HELPER=<App>/Contents/MacOS/appa-scene-helper cargo test -p assembly-scene -- --ignored`.

### Windows (implemented, unverified)

`SUPPORTED` is true on Windows. The helper writes frames with seek + write on the shared frame
file (no Unix-only `FileExt`), and `packaging/windows/package.ps1` builds `appa-scene-helper.exe`
(x64) and puts it and `vendor\` next to `assembly-pro.exe` (MSI and portable zip). Nothing has
been compiled or run on Windows yet: the GPU path (wgpu DX12, the deno_webgpu fork, rusty_v8's
Windows archive) is the open check. A missing or failing helper is the normal placeholder path.
Status, cross-compile requirements and the first-run checklist: [`windows.md`](windows.md).

Shared files that need care: `crates/scene/src/helper.rs` + the helper binary (protocol),
`crates/project/src/scene3d.rs` (model; additive `serde(default)` fields only, otherwise bump
`SCENE3D_VERSION` + a format migration), `crates/engine/src/scene3d.rs`.

## Convert to Composition (compose-3d shorthand lane, `crates/engine/src/compose3d/shorthand.rs`)

A 3D scene clip is shorthand for "a composition with one 3D Scene layer" (`docs/compose-3d.md`).
Timeline 3D clips keep working unchanged; **Clip ▸ Convert to Composition**
(`compose3d.convertClip {clip?}`) swaps the clip's item for a motion graphic whose one composition
is the scene's own frame (size, rate, length) holding one comp-sized 3D Scene layer with the scene
document unchanged. The clip keeps its track, start, duration, in point, speed, Motion and
effects, so the picture is the same. One undo step; Undo is the way back (no reverse command:
a single-layer comp is not always still "just a scene"). The scene item stays in the bin.

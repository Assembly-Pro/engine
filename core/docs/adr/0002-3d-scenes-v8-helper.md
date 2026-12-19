# ADR 0002: 3D scenes are in scope; V8 / C++ only inside the scene helper process

- **Status:** accepted (2026-11-11/12, decided by the project owner; recorded 2026-11-12)
- **Reverses:** the 2026-11-10 product scope that left 3D out ("footage in, edited video out ... no
  3D"). Everything else in that scope stands.
- **Related:** [ADR 0001](0001-platform-ffi.md) (the one `unsafe` crate), [`docs/scene3d.md`](../scene3d.md)
  (contracts); the step reports (`docs/STEP2-REPORT.md`, `docs/STEP2-FIXES-REPORT.md`, `spike-out/STEP1-REPORT.md`) are in git history (removed 2026-11-25)

## Context

On 2026-11-10 the product scope dropped 3D. On 2026-11-11 the owner reversed that: 3D is important,
with real Three.js running natively in the motion engine, scene parts editable, and friendly to AI.
A 3D clip test (a narrated keyboard explainer built from five Three.js scenes) confirmed the quality
was worth it, and on 2026-11-12 the owner approved a Blender-shaped 3D editor on top.
**Update 2026-11-14 (V1 direction):** editable 3D is V2. The 3D editor, structured scenes and
labels attached to 3D parts were removed (code on the `archive/editable-3d-20261114` tag); 3D
clips stay as sealed Three.js code changed by asking Chat. The helper decision below is unchanged.

Three.js needs a JavaScript engine and WebGPU. The only practical engine is V8 (through `deno_core`,
with `deno_webgpu` on wgpu), which is C++ and links code we cannot hold to our rules (pure Rust,
`unsafe_code = "forbid"`, never-crash).

## Decision

1. **3D is in scope**: 3D scene clips (`ItemKind::Scene3d`, `scene3d.*` commands, Chat and MCP
   authoring) and, next, the 3D editor (`apps/editor/docs/3d-editor-plan-20261112.md` in the outer
   repo). Out of scope stays as the plan says: modeling, sculpting, rigging, physics, painting, node
   materials. No AI image or video generation either (unchanged).
2. **V8 / C++ is allowed in exactly one place: the helper process** `appa-scene-helper`, built from
   `crates/script-engine`. That crate is its own Cargo workspace (`exclude`d from the root one), so
   its dependencies (V8, `deno_*`, the `forks/deno_webgpu` fork, `libc`) never enter the app's
   dependency graph, `cargo xtask layers`, or the root lints.
3. **The app stays pure Rust.** It never links V8 and talks to the helper only through
   `assembly-scene` (`crates/scene`, L1: pure Rust, serde only): a versioned pipe protocol
   (`PROTOCOL`, handshake) with plain data in and RGBA frames out. Any new 3D feature that needs JS or
   C++ goes into the helper, never into a root-workspace crate.

## Containment (what keeps the exception safe)

- **A helper failure is never an app failure.** A crash, hang or missing helper is a
  `SceneError::Helper`: the client kills it, restarts it on the next request, retries a frame once,
  and a breaker (backoff 1 s, 2 s; tripped at 3 failures until Reload) stops a crash loop. Frames
  and loads have timeouts (10 s / 60 s; scripts also get their own per-frame and setup limits).
  A failed clip renders a "failed at 0:12" card; it never blocks playback or export of other clips.
- **Hostile input stays hostile.** The app validates everything it sends (script paths, assets
  folders inside approved roots for Chat, sizes, controls, overrides) and everything it receives
  (frame sizes against what it asked for, capped message sizes). The script sees only its assets
  folder and the vendored three.js; it has no network or file access beyond that.
- **Deterministic and exact.** The helper's clock is frozen per frame; the app sends whole frame
  numbers derived from `Tick` time, so renders and exports are reproducible.
- **Optional at runtime.** `SUPPORTED` / `scene3d.selfTest` report whether this machine can run the
  helper; without it, 3D clips show their failure card and everything else works.
- **Packaging** ships the helper and `vendor/` next to the app (`vendor_dir` lookup order in
  `docs/scene3d.md`).

## Consequences

- The "pure Rust in the product" rule now has two documented exceptions: OS media FFI in
  `crates/platform` (ADR 0001) and the scene helper process (this ADR).
- The helper crate is held to a lighter bar than the app (it began as a spike: no `catch_unwind`
  around V8, two `unsafe` calls to `getrusage` in the `spike` diagnostic binary). That is acceptable
  only because of the process boundary above; hardening it (catch_unwind around V8 calls, capped
  allocations) is follow-up work, not a reason to move code into the app.
- Builds need the separate `crates/script-engine` build (`--release`) and CI must test both
  workspaces.

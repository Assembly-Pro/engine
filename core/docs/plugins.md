# Effect plug-ins in the editing engine

The editing engine runs the motion engine's **effect plug-ins** (plug-in API v1; the ABI, manifest and
contract are in the motion repository's `docs/plugins.md`) on ordinary clips, adjustment layers and
motion graphics. Code: `crates/engine/src/plugins.rs` (install folder, commands, start-up loading),
`crates/project/src/effect/plugin.rs` (plug-ins as clip effect definitions), `crates/render/src/plugin_fx.rs`
(rendering). Tests: `crates/engine/src/plugins_tests.rs`.

## Install folder

`<data dir>/Plug-ins/` (macOS `~/Library/Application Support/Assembly Pro Engine/Plug-ins`, Windows
`%APPDATA%\Assembly Pro Engine\Plug-ins`, elsewhere `~/.local/share/assembly-pro-engine/Plug-ins`;
`ASSEMBLY_DATA_DIR` / `--data-dir` move it). The command line (`Backend::open`, before `--project` opens) and the
app (`main`) load every `.wasm` there once per process (`plugins::load_installed`). A file that fails to load is
reported by `plugins.list`, never fatal.

## Commands

| command | | command line |
|---|---|---|
| `plugins.list {}` | `{folder, api, plugins: [{id, name, category, version, author, description, file, loaded, params}], errors: [{file, error, fix}], missing, hint}`; `params` are the manifest's parameters as declared; `missing` = plug-in effects the open project uses that are not loaded | `assembly plugins` (plain text on stderr, JSON on stdout), `assembly plugins folder` |
| `plugins.install {path}` | checks the module without registering it (`assembly_motion_plugin::inspect_wasm`), copies it to `<folder>/<id>.wasm`, loads it; the same bytes again is a no-op, a new build of the same id replaces the file (a running process keeps the old one until it restarts); refuses a second file that brings an installed id | `assembly plugins install <file.wasm>` |
| `plugins.remove {plugin}` | deletes the file whose id, name or file name matches | `assembly plugins remove <id>` |

## On clips

A loaded plug-in is registered twice under the same id: as a motion effect (`effect.apply` in
`podcast.graphic.command`) and as a clip video effect in `Video Effects / Plug-ins / <category>`
(`effects.apply`, found by id or display name). Manifest parameters map to clip params: slider -> float (hard
range = min/max, slider range = sliderMin/sliderMax), angle, checkbox -> bool, popup -> choice, point -> point
(auto, resolved to the manifest's default fraction of the frame), colour -> colour. They keyframe and save like
any effect.

Rendering (`plugin_fx::apply`, CPU path; plug-in ids are never GPU effects, so the GPU export plan falls back to
the CPU for that layer): the working image (premultiplied linear light) is converted to premultiplied,
gamma-encoded RGBA (the plug-in contract, the same pixels a motion graphic layer gives), the plug-in runs with the
flattened parameters (points in buffer pixels), clip time in seconds and the preview scale, and the result is
decoded back. A plug-in error, trap or fuel exhaustion leaves the image unchanged.

A project that names a plug-in this machine doesn't have keeps the effect (it round-trips) and renders it as no
change; `effects.apply` with an unknown dotted id says it looks like a plug-in and how to install it.

## Sandbox

Unchanged from the motion engine: no imports at all (files, network, clock, WASI: refused at install), a fuel
budget per frame (50 M + 20 k per pixel instructions), at most 1 GiB of linear memory, deterministic floats. Tests:
`plugins_tests::the_sandbox_holds_on_clips` (WASI file / socket / clock imports refused, a 20 000-page memory
refused, a spinning plug-in leaves the clip unchanged) and the motion repository's
`crates/plugin/src/tests.rs`.

## Limits

- A process can't unload a plug-in; remove / update take effect at the next start.
- At most 64 plug-ins per process (the motion registry's slots).
- No web build support (the engine crate gates the runtime off on `wasm32`).
- Speed: plug-ins run in an interpreter (wasmi). A heavy per-pixel plug-in costs seconds per 1080p frame.

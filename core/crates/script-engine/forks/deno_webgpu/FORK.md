# deno_webgpu fork (APPA)

- **Upstream:** `deno_webgpu` 0.227.0 from crates.io, built from denoland/deno commit
  `fe7ed012d92c642fd8e5607ac5a45d517538b5c5`, path `ext/webgpu`.
- **License:** MIT, Copyright 2018-2026 the Deno authors (`LICENSE.md`, kept unchanged).
  Every upstream file keeps its copyright header.
- **Why:** upstream pins `wgpu-core =29.0.1`; the app is on wgpu 30.0.1. One wgpu version in the
  product, and a later shared-device/texture handoff, need the same version.

The pristine upstream copy is its own commit ("Vendor pristine deno_webgpu 0.227.0"), so
`git diff <that commit> -- crates/script-engine/forks/deno_webgpu` shows the whole fork.
Every changed line is marked with an `APPA fork` comment.

## Changes against upstream

| File | Change | Why |
|---|---|---|
| `Cargo.toml` | Rewritten as a standalone manifest (no `workspace = true`); `wgpu-core`/`wgpu-types` `=29.0.1` -> `=30.0.1`. Same features, same other deps. `Cargo.toml.orig`, `Cargo.lock`, cargo metadata files dropped. | Port. |
| `buffer.rs` | `mapAsync`: removed the fixed `tokio::time::sleep(10ms)` poll loop. Now: blocking `device_poll`, then `try_recv` the map result; `yield_now` only if it is not there yet. The `device_poll(..).unwrap()` became an error. | The sleep put a 10 ms floor under every readback (17.8 -> 2.8 ms/frame on the spike scene). |
| `lib.rs` | `RequestAdapterOptions.apply_limit_buckets: false`. | New wgpu 30 field; false keeps wgpu 29 behavior (real adapter limits). |
| `canvas.rs` | `SurfaceConfiguration.color_space: SurfaceColorSpace::Auto`. | New wgpu 30 field; Auto = wgpu 29 behavior. |
| `command_encoder.rs` | Render pass descriptor takes `depth_stencil_attachment` / `timestamp_writes` by value. | wgpu 30 signature. |
| `device.rs` | `createRenderBundleEncoder` uses `Global::device_create_render_bundle_encoder` (passes the device for full validation). Vertex buffer slots map `null` to `None` instead of an empty default layout. | wgpu 30: `RenderBundleEncoder::new` takes the device; `buffers` is `Vec<Option<_>>`. |
| `render_bundle.rs` | `finish` passes `&mut encoder`; `setVertexBuffer` passes `Some(id)`; `setIndexBuffer` result ignored like the `bundle_ffi` calls; `#![allow(deprecated)]` for `bundle_ffi`. | wgpu 30 signatures. `bundle_ffi` is deprecated but still works. |
| `render_pass.rs` | `setVertexBuffer` passes `Some(id)`. | wgpu 30 signature. |

## Updating

When deno moves to a newer wgpu, prefer re-vendoring the new upstream release as a fresh
pristine commit and re-applying only the changes still needed (most likely just the
`buffer.rs` sleep fix, unless upstream fixed it too).

## Known upstream issues left as-is

Upstream code still has `unwrap()`s that can panic (for example `GPURenderBundleEncoder.finish()`
called twice). They are upstream behavior, not part of the
port; fixing them is a separate hardening pass.

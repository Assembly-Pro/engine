# Effect plug-ins: use one, make your own

A plug-in is one `.wasm` file: a sandboxed WebAssembly effect (plug-in API v1). It can't read files, use the
network or the clock (a module that imports anything is refused), each frame has an instruction budget (a
runaway loop stops; the frame comes back unchanged) and at most 1 GiB of memory. Same input, same pixels, on
every machine.

## Use one

```sh
assembly plugins                                  # what is installed: id, name, params; broken files with the fix
assembly plugins install /abs/film_print.wasm     # check it, copy it into the Plug-ins folder as <id>.wasm, load it
assembly plugins remove <id or name>              # delete it (projects keep the effect; it renders unchanged)
assembly plugins folder                           # the install folder: <data dir>/Plug-ins
```

The folder is `~/Library/Application Support/Assembly Pro Engine/Plug-ins` on macOS (`%APPDATA%\Assembly Pro
Engine\Plug-ins` on Windows, `~/.local/share/assembly-pro-engine/Plug-ins` on Linux); `ASSEMBLY_DATA_DIR` or `--data-dir` move it. Every `.wasm` there loads each time
`assembly` (or the editor) starts. Installing a new build of the same id updates it.

A loaded plug-in is an ordinary clip effect. Its controls are the `params` ids `assembly plugins` prints:

```text
effects.apply clips=["$clip"] effect=pro.example.warm-tint
effects.setParam clip=$clip effect=pro.example.warm-tint param=warmth value=60
```

It also works in motion graphics (`effect.apply` inside `podcast.graphic.command`). An effect id with dots
that the engine doesn't know means a plug-in that isn't installed: the error says so; install it and rerun.
Render a still to check (`render --seconds S --out f.png`); never export a video to look at it.

## Make your own (copy, paste, build)

Needs Rust and its WebAssembly target once: `rustup target add wasm32-unknown-unknown`.

`warm-tint/Cargo.toml`:

```toml
[package]
name = "warm-tint"
version = "1.0.0"
edition = "2024"
publish = false

[workspace]

[lib]
crate-type = ["cdylib"]

[profile.release]
opt-level = "s"
lto = true
panic = "abort"
```

`warm-tint/src/lib.rs`:

```rust
//! Warm Tint: an example effect plug-in (plug-in API v1). Raises red and lowers blue by `warmth`.
use std::cell::RefCell;

/// The manifest: a stable reverse-domain id, the name and category people see, and the controls.
/// Parameters reach `ec_render` as f64s in this order (a colour is 4 values, a point 2).
const MANIFEST: &str = r#"{
  "api": 1,
  "id": "pro.example.warm-tint",
  "name": "Warm Tint",
  "category": "Color",
  "version": "1.0.0",
  "author": "You",
  "description": "Warms the picture: more red, less blue.",
  "params": [
    {"id": "warmth", "name": "Warmth", "type": "slider", "default": 30, "min": 0, "max": 100, "decimals": 0},
    {"id": "protect_highlights", "name": "Protect Highlights", "type": "checkbox", "default": true}
  ]
}"#;

thread_local! {
    static BUF: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

#[unsafe(no_mangle)]
pub extern "C" fn ec_api_version() -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn ec_manifest_ptr() -> i32 {
    MANIFEST.as_ptr() as i32
}

#[unsafe(no_mangle)]
pub extern "C" fn ec_manifest_len() -> i32 {
    MANIFEST.len() as i32
}

/// The host asks for one buffer per frame: the parameters, then the pixels.
#[unsafe(no_mangle)]
pub extern "C" fn ec_alloc(bytes: i32) -> i32 {
    BUF.with(|b| {
        let mut b = b.borrow_mut();
        let words = (bytes.max(0) as usize).div_ceil(8);
        if b.len() < words {
            b.resize(words, 0);
        }
        b.as_mut_ptr() as i32
    })
}

/// Pixels: premultiplied RGBA f32 (0-1), row-major, changed in place. Return 0 for success.
///
/// # Safety
/// The host passes pointers into the buffer `ec_alloc` returned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ec_render(pixels: i32, width: i32, height: i32, params: i32, nparams: i32, _time: f64, _scale: f64) -> i32 {
    if nparams < 2 || width <= 0 || height <= 0 {
        return 1;
    }
    let p = unsafe { std::slice::from_raw_parts(params as *const f64, nparams as usize) };
    let px = unsafe { std::slice::from_raw_parts_mut(pixels as *mut [f32; 4], (width * height) as usize) };
    let warmth = (p[0] / 100.0).clamp(0.0, 1.0) as f32 * 0.15;
    let protect = p[1] != 0.0;
    for c in px.iter_mut() {
        let a = c[3];
        if a <= 0.0 {
            continue;
        }
        let k = if protect { 1.0 - (c[0].max(c[1]).max(c[2]) / a).clamp(0.0, 1.0) * 0.5 } else { 1.0 };
        c[0] = (c[0] + warmth * k * a).min(a);
        c[2] = (c[2] - warmth * k * a).max(0.0);
    }
    0
}
```

Build, install, use, check:

```sh
cd warm-tint && cargo build --release --target wasm32-unknown-unknown
assembly plugins install "$PWD/target/wasm32-unknown-unknown/release/warm_tint.wasm"
assembly --save-as /abs/test.assembly run - <<'X'
file.newColorMatte color=#808080 seconds=2 as=m
file.newSequenceFromClip items=["$m.item"] as=s
effects.apply clips=["$s.clips[0]"] effect=pro.example.warm-tint
X
assembly --project /abs/test.assembly render --seconds 1 --out /abs/warm.png
```

Rules that keep a plug-in accepted:
- No imports: don't use files, the clock, threads, randomness from the system or `println!` (on
  `wasm32-unknown-unknown` plain Rust code without those needs no imports). For grain, hash the pixel position
  and `time`, so a frame always renders the same.
- Ids: letters, digits, `.`, `_`, `-`; `ec.` is reserved. Parameter ids: letters, digits, `_`. Slider
  `min <= default <= max`. At most 256 parameters; manifest at most 1 MB; file at most 64 MB.
- Pixel distances (blur radii, offsets) should scale with the frame: the buffer may be a smaller preview.
- Change the id when you change what an existing control means; keep it to update a plug-in in place.

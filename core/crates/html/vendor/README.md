# Vendored crates of the no-browser page renderer

Pinned copies, patched in small, marked places ("no-browser patch"), each upstreamable. The engine workspace excludes
this folder from its members; `anyrender_vello_cpu`, `anyrender_svg`, `parley` and `parley_engine` replace the crates.io packages of
the same version through the root `Cargo.toml` `[patch.crates-io]`.

| Folder | Upstream | Version | Licence | Patches |
|---|---|---|---|---|
| `blitz/` | DioxusLabs/blitz | aae6e816 (0.3.0-beta.6) | MIT OR Apache-2.0 | `blitz/PATCHES.md` |
| `anyrender_vello_cpu/` | DioxusLabs/anyrender (crates.io) | 0.19.0 | MIT OR Apache-2.0 | filter graphs it cannot draw are skipped (`src/filters.rs`) |
| `anyrender_svg/` | DioxusLabs/anyrender (crates.io) | 0.16.0 | MIT OR Apache-2.0 | SVG glow filters: the blur under a plain pass (`src/filter.rs` `glow_blur`, `src/render.rs`); a noise texture (feTurbulence) it cannot generate is left out instead of drawn as a plain fill |
| `parley_engine/` | linebender/parley (crates.io) | 0.13.0 | MIT OR Apache-2.0 | macOS Times / Helvetica / Courier get the browsers' 15 % taller ascent (`src/shape/shaped_text.rs`) |
| `parley/` | linebender/parley (crates.io) | 0.13.0 | MIT OR Apache-2.0 | no letter / word spacing after an inline object (`src/layout/spacing.rs`, `src/layout/data.rs`); `GlyphRun::text_range` (`src/layout/line.rs`); a `fontconfig-dlopen` feature passed through to fontique, so Linux loads libfontconfig at run time (`Cargo.toml`) |

Stylo (MPL-2.0) and the rest of the dependency tree come from crates.io unmodified.

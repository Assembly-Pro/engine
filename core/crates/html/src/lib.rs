//! No-browser page renderer (2026-12-02): records an agent's HTML / SVG motion graphic with no browser.
//! Blitz (Stylo + Taffy + Parley + Vello CPU) lays out and paints; Boa (Blitz's blitz-vibey-script) runs the page's
//! scripts. The page gets the engine's own capture init script (tools/capture/capture-page.js: virtual clock, seeded
//! Math.random, __capAdvance) and is seeked frame by frame exactly like tools/capture/capture.mjs does with the
//! browser; the native snapshot (snap.rs) writes the same `appa-capture-1` capture.json.
//!
//! [`record`] is the engine's entry: a page in, a capture folder out (capture.json, source.json, spec.json...), as
//! `node capture.mjs` + `node replay.mjs` write it; the JS steps are the capture tools' own files run in Boa
//! ([`tools`]), so there is no Node and no browser.
//! [`run`] is the renderer's command line (`appa-nobrowser`: stills at --times, --capture, --probe).

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

#[cfg(not(target_arch = "wasm32"))]
mod canvas;
#[cfg(not(target_arch = "wasm32"))]
mod page;
#[cfg(not(target_arch = "wasm32"))]
mod record;
#[cfg(not(target_arch = "wasm32"))]
mod snap;
#[cfg(not(target_arch = "wasm32"))]
pub mod tools;

#[cfg(not(target_arch = "wasm32"))]
pub use page::*;
#[cfg(not(target_arch = "wasm32"))]
pub use record::{NotRecorded, plan, record, record_source};

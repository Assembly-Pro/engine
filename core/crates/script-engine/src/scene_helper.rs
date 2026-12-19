//! Out-of-process scene rendering. The protocol and the client live in the app-side crate
//! `assembly-scene` (so the app never depends on this V8 workspace); re-exported here for the
//! helper binary and this crate's tests.

pub use assembly_scene::helper::*;

//! Golden-image tests for Assembly Pro Engine's renderer (test-only crate; the library is empty).
//!
//! `tests/golden.rs` builds small procedural projects (no media files), renders one frame of each
//! through the CPU reference compositor (`assembly-render`) and compares it with a committed PNG
//! in `goldens/` using `assembly_testkit::golden`. The same scenes are composited on the GPU
//! (`assembly-gpu`) when an adapter is available and compared with the CPU result.
//!
//! Regenerate references with `ASSEMBLY_BLESS=1 cargo test -p assembly-golden`.

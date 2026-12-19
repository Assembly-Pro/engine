//! The bundled font library (`assets/fonts/library`, rebuilt by its `build.py`): 47 openly licensed
//! families (48 with Inter; OFL-1.1 / Apache-2.0; see the `.attribution` sidecars) on top of the core fonts in
//! `fonts.rs`, plus the colour emoji face. Native builds only, so the web build stays small. Coverage fonts come
//! first: per-character fallback searches bundled faces in this order (`library_files.rs`).
//!
//! Stored deflated (`build.rs`: about half the size in the binary, the same font bytes) and inflated once, in
//! parallel, the first time a font is needed.

use std::sync::LazyLock;

#[cfg(not(target_arch = "wasm32"))]
static PACKED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/library.deflate"));
/// (start, end) of each file of `library_files.rs` in `PACKED`.
#[cfg(not(target_arch = "wasm32"))]
static INDEX: &[(usize, usize)] = &include!(concat!(env!("OUT_DIR"), "/library_index.rs"));
#[cfg(target_arch = "wasm32")]
static PACKED: &[u8] = &[];
#[cfg(target_arch = "wasm32")]
static INDEX: &[(usize, usize)] = &[];

/// Every packed file, inflated (an unreadable one is empty).
static ALL: LazyLock<Vec<&'static [u8]>> = LazyLock::new(|| {
    std::thread::scope(|s| {
        let jobs: Vec<_> = INDEX.iter().map(|&(a, b)| s.spawn(move || miniz_oxide::inflate::decompress_to_vec(&PACKED[a..b]).unwrap_or_default())).collect();
        jobs.into_iter().map(|j| &*j.join().unwrap_or_default().leak()).collect()
    })
});

/// The library faces' font files (empty on the web).
pub static LIBRARY: LazyLock<&'static [&'static [u8]]> = LazyLock::new(|| ALL.split_last().map_or(&[], |(_, l)| l));
/// The colour emoji font file (empty on the web).
pub static EMOJI: LazyLock<&'static [u8]> = LazyLock::new(|| ALL.last().copied().unwrap_or_default());

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    /// The packed fonts come back byte for byte: text looks exactly as with the files compiled in as they are.
    #[test]
    fn packed_fonts_inflate_to_the_asset_files() {
        let files: &[&str] = &include!("library_files.rs");
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
        let all: Vec<&[u8]> = super::LIBRARY.iter().copied().chain([*super::EMOJI]).collect();
        assert_eq!(all.len(), files.len());
        for (f, b) in files.iter().zip(all) {
            assert!(std::fs::read(dir.join(f)).unwrap() == b, "{f}");
        }
    }
}

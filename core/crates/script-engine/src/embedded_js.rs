//! Extension JS compiled into the binary.
//!
//! deno_core's `extension!` macro records each JS file as a build-machine path and reads it when the
//! runtime starts (it expects the embedder to build a snapshot). A helper copied to another Mac then
//! failed with "engine start failed: No such file or directory". `embed` swaps every such source
//! for the copy compiled in below, keyed by its `ext:` specifier. deno_web / deno_webidl JS is
//! vendored unmodified in `vendor/deno` (the crates are pinned with `=`; a test checks the copies
//! still match the crate sources on the build machine).

use std::borrow::Cow;
use std::sync::Arc;

use deno_core::{Extension, ExtensionFileSource};

macro_rules! files {
    ($($spec:literal => $path:literal),* $(,)?) => { &[$(($spec, include_str!($path))),*] };
}

static EMBEDDED: &[(&str, &str)] = files![
    "ext:deno_webidl/00_webidl.js" => "../vendor/deno/deno_webidl/00_webidl.js",
    "ext:deno_web/00_infra.js" => "../vendor/deno/deno_web/00_infra.js",
    "ext:deno_web/00_url.js" => "../vendor/deno/deno_web/00_url.js",
    "ext:deno_web/01_broadcast_channel.js" => "../vendor/deno/deno_web/01_broadcast_channel.js",
    "ext:deno_web/01_console.js" => "../vendor/deno/deno_web/01_console.js",
    "ext:deno_web/01_dom_exception.js" => "../vendor/deno/deno_web/01_dom_exception.js",
    "ext:deno_web/01_mimesniff.js" => "../vendor/deno/deno_web/01_mimesniff.js",
    "ext:deno_web/01_urlpattern.js" => "../vendor/deno/deno_web/01_urlpattern.js",
    "ext:deno_web/02_event.js" => "../vendor/deno/deno_web/02_event.js",
    "ext:deno_web/02_structured_clone.js" => "../vendor/deno/deno_web/02_structured_clone.js",
    "ext:deno_web/02_timers.js" => "../vendor/deno/deno_web/02_timers.js",
    "ext:deno_web/03_abort_signal.js" => "../vendor/deno/deno_web/03_abort_signal.js",
    "ext:deno_web/04_global_interfaces.js" => "../vendor/deno/deno_web/04_global_interfaces.js",
    "ext:deno_web/05_base64.js" => "../vendor/deno/deno_web/05_base64.js",
    "ext:deno_web/06_streams.js" => "../vendor/deno/deno_web/06_streams.js",
    "ext:deno_web/08_text_encoding.js" => "../vendor/deno/deno_web/08_text_encoding.js",
    "ext:deno_web/09_file.js" => "../vendor/deno/deno_web/09_file.js",
    "ext:deno_web/10_filereader.js" => "../vendor/deno/deno_web/10_filereader.js",
    "ext:deno_web/12_location.js" => "../vendor/deno/deno_web/12_location.js",
    "ext:deno_web/13_message_port.js" => "../vendor/deno/deno_web/13_message_port.js",
    "ext:deno_web/14_compression.js" => "../vendor/deno/deno_web/14_compression.js",
    "ext:deno_web/15_performance.js" => "../vendor/deno/deno_web/15_performance.js",
    "ext:deno_web/16_image_data.js" => "../vendor/deno/deno_web/16_image_data.js",
    "ext:deno_web/17_geometry.js" => "../vendor/deno/deno_web/17_geometry.js",
    "ext:deno_web/18_css_stylesheet.js" => "../vendor/deno/deno_web/18_css_stylesheet.js",
    "ext:deno_web/locks.js" => "../vendor/deno/deno_web/locks.js",
    "ext:deno_web/webtransport.js" => "../vendor/deno/deno_web/webtransport.js",
    "ext:deno_webgpu/00_init.js" => "../forks/deno_webgpu/00_init.js",
    "ext:deno_webgpu/01_webgpu.js" => "../forks/deno_webgpu/01_webgpu.js",
    "ext:appa_script/host.js" => "../js/host.js",
    "ext:appa_script/contract.js" => "../js/contract.js",
    "ext:appa_script/assets.js" => "../js/assets.js",
    "ext:appa_script/compat.js" => "../js/compat.js",
    "ext:appa_script/canvas2d.js" => "../js/canvas2d.js",
    "ext:appa_script/dom.js" => "../js/dom.js",
    "ext:appa_script/svg.js" => "../js/svg.js",
];

/// Replace every source deno_core would read from the build machine's disk with its embedded copy.
pub(crate) fn embed(mut exts: Vec<Extension>) -> Result<Vec<Extension>, String> {
    for ext in &mut exts {
        for files in [&mut ext.js_files, &mut ext.esm_files, &mut ext.lazy_loaded_esm_files, &mut ext.lazy_loaded_js_files] {
            let swapped = files
                .iter()
                .map(|f| {
                    if f.is_runtime_loadable() {
                        return Ok(f.clone());
                    }
                    let code = EMBEDDED.iter().find(|(s, _)| *s == f.specifier).map(|(_, c)| *c);
                    code.map(|c| ExtensionFileSource::new_computed(f.specifier, Arc::from(c)))
                        .ok_or_else(|| format!("engine start failed: {} is not embedded", f.specifier))
                })
                .collect::<Result<Vec<_>, String>>()?;
            *files = Cow::Owned(swapped);
        }
    }
    Ok(exts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_sources(exts: &[Extension]) -> Vec<&ExtensionFileSource> {
        exts.iter().flat_map(|e| [&e.js_files, &e.esm_files, &e.lazy_loaded_esm_files, &e.lazy_loaded_js_files]).flat_map(|f| f.iter()).collect()
    }

    #[test]
    fn engine_extensions_need_no_files_on_disk() {
        let exts = crate::extensions(std::env::temp_dir()).expect("extensions");
        let sources = all_sources(&exts);
        assert!(sources.len() >= EMBEDDED.len(), "every embedded file is used");
        let on_disk: Vec<_> = sources.iter().filter(|f| !f.is_runtime_loadable()).map(|f| f.specifier).collect();
        assert!(on_disk.is_empty(), "read from the build machine at startup: {on_disk:?}");
    }

    /// The vendored copies must be the pinned crates' files (checked where those sources exist).
    #[test]
    fn embedded_copies_match_the_crate_sources() {
        let raw = crate::raw_extensions(std::env::temp_dir());
        let mut checked = 0;
        for f in all_sources(&raw) {
            #[allow(deprecated, reason = "the build-machine path is what we compare against")]
            let deno_core::ExtensionFileSourceCode::LoadedFromFsDuringSnapshot(path) = &f.code else { continue };
            let Ok(original) = std::fs::read_to_string(path) else { continue };
            let embedded = EMBEDDED.iter().find(|(s, _)| *s == f.specifier).map(|(_, c)| *c);
            assert_eq!(embedded, Some(original.as_str()), "{} differs from {path}", f.specifier);
            checked += 1;
        }
        assert_eq!(checked, EMBEDDED.len());
    }
}

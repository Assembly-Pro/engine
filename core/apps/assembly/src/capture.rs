//! `replay`: capture an agent's animated page into a folder next to the project, then place it with
//! `podcast.graphic.replay`. A local HTML / SVG page is recorded by the engine's own renderer (no Node, no browser);
//! what it does not support goes to the bundled capture tools (`tools/capture`, Node + a headless browser).
//! Choosing and running them is the engine's (`assembly_engine::graphic_code::capture_page`), which Chat uses too.

use std::path::Path;

use crate::args::Args;

pub use assembly_engine::graphic_code::{new_capture_dir, tools_dir};

/// Record `page` into `dir` and replay it to native layers. `seq` is the size of the sequence the graphic goes
/// into, if there is one: without `--size` the page is recorded at it (a page that names its own size, such as a
/// Remotion composition or a HyperFrames root, keeps its own).
pub fn capture(a: &Args, page: &str, dir: &Path, name: &str, seq: Option<(u32, u32)>) -> Result<(), String> {
    let opts = capture_opts(a, name, seq);
    let out = assembly_engine::graphic_code::capture_page(page, dir, &opts).map_err(|e| {
        // the browser route is not set up: point at the one-step set-up of an installed engine
        match tools_dir().ok().and_then(|t| crate::doctor::setup_replay_line(&t).filter(|_| !t.join("node_modules/playwright").is_dir())) {
            Some(fix) if e.contains("need their packages") => format!("{}: {fix}", e.split(": run `npm install`").next().unwrap_or(&e)),
            _ => e,
        }
    })?;
    eprint!("{out}");
    Ok(())
}

/// capture.mjs options. It asks for --seconds itself (a Remotion composition knows its own length).
fn capture_opts(a: &Args, name: &str, seq: Option<(u32, u32)>) -> Vec<String> {
    let mut opts = vec!["--name".to_string(), name.into()];
    for k in ["--seconds", "--start", "--fps", "--size", "--control", "--unit", "--refs", "--composition"] {
        if let Some(v) = a.opt(k) {
            opts.extend([k.to_string(), v.to_string()]);
        }
    }
    if let (None, Some((w, h))) = (a.opt("--size"), seq) {
        opts.extend(["--default-size".to_string(), format!("{w}x{h}")]);
    }
    opts
}

/// The captured graphic's size and fps (capture.json `W`, `H`, `fps`): a Remotion composition's own, else the
/// --size / --fps the capture ran at.
pub fn captured_format(dir: &Path) -> Option<(u32, u32, f64)> {
    let text = std::fs::read_to_string(dir.join("capture.json")).ok()?;
    let c: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some((u32::try_from(c["W"].as_u64()?).ok()?, u32::try_from(c["H"].as_u64()?).ok()?, c["fps"].as_f64()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_folders_sit_next_to_the_project_and_never_reuse_one() {
        let root = std::env::temp_dir().join(format!("appa-cli-capture-{}", std::process::id()));
        let project = root.join("show.assembly");
        let first = new_capture_dir(&project, "Bar chart / v2");
        assert_eq!(first, root.join("captures/Bar chart _ v2"));
        std::fs::create_dir_all(&first).unwrap();
        assert_eq!(new_capture_dir(&project, "Bar chart / v2"), root.join("captures/Bar chart _ v2 2"));
        assert_eq!(new_capture_dir(&project, "///").file_name().unwrap(), "___");
        assert_eq!(new_capture_dir(&project, "  ").file_name().unwrap(), "capture");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn without_size_the_page_is_recorded_at_the_sequence_size() {
        let args = |v: &[&str]| crate::args::Args::parse(v.iter().map(|s| s.to_string()));
        let opts = capture_opts(&args(&["replay", "card/index.html", "--seconds", "10"]), "card", Some((1080, 1920)));
        assert!(opts.windows(2).any(|w| w == ["--default-size", "1080x1920"]), "{opts:?}");
        let opts = capture_opts(&args(&["replay", "card/index.html", "--size", "640x360"]), "card", Some((1080, 1920)));
        assert!(opts.windows(2).any(|w| w == ["--size", "640x360"]) && !opts.iter().any(|o| o == "--default-size"), "{opts:?}");
        assert!(!capture_opts(&args(&["replay", "x.html"]), "x", None).iter().any(|o| o == "--default-size"));
    }

    #[test]
    fn the_sequence_takes_the_captured_size_and_fps() {
        let dir = std::env::temp_dir().join(format!("appa-cli-format-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(captured_format(&dir), None);
        std::fs::write(dir.join("capture.json"), r#"{"format":"appa-capture-1","W":360,"H":640,"fps":25,"frames":[]}"#).unwrap();
        assert_eq!(captured_format(&dir), Some((360, 640, 25.0)));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_repo_tools_are_found_in_dev_builds() {
        if std::env::var_os("APPA_CAPTURE_TOOLS").is_none() {
            assert!(tools_dir().unwrap().join("replay.mjs").is_file());
        }
    }
}

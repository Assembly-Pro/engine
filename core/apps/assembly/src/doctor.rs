//! `doctor`: what this machine gives the engine: version, the GPU exports render on, the capture
//! tools for code graphics (Node, Playwright, its browser), optional tools (Python, ffmpeg). Only
//! looks; never installs anything. JSON on stdout, the same as plain text on stderr.

use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};

/// First line of `<exe> <args>` (stdout, else stderr) when it runs and succeeds.
fn first_line(exe: &str, args: &[&str], cwd: Option<&Path>) -> Result<String, String> {
    let mut c = Command::new(exe);
    c.args(args);
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    let out = c.output().map_err(|e| format!("{exe}: {e}"))?;
    let text = |b: &[u8]| String::from_utf8_lossy(b).lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string();
    let line = if out.stdout.is_empty() { text(&out.stderr) } else { text(&out.stdout) };
    if out.status.success() { Ok(line) } else { Err(text(&out.stderr)) }
}

/// Whether `python3` is macOS's stand-in for the developer tools: `/usr/bin/python3` first on PATH while
/// `xcode-select -p` finds no tools. Running it (even `--version`) opens the "install the command line developer
/// tools" dialog, so doctor does not (stranger test 12-18).
fn mac_python_stub() -> bool {
    if !cfg!(target_os = "macos") {
        return false;
    }
    let first = std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join("python3")).find(|f| f.is_file()));
    first.is_some_and(|f| f == Path::new("/usr/bin/python3")) && !Command::new("/usr/bin/xcode-select").arg("-p").output().is_ok_and(|o| o.status.success())
}

/// The one-step replay set-up that ships next to an installed engine (`install.sh --setup-replay` on
/// macOS, `install.ps1 -SetupReplay` on Windows: Node check, `npm ci`, browser download, doctor).
/// None in a source tree, where the npm commands are the fix.
pub fn setup_replay_line(tools: &Path) -> Option<String> {
    let dir = tools.parent()?;
    if cfg!(windows) {
        let ps = dir.join("install.ps1");
        ps.is_file().then(|| {
            format!("run `powershell -ExecutionPolicy Bypass -File \"{}\" -SetupReplay` once (installs the capture tools and their browser)", ps.display())
        })
    } else {
        let sh = dir.join("install.sh");
        sh.is_file().then(|| format!("run `{} --setup-replay` once (installs the capture tools and their browser)", sh.display()))
    }
}

/// Playwright starts its headless browser the way capture does, then closes it.
const LAUNCH: &str =
    "const { chromium } = await import('playwright'); const b = await chromium.launch({ timeout: 20000 }); console.log(b.version()); await b.close();";

pub fn report(version: &str) -> Value {
    let mut fixes: Vec<String> = Vec::new();
    let gpu = assembly_export::gpu::headless_adapter();
    let (gpu_json, exports) = match &gpu {
        Some((name, backend)) => (json!({"name": name, "backend": backend}), "gpu"),
        None => (Value::Null, "cpu"),
    };

    let node_exe = std::env::var("APPA_NODE").unwrap_or_else(|_| "node".into());
    let node = first_line(&node_exe, &["--version"], None).ok();
    let tools = crate::capture::tools_dir();
    let playwright = tools.as_ref().is_ok_and(|t| t.join("node_modules/playwright").is_dir());
    let browser = match (&tools, &node, playwright) {
        (Ok(t), Some(_), true) => first_line(&node_exe, &["--input-type=module", "-e", LAUNCH], Some(t)),
        _ => Err("not checked".into()),
    };
    // HTML / SVG pages replay with the engine's built-in renderer; the browser route is only for what it does not
    // support, so its set-up is an optional fix
    let only = "optional, only for pages with WebGL, video, iframes or canvas read-back, URLs and code projects";
    match &tools {
        Err(e) => fixes.push(format!("{only}: {e}")),
        Ok(t) if node.is_none() => fixes.push(format!("{only}: install Node.js (or set APPA_NODE); tools at {}", t.display())),
        Ok(t) if !playwright => fixes.push(format!("{only}: {}", setup_replay_line(t).unwrap_or_else(|| format!("run `npm install` in {}", t.display())))),
        Ok(t) if browser.is_err() => fixes.push(format!(
            "{only}: {}",
            setup_replay_line(t).unwrap_or_else(|| format!("run `npx playwright install chromium` in {} (the browser capture uses)", t.display()))
        )),
        Ok(_) => {}
    }
    let capture_ready = browser.is_ok();

    let python = if mac_python_stub() { None } else { first_line("python3", &["--version"], None).ok() };
    let ffmpeg = first_line("ffmpeg", &["-hide_banner", "-version"], None).ok().map(|l| l.split(" Copyright").next().unwrap_or("").to_string());
    let drawtext = ffmpeg.is_some()
        && Command::new("ffmpeg").args(["-hide_banner", "-filters"]).output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(" drawtext "));

    json!({
        "engine": version,
        "gpu": gpu_json,
        "renderer": {"exports": exports, "stills": "cpu"},
        "capture": {
            "pages": "built-in",
            "ready": capture_ready,
            "tools": tools.as_ref().ok().map(|t| t.display().to_string()),
            "node": node,
            "playwright": playwright,
            "browser": browser.ok(),
        },
        "optional": {"python": python, "ffmpeg": ffmpeg, "ffmpegDrawtext": drawtext},
        "fixes": fixes,
    })
}

/// The report as a few plain lines.
pub fn text(r: &Value) -> String {
    let s = |v: &Value| v.as_str().map(str::to_string);
    let mut out = vec![format!("engine    {}", r["engine"].as_str().unwrap_or("?"))];
    out.push(match s(&r["gpu"]["name"]) {
        Some(n) => format!(
            "gpu       {n} ({}): video exports render on it (ones with export effects, a LUT, HDR or alpha on the CPU); stills and image sequences on the CPU",
            r["gpu"]["backend"].as_str().unwrap_or("?")
        ),
        None => "gpu       none found: everything renders on the CPU (same pictures, slower)".into(),
    });
    let c = &r["capture"];
    out.push("capture   ready for HTML / SVG pages: built in, no Node or browser needed".into());
    out.push(if c["ready"] == true {
        format!(
            "browser   ready: Node {}, browser {} (pages with WebGL, video, iframes or canvas read-back; URLs; code projects)",
            c["node"].as_str().unwrap_or("?"),
            c["browser"].as_str().unwrap_or("?")
        )
    } else {
        "browser   not set up: only pages with WebGL, video, iframes or canvas read-back, URLs and code projects need it (see fix)".into()
    });
    let o = &r["optional"];
    let opt = |k: &str| s(&o[k]).unwrap_or_else(|| "not found".into());
    out.push(format!("python    {}", opt("python")));
    let dt = if o["ffmpeg"].is_string() && o["ffmpegDrawtext"] != true { " (no drawtext filter)" } else { "" };
    out.push(format!("ffmpeg    {}{dt}", opt("ffmpeg")));
    for f in r["fixes"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        out.push(format!("fix       {f}"));
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_has_every_part_and_reads_as_text() {
        let r = report("assembly 0.0.0 (test)");
        for k in ["engine", "gpu", "renderer", "capture", "optional", "fixes"] {
            assert!(r.get(k).is_some(), "{k} missing: {r}");
        }
        assert_eq!(r["renderer"]["exports"], if r["gpu"].is_null() { "cpu" } else { "gpu" });
        assert_eq!(r["capture"]["ready"], r["capture"]["browser"].is_string());
        let t = text(&r);
        assert!(t.starts_with("engine    assembly 0.0.0 (test)\ngpu "), "{t}");
        assert!(t.contains("\npython ") && t.contains("\nffmpeg "), "{t}");
        assert!(t.contains("\ncapture   ready for HTML / SVG pages") && t.contains("\nbrowser   "), "{t}");
        assert_eq!(r["capture"]["pages"], "built-in");
        assert!(r["fixes"].as_array().unwrap().iter().all(|f| r["capture"]["ready"] == true || f.as_str().unwrap().starts_with("optional")));
    }

    #[test]
    fn an_installed_engine_points_to_its_one_step_replay_setup() {
        let d = std::env::temp_dir().join(format!("assembly-doctor-setup-{}", std::process::id()));
        let tools = d.join("capture");
        std::fs::create_dir_all(&tools).unwrap();
        assert_eq!(setup_replay_line(&tools), None, "source tree: no set-up script, npm lines stay");
        let (script, flag) = if cfg!(windows) { ("install.ps1", "-SetupReplay") } else { ("install.sh", "--setup-replay") };
        std::fs::write(d.join(script), "").unwrap();
        let line = setup_replay_line(&tools).unwrap();
        assert!(line.contains(script) && line.contains(flag) && !line.contains("npm"), "{line}");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_missing_tool_is_none_not_a_failure() {
        assert!(first_line("appa-no-such-tool-here", &["--version"], None).is_err());
    }
}

//! Code-first graphics for Chat (2026-11-26): Chat's AI writes a graphic as code (an HTML page, a Node canvas or
//! SVG-per-frame module), `graphics.code.capture` keeps that code in the project folder and captures it ([`capture_page`]:
//! a page with the built-in renderer, anything else with the capture tools, `tools/capture`, docs/replay.md), and `podcast.graphic.replay` places the capture (or, with
//! `item`, swaps it into the graphic it was made from: same clip, time and position). `graphics.code.read` hands
//! Chat back the code of a graphic it made, so a follow-up ("slower", "another color") edits that code instead of
//! starting over.
//!
//! Editable before placing (chat-gundo, 2026-11-26): when the editor's converter is on disk ([`converter_dir`]),
//! the capture is also converted to editable layers right here (`node auto.mjs --capture <dir>`, at most
//! [`CONVERT_SECONDS`]), and the result names the converted spec (`editable`) or why it could not be converted
//! (`not_editable`). The replay of that capture with those fields places the editable graphic (or the playable
//! replay labelled "Not editable yet") in ONE undo step, marked converted, so the editor's converter watcher never
//! adds a second step that an Undo would take away and the watcher would put back.
//!
//! Capture takes seconds (the engine's own no-browser renderer for a page, assembly-html; the capture tools' headless
//! browser for what it does not support), so the app runs `graphics.code.capture` off the UI thread
//! (ui-egui assistant_commands.rs helper_read). It changes nothing in the project: it only writes files under the
//! project's folder (`graphics/<name>/` for the code, `captures/<name>/` for the capture, `captures/<name>/editable/`
//! for the conversion); every run gets new folders, so the code an Undo goes back to is still there.
use std::path::{Path, PathBuf};
use std::process::Command;

use assembly_project::ItemId;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, has_seq, str_p, u64_p};
use crate::{Result, Session};

pub const CAPTURE: &str = "graphics.code.capture";
pub const READ: &str = "graphics.code.read";
/// Largest piece of graphic code taken (bytes).
const CODE_LIMIT: usize = 512 * 1024;

/// The capture tools folder: `$APPA_CAPTURE_TOOLS`, then `capture/` next to this executable, then
/// `../Resources/capture` (macOS app bundle), then the repo's `tools/capture` (dev builds).
pub fn tools_dir() -> std::result::Result<PathBuf, String> {
    if let Some(p) = std::env::var_os("APPA_CAPTURE_TOOLS") {
        let p = PathBuf::from(p);
        return if p.join("capture.mjs").is_file() { Ok(p) } else { Err(format!("APPA_CAPTURE_TOOLS points at {}, which has no capture.mjs", p.display())) };
    }
    let mut tried = Vec::new();
    if let Some(dir) = std::env::current_exe().ok().as_deref().and_then(Path::parent) {
        tried.push(dir.join("capture"));
        tried.push(dir.join("../Resources/capture"));
    }
    if !crate::PUBLIC_BUILD {
        tried.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/capture"));
    }
    if let Some(p) = tried.iter().find(|p| p.join("capture.mjs").is_file()) {
        return Ok(p.clone());
    }
    let list = tried.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ");
    Err(format!("capture tools not found (set APPA_CAPTURE_TOOLS; looked in {list})"))
}

/// `name` made safe as a folder name (at most 80 characters; "capture" when nothing is left).
fn clean_name(name: &str) -> String {
    let clean: String = name.chars().map(|c| if c.is_alphanumeric() || " -_.".contains(c) { c } else { '_' }).take(80).collect();
    if clean.trim().is_empty() { "capture".to_string() } else { clean.trim().to_string() }
}

/// A folder under `base` that does not exist yet: `<name>`, else `<name> 2`, `<name> 3`, ...
fn fresh(base: &Path, name: &str) -> PathBuf {
    let clean = clean_name(name);
    (1..).map(|i| if i == 1 { base.join(&clean) } else { base.join(format!("{clean} {i}")) }).find(|p| !p.exists()).unwrap_or_else(|| base.join(clean))
}

/// A new folder for one capture: `<project folder>/captures/<name>` (`<name> 2`, ... when taken). Inside
/// the project's folder, so the engine accepts the still images a capture saves. The earlier captures of the same
/// name it supersedes are cleared at the project's next save, once nothing uses them ([`sweep_superseded_captures`]).
pub fn new_capture_dir(project: &Path, name: &str) -> PathBuf {
    let dir = fresh(&project.parent().unwrap_or(Path::new(".")).join("captures"), name);
    RECAPTURED.lock().unwrap_or_else(|e| e.into_inner()).push((dir.clone(), clean_name(name)));
    dir
}

/// Capture folders handed out in this process with their name, waiting for their project's next save.
static RECAPTURED: std::sync::Mutex<Vec<(PathBuf, String)>> = std::sync::Mutex::new(Vec::new());

/// After the project at `path` is saved (`saved`: the bytes written), the earlier captures of every page captured
/// again since (`<name>`, `<name> N` beside the new capture in this project's own `captures/` folder, made before it)
/// that nothing uses any more are deleted: a rebuild re-captures every page (~8 GB each on a canvas page) and the old
/// copies filled the disk twice (12-07/08 benches). Used = named in the saved project (any sequence, version or bin
/// item), in the items of an undo / redo step, or in another project file in the same folder. A project with a
/// version store (`.fcversions`, snapshots not cheap to read) is left alone, and only folders that hold a capture
/// (`capture.json` or a capture key) and are no link are removed. Returns the folders removed.
pub(crate) fn sweep_superseded_captures(s: &Session, path: &str, saved: &[u8]) -> Vec<PathBuf> {
    let project = Path::new(path);
    let Some(folder) = project.parent() else { return Vec::new() };
    let captures = folder.join("captures");
    let pending: Vec<(PathBuf, String)> = {
        let mut all = RECAPTURED.lock().unwrap_or_else(|e| e.into_inner());
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut *all).into_iter().partition(|(d, _)| d.parent() == Some(captures.as_path()));
        *all = rest;
        mine
    };
    if pending.is_empty() || crate::versions::is_branch_path(path) || Path::new(&format!("{path}.fcversions")).exists() {
        return Vec::new();
    }
    let born = |p: &Path| std::fs::symlink_metadata(p).ok().filter(|m| m.is_dir()).and_then(|m| m.created().or_else(|_| m.modified()).ok());
    // other project files in the folder (another edit may share this captures folder)
    let others: Vec<Vec<u8>> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.as_path() != project && p.extension().is_some_and(|x| x == "assembly"))
        .filter_map(|p| std::fs::read(p).ok())
        .collect();
    let history: Vec<&std::sync::Arc<assembly_project::Project>> = s.history.undo.iter().chain(&s.history.redo).map(|(_, p)| p).collect();
    // the capture folder names each project file mentions, found in one pass: a folder whose name none mentions is
    // looked for no further (searching a 500 MB project for every old folder took most of a rebuild's save)
    let (saved_names, others_names) = (capture_names(saved), others.iter().map(|b| capture_names(b)).collect::<Vec<_>>());
    let mut removed = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (dir, name) in pending {
        let Some(new_born) = born(&dir) else { continue };
        let Ok(entries) = std::fs::read_dir(&captures) else { continue };
        for old in entries.flatten().map(|e| e.path()) {
            let Some(n) = old.file_name().and_then(|n| n.to_str()) else { continue };
            let same =
                n == name || n.strip_prefix(&name).and_then(|r| r.strip_prefix(' ')).is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()));
            if !same || old == dir || !seen.insert(old.clone()) || born(&old).is_none_or(|b| b > new_born) {
                continue;
            }
            if !(old.join("capture.json").is_file() || old.join(CAPTURE_KEY).is_file()) {
                continue;
            }
            let forms: Vec<String> =
                [Some(old.clone()), std::fs::canonicalize(&old).ok()].into_iter().flatten().map(|p| p.to_string_lossy().into_owned()).collect();
            let named = |bytes: &[u8]| forms.iter().any(|f| names_folder(bytes, f));
            if (saved_names.contains(n.as_bytes()) && named(saved))
                || others.iter().zip(&others_names).any(|(b, names)| names.contains(n.as_bytes()) && named(b))
                || history.iter().any(|p| p.items.values().flat_map(|i| i.metadata.values()).any(|v| named(v.as_bytes())))
            {
                continue;
            }
            if std::fs::remove_dir_all(&old).is_ok() {
                removed.push(old);
            }
        }
    }
    removed
}

/// The folder names that follow a `captures/` (or `captures\\`, a Windows path in JSON) in `text`, up to a
/// separator or a quote: every capture folder `text` can name.
fn capture_names(text: &[u8]) -> std::collections::HashSet<&[u8]> {
    let mut out = std::collections::HashSet::new();
    let mut i = 0;
    while let Some(at) = find(&text[i..], b"captures") {
        let mut j = i + at + b"captures".len();
        i = j;
        match text.get(j) {
            Some(b'/') => j += 1,
            Some(b'\\') => j += if text.get(j + 1) == Some(&b'\\') { 2 } else { 1 },
            _ => continue,
        }
        let end = text[j..].iter().position(|c| matches!(c, b'/' | b'"' | b'\\' | b'\'')).map_or(text.len(), |e| j + e);
        out.insert(&text[j..end]);
    }
    out
}

/// Where `needle` first starts in `hay`: a scan for its first byte, then a compare.
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    let (first, rest) = needle.split_first()?;
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        i += hay[i..=hay.len() - needle.len()].iter().position(|c| c == first)?;
        if &hay[i + 1..i + needle.len()] == rest {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Whether `text` names the folder `dir` (the path followed by a separator, a quote or its end; never `<dir> 2`).
fn names_folder(text: &[u8], dir: &str) -> bool {
    let d = dir.as_bytes();
    if d.is_empty() || text.len() < d.len() {
        return false;
    }
    text.windows(d.len()).enumerate().any(|(i, w)| w == d && text.get(i + d.len()).is_none_or(|c| matches!(c, b'/' | b'"' | b'\\' | b'\'')))
}

/// Where Node is: `$APPA_NODE`, else `node` beside the app (`<exe dir>/node`, `../Resources/node` in a bundle), else
/// the first `node` on PATH plus the usual install places. An app opened from Finder or the Dock has only
/// `PATH=/usr/bin:/bin` (review M1), so Homebrew, /usr/local and nvm / Volta are looked in too. None found: `node`
/// (the run then fails with the plain "install Node.js" line).
pub fn node_exe() -> std::ffi::OsString {
    if let Some(p) = std::env::var_os("APPA_NODE") {
        return p;
    }
    find_node(std::env::var_os("PATH"), std::env::var_os("HOME").map(PathBuf::from))
}

fn find_node(path: Option<std::ffi::OsString>, home: Option<PathBuf>) -> std::ffi::OsString {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(exe_dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        dirs.push(exe_dir.join("../Resources"));
        dirs.push(exe_dir);
    }
    dirs.extend(path.map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default());
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    if let Some(home) = home {
        dirs.push(home.join(".volta/bin"));
        // nvm: the newest installed version
        let mut nvm: Vec<PathBuf> = std::fs::read_dir(home.join(".nvm/versions/node")).into_iter().flatten().flatten().map(|e| e.path().join("bin")).collect();
        nvm.sort();
        dirs.extend(nvm.into_iter().rev());
    }
    dirs.into_iter().map(|d| d.join("node")).find(|p| p.is_file()).map_or_else(|| "node".into(), PathBuf::into_os_string)
}

/// PATH for a Node child: the found Node's folder and the usual install places first (a Finder-launched app has
/// almost none), then the inherited PATH.
fn node_path(exe: &std::ffi::OsStr) -> std::ffi::OsString {
    let mut dirs: Vec<PathBuf> = Path::new(exe).parent().filter(|d| !d.as_os_str().is_empty()).map(Path::to_path_buf).into_iter().collect();
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    dirs.extend(std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default());
    std::env::join_paths(dirs).unwrap_or_default()
}

/// [`node_path`] for another module's Node child (the live-code tracer, code_trace.rs).
pub(crate) fn node_path_for(exe: &std::ffi::OsStr) -> std::ffi::OsString {
    node_path(exe)
}

/// Run one script of the capture tools with Node ([`node_exe`]). Returns its standard output.
pub fn node(tools: &Path, script: &str, args: &[String]) -> std::result::Result<String, String> {
    node_env(tools, script, args, &[])
}

/// [`node`] with extra environment variables.
pub fn node_env(tools: &Path, script: &str, args: &[String], env: &[(&str, String)]) -> std::result::Result<String, String> {
    let exe = node_exe();
    let out = Command::new(&exe)
        .env("PATH", node_path(&exe))
        .envs(env.iter().map(|(k, v)| (*k, v.as_str())))
        .arg(tools.join(script))
        .args(args)
        .output()
        .map_err(|e| format!("could not run node ({}): {e}; install Node.js or set APPA_NODE", exe.to_string_lossy()))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: String = err.chars().rev().take(800).collect::<Vec<_>>().into_iter().rev().collect();
        return Err(format!("{script} failed: {tail}"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Whether the built-in no-browser renderer may record pages (`APPA_NOBROWSER=0` turns it off: every page then goes
/// to the capture tools' browser route).
pub fn nobrowser_on() -> bool {
    std::env::var_os("APPA_NOBROWSER").is_none_or(|v| v != "0")
}

/// Record `page` into `dir` and replay it to native layers. `opts` are capture.mjs options (`--seconds`, `--size`,
/// ...). A local HTML / SVG page is recorded by the engine itself (assembly-html: no Node, no browser); a page it does
/// not support (WebGL, video, iframe, canvas read-back), a URL or a code project goes to the capture tools
/// (`node capture.mjs` then `node replay.mjs`, a headless browser), with the reason kept in the capture's flags.
///
/// A capture is a pure function of the page's folder, the options and the route that records it (virtual clock,
/// seeded `Math.random`), so the same page captured again with the same options (an agent's rebuild script replays
/// every page after one changed) takes the earlier capture's files instead of recording again ([`CAPTURE_KEY`] in each
/// capture folder; the key names the route and the renderer, see [`capture_key`]).
pub fn capture_page(page: &str, dir: &Path, opts: &[String]) -> std::result::Result<String, String> {
    reuse_or_record(page, dir, opts, |whole| capture_key(page, dir, opts, whole), record_page)
}

/// [`capture_page`] for a layout page (`page.place`): the built-in renderer only (its slots are empty boxes the
/// browser route does not record), with the same reuse rule, under a key of its own route (it never takes a
/// replay's capture, nor gives one).
#[cfg(not(target_arch = "wasm32"))]
pub fn capture_layout_page(page: &str, dir: &Path, opts: &[String]) -> std::result::Result<String, String> {
    let key = |whole| capture_key_for(page, dir, opts, None, "built-in renderer only: layout page", whole);
    reuse_or_record(page, dir, opts, key, |page, dir, opts| assembly_html::record(page, dir, opts).map_err(|e| e.why().to_string()))
}

/// An earlier capture with the same key (and unchanged loaded files), else `record` into `dir` and write the key.
/// `key(false)`: the page without its folder, for a capture that lists every local file the page read (the built-in
/// renderer's `loaded.json`): those files' hashes are its `deps`, so a page reuses its capture while the files *it*
/// loads are unchanged, whatever else changes beside it (crab bench 2026-12-17: 29 pages shared one folder, so editing
/// one scene's script captured all 29 again). `key(true)`: the page's whole folder hashed, for a capture with no such
/// list (the browser route), and for captures written before the list keyed them.
fn reuse_or_record(
    page: &str,
    dir: &Path,
    opts: &[String],
    key: impl Fn(bool) -> Option<String>,
    record: impl FnOnce(&str, &Path, &[String]) -> std::result::Result<String, String>,
) -> std::result::Result<String, String> {
    let light = key(false);
    if let Some(out) = light.as_deref().and_then(|k| reuse_capture(k, dir)) {
        return Ok(out);
    }
    let whole = key(true);
    if let Some(out) = whole.as_deref().and_then(|k| reuse_capture(k, dir)) {
        return Ok(out);
    }
    let before = files_under(dir);
    let out = record(page, dir, opts)?;
    let files: Vec<String> = files_under(dir).into_iter().filter(|f| !before.contains(f)).collect();
    // (the native 3D route reads its script and the helper its modules outside that list: keyed by the whole folder)
    let listed = dir.join(LOADED).is_file() && !files.iter().any(|f| f.starts_with("native3d_"));
    // what the page loaded, with each file's hash, checked again before this capture stands in for another: with the list,
    // every file (the page itself too); without it, only files outside the page folder (an image in `../img`, an absolute
    // path, a file: URL; bench episode: a thumbnail's image outside the page folder served a stale capture). A file that
    // can't be read leaves no key: the next replay records again.
    let Some(k) = (if listed { light } else { whole }) else { return Ok(out) };
    let Some(deps) = loaded_deps(page, dir, listed) else { return Ok(out) };
    let _ = std::fs::write(dir.join(CAPTURE_KEY), json!({"key": k, "files": files, "deps": deps, "out": out}).to_string());
    Ok(out)
}

/// [`capture_page`] without reuse: a three.js page goes to the 3D helper first ([`crate::page3d`]), any other page
/// to the built-in renderer; the browser route takes what they do not. A three.js page the helper did not draw
/// starts the output with one [`crate::page3d::FALLBACK`] line saying why.
fn record_page(page: &str, dir: &Path, opts: &[String]) -> std::result::Result<String, String> {
    // a missing local page says so (not what the browser route would need to run it)
    if !page.contains("://") && !Path::new(page).exists() {
        return Err(format!("page not found: {page}"));
    }
    #[cfg(not(target_arch = "wasm32"))]
    let native = match nobrowser_on().then(|| crate::page3d::record(page, dir, opts)) {
        Some(Ok(out)) => return Ok(out),
        Some(Err(crate::page3d::Native::Fallback(w))) => Some(w),
        Some(Err(crate::page3d::Native::NotThree)) | None => None,
    };
    #[cfg(not(target_arch = "wasm32"))]
    let why = match native.as_ref() {
        // a three.js page draws on WebGL, which the built-in renderer does not take
        Some(w) => Some(format!("native 3D: {w}")),
        None => match nobrowser_on().then(|| assembly_html::record(page, dir, opts)) {
            Some(Ok(out)) => return Ok(out),
            Some(Err(assembly_html::NotRecorded::NotAPage(_))) | None => None,
            // a script that never ends would hang the browser too
            Some(Err(e)) if e.why().contains(assembly_html::NEVER_FINISHES) => return Err(e.why().to_string()),
            Some(Err(e)) => Some(e.why().to_string()),
        },
    };
    #[cfg(target_arch = "wasm32")]
    let (native, why): (Option<String>, Option<String>) = (None, None);
    let tools = tools_dir().map_err(|e| with_reason(e, why.as_deref()))?;
    if !tools.join("node_modules/playwright").is_dir() {
        let fix = format!("the capture tools need their packages: run `npm install` in {}", tools.display());
        return Err(with_reason(fix, why.as_deref()));
    }
    let out = browser_capture(&tools, page, dir, opts, why.as_deref())?;
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(w) = native {
        return Ok(format!("{}{w}\n{out}", crate::page3d::FALLBACK));
    }
    #[cfg(target_arch = "wasm32")]
    let _ = native;
    Ok(out)
}

/// `msg` with the reason the built-in renderer gave up first, when it did.
pub fn with_reason(msg: String, why: Option<&str>) -> String {
    match why {
        Some(w) => format!("this page needs the browser route ({w}); {msg}"),
        None => msg,
    }
}

/// The capture tools' browser route: capture.mjs then replay.mjs, with Node. `why`: the built-in renderer already
/// tried and gave up (kept in the capture's flags).
pub fn browser_capture(tools: &Path, page: &str, dir: &Path, opts: &[String], why: Option<&str>) -> std::result::Result<String, String> {
    let mut args = vec![page.to_string(), dir.to_string_lossy().into_owned()];
    args.extend(opts.iter().cloned());
    let mut env: Vec<(&str, String)> = vec![];
    if let Some(w) = why {
        env.push(("APPA_NOBROWSER", "0".into()));
        env.push(("APPA_NOBROWSER_WHY", w.to_string()));
    }
    let mut out = node_env(tools, "capture.mjs", &args, &env)?;
    out.push_str(&node(tools, "replay.mjs", &[dir.to_string_lossy().into_owned()])?);
    Ok(out)
}

/// In a capture folder: what it was captured from (`key`), the files the capture wrote (`files`), the files the page
/// loaded from outside its folder with their sha256 (`deps`) and what the tools printed (`out`), so an identical capture
/// can take them over.
pub const CAPTURE_KEY: &str = ".capture-key.json";

/// In a capture folder: the local files the built-in renderer loaded (`assembly_html::LOADED`).
const LOADED: &str = "loaded.json";

/// Largest page folder hashed for reuse (files, bytes); a bigger one is captured every time.
const KEY_FILES: usize = 4000;
const KEY_BYTES: u64 = 1 << 30;

/// Every file under `dir` (relative paths with `/`, sorted), skipping `node_modules`; empty when `dir` is missing.
fn files_under(dir: &Path) -> Vec<String> {
    let mut out = vec![];
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() {
                if e.file_name() != "node_modules" && out.len() <= KEY_FILES {
                    todo.push(p);
                }
            } else if let Ok(rel) = p.strip_prefix(dir) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    out.sort();
    out
}

/// What a capture of `page` into `dir` with `opts` depends on, as a sha256 ([`capture_key_for`]): the route that
/// records it (the built-in renderer on or off: `APPA_NOBROWSER`) and, when they are on disk, the capture tools'
/// own files (the browser route). None: a URL, a folder too big to hash, or a page folder holding the captures.
fn capture_key(page: &str, dir: &Path, opts: &[String], whole: bool) -> Option<String> {
    // the 3D helper's presence decides which route records a three.js page
    let route = if cfg!(not(target_arch = "wasm32")) && nobrowser_on() {
        if assembly_scene::helper_exe().is_ok() { "built-in renderer, native 3D, browser fallback" } else { "built-in renderer, browser fallback" }
    } else {
        "browser"
    };
    capture_key_for(page, dir, opts, tools_dir().ok().as_deref(), route, whole)
}

/// [`capture_key`] for a given capture tools folder and route: the page's path, the options, `route`, this engine
/// binary (which holds the built-in renderer and its copy of the capture tools' code), the capture tools' own files
/// and, when `whole`, every file in the page's folder (the folder is what the capture serves; `node_modules` aside).
/// Not `whole`: the files the page loaded are checked by their hashes instead (the capture key's `deps`).
fn capture_key_for(page: &str, dir: &Path, opts: &[String], tools: Option<&Path>, route: &str, whole: bool) -> Option<String> {
    use sha2::{Digest, Sha256};
    if page.contains("://") {
        return None;
    }
    let path = Path::new(page);
    let folder = if path.is_dir() { path.to_path_buf() } else { path.parent()?.to_path_buf() };
    let captures = dir.parent()?;
    if captures.starts_with(&folder) {
        return None;
    }
    let mut h = Sha256::new();
    let exe = std::env::current_exe().ok().and_then(|e| std::fs::metadata(e).ok()).map(|m| (m.len(), m.modified().ok()));
    // "deps": keys written before captures recorded the files their page loaded never match (their reuse can't be checked)
    h.update(format!("{page}\n{opts:?}\n{exe:?}\nroute: {route}\ndeps\n").as_bytes());
    if !whole {
        h.update(b"loaded files\n");
    }
    if let Some(tools) = tools {
        for f in files_under(tools).iter().filter(|f| !f.contains('/') && (f.ends_with(".mjs") || f.ends_with(".js") || f.ends_with(".json"))) {
            h.update(f.as_bytes());
            h.update(std::fs::read(tools.join(f)).ok()?);
        }
    }
    let files = if whole { files_under(&folder) } else { vec![] };
    if files.len() > KEY_FILES {
        return None;
    }
    let mut bytes = 0u64;
    for f in &files {
        let full = folder.join(f);
        bytes = bytes.saturating_add(std::fs::metadata(&full).ok()?.len());
        if bytes > KEY_BYTES {
            return None;
        }
        h.update(f.as_bytes());
        h.update([0]);
        h.update(std::fs::read(&full).ok()?);
    }
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn sha256_file(path: &Path) -> Option<String> {
    use sha2::{Digest, Sha256};
    if !path.exists() {
        // a file the page asked for that was not there (it may be made later): reuse only while it is still missing
        return Some(MISSING.to_string());
    }
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > KEY_BYTES {
        return None;
    }
    Some(Sha256::digest(std::fs::read(path).ok()?).iter().map(|b| format!("{b:02x}")).collect())
}

/// A [`loaded_deps`] file that was not there.
const MISSING: &str = "missing";

/// The files the page loaded while recording into `dir` (the built-in renderer's `loaded.json` list), each with its
/// sha256: `{path: sha}`. `all`: every one of them and the page itself (the key leaves the folder out); else only those
/// outside the page's folder (that folder is in the key already). None when one can't be read or there are too many
/// (no reuse then).
fn loaded_deps(page: &str, dir: &Path, all: bool) -> Option<serde_json::Map<String, Value>> {
    let path = Path::new(page);
    let folder = if path.is_dir() { path.to_path_buf() } else { path.parent()?.to_path_buf() };
    let folder = std::fs::canonicalize(&folder).unwrap_or(folder);
    let list: Vec<String> = std::fs::read(dir.join(LOADED)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if list.len() > KEY_FILES {
        return None;
    }
    let mut deps = serde_json::Map::new();
    if all && path.is_file() {
        let p = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        deps.insert(p.to_string_lossy().into_owned(), json!(sha256_file(&p)?));
    }
    for f in list {
        let p = Path::new(&f);
        let real = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        if real.starts_with(dir) || (!all && real.starts_with(&folder)) {
            continue;
        }
        deps.insert(f.clone(), json!(sha256_file(p)?));
    }
    Some(deps)
}

/// Whether every file of a capture's `deps` still has the hash it had then (none listed: nothing to check; keys written
/// before `deps` existed never match, see [`capture_key_for`]).
fn deps_unchanged(deps: &Value) -> bool {
    deps.is_null() || deps.as_object().is_some_and(|m| m.iter().all(|(f, sha)| sha.as_str().is_some_and(|h| sha256_file(Path::new(f)).as_deref() == Some(h))))
}

/// Fill `dir` (a new folder) from an earlier capture next to it with the same `key`: its own files, cloned where the
/// disk can, with the earlier folder's path in its JSON files changed to `dir` (a capture names its frames by
/// absolute path). Returns what the tools printed then; None (and nothing left behind) when there is no such
/// capture, a file of it is gone, or a reference to the earlier folder would remain.
fn reuse_capture(key: &str, dir: &Path) -> Option<String> {
    if dir.exists() {
        return None;
    }
    let captures = dir.parent()?;
    for e in std::fs::read_dir(captures).ok()?.flatten() {
        let from = e.path();
        let Some(k) = std::fs::read(from.join(CAPTURE_KEY)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { continue };
        let files: Vec<&str> = k["files"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        if k["key"] != key || files.is_empty() || !files.iter().all(|f| !f.contains("..") && from.join(f).is_file()) || !deps_unchanged(&k["deps"]) {
            continue;
        }
        if copy_capture(&from, dir, &files).is_some() {
            let _ = std::fs::copy(from.join(CAPTURE_KEY), dir.join(CAPTURE_KEY));
            let note = json!({"reused": from.file_name().map(|n| n.to_string_lossy().into_owned()), "note": "same page files, options and route as that capture: its frames are reused, nothing recorded again"});
            return Some(format!("{note}\n{}", k["out"].as_str().unwrap_or_default()));
        }
        let _ = std::fs::remove_dir_all(dir);
    }
    None
}

/// `files` of capture folder `from` into the new folder `to`, JSON files with `from`'s path (as given and as the
/// disk resolves it) made `to`'s. None when a copy fails or a JSON file would still name `from` in any form.
fn copy_capture(from: &Path, to: &Path, files: &[&str]) -> Option<()> {
    let real = |p: &Path| Some(std::fs::canonicalize(p.parent()?).ok()?.join(p.file_name()?));
    let mut moves: Vec<(String, String)> = vec![(from.to_string_lossy().into_owned(), to.to_string_lossy().into_owned())];
    if let (Some(a), Some(b)) = (real(from), real(to)) {
        moves.push((a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned()));
    }
    // as JSON writes them (a Windows path's backslashes are escaped); the longer form first, each once
    let js = |x: &str| json!(x).to_string().trim_matches('"').to_string();
    let mut moves: Vec<(String, String)> = moves.iter().map(|(a, b)| (js(a), js(b))).collect();
    moves.sort_by_key(|m| std::cmp::Reverse(m.0.len()));
    moves.dedup();
    // a whole folder path only: followed by a separator or the string's end ("<old>" also starts "<old> 2")
    let ends = ["/", "\\\\", "\""];
    // `from` named in any absolute form: ".../captures/<name>" then a separator or the string's end
    let name = js(&from.file_name()?.to_string_lossy());
    let left: Vec<String> = ["/", "\\\\"].iter().flat_map(|sep| ends.map(|end| format!("captures{sep}{name}{end}"))).collect();
    for f in files {
        let (src, dst) = (from.join(f), to.join(f));
        std::fs::create_dir_all(dst.parent()?).ok()?;
        if f.ends_with(".json") {
            let mut text = std::fs::read_to_string(&src).ok()?;
            for (a, b) in &moves {
                for end in ends {
                    text = text.replace(&format!("{a}{end}"), &format!("{b}{end}"));
                }
            }
            if left.iter().any(|l| text.contains(l.as_str())) {
                return None;
            }
            std::fs::write(&dst, text).ok()?;
        } else {
            std::fs::copy(&src, &dst).ok()?;
        }
    }
    Some(())
}

/// Longest the converter may take on one capture (seconds); past it the graphic is placed as its replay.
pub const CONVERT_SECONDS: u64 = 120;

/// The editor's converter folder (the one holding `auto.mjs`): `$APPA_CONVERTER`, then `converter/` next to this
/// executable, then `../Resources/converter` (macOS app bundle), then the editor's own `apps/editor/converter`
/// when this engine is the editor's vendored copy (`apps/editor/vendor/filmcraft`). None: no converter here, the
/// graphic is placed as its replay (and an editor watcher, if one runs, converts it later).
pub fn converter_dir() -> Option<PathBuf> {
    let ok = |p: &Path| p.join("auto.mjs").is_file();
    if let Some(p) = std::env::var_os("APPA_CONVERTER") {
        return Some(PathBuf::from(p)).filter(|p| ok(p));
    }
    let mut tried = Vec::new();
    if let Some(dir) = std::env::current_exe().ok().as_deref().and_then(Path::parent) {
        tried.push(dir.join("converter"));
        tried.push(dir.join("../Resources/converter"));
    }
    if !crate::PUBLIC_BUILD {
        tried.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../converter"));
    }
    tried.into_iter().find(|p| ok(p))
}

/// What the converter made of one capture folder.
#[derive(Debug, PartialEq)]
pub enum Converted {
    /// The editable spec (`<capture>/editable/spec.json`) and how many layers a person can edit in it.
    Editable(PathBuf, u64),
    /// The converter ran and could not make it editable: why (short).
    NotEditable(String),
}

/// Convert capture folder `dir` with the converter in `conv` (`node auto.mjs --capture <dir> --name <name>`; its
/// last output line is `{"spec": path, "layers": n}` or `{"error": why}`). Stops it after `limit`.
pub fn convert_capture(conv: &Path, dir: &Path, name: &str, limit: std::time::Duration) -> Converted {
    let exe = node_exe();
    let (out_path, log_path) = (dir.join("convert-out.json"), dir.join("convert.log"));
    let files = std::fs::File::create(&out_path).and_then(|o| std::fs::File::create(&log_path).map(|l| (o, l)));
    let (out, log) = match files {
        Ok(f) => f,
        Err(e) => return Converted::NotEditable(format!("could not write in {}: {e}", dir.display())),
    };
    let child = Command::new(&exe)
        .env("PATH", node_path(&exe))
        .arg(conv.join("auto.mjs"))
        .arg("--capture")
        .arg(dir)
        .arg("--name")
        .arg(name)
        .stdin(std::process::Stdio::null())
        .stdout(out)
        .stderr(log)
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return Converted::NotEditable(format!("could not run node ({}): {e}", exe.to_string_lossy())),
    };
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < limit => std::thread::sleep(std::time::Duration::from_millis(100)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Converted::NotEditable(format!("the conversion took longer than {} s", limit.as_secs()));
            }
            Err(e) => return Converted::NotEditable(format!("the converter stopped: {e}")),
        }
    };
    let text = std::fs::read_to_string(&out_path).unwrap_or_default();
    let last: Value = text.lines().rev().find_map(|l| serde_json::from_str(l).ok()).unwrap_or(Value::Null);
    if let (Some(spec), true) = (last["spec"].as_str(), status.success()) {
        let layers = last["layers"].as_u64().unwrap_or(0);
        if layers > 0 && Path::new(spec).is_file() {
            return Converted::Editable(PathBuf::from(spec), layers);
        }
    }
    let why = last["error"].as_str().map(str::to_string).unwrap_or_else(|| {
        // a thrown error's own line ("Error: ..."), not the stack under it; else the end of the log
        let err = std::fs::read_to_string(&log_path).unwrap_or_default();
        let line = err.lines().rev().find(|l| l.contains("Error")).map(|l| l.trim().to_string());
        let tail = line.unwrap_or_else(|| err.trim().chars().rev().take(200).collect::<Vec<_>>().into_iter().rev().collect());
        if tail.is_empty() { format!("the converter gave no result ({status})") } else { tail }
    });
    Converted::NotEditable(why.chars().take(300).collect())
}

/// The graphic item a call names: `item`, or the item of clip `clip` in the open sequence.
fn item_of(s: &Session, p: &Value, cmd: &str) -> Result<Option<ItemId>> {
    if let Some(item) = u64_p(p, "item") {
        return Ok(Some(ItemId(item)));
    }
    let Some(clip) = u64_p(p, "clip") else { return Ok(None) };
    let seq = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    let c = seq
        .video_tracks
        .iter()
        .flat_map(|t| &t.items)
        .find(|c| c.id.0 == clip)
        .ok_or_else(|| bad(cmd, format!("clip {clip} is not a video clip in the open sequence")))?;
    Ok(Some(c.item))
}

/// What a captured graphic was made from: its item's capture folder and code file, and the capture's size, rate
/// and length (capture.json).
struct Made {
    item: ItemId,
    name: String,
    dir: PathBuf,
    source: PathBuf,
    size: (u32, u32),
    fps: f64,
    seconds: f64,
}

fn made(s: &Session, item: ItemId, cmd: &str) -> Result<Made> {
    let it = s.project.item(item).ok_or_else(|| bad(cmd, "no such item"))?;
    let meta = |k: &str| it.metadata.get(k).filter(|v| !v.is_empty()).cloned();
    let dir =
        meta(crate::podcast_replay::META_DIR).ok_or_else(|| bad(cmd, format!("\"{}\" was not made from code, so there is no code to change", it.name)))?;
    let source = meta("capture.source").ok_or_else(|| bad(cmd, format!("\"{}\" has no code file on record", it.name)))?;
    let cap: Value = std::fs::read_to_string(Path::new(&dir).join("capture.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .ok_or_else(|| bad(cmd, format!("the capture folder {dir} is missing or unreadable")))?;
    let num = |k: &str| cap[k].as_f64().filter(|v| v.is_finite());
    let seconds = num("t1").zip(num("t0")).map(|(a, b)| a - b).filter(|d| *d > 0.0).unwrap_or(5.0);
    Ok(Made {
        item,
        name: it.name.clone(),
        dir: PathBuf::from(dir),
        source: PathBuf::from(source),
        size: (num("W").unwrap_or(1920.0) as u32, num("H").unwrap_or(1080.0) as u32),
        fps: num("fps").unwrap_or(30.0),
        seconds,
    })
}

/// `size` as "WxH" or [w, h].
fn size_p(p: &Value) -> Option<(u32, u32)> {
    let v = p.get("size")?;
    let (w, h) = match v {
        Value::String(t) => {
            let (w, h) = t.split_once(['x', 'X'])?;
            (w.trim().parse().ok()?, h.trim().parse().ok()?)
        }
        Value::Array(a) => (a.first()?.as_u64()? as u32, a.get(1)?.as_u64()? as u32),
        _ => return None,
    };
    (w >= 16 && h >= 16 && w <= 7680 && h <= 7680).then_some((w, h))
}

fn capture(s: &mut Session, p: &Value) -> Result<Value> {
    let code = str_p(p, "code").filter(|c| !c.trim().is_empty()).ok_or_else(|| bad(CAPTURE, "code is required: the whole graphic (an HTML page)"))?;
    if code.len() > CODE_LIMIT {
        return Err(bad(CAPTURE, "the code is over 512 KB; keep the graphic to one small page"));
    }
    let project = s.path.clone().ok_or_else(|| bad(CAPTURE, "save the project first: a graphic's code is kept in the project's folder"))?;
    let project = Path::new(&project);
    let was = item_of(s, p, CAPTURE)?.map(|item| made(s, item, CAPTURE)).transpose()?;
    let q = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    let (seq_size, seq_fps) = ((q.settings.width, q.settings.height), q.settings.frame_rate.as_f64());
    let file = str_p(p, "file").map(str::trim).filter(|f| !f.is_empty()).unwrap_or("index.html");
    let ext = Path::new(file).extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    if file.contains(['/', '\\']) || file.starts_with('.') || !["html", "htm", "js", "mjs"].contains(&ext.as_str()) {
        return Err(bad(CAPTURE, "file is one file name ending .html (a page) or .js / .mjs (a canvas or SVG module)"));
    }
    let name = str_p(p, "name")
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .or_else(|| was.as_ref().map(|m| m.name.clone()))
        .unwrap_or_else(|| "Graphic".into());
    let seconds = crate::commands::f64_p(p, "seconds").or(was.as_ref().map(|m| m.seconds)).filter(|d| d.is_finite() && *d > 0.0 && *d <= 600.0);
    let seconds = seconds.ok_or_else(|| bad(CAPTURE, "seconds is required: how long the graphic plays (at most 600)"))?;
    // A changed graphic keeps its canvas and rate (it swaps into the same clip); a new one takes the sequence's.
    let (w, h) = was.as_ref().map(|m| m.size).or_else(|| size_p(p)).unwrap_or(seq_size);
    let fps = was.as_ref().map_or(seq_fps, |m| m.fps);
    let folder = project.parent().unwrap_or(Path::new("."));
    let code_dir = fresh(&folder.join("graphics"), &name);
    std::fs::create_dir_all(&code_dir).map_err(|e| bad(CAPTURE, format!("could not make {}: {e}", code_dir.display())))?;
    let page = code_dir.join(file);
    std::fs::write(&page, code).map_err(|e| bad(CAPTURE, format!("could not write {}: {e}", page.display())))?;
    let dir = new_capture_dir(project, &name);
    let opts = vec![
        "--seconds".into(),
        format!("{seconds}"),
        "--size".into(),
        format!("{w}x{h}"),
        "--fps".into(),
        format!("{}", (fps * 1000.0).round() / 1000.0),
        "--name".into(),
        name.clone(),
    ];
    capture_page(&page.to_string_lossy(), &dir, &opts).map_err(|e| bad(CAPTURE, format!("the graphic's code did not capture: {e}")))?;
    let layers = std::fs::read_to_string(dir.join("spec.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|spec| spec["root"].as_str().and_then(|r| spec["comps"][r]["layers"].as_array().map(Vec::len)));
    let mut out = json!({"capture": dir.to_string_lossy(), "code": page.to_string_lossy(), "name": name, "seconds": seconds, "size": [w, h], "layers": layers});
    // Editable before placing: the replay of this capture with these fields is one undo step (module docs).
    match converter_dir().map(|conv| convert_capture(&conv, &dir, &name, std::time::Duration::from_secs(CONVERT_SECONDS))) {
        Some(Converted::Editable(spec, n)) => {
            out["editable"] = json!(spec.to_string_lossy());
            out["layers"] = json!(n);
        }
        Some(Converted::NotEditable(why)) => out["not_editable"] = json!(why),
        None => {}
    }
    if let Some(m) = was {
        out["item"] = json!(m.item.0);
        out["was"] = json!(m.dir.to_string_lossy());
    }
    Ok(out)
}

fn read(s: &mut Session, p: &Value) -> Result<Value> {
    let item =
        item_of(s, p, READ)?.or_else(|| crate::podcast_graphics::target(s, &json!({})).ok()).ok_or_else(|| bad(READ, "pass clip: the graphic's clip id"))?;
    let m = made(s, item, READ)?;
    let code = std::fs::read(&m.source).map_err(|e| bad(READ, format!("could not read the graphic's code {}: {e}", m.source.display())))?;
    if code.len() > CODE_LIMIT {
        return Err(bad(READ, "the graphic's code is over 512 KB"));
    }
    let file = m.source.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(json!({"item": item.0, "name": m.name, "file": file, "seconds": m.seconds, "size": [m.size.0, m.size.1], "code": String::from_utf8_lossy(&code)}))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "graphics.code.capture",
            label: "Capture Graphic Code",
            menu: &[],
            shortcut: None,
            params: "{code: the whole graphic as code (an HTML page; or a Node canvas / SVG-per-frame module with file *.js), seconds: how long it plays, name? (default the changed graphic's, else \"Graphic\"), file? index.html | <name>.js, size? \"WxH\" (default the sequence's), clip?|item? a graphic made from code that this code changes (keeps its size, rate and, unless given, name and seconds)} writes the code to <project folder>/graphics/<name>/ and captures it to <project folder>/captures/<name>/ (docs/replay.md); changes nothing in the project; when the editor's converter is on disk it also converts the capture to editable layers (<capture>/editable/); returns capture, editable (the converted spec) or not_editable (why), both for podcast.graphic.replay, code, seconds, size, layers, item (when changing one)",
            enabled: has_seq,
            run: capture,
            journal: false,
        },
        CommandSpec {
            id: "graphics.code.read",
            label: "Read Graphic Code",
            menu: &[],
            shortcut: None,
            params: "{clip?|item? a graphic made from code (default the selected graphic)} its code (the file it was captured from), file, name, seconds, size",
            enabled: has_seq,
            run: read,
            journal: false,
        },
    ]
}

#[cfg(test)]
#[path = "graphic_code_tests.rs"]
mod tests;

#[cfg(test)]
mod node_tests {
    /// Review M1: with a Finder-like PATH (no Homebrew), Node is still found where it is installed.
    #[test]
    fn node_is_found_without_the_shell_path() {
        let installed = ["/opt/homebrew/bin/node", "/usr/local/bin/node"].iter().any(|p| std::path::Path::new(p).is_file());
        if !installed {
            return;
        }
        let exe = super::find_node(Some("/usr/bin:/bin".into()), None);
        assert!(std::path::Path::new(&exe).is_absolute() && std::path::Path::new(&exe).is_file(), "{exe:?}");
        assert!(super::node_path(&exe).to_string_lossy().contains("/opt/homebrew/bin"));
    }
}

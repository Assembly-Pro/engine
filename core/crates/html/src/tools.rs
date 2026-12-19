//! The capture tools' own JavaScript (tools/capture: replay.mjs, nbpost.mjs, audio.mjs, css.mjs, densekeys.mjs), run
//! in the engine's JS runtime (Boa) instead of Node. One copy of the code: Node runs these files on the browser
//! route, this runs the same files (built in) on the no-browser route, so both write the same capture.json,
//! source.json, spec.json, audio.json and replay-stats.json.
//!
//! The modules get the few Node APIs they use (`fs`, `path`, `os`, `crypto`, `process`, `URL` for file: URLs and
//! `Buffer` reads), backed by the functions below. ES module syntax is lowered to one script: each module becomes a
//! function returning its exports.
use std::path::{Component, Path, PathBuf};

use boa_engine::{Context, JsArgs, JsError, JsNativeError, JsResult, JsString, JsValue, NativeFunction, Source};

/// The tool modules, in dependency order (a module only imports earlier ones).
const MODULES: &[(&str, &str)] = &[
    ("./densekeys.mjs", include_str!("../../../tools/capture/densekeys.mjs")),
    ("./css.mjs", include_str!("../../../tools/capture/css.mjs")),
    ("./audio.mjs", include_str!("../../../tools/capture/audio.mjs")),
    ("./nbpost.mjs", include_str!("../../../tools/capture/nbpost.mjs")),
    ("./ffgraph.mjs", include_str!("../../../tools/capture/ffgraph.mjs")),
    ("./sources.mjs", include_str!("../../../tools/capture/sources.mjs")),
];
const REPLAY: &str = include_str!("../../../tools/capture/replay.mjs");

/// Node's API surface for the modules, on top of the `__h_*` host functions.
const PRELUDE: &str = r#"
const __out = [];
{ const parse = JSON.parse; JSON.parse = (s, reviver) => (reviver ? parse(s, reviver) : __h_json_parse(String(s))); }
const console = { log: (...a) => __out.push(a.map(String).join(' ')), error: (...a) => __out.push(a.map(String).join(' ')), warn: () => {} };
class __Buf {
  constructor(s) { this.s = s; this.length = s.length; }
  toString(enc, a, b) { const t = this.s.slice(a || 0, b === undefined ? this.s.length : b); return enc === 'latin1' || enc === 'binary' ? t : decodeURIComponent(escape(t)); }
  readUInt8(o) { return this.s.charCodeAt(o); }
  readUInt16LE(o) { return this.s.charCodeAt(o) | (this.s.charCodeAt(o + 1) << 8); }
  readUInt32LE(o) { return (this.s.charCodeAt(o) | (this.s.charCodeAt(o + 1) << 8) | (this.s.charCodeAt(o + 2) << 16)) + this.s.charCodeAt(o + 3) * 16777216; }
  readUInt32BE(o) { return this.s.charCodeAt(o) * 16777216 + ((this.s.charCodeAt(o + 1) << 16) | (this.s.charCodeAt(o + 2) << 8) | this.s.charCodeAt(o + 3)); }
}
const fs = {
  readFileSync: (p, enc) => { const e = typeof enc === 'string' ? enc : enc && enc.encoding; return e ? __h_read(String(p), false) : new __Buf(__h_read(String(p), true)); },
  writeFileSync: (p, s) => __h_write(String(p), String(s)),
  existsSync: (p) => __h_exists(String(p)),
  readdirSync: (p, o) => { const names = JSON.parse(__h_readdir(String(p))); if (!(o && o.withFileTypes)) return names;
    return names.map((name) => { const st = __stat(String(p) + '/' + name); return { name, isFile: () => !!st && st.file, isDirectory: () => !!st && st.dir, isSymbolicLink: () => false }; }); },
  statSync: (p) => { const st = __stat(String(p)); if (!st) throw new Error('ENOENT: ' + p); return { size: st.size, isFile: () => st.file, isDirectory: () => st.dir, mtimeMs: 0 }; },
  rmSync: (p) => __h_rm(String(p)),
  linkSync: (a, b) => __h_link(String(a), String(b)),
  copyFileSync: (a, b) => __h_copy(String(a), String(b)),
  realpathSync: (p) => __h_realpath(String(p)),
  mkdirSync: (p) => __h_mkdir(String(p)),
};
const __stat = (p) => JSON.parse(__h_stat(p));
const __p = (op, ...a) => JSON.parse(__h_path(op, JSON.stringify(a.map(String))));
const path = {
  sep: __h_sep, join: (...a) => __p('join', ...a), resolve: (...a) => __p('resolve', ...a), relative: (a, b) => __p('relative', a, b),
  dirname: (p) => __p('dirname', p), basename: (p, ext) => __p('basename', p, ext === undefined ? '' : ext), extname: (p) => __p('extname', p),
  isAbsolute: (p) => __p('isAbsolute', p),
};
const os = { homedir: () => __h_home, platform: () => process.platform };
const crypto = { createHash: () => { const parts = []; const h = { update: (x) => { parts.push(x instanceof __Buf ? ['b', x.s] : ['s', String(x)]); return h; }, digest: () => __h_sha256(JSON.stringify(parts)) }; return h; } };
const process = { argv: ['node', 'tool'], env: {}, platform: __h_platform };
class URL {
  constructor(u) {
    const m = /^([a-z][a-z0-9+.-]*:)(\/\/[^/?#]*)?([^?#]*)/i.exec(String(u));
    if (!m) throw new TypeError('Invalid URL: ' + u);
    this.href = String(u); this.protocol = m[1].toLowerCase(); this.host = (m[2] || '').slice(2); this.pathname = m[3] || '/';
  }
  toString() { return this.href; }
}
// Node modules the capture tools import but this route never calls (code projects go to Node): stubs that throw
const __nope = (what) => () => { throw new Error(what + ' is not available in the engine'); };
const __node = { fs, path, os, crypto, vm: { createContext: __nope('vm'), runInContext: __nope('vm') }, module: { createRequire: () => __nope('require') },
  url: { pathToFileURL: (p) => ({ href: 'file://' + p }) }, child_process: { execFile: __nope('child_process'), execFileSync: __nope('child_process'), spawnSync: __nope('child_process') } };
const __mods = {};
"#;

/// One ES module as a script statement: `__mods[name] = (() => { ...; return { exports }; })();`. Handles the
/// forms the tools use: `import x from 'node'`, `import { a } from './m.mjs'`, `import * as M from './m.mjs'`,
/// `export function|const|let|class name`.
fn lower(name: &str, src: &str, top_level: bool) -> String {
    let src = src.replace("import.meta.url", &format!("'file:///capture-tools/{}'", name.trim_start_matches("./")));
    let src = src.as_str();
    let mut body = String::new();
    let mut exports = vec![];
    for line in src.lines() {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix("import ") {
            let (what, from) = rest.split_once(" from ").unwrap_or((rest, ""));
            let from = from.trim().trim_end_matches(';').trim_matches(|c| c == '\'' || c == '"');
            let what = what.trim();
            if from.starts_with("./") {
                if let Some(ns) = what.strip_prefix("* as ") {
                    body.push_str(&format!("const {} = __mods['{from}'];\n", ns.trim()));
                } else {
                    body.push_str(&format!("const {what} = __mods['{from}'];\n"));
                }
            } else {
                // a Node built-in: the prelude's object of that name
                body.push_str(&format!("const {what} = __node['{from}'];\n"));
            }
            continue;
        }
        if let Some(rest) = t.strip_prefix("export ") {
            let decl = rest.trim_start_matches("async ");
            for kw in ["function ", "const ", "let ", "class "] {
                if let Some(n) = decl.strip_prefix(kw) {
                    let id: String = n.chars().take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$').collect();
                    exports.push(id);
                }
            }
            body.push_str(&line.replacen("export ", "", 1));
            body.push('\n');
            continue;
        }
        body.push_str(line);
        body.push('\n');
    }
    if top_level {
        return format!("(() => {{\n{body}\n}})();\n");
    }
    format!("__mods['{name}'] = (() => {{\n{body}\nreturn {{ {} }};\n}})();\n", exports.join(", "))
}

fn arg_str(args: &[JsValue], i: usize, ctx: &mut Context) -> JsResult<String> {
    Ok(args.get_or_undefined(i).to_string(ctx)?.to_std_string_escaped())
}

fn io_err(what: &str, p: &str, e: impl std::fmt::Display) -> JsError {
    JsNativeError::error().with_message(format!("{what} {p}: {e}")).into()
}

fn latin1(b: &[u8]) -> JsString {
    JsString::from(b.iter().map(|&c| c as u16).collect::<Vec<u16>>().as_slice())
}

fn h_read(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let p = arg_str(args, 0, ctx)?;
    let bytes = std::fs::read(&p).map_err(|e| io_err("ENOENT: read", &p, e))?;
    if args.get_or_undefined(1).to_boolean() {
        return Ok(latin1(&bytes).into());
    }
    Ok(JsString::from(String::from_utf8_lossy(&bytes).as_ref()).into())
}

fn h_write(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let p = arg_str(args, 0, ctx)?;
    let s = args.get_or_undefined(1).to_string(ctx)?;
    let s = s.to_std_string().unwrap_or_else(|_| s.to_std_string_escaped());
    std::fs::write(&p, s).map_err(|e| io_err("write", &p, e))?;
    Ok(JsValue::undefined())
}

fn h_exists(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(Path::new(&arg_str(args, 0, ctx)?).exists().into())
}

fn h_readdir(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let p = arg_str(args, 0, ctx)?;
    let mut names: Vec<String> =
        std::fs::read_dir(&p).map_err(|e| io_err("readdir", &p, e))?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    Ok(JsString::from(serde_json::to_string(&names).unwrap_or_default().as_str()).into())
}

/// `{"file":bool,"dir":bool,"size":n}` for a path, `null` when it does not exist.
fn h_stat(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let p = arg_str(args, 0, ctx)?;
    let v = match std::fs::metadata(&p) {
        Ok(m) => serde_json::json!({ "file": m.is_file(), "dir": m.is_dir(), "size": m.len() }),
        Err(_) => serde_json::Value::Null,
    };
    Ok(JsString::from(v.to_string().as_str()).into())
}

/// JSON.parse through serde_json, building the value directly: Boa's own JSON.parse goes through its JavaScript parser
/// and is ~20x slower on a capture of many megabytes.
fn h_json_parse(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let text = args.get_or_undefined(0).to_string(ctx)?;
    let text = text.to_std_string().unwrap_or_else(|_| text.to_std_string_escaped());
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| JsNativeError::syntax().with_message(format!("JSON.parse: {e}")))?;
    JsValue::from_json(&v, ctx)
}

fn h_rm(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let p = arg_str(args, 0, ctx)?;
    let _ = std::fs::remove_file(&p);
    Ok(JsValue::undefined())
}

fn h_link(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (a, b) = (arg_str(args, 0, ctx)?, arg_str(args, 1, ctx)?);
    std::fs::hard_link(&a, &b).map_err(|e| io_err("link", &a, e))?;
    Ok(JsValue::undefined())
}

fn h_copy(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (a, b) = (arg_str(args, 0, ctx)?, arg_str(args, 1, ctx)?);
    std::fs::copy(&a, &b).map_err(|e| io_err("copy", &a, e))?;
    Ok(JsValue::undefined())
}

fn h_realpath(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let p = arg_str(args, 0, ctx)?;
    let r = std::fs::canonicalize(&p).map_err(|e| io_err("realpath", &p, e))?;
    Ok(JsString::from(r.to_string_lossy().as_ref()).into())
}

fn h_mkdir(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let p = arg_str(args, 0, ctx)?;
    std::fs::create_dir_all(&p).map_err(|e| io_err("mkdir", &p, e))?;
    Ok(JsValue::undefined())
}

/// sha256 hex of the parts `[["s", text] | ["b", latin1 bytes], ...]` (text as UTF-8).
fn h_sha256(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    use sha2::Digest;
    let parts: Vec<(String, String)> = serde_json::from_str(&arg_str(args, 0, ctx)?).unwrap_or_default();
    let mut h = sha2::Sha256::new();
    for (k, v) in parts {
        if k == "b" {
            h.update(v.chars().map(|c| c as u32 as u8).collect::<Vec<u8>>());
        } else {
            h.update(v.as_bytes());
        }
    }
    let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok(JsString::from(hex.as_str()).into())
}

/// `p` without `.` / `..` parts (no file system access), like Node's path.normalize.
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            c => out.push(c.as_os_str()),
        }
    }
    out
}

fn path_op(op: &str, a: &[String]) -> serde_json::Value {
    let s = |p: PathBuf| serde_json::Value::String(p.to_string_lossy().into_owned());
    let first = a.first().map(String::as_str).unwrap_or("");
    match op {
        "join" => {
            let mut p = PathBuf::new();
            for x in a.iter().filter(|x| !x.is_empty()) {
                p.push(x.trim_start_matches('/'));
                if p.as_os_str().is_empty() || (x.starts_with('/') && p.components().count() == 1) {
                    p = PathBuf::from(x);
                }
            }
            if a.first().is_some_and(|x| x.starts_with('/')) && !p.is_absolute() {
                p = Path::new("/").join(p);
            }
            let n = normalize(&p);
            s(if n.as_os_str().is_empty() { PathBuf::from(".") } else { n })
        }
        "resolve" => {
            let mut p = std::env::current_dir().unwrap_or_default();
            for x in a.iter().filter(|x| !x.is_empty()) {
                p.push(x);
            }
            s(normalize(&p))
        }
        "relative" => {
            let (from, to) = (normalize(Path::new(first)), normalize(Path::new(a.get(1).map(String::as_str).unwrap_or(""))));
            let (fc, tc): (Vec<_>, Vec<_>) = (from.components().collect(), to.components().collect());
            let same = fc.iter().zip(&tc).take_while(|(x, y)| x == y).count();
            let mut r = PathBuf::new();
            for _ in same..fc.len() {
                r.push("..");
            }
            for c in &tc[same..] {
                r.push(c.as_os_str());
            }
            s(r)
        }
        "dirname" => s(Path::new(first).parent().map(Path::to_path_buf).filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| PathBuf::from("."))),
        "basename" => {
            let b = Path::new(first).file_name().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
            let ext = a.get(1).map(String::as_str).unwrap_or("");
            serde_json::Value::String(if !ext.is_empty() && b.ends_with(ext) && b != ext { b[..b.len() - ext.len()].to_string() } else { b })
        }
        "extname" => {
            let b = Path::new(first).file_name().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
            serde_json::Value::String(match b.rfind('.') {
                Some(i) if i > 0 => b[i..].to_string(),
                _ => String::new(),
            })
        }
        "isAbsolute" => serde_json::Value::Bool(Path::new(first).is_absolute()),
        _ => serde_json::Value::Null,
    }
}

fn h_path(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let op = arg_str(args, 0, ctx)?;
    let a: Vec<String> = serde_json::from_str(&arg_str(args, 1, ctx)?).unwrap_or_default();
    Ok(JsString::from(path_op(&op, &a).to_string().as_str()).into())
}

/// A JS context with the prelude and every tool module loaded.
fn context() -> Result<Context, String> {
    let mut ctx = Context::default();
    // Node-like headroom: Boa's defaults (10 240 stack values, 512 nested calls) stop a spread of a long array
    // (`Math.max(...values)` over thousands of frames) in replay.mjs
    set_limits(ctx.runtime_limits_mut());
    let fns: &[(&str, usize, fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>)] = &[
        ("__h_read", 2, h_read),
        ("__h_write", 2, h_write),
        ("__h_exists", 1, h_exists),
        ("__h_readdir", 1, h_readdir),
        ("__h_stat", 1, h_stat),
        ("__h_json_parse", 1, h_json_parse),
        ("__h_rm", 1, h_rm),
        ("__h_link", 2, h_link),
        ("__h_copy", 2, h_copy),
        ("__h_realpath", 1, h_realpath),
        ("__h_mkdir", 1, h_mkdir),
        ("__h_sha256", 1, h_sha256),
        ("__h_path", 2, h_path),
    ];
    for (name, len, f) in fns {
        ctx.register_global_callable(JsString::from(*name), *len, NativeFunction::from_fn_ptr(*f)).map_err(|e| e.to_string())?;
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(|h| h.to_string_lossy().into_owned()).unwrap_or_default();
    let platform = if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    let attr = boa_engine::property::Attribute::all();
    let consts = [("__h_home", home.as_str()), ("__h_platform", platform), ("__h_sep", std::path::MAIN_SEPARATOR_STR)];
    for (k, v) in consts {
        ctx.register_global_property(JsString::from(k), JsString::from(v), attr).map_err(|e| e.to_string())?;
    }
    let mut script = String::from(PRELUDE);
    for (name, src) in MODULES {
        script.push_str(&lower(name, src, false));
    }
    ctx.eval(Source::from_bytes(&script)).map_err(|e| format!("capture tools: {e}"))?;
    Ok(ctx)
}

/// JavaScript runtime limits close to Node's: room for spreading long arrays and for deep (not endless) recursion.
pub(crate) fn set_limits(l: &mut boa_engine::vm::RuntimeLimits) {
    l.set_stack_size_limit(1 << 24);
    l.set_recursion_limit(4096);
}

/// Everything the scripts printed (console.log), one line each.
fn printed(ctx: &mut Context) -> String {
    ctx.eval(Source::from_bytes("__out.join('\\n')")).ok().and_then(|v| v.as_string().map(|s| s.to_std_string_escaped())).unwrap_or_default()
}

fn js_lit(s: &str) -> String {
    serde_json::Value::String(s.to_string()).to_string()
}

/// tools/capture/nbpost.mjs `finishNoBrowser`: audio clips, source.json and the final capture.json for a capture the
/// renderer wrote into `dir`. Returns the summary line capture.mjs prints.
pub fn finish(dir: &Path, page: &Path, id: &str, t0: f64) -> Result<String, String> {
    let mut ctx = context()?;
    let code = format!(
        "JSON.stringify(__mods['./nbpost.mjs'].finishNoBrowser({}, {}, {}, {t0}))",
        js_lit(&dir.to_string_lossy()),
        js_lit(&page.to_string_lossy()),
        js_lit(id)
    );
    let v = ctx.eval(Source::from_bytes(&code)).map_err(|e| format!("capture finish: {e}"))?;
    Ok(v.as_string().map(|s| s.to_std_string_escaped()).unwrap_or_default())
}

/// The page in a project folder, as tools/capture/sources.mjs `detectSource` finds it (the same file, run here):
/// `Some(page)` when the folder is a page (an index.html, an animated SVG), `None` when it is something else (a
/// Remotion or Motion Canvas project, a canvas / SVG frame module, PNG frames...), which goes to the capture tools.
pub fn folder_page(dir: &Path) -> Result<Option<std::path::PathBuf>, String> {
    let mut ctx = context()?;
    let code = format!(
        "(() => {{ try {{ const k = __mods['./sources.mjs'].detectSource({}); return k.route === 'page' && k.page ? k.page : ''; }} catch (e) {{ return ''; }} }})()",
        js_lit(&dir.to_string_lossy())
    );
    let v = ctx.eval(Source::from_bytes(&code)).map_err(|e| format!("folder: {e}"))?;
    let page = v.as_string().map(|s| s.to_std_string_escaped()).unwrap_or_default();
    Ok((!page.is_empty()).then(|| std::path::PathBuf::from(page)))
}

/// tools/capture/replay.mjs for capture folder `dir`: spec.json (native layers), replay-stats.json and audio.json
/// there. Returns what it printed (one JSON summary line).
pub fn replay(dir: &Path) -> Result<String, String> {
    let mut ctx = context()?;
    let argv = format!("process.argv = ['node', 'replay.mjs', {}];\n", js_lit(&dir.to_string_lossy()));
    let src = argv + &lower("replay", REPLAY, true);
    ctx.eval(Source::from_bytes(&src)).map_err(|e| format!("replay: {e}"))?;
    Ok(printed(&mut ctx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modules_lower_to_one_script() {
        let s = lower(
            "./a.mjs",
            "import fs from 'fs';\nimport { f } from './b.mjs';\nimport * as C from './c.mjs';\nexport function g() {}\nexport const h = 1;",
            false,
        );
        assert!(s.contains("const fs = __node['fs'];"), "{s}");
        assert!(s.contains("const { f } = __mods['./b.mjs'];"), "{s}");
        assert!(s.contains("const C = __mods['./c.mjs'];"), "{s}");
        assert!(s.contains("return { g, h };"), "{s}");
    }

    #[test]
    fn long_arrays_spread_as_in_node() {
        let mut ctx = context().unwrap();
        let v = ctx.eval(Source::from_bytes("const a = Array.from({ length: 200000 }, (_, i) => i); Math.max(...a)")).unwrap();
        assert_eq!(v.as_number(), Some(199999.0));
    }

    #[test]
    fn node_paths() {
        let j = |op: &str, a: &[&str]| path_op(op, &a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(j("join", &["/a/b", "c.json"]), "/a/b/c.json");
        assert_eq!(j("join", &["/a/b", "../c"]), "/a/c");
        assert_eq!(j("relative", &["/a/b", "/a/b/c/d.png"]), "c/d.png");
        assert_eq!(j("relative", &["/a/b", "/a/x.png"]), "../x.png");
        assert_eq!(j("basename", &["/a/raster_1.png", ".png"]), "raster_1");
        assert_eq!(j("extname", &["/a/b.WAV"]), ".WAV");
        assert_eq!(j("dirname", &["/a/b.html"]), "/a");
        assert_eq!(j("isAbsolute", &["rel/x"]), false);
    }

    #[test]
    fn the_tool_modules_load() {
        let mut ctx = context().unwrap();
        let v = ctx.eval(Source::from_bytes("JSON.stringify(__mods['./densekeys.mjs'].fitTrack([0, 1, 2], [1, 1, 1], 0.5))")).unwrap();
        assert_eq!(v.as_string().unwrap().to_std_string_escaped(), r#"{"static":1}"#);
        let v = ctx.eval(Source::from_bytes("__mods['./css.mjs'].hex([255, 0, 16])")).unwrap();
        assert_eq!(v.as_string().unwrap().to_std_string_escaped(), "#ff0010");
    }
}

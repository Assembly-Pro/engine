//! The real code behind code-drawn graphics, for LARP mode's "write the expression" (LARP-28, product decision, 2026-12-13: "some
//! it just drags in like an already finished graphic … I want to see it making the generative AI, the audio waves …
//! maybe we have it write the expression for that part?").
//!
//! A captured page records what its JavaScript paints into a `<canvas>` every frame as a raster item (`"k":"raster"`,
//! key `#cv|canvas`): the dot-art engine, audio waves, dot fields have no shapes inside. The page's source sits next to
//! the capture (`source.json` / capture.json `source` → the `.html`, `loaded.json` → the scripts it loaded), so
//! [`capture_code`] finds, for each canvas, the function that draws into it ([`excerpt_for_canvas`]) and what kind of
//! picture it makes ([`detect_kind`]). Code-rendered image sequences (`frames/dot_0000.png` …) are matched to the
//! script that writes them ([`sequence_code`], [`excerpt_for_frames`]). Nothing is invented: no source found = no code
//! (the graphic still generates, [`CodeLayer::excerpt`] is None).
//!
//! How an excerpt is found for canvas `id`:
//! 1. every call with the id as its argument in the page and its scripts: `$('cv')`, `getElementById("cv")`,
//!    `querySelector('#cv')`;
//! 2. the 2D context it ends up in: `X = <that call>.getContext(…)` names the context `X`; `C = <that call>` names the
//!    canvas `C` (the id itself is one too: a page may use the element's global, `cv.getContext(…)`), and then
//!    `X = C.getContext(…)` anywhere names the context;
//! 3. the function that uses that context the most (`X.` calls; at most 200 lines, the shorter one on a tie) is the
//!    one that paints it. A context used inline (`$('fg').getContext('2d').clearRect(…)`) or never named: the
//!    function around the call.
//!
//! The excerpt is that function's first [`MAX_EXCERPT_LINES`] lines, tidied for display (tabs → spaces, long lines
//! cut). Kind ([`RevealKind`]) is a keyword count over the whole function and its file name: wave / waveform / analyser
//! / fft / spectrum / envelope / audio / bass → audio waves; dot / grid / dither / bayer / particle / pixel → a dot
//! field (as is a grid loop — two loops or more — filling small rects / arcs or stepping `+= SP`); stroke / lineTo / moveTo / bezier → line
//! art; none → a generative dissolve.
//!
//! Display only and untrusted: files over [`MAX_SOURCE_BYTES`] are skipped, at most [`MAX_FILES`] are read per capture
//! (and [`MAX_TOTAL_BYTES`] in all), only code files (by extension), lossy UTF-8; nothing here is ever executed or
//! written anywhere. Results are cached by the capture's / frame's file identity ([`release_caches`] empties them).

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::Value;

/// Largest source file read.
pub const MAX_SOURCE_BYTES: u64 = 2 * 1024 * 1024;
/// Most source files read for one capture / image sequence, and their total size.
pub const MAX_FILES: usize = 24;
pub const MAX_TOTAL_BYTES: u64 = 16 * 1024 * 1024;
/// Largest capture.json read.
const MAX_CAPTURE_BYTES: u64 = 20 * 1024 * 1024;
/// Most lines an excerpt shows (LARP-29: the whole paint function, up to this many; LARP-28's reveal types at most 30).
pub const MAX_EXCERPT_LINES: usize = 60;
/// Longest excerpt line, characters (the rest is cut).
const MAX_LINE_CHARS: usize = 160;
/// Most lines scanned per file, functions considered, canvases per capture, directory entries looked at.
const MAX_LINES: usize = 100_000;
const MAX_FUNCS: usize = 20_000;
const MAX_CANVASES: usize = 64;
const MAX_DIR_ENTRIES: usize = 512;
/// A painting function longer than this only wins when no shorter one uses the context.
const LONG_FUNC: usize = 200;
/// Most results cached.
const CACHE: usize = 64;
/// File extensions read as code.
const CODE_EXT: &[&str] = &["js", "mjs", "cjs", "jsx", "ts", "tsx", "html", "htm", "py", "glsl", "frag", "vert", "wgsl"];

/// What a code-drawn layer's picture is, as LARP mode reveals it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RevealKind {
    /// A dot field / dot art: dots appear in a seeded noise order on a dot-sized grid.
    Dots,
    /// Audio waves / waveforms: drawn left to right.
    Wave,
    /// Line art: traced by a diagonal sweep.
    Lines,
    /// Anything else: a quick generative dissolve.
    #[default]
    Dissolve,
}

impl RevealKind {
    /// How the HUD names it: "dot field", "audio waves", "line art", "generative graphic".
    pub fn what(self) -> &'static str {
        match self {
            RevealKind::Dots => "dot field",
            RevealKind::Wave => "audio waves",
            RevealKind::Lines => "line art",
            RevealKind::Dissolve => "generative graphic",
        }
    }
}

/// A stretch of real source code: the function that draws a layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Excerpt {
    /// The file's name (no folders) and the function's name.
    pub file: String,
    pub func: String,
    /// Line number (1-based) of its first line in the file.
    pub first_line: usize,
    /// At most [`MAX_EXCERPT_LINES`], tidied for display.
    pub lines: Vec<String>,
}

impl Excerpt {
    /// Its first `n` lines, one string.
    pub fn text(&self, n: usize) -> String {
        self.lines.iter().take(n).map(String::as_str).collect::<Vec<_>>().join("\n")
    }

    /// "v8.js · drawWave".
    pub fn label(&self) -> String {
        format!("{} \u{b7} {}", self.file, self.func)
    }
}

/// A code-drawn layer: how it is revealed and, when its source was found, the code that draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct CodeLayer {
    pub kind: RevealKind,
    pub excerpt: Option<Arc<Excerpt>>,
}

/// A source file read for matching.
#[derive(Clone, Debug)]
pub struct SourceFile {
    /// Its name (no folders).
    pub name: String,
    pub text: String,
}

// ---- reading ---------------------------------------------------------------------------------------------------

fn is_code(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| CODE_EXT.iter().any(|c| c.eq_ignore_ascii_case(e)))
}

/// A regular code file of at most [`MAX_SOURCE_BYTES`], lossy UTF-8; None for anything else.
fn read_source(path: &Path, budget: &mut u64) -> Option<SourceFile> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_SOURCE_BYTES || meta.len() > *budget || !is_code(path) {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let len = u64::try_from(bytes.len()).ok()?;
    if len > MAX_SOURCE_BYTES || len > *budget {
        return None;
    }
    *budget -= len;
    let name = path.file_name()?.to_string_lossy().into_owned();
    Some(SourceFile { name, text: String::from_utf8_lossy(&bytes).into_owned() })
}

fn read_json(path: &Path, max: u64) -> Option<Value> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Identity of a file (path, size, modified time) for the caches.
fn file_key(path: &Path) -> Option<u64> {
    let m = std::fs::metadata(path).ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    "code".hash(&mut h);
    path.hash(&mut h);
    m.len().hash(&mut h);
    m.modified().ok().hash(&mut h);
    Some(h.finish())
}

type Captures = Mutex<HashMap<u64, Arc<HashMap<String, CodeLayer>>>>;
type Sequences = Mutex<HashMap<u64, Option<Arc<CodeLayer>>>>;

fn captures() -> &'static Captures {
    static C: std::sync::OnceLock<Captures> = std::sync::OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

fn sequences() -> &'static Sequences {
    static C: std::sync::OnceLock<Sequences> = std::sync::OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Entries in this module's caches (tests, `perf.stats`).
pub fn cached_entries() -> usize {
    let a = captures().lock().unwrap_or_else(PoisonError::into_inner).len();
    let b = sequences().lock().unwrap_or_else(PoisonError::into_inner).len();
    a.saturating_add(b)
}

/// Empty this module's caches (a LARP show is over).
pub fn release_caches() {
    let a = std::mem::take(&mut *captures().lock().unwrap_or_else(PoisonError::into_inner));
    let b = std::mem::take(&mut *sequences().lock().unwrap_or_else(PoisonError::into_inner));
    drop((a, b));
}

/// The id of a capture item key that is a canvas (`#cv|canvas` → `cv`).
pub fn canvas_id(key: &str) -> Option<&str> {
    let rest = key.strip_prefix('#')?;
    let (id, tag) = rest.split_once('|').unwrap_or((rest, ""));
    (tag.is_empty() || tag.eq_ignore_ascii_case("canvas"))
        .then_some(id)
        .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-'))
}

/// The canvases a capture recorded as rasters (code-drawn: the page painted them), by id, in first-seen order.
pub fn canvas_ids(cap: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for f in cap["frames"].as_array().into_iter().flatten().take(20_000) {
        for it in f["items"].as_array().into_iter().flatten().take(5_000) {
            if it["k"] != "raster" {
                continue;
            }
            let key = it["key"].as_str().unwrap_or("");
            let canvas = it["tag"].as_str().is_some_and(|t| t.eq_ignore_ascii_case("canvas")) || key.to_ascii_lowercase().ends_with("|canvas");
            if let Some(id) = canvas_id(key).filter(|_| canvas)
                && !out.iter().any(|o| o == id)
            {
                out.push(id.to_string());
                if out.len() >= MAX_CANVASES {
                    return out;
                }
            }
        }
    }
    out
}

/// The page a capture was made from: its folder's source.json (`path`, or `capture.source`), the capture's own
/// `source`, else `fallback` (the item's `capture.source`).
fn page_of(dir: &Path, cap: &Value, fallback: Option<&str>) -> Option<PathBuf> {
    let src = read_json(&dir.join("source.json"), 1 << 20).unwrap_or(Value::Null);
    let pick = |v: &Value| v["path"].as_str().or(v["capture.source"].as_str()).or(v["capture"]["source"].as_str()).or(v.as_str()).map(str::to_owned);
    pick(&src).or_else(|| pick(&cap["source"])).or_else(|| fallback.map(str::to_owned)).filter(|p| !p.is_empty()).map(PathBuf::from)
}

/// The page and the scripts it loaded (loaded.json), read within the limits.
fn page_files(dir: &Path, page: &Path) -> Vec<SourceFile> {
    let mut budget = MAX_TOTAL_BYTES;
    let mut out = Vec::new();
    out.extend(read_source(page, &mut budget));
    let base = page.parent().map(Path::to_path_buf).unwrap_or_default();
    let loaded = read_json(&dir.join("loaded.json"), 1 << 20).unwrap_or(Value::Null);
    for p in loaded.as_array().into_iter().flatten().filter_map(Value::as_str).take(MAX_FILES * 4) {
        if out.len() >= MAX_FILES {
            break;
        }
        let path = Path::new(p);
        let path = if path.is_absolute() { path.to_path_buf() } else { base.join(path) };
        if path == page {
            continue;
        }
        out.extend(read_source(&path, &mut budget));
    }
    out
}

/// The code-drawn canvases of the capture in `dir` (by id) and, where its source is found, the code painting each
/// (`source`: the item's `capture.source`, used when the folder doesn't say). Empty when the capture can't be read or
/// has no canvas. Cached by the capture.json's identity.
pub fn capture_code(dir: &Path, source: Option<&str>) -> Arc<HashMap<String, CodeLayer>> {
    let cap_path = dir.join("capture.json");
    let Some(mut key) = file_key(&cap_path) else { return Arc::default() };
    key ^= {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        source.hash(&mut h);
        file_key(&dir.join("source.json")).hash(&mut h);
        file_key(&dir.join("loaded.json")).hash(&mut h);
        h.finish()
    };
    if let Some(m) = captures().lock().unwrap_or_else(PoisonError::into_inner).get(&key) {
        return m.clone();
    }
    let made = Arc::new(make_capture_code(dir, &cap_path, source));
    let mut c = captures().lock().unwrap_or_else(PoisonError::into_inner);
    if c.len() >= CACHE {
        c.clear();
    }
    c.insert(key, made.clone());
    made
}

fn make_capture_code(dir: &Path, cap_path: &Path, source: Option<&str>) -> HashMap<String, CodeLayer> {
    let Some(cap) = read_json(cap_path, MAX_CAPTURE_BYTES) else { return HashMap::new() };
    let ids = canvas_ids(&cap);
    if ids.is_empty() {
        return HashMap::new();
    }
    let files = page_of(dir, &cap, source).map(|p| page_files(dir, &p)).unwrap_or_default();
    ids.into_iter()
        .map(|id| {
            let found = excerpt_for_canvas(&id, &files);
            let kind = found.as_ref().map_or(RevealKind::Dissolve, |f| f.1);
            (id, CodeLayer { kind, excerpt: found.map(|f| Arc::new(f.0)) })
        })
        .collect()
}

/// A code-rendered image sequence (`…/frames/dot_0000.png`): the script that writes its frames (in the frames' folder,
/// its `src`, the folder above or its `src`), the function that draws a frame, and its kind. None when the file name
/// isn't a numbered frame or no script writes that pattern (nothing is invented). Cached by the frame's path.
pub fn sequence_code(first_frame: &Path) -> Option<Arc<CodeLayer>> {
    let key = {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        "seq".hash(&mut h);
        first_frame.hash(&mut h);
        h.finish()
    };
    if let Some(m) = sequences().lock().unwrap_or_else(PoisonError::into_inner).get(&key) {
        return m.clone();
    }
    let made = make_sequence_code(first_frame).map(Arc::new);
    let mut c = sequences().lock().unwrap_or_else(PoisonError::into_inner);
    if c.len() >= CACHE {
        c.clear();
    }
    c.insert(key, made.clone());
    made
}

/// The prefix of a numbered frame's name: `dot_0000.png` → `dot`, `tex-12.png` → `tex` (None when there's no number).
pub fn frame_prefix(name: &str) -> Option<&str> {
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    let digits = stem.len() - stem.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    if digits < 2 {
        return None;
    }
    let head = stem.get(..stem.len() - digits)?;
    let prefix = head.trim_end_matches(['_', '-', '.']);
    (!prefix.is_empty() && prefix.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-')).then_some(prefix)
}

fn make_sequence_code(first_frame: &Path) -> Option<CodeLayer> {
    let name = first_frame.file_name()?.to_string_lossy().into_owned();
    let prefix = frame_prefix(&name)?.to_string();
    let dir = first_frame.parent()?;
    let mut dirs: Vec<PathBuf> = vec![dir.to_path_buf(), dir.join("src")];
    if let Some(up) = dir.parent() {
        dirs.push(up.to_path_buf());
        dirs.push(up.join("src"));
    }
    let mut budget = MAX_TOTAL_BYTES;
    let mut read = 0usize;
    for d in dirs {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        let mut paths: Vec<PathBuf> = entries.take(MAX_DIR_ENTRIES).filter_map(|e| e.ok().map(|e| e.path())).filter(|p| is_code(p)).collect();
        paths.sort();
        for p in paths {
            if read >= MAX_FILES {
                return None;
            }
            let Some(f) = read_source(&p, &mut budget) else { continue };
            read += 1;
            if let Some((excerpt, kind)) = excerpt_for_frames(&prefix, std::slice::from_ref(&f)) {
                return Some(CodeLayer { kind, excerpt: Some(Arc::new(excerpt)) });
            }
        }
    }
    None
}

// ---- matching ----------------------------------------------------------------------------------------------------

fn ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

const KEYWORDS: &[&str] = &[
    "if", "for", "while", "switch", "catch", "function", "return", "typeof", "new", "else", "do", "with", "await", "yield", "def", "class", "print", "and",
    "or", "not", "in", "is", "lambda", "elif",
];

/// A function in a file: its name and lines (0-based, inclusive).
#[derive(Clone, Debug)]
struct Func {
    name: String,
    start: usize,
    end: usize,
}

impl Func {
    fn len(&self) -> usize {
        self.end.saturating_sub(self.start).saturating_add(1)
    }
}

/// The identifier ending at byte `end` of `s` (trailing spaces skipped).
fn ident_before(s: &str, end: usize) -> Option<&str> {
    let head = s.get(..end)?.trim_end();
    let start = head.char_indices().rev().take_while(|(_, c)| ident_char(*c)).last().map(|(i, _)| i)?;
    let id = head.get(start..)?;
    (!id.is_empty() && !id.starts_with(|c: char| c.is_ascii_digit())).then_some(id)
}

/// The identifier starting at byte `start` of `s` (leading spaces skipped), and the byte after it.
fn ident_after(s: &str, start: usize) -> Option<(&str, usize)> {
    let tail = s.get(start..)?;
    let skip = tail.len() - tail.trim_start().len();
    let from = start + skip;
    let rest = s.get(from..)?;
    let len = rest.char_indices().take_while(|(_, c)| ident_char(*c)).last().map(|(i, c)| i + c.len_utf8())?;
    Some((rest.get(..len)?, from + len))
}

/// Byte offsets of `word` in `line` as a whole word.
fn word_at(line: &str, word: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = line.get(from..).and_then(|s| s.find(word)) {
        let at = from + i;
        let before = line.get(..at).and_then(|s| s.chars().next_back());
        let after = line.get(at + word.len()..).and_then(|s| s.chars().next());
        if !before.is_some_and(ident_char) && !after.is_some_and(ident_char) {
            out.push(at);
        }
        from = at + word.len().max(1);
        if out.len() > 64 {
            break;
        }
    }
    out
}

/// The JS function a line starts (its name and the byte the body search starts at).
fn js_header(line: &str) -> Option<(String, usize)> {
    for at in word_at(line, "function") {
        let after = at + "function".len();
        let tail = line.get(after..)?.trim_start().trim_start_matches('*');
        let skip = line.len() - tail.len();
        match ident_after(line, skip) {
            Some((name, end)) if line.get(end..).is_some_and(|r| r.trim_start().starts_with('(')) => return Some((name.to_string(), end)),
            _ if tail.trim_start().starts_with('(') => {
                // an anonymous function assigned: `name = function (`, `name: function (`
                let head = line.get(..at)?.trim_end();
                let head = head.strip_suffix('=').filter(|h| !h.ends_with(['=', '!', '<', '>'])).or_else(|| head.strip_suffix(':'))?;
                return ident_before(head, head.len()).map(|n| (n.to_string(), after));
            }
            _ => {}
        }
    }
    // `const name = (…) => {`, `let name = async x => {`
    let arrow = line.find("=>")?;
    let trimmed = line.trim_start();
    let decl = ["const ", "let ", "var "].iter().find_map(|k| trimmed.strip_prefix(k))?;
    let offset = line.len() - decl.len();
    let (name, end) = ident_after(line, offset)?;
    line.get(end..)?.trim_start().starts_with('=').then(|| (name.to_string(), arrow))
}

/// A method / shorthand function: `name(args) {` at the start of a line.
fn js_method(line: &str) -> Option<(String, usize)> {
    let trimmed = line.trim_start();
    let offset = line.len() - trimmed.len();
    let (name, end) = ident_after(line, offset)?;
    if KEYWORDS.contains(&name) || !line.get(end..)?.trim_start().starts_with('(') || !line.trim_end().ends_with('{') {
        return None;
    }
    Some((name.to_string(), end))
}

/// The line where the `{ … }` block opening at or after (`line`, `col`) closes (strings, template literals and
/// comments skipped). None when no `{` opens within two lines or it never closes.
fn block_end(lines: &[&str], line: usize, col: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut opened = false;
    let mut quote: Option<char> = None;
    let mut block_comment = false;
    for (li, text) in lines.iter().enumerate().skip(line).take(MAX_LINES) {
        if !opened && li > line + 2 {
            return None;
        }
        let from = if li == line { col.min(text.len()) } else { 0 };
        let mut chars = text.get(from..).unwrap_or("").chars().peekable();
        while let Some(c) = chars.next() {
            if block_comment {
                if c == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    block_comment = false;
                }
                continue;
            }
            if let Some(q) = quote {
                if c == '\\' {
                    chars.next();
                } else if c == q {
                    quote = None;
                }
                continue;
            }
            match c {
                '/' if chars.peek() == Some(&'/') => break,
                '/' if chars.peek() == Some(&'*') => {
                    chars.next();
                    block_comment = true;
                }
                '\'' | '"' | '`' => quote = Some(c),
                '{' => {
                    depth += 1;
                    opened = true;
                }
                '}' if opened => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Some(li);
                    }
                }
                _ => {}
            }
        }
        // a string never spans lines (except template literals)
        if quote != Some('`') {
            quote = None;
        }
    }
    None
}

fn indent(line: &str) -> usize {
    line.chars().take_while(|c| *c == ' ' || *c == '\t').map(|c| if c == '\t' { 4 } else { 1 }).sum()
}

/// The functions of a file (JS, inline scripts of HTML, Python), at most [`MAX_FUNCS`].
fn functions(lines: &[&str], python: bool) -> Vec<Func> {
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate().take(MAX_LINES) {
        if out.len() >= MAX_FUNCS {
            break;
        }
        if python {
            let t = line.trim_start();
            let Some(rest) = t.strip_prefix("def ").or_else(|| t.strip_prefix("async def ")) else { continue };
            let Some(name) = rest.split('(').next().map(str::trim).filter(|n| !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_')) else {
                continue;
            };
            let base = indent(line);
            let mut end = i;
            for (j, l) in lines.iter().enumerate().skip(i + 1).take(MAX_LINES) {
                if l.trim().is_empty() || l.trim_start().starts_with('#') {
                    continue;
                }
                if indent(l) <= base {
                    break;
                }
                end = j;
            }
            out.push(Func { name: name.to_string(), start: i, end });
            continue;
        }
        let Some((name, col)) = js_header(line).or_else(|| js_method(line)) else { continue };
        let end = block_end(lines, i, col).unwrap_or(i);
        out.push(Func { name, start: i, end });
    }
    out
}

/// A file's lines (at most [`MAX_LINES`]).
fn lines_of(text: &str) -> Vec<&str> {
    text.lines().take(MAX_LINES).collect()
}

fn is_python(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".py")
}

/// The smallest function containing line `li`.
fn enclosing(funcs: &[Func], li: usize) -> Option<&Func> {
    funcs.iter().filter(|f| f.start <= li && li <= f.end).min_by_key(|f| f.len())
}

/// A display line: tabs as spaces, no trailing space, at most [`MAX_LINE_CHARS`].
fn tidy(line: &str) -> String {
    let s = line.replace('\t', "    ");
    let s = s.trim_end();
    if s.chars().count() > MAX_LINE_CHARS { s.chars().take(MAX_LINE_CHARS).collect::<String>() + "\u{2026}" } else { s.to_string() }
}

/// Lines `start..=end` of a file as an excerpt (at most [`MAX_EXCERPT_LINES`]) and the kind of the whole stretch.
fn excerpt(file: &SourceFile, lines: &[&str], name: &str, start: usize, end: usize) -> Option<(Excerpt, RevealKind)> {
    let end = end.min(lines.len().checked_sub(1)?);
    if start > end {
        return None;
    }
    let body = lines.get(start..=end.min(start.saturating_add(400)))?;
    let kind = detect_kind(&body.join("\n"), &file.name);
    let shown: Vec<String> = body.iter().take(MAX_EXCERPT_LINES).map(|l| tidy(l)).collect();
    if shown.iter().all(|l| l.trim().is_empty()) {
        return None;
    }
    Some((Excerpt { file: file.name.clone(), func: name.to_string(), first_line: start + 1, lines: shown }, kind))
}

/// The variable a value at byte `at` of `line` is assigned to (`x = …`, `const a = 1, x = …`), if any.
fn assigned(line: &str, at: usize) -> Option<String> {
    let head = line.get(..at)?;
    let b = head.as_bytes();
    let mut i = b.len();
    while i > 0 {
        i -= 1;
        if b.get(i) != Some(&b'=') {
            continue;
        }
        let prev = i.checked_sub(1).and_then(|p| b.get(p)).copied();
        let next = b.get(i + 1).copied();
        if matches!(prev, Some(b'=' | b'!' | b'<' | b'>')) || matches!(next, Some(b'=' | b'>')) {
            continue;
        }
        // only spaces / the call's own start between the `=` and the value
        return ident_before(head, i).map(str::to_string);
    }
    None
}

/// Occurrences of `var.` (a whole-word variable followed by a dot) in `lines`.
fn uses(lines: &[&str], var: &str) -> usize {
    lines.iter().map(|l| word_at(l, var).into_iter().filter(|&at| l.get(at + var.len()..).is_some_and(|r| r.starts_with('.'))).count()).sum()
}

/// The function that paints canvas `id` in `files` (see the module docs) and the kind of picture it makes.
pub fn excerpt_for_canvas(id: &str, files: &[SourceFile]) -> Option<(Excerpt, RevealKind)> {
    if id.is_empty() || files.is_empty() {
        return None;
    }
    let calls: Vec<String> = ["'", "\"", "`"].iter().flat_map(|q| [format!("({q}{id}{q})"), format!("({q}#{id}{q})")]).collect();
    let parsed: Vec<(Vec<&str>, Vec<Func>)> = files
        .iter()
        .map(|f| {
            let lines = lines_of(&f.text);
            let funcs = functions(&lines, is_python(&f.name));
            (lines, funcs)
        })
        .collect();
    let mut ctx_vars: Vec<String> = Vec::new();
    // a canvas with an id is also a global of that name (`cv.getContext('2d')` with no lookup at all)
    let mut canvas_vars: Vec<String> = id.chars().all(|c| c.is_alphanumeric() || c == '_').then(|| id.to_string()).into_iter().collect();
    // (file, line) of the first reference and of an inline context use
    let mut first: Option<(usize, usize)> = None;
    let mut inline: Option<(usize, usize)> = None;
    for (fi, (lines, _)) in parsed.iter().enumerate() {
        for (li, line) in lines.iter().enumerate() {
            for call in &calls {
                let mut from = 0;
                while let Some(i) = line.get(from..).and_then(|s| s.find(call.as_str())) {
                    let at = from + i;
                    from = at + call.len();
                    first.get_or_insert((fi, li));
                    let rest = line.get(from..).unwrap_or("").trim_start();
                    let var = assigned(line, at);
                    match (rest.starts_with(".getContext"), var) {
                        (true, Some(v)) if !ctx_vars.contains(&v) => ctx_vars.push(v),
                        (false, Some(v)) if !canvas_vars.contains(&v) => canvas_vars.push(v),
                        (true, None) | (false, None) => {
                            inline.get_or_insert((fi, li));
                        }
                        _ => {}
                    }
                    if ctx_vars.len() + canvas_vars.len() > 16 {
                        break;
                    }
                }
            }
        }
    }
    // the canvas's context, wherever it is taken: `x = cv.getContext(…)`
    for cv in &canvas_vars {
        let pat = format!("{cv}.getContext");
        for (fi, (lines, _)) in parsed.iter().enumerate() {
            for (li, line) in lines.iter().enumerate() {
                for at in word_at(line, cv) {
                    if !line.get(at..).is_some_and(|r| r.starts_with(&pat)) {
                        continue;
                    }
                    first.get_or_insert((fi, li));
                    let after = line.get(at + pat.len()..).unwrap_or("");
                    let call_end = after.find(')').map_or(after.len(), |e| e + 1);
                    let chained = after.get(call_end..).is_some_and(|r| r.trim_start().starts_with('.'));
                    match assigned(line, at) {
                        Some(v) if !chained && !ctx_vars.contains(&v) && ctx_vars.len() < 16 => ctx_vars.push(v),
                        None => {
                            inline.get_or_insert((fi, li));
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    let first = first?;
    // the function using the context the most (a short one first)
    let mut best: Option<(usize, usize, usize, usize)> = None; // (uses, len, file, func)
    for (fi, (lines, funcs)) in parsed.iter().enumerate() {
        for (k, f) in funcs.iter().enumerate() {
            let body = lines.get(f.start..=f.end.min(lines.len().saturating_sub(1))).unwrap_or(&[]);
            let n: usize = ctx_vars.iter().map(|v| uses(body, v)).sum();
            if n == 0 {
                continue;
            }
            let long = f.len() > LONG_FUNC;
            let better = match best {
                None => true,
                Some((bn, bl, _, _)) => {
                    let blong = bl > LONG_FUNC;
                    (blong && !long) || (blong == long && (n > bn || (n == bn && f.len() < bl)))
                }
            };
            if better {
                best = Some((n, f.len(), fi, k));
            }
        }
    }
    let (fi, func) = match best {
        Some((_, _, fi, k)) => (fi, parsed.get(fi)?.1.get(k)?.clone()),
        None => {
            let (fi, li) = inline.unwrap_or(first);
            let (lines, funcs) = parsed.get(fi)?;
            match enclosing(funcs, li) {
                Some(f) => (fi, f.clone()),
                // top-level code: the lines around the reference
                None => (fi, Func { name: format!("line {}", li + 1), start: li.saturating_sub(3), end: (li + 12).min(lines.len().saturating_sub(1)) }),
            }
        }
    };
    let (lines, _) = parsed.get(fi)?;
    excerpt(files.get(fi)?, lines, &func.name, func.start, func.end)
}

/// The function that really drew a canvas, from the call stacks of a trace of its code (LARP-29,
/// [`crate::code_trace`]): `stacks` are each drawing call's page frames (file name, line; innermost first) with how
/// many calls had them. Of the functions those frames sit in (the page and the scripts it loaded, as
/// [`capture_code`] reads them), the one whose lines split the drawing best: in at least half of the calls, at
/// most [`LONG_FUNC`] lines, more than one of its lines drawing; scored by its share of the calls × how many of its
/// lines drew (a scene function calling its layers line by line beats a one-line `renderAt` and a tiny helper), the
/// shorter one on a tie. None when no function qualifies (the caller keeps its excerpt). `cache`: the trace's id.
pub fn painting_function(dir: &Path, source: Option<&str>, stacks: &[(Vec<(String, usize)>, u64)], cache: u64) -> Option<Arc<CodeLayer>> {
    type Painting = Mutex<HashMap<u64, Option<Arc<CodeLayer>>>>;
    static C: std::sync::OnceLock<Painting> = std::sync::OnceLock::new();
    let memo = C.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(m) = memo.lock().unwrap_or_else(PoisonError::into_inner).get(&cache) {
        return m.clone();
    }
    let made = page_of(dir, &Value::Null, source)
        .and_then(|page| best_painting(&page_files(dir, &page), stacks))
        .map(|(e, kind)| Arc::new(CodeLayer { kind, excerpt: Some(Arc::new(e)) }));
    let mut m = memo.lock().unwrap_or_else(PoisonError::into_inner);
    if m.len() >= CACHE {
        m.clear();
    }
    m.insert(cache, made.clone());
    made
}

/// [`painting_function`] over source `files`.
pub fn best_painting(files: &[SourceFile], stacks: &[(Vec<(String, usize)>, u64)]) -> Option<(Excerpt, RevealKind)> {
    let parsed: Vec<(Vec<&str>, Vec<Func>)> = files
        .iter()
        .map(|f| {
            let lines = lines_of(&f.text);
            let funcs = functions(&lines, is_python(&f.name));
            (lines, funcs)
        })
        .collect();
    // (file, function start) → (calls, lines of it that drew)
    let mut per: HashMap<(usize, usize), (u64, std::collections::BTreeSet<usize>)> = HashMap::new();
    let mut total = 0u64;
    for (frames, n) in stacks.iter().take(4096) {
        total = total.saturating_add(*n);
        let mut seen: Vec<(usize, usize)> = Vec::new();
        for (file, line) in frames.iter().take(16) {
            let Some(fi) = files.iter().position(|f| &f.name == file) else { continue };
            let Some((_, funcs)) = parsed.get(fi) else { continue };
            let Some(f) = enclosing(funcs, line.saturating_sub(1)) else { continue };
            let key = (fi, f.start);
            let e = per.entry(key).or_default();
            if !seen.contains(&key) {
                e.0 = e.0.saturating_add(*n);
                seen.push(key);
            }
            if e.1.len() < 64 {
                e.1.insert(*line);
            }
        }
    }
    if total == 0 {
        return None;
    }
    let mut best: Option<(f64, usize, (usize, usize))> = None; // (score, len, key)
    for (key, (calls, lines)) in &per {
        let Some(f) = parsed.get(key.0).and_then(|p| p.1.iter().find(|f| f.start == key.1)) else { continue };
        let share = *calls as f64 / total as f64;
        if share < 0.5 || f.len() > LONG_FUNC || lines.len() < 2 {
            continue;
        }
        let score = share * lines.len().min(16) as f64;
        let better = match best {
            None => true,
            Some((bs, bl, _)) => score > bs + 1e-9 || ((score - bs).abs() <= 1e-9 && f.len() < bl),
        };
        if better {
            best = Some((score, f.len(), *key));
        }
    }
    let (_, _, (fi, start)) = best?;
    let (lines, funcs) = parsed.get(fi)?;
    let f = funcs.iter().find(|f| f.start == start)?;
    excerpt(files.get(fi)?, lines, &f.name, f.start, f.end)
}

/// Whether `line` writes numbered frames named `prefix…`: `'dot_%04d.png'`, `f"dot_{i:04d}.png"`, `` `dot_${n}` ``,
/// `'dot_' + n` (a frame's literal name, `dot_0000.png`, is not a writer).
fn writes_frames(line: &str, prefix: &str) -> bool {
    let mut from = 0;
    while let Some(i) = line.get(from..).and_then(|s| s.find(prefix)) {
        let at = from + i;
        from = at + prefix.len().max(1);
        let before = line.get(..at).and_then(|s| s.chars().next_back());
        if before.is_some_and(ident_char) {
            continue;
        }
        let rest = line.get(at + prefix.len()..).unwrap_or("");
        let rest = rest.trim_start_matches(['_', '-', '.']);
        if rest.starts_with(['%', '{']) || rest.starts_with("${") {
            return true;
        }
        let quoted = rest.strip_prefix(['\'', '"']).map(str::trim_start);
        if quoted.is_some_and(|r| r.starts_with('+')) {
            return true;
        }
    }
    false
}

/// Names of functions called on `line` (`name(`, not `obj.name(`, not keywords).
fn calls_on(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let mut k = 0;
    while k < chars.len() {
        let Some(&(at, c)) = chars.get(k) else { break };
        if !ident_char(c) || c.is_ascii_digit() || chars.get(k.wrapping_sub(1)).is_some_and(|p| ident_char(p.1) || p.1 == '.') {
            k += 1;
            continue;
        }
        let mut e = k;
        while chars.get(e).is_some_and(|p| ident_char(p.1)) {
            e += 1;
        }
        let end = chars.get(e).map_or(line.len(), |p| p.0);
        let name = line.get(at..end).unwrap_or("");
        let next = line.get(end..).unwrap_or("").trim_start();
        if next.starts_with('(') && !KEYWORDS.contains(&name) && out.len() < 32 {
            out.push(name.to_string());
        }
        k = e.max(k + 1);
    }
    out
}

/// The function that draws the frames a script writes as `prefix…` (`dot_%04d.png`) and its kind: of the functions
/// called on that line (or a few lines around it) and defined in the file, the longest; else the function around the
/// line. None when no file writes that pattern.
pub fn excerpt_for_frames(prefix: &str, files: &[SourceFile]) -> Option<(Excerpt, RevealKind)> {
    if prefix.is_empty() {
        return None;
    }
    for f in files {
        let lines = lines_of(&f.text);
        let Some(li) = lines.iter().position(|l| writes_frames(l, prefix)) else { continue };
        let funcs = functions(&lines, is_python(&f.name));
        let near = lines.get(li.saturating_sub(6)..=(li + 2).min(lines.len().saturating_sub(1))).unwrap_or(&[]);
        let called: Vec<String> = near.iter().flat_map(|l| calls_on(l)).collect();
        let pick =
            funcs.iter().filter(|g| called.contains(&g.name) && !(g.start <= li && li <= g.end)).max_by_key(|g| g.len()).or_else(|| enclosing(&funcs, li));
        if let Some(g) = pick {
            return excerpt(f, &lines, &g.name, g.start, g.end);
        }
        let (a, b) = (li.saturating_sub(8), (li + 8).min(lines.len().saturating_sub(1)));
        return excerpt(f, &lines, &format!("line {}", li + 1), a, b);
    }
    None
}

/// What kind of picture `code` (a function's text, from file `file`) draws: keyword counts (see the module docs), the
/// file name counting three times; none → [`RevealKind::Dissolve`]. Ties go dots, then waves, then lines.
pub fn detect_kind(code: &str, file: &str) -> RevealKind {
    const WAVE: &[&str] = &["wave", "analyser", "analyzer", "fft", "spectrum", "envelope", "oscillo", "audio", "amplitude", "bass", "frequenc"];
    const DOTS: &[&str] = &["dot", "grid", "dither", "bayer", "particle", "pixel", "stipple", "halftone", "speck"];
    const LINES: &[&str] = &["stroke", "lineto", "moveto", "bezier", "quadraticcurveto", "polyline"];
    let code = code.to_lowercase();
    let file = file.to_lowercase();
    let count = |words: &[&str]| words.iter().map(|w| code.matches(w).count().saturating_add(3 * file.matches(w).count())).sum::<usize>();
    // a grid loop (two loops or more) filling small rects / arcs, or stepping by a dot pitch (`+= SP`), is a dot field too
    // (the dot-art renderers)
    let grid = ["for (", "for(", "for "].iter().map(|f| code.matches(f).count()).sum::<usize>() >= 2
        && (code.contains("rect(") || code.contains("arc(") || code.contains("+= sp"));
    let (w, d, l) = (count(WAVE), count(DOTS).saturating_add(if grid { 2 } else { 0 }), count(LINES));
    if w == 0 && d == 0 && l == 0 {
        RevealKind::Dissolve
    } else if d >= w && d >= l {
        RevealKind::Dots
    } else if w >= l {
        RevealKind::Wave
    } else {
        RevealKind::Lines
    }
}

#[cfg(test)]
#[path = "code_source_tests.rs"]
mod tests;

//! The renderer: load a page, run its scripts on the virtual clock, paint stills or record the capture.

use crate::snap;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyrender::{ImageRenderer, PaintScene};
use blitz_dom::{BaseDocument, Document as _, DocumentConfig};
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request};
use blitz_traits::shell::{ColorScheme, Viewport};
use blitz_vibey_script::{FetchError, ScriptDocument, ScriptFetcher};
use url::Url;

/// http(s) resources (CDN scripts, web fonts) are downloaded once into a cache folder, so a page records the same
/// way offline after its first run (https only, named by the SHA-256 of the address); file: and data: are read
/// directly. A page never reaches this computer's or the local network's web services ([`private_host`], [`PublicOnly`]).
fn load_url(url: &Url, cache: &Path) -> Result<Vec<u8>, String> {
    match url.scheme() {
        "file" => std::fs::read(url.to_file_path().map_err(|_| "bad file url")?).map_err(|e| e.to_string()),
        "data" => {
            let d = data_url::DataUrl::process(url.as_str()).map_err(|e| format!("{e:?}"))?;
            Ok(d.decode_to_vec().map_err(|e| format!("{e:?}"))?.0)
        }
        "http" | "https" => {
            if private_host(url) {
                return Err(format!("{url}: a local or private network address (pages may not load from those)"));
            }
            if url.scheme() == "http" {
                return download(url.as_str());
            }
            use sha2::Digest;
            let name: String = sha2::Sha256::digest(url.as_str().as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
            let f = cache.join(name);
            if !f.exists() {
                let body = download(url.as_str())?;
                std::fs::create_dir_all(cache).map_err(|e| e.to_string())?;
                // write then rename: a stopped run never leaves half a file in the cache
                let tmp = f.with_extension(format!("part{}", std::process::id()));
                std::fs::write(&tmp, &body).and_then(|_| std::fs::rename(&tmp, &f)).map_err(|e| e.to_string())?;
                return Ok(body);
            }
            std::fs::read(&f).map_err(|e| e.to_string())
        }
        s => Err(format!("unsupported scheme {s}")),
    }
}

/// This computer (loopback, 0.0.0.0) or a local network (private, link-local, shared/CGNAT, unique-local) address.
fn private_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(a) => {
            let o = a.octets();
            a.is_loopback() || a.is_private() || a.is_link_local() || a.is_unspecified() || a.is_broadcast() || o[0] == 0 || (o[0] == 100 && o[1] & 0xc0 == 64)
        }
        std::net::IpAddr::V6(a) => match a.to_ipv4_mapped() {
            Some(v4) => private_ip(v4.into()),
            None => a.is_loopback() || a.is_unspecified() || a.segments()[0] & 0xffc0 == 0xfe80 || a.segments()[0] & 0xfe00 == 0xfc00,
        },
    }
}

/// An http(s) address naming this computer or a local network address outright (`localhost`, `127.0.0.1`, `[::1]`,
/// `169.254.169.254`...); a name that only resolves to one is stopped at connect time ([`PublicOnly`]).
fn private_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(a)) => private_ip(a.into()),
        Some(url::Host::Ipv6(a)) => private_ip(a.into()),
        Some(url::Host::Domain(d)) => {
            let d = d.trim_end_matches('.').to_ascii_lowercase();
            d == "localhost" || d.ends_with(".localhost")
        }
        None => true,
    }
}

/// Name lookups for page downloads that drop local and private network addresses ([`private_ip`]), so neither a
/// redirect nor a name pointing there reaches a service on this computer or its network. A configured proxy is
/// reached as usual.
#[derive(Debug)]
struct PublicOnly;
impl ureq::unversioned::resolver::Resolver for PublicOnly {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let all = ureq::unversioned::resolver::DefaultResolver::default().resolve(uri, config, timeout)?;
        if config.proxy().is_some_and(|p| uri.host() == Some(p.host())) {
            return Ok(all);
        }
        let mut out = self.empty();
        for a in all.iter().filter(|a| !private_ip(a.ip())) {
            out.push(*a);
        }
        if out.is_empty() {
            let why = format!("{} is a local or private network address (pages may not load from those)", uri.host().unwrap_or_default());
            return Err(ureq::Error::Io(std::io::Error::new(std::io::ErrorKind::PermissionDenied, why)));
        }
        Ok(out)
    }
}

/// Largest resource downloaded (bytes).
const DOWNLOAD_LIMIT: u64 = 64 << 20;

fn download(url: &str) -> Result<Vec<u8>, String> {
    let _ = rustls_rustcrypto::provider().install_default();
    let config = ureq::Agent::config_builder()
        .tls_config(ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
        .timeout_global(Some(std::time::Duration::from_secs(60)))
        .user_agent("Mozilla/5.0 Chrome/140")
        .build();
    let agent = ureq::Agent::with_parts(config, ureq::unversioned::transport::DefaultConnector::new(), PublicOnly);
    let resp = agent.get(url).call().map_err(|e| format!("download failed {url}: {e}"))?;
    resp.into_body().with_config().limit(DOWNLOAD_LIMIT).read_to_vec().map_err(|e| format!("download failed {url}: {e}"))
}

/// The HyperFrames runtime a root page needs, like tools/capture/sources.mjs `hyperframesOf`: the copy installed
/// next to the project (node_modules, looking up the folder tree), else the CDN copy of the project's version.
fn hyperframes_runtime(page: &Path) -> String {
    let mut dir = page.parent();
    while let Some(d) = dir {
        let f = d.join("node_modules/hyperframes/dist/hyperframe.runtime.iife.js");
        if f.is_file()
            && let Ok(u) = Url::from_file_path(&f)
        {
            return u.to_string();
        }
        dir = d.parent();
    }
    let pj = page.parent().and_then(|d| std::fs::read_to_string(d.join("package.json")).ok()).unwrap_or_default();
    let ver = pj
        .find("hyperframes@")
        .map(|i| i + 12)
        .or_else(|| pj.find("\"hyperframes\"").and_then(|i| pj.get(i + 13..)?.find('"').map(|j| i + 13 + j + 1)))
        .and_then(|i| pj.get(i..))
        .map(|rest| rest.trim_start_matches(['^', '~']).chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-').collect::<String>())
        .filter(|v| v.starts_with(|c: char| c.is_ascii_digit()));
    let at = ver.map(|v| format!("@{v}")).unwrap_or_default();
    format!("https://cdn.jsdelivr.net/npm/hyperframes{at}/dist/hyperframe.runtime.iife.js")
}

/// `-webkit-text-stroke*` -> `--nb-text-stroke*`: Stylo parses the property only in Gecko builds; as a custom property
/// it cascades and inherits the same way, and Blitz paint draws it (blitz-paint text_stroke).
/// `paint-order:` declarations -> `--nb-paint-order:` likewise (Stylo's Servo build leaves the SVG properties off), so
/// the snapshot can tell a stroke painted under the fill (snap.rs).
fn rewrite_text_stroke(s: String) -> String {
    let s = if s.contains("-webkit-text-stroke") { s.replace("-webkit-text-stroke", "--nb-text-stroke") } else { s };
    if !s.contains("paint-order") {
        return s;
    }
    let mut out = String::with_capacity(s.len() + 16);
    let mut rest = s.as_str();
    while let Some(i) = rest.find("paint-order") {
        let (head, tail) = rest.split_at(i);
        let after = &tail["paint-order".len()..];
        out.push_str(head);
        if !head.ends_with(|c: char| c == '-' || c.is_alphanumeric()) && after.trim_start().starts_with(':') {
            out.push_str("--nb-");
        }
        out.push_str("paint-order");
        rest = after;
    }
    out.push_str(rest);
    out
}

/// A layout page's caption regions (`data-captions`) get two hidden probe words right inside them, a plain one and
/// one with class `active`, so the snapshot can read the look the page's CSS gives a caption word and the spoken word
/// (snap.rs `captions_record`); the probes are never painted.
fn with_caption_probes(html: &str) -> String {
    const PROBES: &str = "<span data-cap-probe=\"word\" class=\"word\" style=\"position:absolute;visibility:hidden\">Ag</span>\
<span data-cap-probe=\"active\" class=\"word active\" style=\"position:absolute;visibility:hidden\">Ag</span>";
    let mut out = String::with_capacity(html.len() + 512);
    let mut rest = html;
    while let Some(i) = rest.find("data-captions") {
        // only the attribute inside a tag (not `[data-captions]` in a style sheet or a script)
        let before = &rest[..i];
        let in_tag = before.rfind('<').is_some_and(|lt| before.rfind('>').is_none_or(|gt| lt > gt));
        let ws = before.ends_with(|c: char| c.is_whitespace());
        let after = rest[i + 13..].chars().next().is_some_and(|c| c == '=' || c == '>' || c == '/' || c.is_whitespace());
        if !(in_tag && ws && after) {
            out.push_str(&rest[..i + 13]);
            rest = &rest[i + 13..];
            continue;
        }
        // the end of the tag that carries the attribute (a `>` outside quotes)
        let (mut q, mut end) = (None, None);
        for (k, c) in rest[i..].char_indices() {
            match (q, c) {
                (None, '"' | '\'') => q = Some(c),
                (Some(x), c) if c == x => q = None,
                (None, '>') => {
                    end = Some(i + k + 1);
                    break;
                }
                _ => {}
            }
        }
        let Some(e) = end else { break };
        out.push_str(&rest[..e]);
        out.push_str(PROBES);
        rest = &rest[e..];
    }
    out.push_str(rest);
    out
}

fn is_text_resource(url: &Url) -> bool {
    let p = url.path().to_ascii_lowercase();
    [".html", ".htm", ".css", ".svg", ".js", ".mjs"].iter().any(|e| p.ends_with(e))
}

struct Net {
    cache: PathBuf,
    log: std::sync::Mutex<Vec<String>>,
    loaded: Loaded,
}

/// In a capture folder: the local files the page read ([`Loaded`]), a JSON list of paths.
pub const LOADED: &str = "loaded.json";

/// The local files a page read or asked for and did not find (file: URLs: images, styles, scripts, fonts), wherever
/// they are (`../`, absolute paths):
/// written to `loaded.json` with a capture, so capture reuse can tell when one of them changed.
type Loaded = Arc<std::sync::Mutex<std::collections::BTreeSet<PathBuf>>>;

fn note_loaded(loaded: &Loaded, url: &Url) {
    if url.scheme() == "file"
        && let Ok(p) = url.to_file_path()
    {
        loaded.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(p);
    }
}
impl NetProvider for Net {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        match load_url(&request.url, &self.cache) {
            Ok(b) => {
                note_loaded(&self.loaded, &request.url);
                let b = if is_text_resource(&request.url) {
                    match String::from_utf8(b) {
                        Ok(t) => rewrite_text_stroke(t).into_bytes(),
                        Err(e) => e.into_bytes(),
                    }
                } else {
                    b
                };
                handler.bytes(request.url.to_string(), Bytes::from(b))
            }
            Err(e) => {
                // a local file that was not there is listed too: the capture is reused only while it is still missing
                note_loaded(&self.loaded, &request.url);
                self.log.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(format!("net: {e}"));
                handler.error(request.url.to_string(), e)
            }
        }
    }
}

/// What page script may load: a script it runs (`<script src>`, `import`) or data handed back to it (`fetch()`,
/// `XMLHttpRequest`). A local file inside the page's folder (symlinks resolved) is either; outside it, a script file
/// (.js / .mjs / .cjs) runs, but nothing comes back to script as data. Images, styles and fonts the page draws (the
/// [`Net`] loads) are not limited to the folder.
fn may_load(url: &Url, root: &Path, data: bool) -> Result<(), String> {
    if url.scheme() != "file" {
        return Ok(());
    }
    let p = url.to_file_path().map_err(|_| format!("{url}: bad file url"))?;
    // the real file (a missing one: its real folder), so a link out of the folder counts as outside
    let real = std::fs::canonicalize(&p)
        .or_else(|e| match (p.parent(), p.file_name()) {
            (Some(d), Some(n)) => std::fs::canonicalize(d).map(|d| d.join(n)),
            _ => Err(e),
        })
        .unwrap_or(p);
    let script = !data && real.extension().is_some_and(|e| ["js", "mjs", "cjs"].iter().any(|x| e.eq_ignore_ascii_case(x)));
    if real.starts_with(root) || script {
        Ok(())
    } else {
        Err(format!(
            "{url}: outside the page's folder ({})",
            if data { "a page's script reads only files in its own folder" } else { "only a .js / .mjs file runs from there" }
        ))
    }
}

struct Fetcher {
    net: Arc<Net>,
    /// The page's folder (real path): what its script may read ([`may_load`]).
    root: PathBuf,
    inject: HashMap<String, String>,
}
impl Fetcher {
    fn load(&self, url: &Url, data: bool) -> Result<String, FetchError> {
        if let Some(code) = self.inject.get(url.path()) {
            return Ok(code.clone());
        }
        let bytes = may_load(url, &self.root, data).and_then(|()| load_url(url, &self.net.cache));
        // a local file that was not there is listed too: the capture is reused only while it is still missing
        note_loaded(&self.net.loaded, url);
        if let Err(e) = &bytes {
            self.net.log.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(format!("refused or failed: {e}"));
        }
        bytes.map_err(FetchError::InvalidData).and_then(|b| String::from_utf8(b).map_err(|e| FetchError::InvalidData(e.to_string()))).map(rewrite_text_stroke)
    }
}
impl ScriptFetcher for Fetcher {
    fn fetch(&self, url: &Url) -> Result<String, FetchError> {
        self.load(url, false)
    }
    fn fetch_data(&self, url: &Url) -> Result<String, FetchError> {
        self.load(url, true)
    }
}

/// Most loop steps one run of page script takes (Boa counts them per function call). `while (true) {}` stops after a
/// few seconds instead of hanging the run; the heaviest corpus page takes far fewer (see the tests).
const LOOP_LIMIT: u64 = 100_000_000;
/// How Boa words the error when [`LOOP_LIMIT`] is passed.
const LOOP_ERROR: &str = "maximum number of iteration loops";
/// How the run's error says page script hit [`LOOP_LIMIT`] (the browser route would hang the same way: not tried).
pub const NEVER_FINISHES: &str = "the page's script never finishes";
/// What a renderer call answers once page script hit [`LOOP_LIMIT`].
const STUCK: &str = "stuck:";

/// Browser bits capture-page.js touches that Blitz's DOM does not have yet (stubs: enough to load and run).
const PRESHIM: &str = include_str!("preshim.js");

/// What to do with one page.
#[derive(Debug, Clone)]
pub struct Opts {
    /// The page (.html / .htm / .svg).
    pub page: PathBuf,
    /// Output folder (created).
    pub out: PathBuf,
    pub seconds: f64,
    pub fps: f64,
    /// Capture start (s).
    pub start: f64,
    pub size: (u32, u32),
    /// Stills to paint (s), `frame_<i>.png` (not with `capture`).
    pub times: Vec<f64>,
    /// Folder for http(s) resources (CDN scripts and fonts), filled on a miss.
    pub cache: PathBuf,
    /// Extra font folder (.ttf / .otf) on top of the engine's bundled library.
    pub fonts: Option<PathBuf>,
    /// capture-page.js source; None: the copy built in (tools/capture/capture-page.js).
    pub capture_page: Option<String>,
    /// Time control (capture.mjs --control); None: auto.
    pub control: Option<String>,
    /// Record every frame into capture.json (the capture format) instead of painting stills.
    pub capture: bool,
    /// Reference stills (`ref_<i>.png`) with `capture`.
    pub refs: usize,
    /// Debug: the JS snapshot (capture-page.js __capSnap) into capture.json instead of the native one.
    pub snap: bool,
    /// Copy page CSS into inline SVG before painting (on by default).
    pub svg_fix: bool,
    /// Debug: JS to evaluate after load (after a seek to the second value when given); printed, nothing else runs.
    pub probe: Option<(String, Option<String>)>,
    /// Facts about the picture under the page (`--face x0,y0,x1,y1`, `--front ...`: page pixels), given to the page
    /// as CSS variables (`--face-left|top|right|bottom|width|height`) and `window.assembly.face` `[x0, y0, x1, y1]`.
    pub facts: Vec<(String, [f64; 4])>,
    /// The page's text to use instead of reading `page` (which stays its address: relative URLs resolve against it).
    /// The engine's native three.js route records a page's HTML without its 3D script this way.
    pub source: Option<String>,
    /// What plays under each footage slot of a layout page over its time (`--slots`, from the engine's `page.place`):
    /// `{"<slot>": [[from, to, src, rate, "media", "speaker"|null], ...]}` in page seconds, given to the page as
    /// `window.assembly.slots.<slot>` = `{src, media, speaker}` at the frame being drawn (null between clips).
    pub slots: Option<serde_json::Value>,
    /// Named times from the engine's `page times=` (`--page-times`, the page's own seconds): `window.assembly.times`.
    pub page_times: Option<serde_json::Value>,
}

impl Opts {
    /// Defaults for `page` into `out`: 8 s at 30 fps, 1920x1080, the user cache folder.
    pub fn new(page: impl Into<PathBuf>, out: impl Into<PathBuf>) -> Self {
        Opts {
            page: page.into(),
            out: out.into(),
            seconds: 8.0,
            fps: 30.0,
            start: 0.0,
            size: (1920, 1080),
            times: vec![],
            cache: default_cache(),
            fonts: None,
            capture_page: None,
            control: None,
            capture: false,
            refs: 0,
            snap: false,
            svg_fix: true,
            probe: None,
            facts: Vec::new(),
            source: None,
            slots: None,
            page_times: None,
        }
    }
}

/// Names a fact may have (`--<name> x0,y0,x1,y1`): the face area under the page, the thing in front of the person.
pub const FACTS: [&str; 2] = ["face", "front"];

/// `x0,y0,x1,y1` (page pixels) as a box; None when not four finite numbers with x0 < x1 and y0 < y1.
pub fn parse_fact(v: &str) -> Option<[f64; 4]> {
    let n: Vec<f64> = v.split(',').filter_map(|x| x.trim().parse().ok()).filter(|x: &f64| x.is_finite()).collect();
    match n[..] {
        [a, b, c, d] if a < c && b < d => Some([a, b, c, d]),
        _ => None,
    }
}

/// The facts as the first tags of the page's head: CSS variables on `:root` and `window.assembly` (capture.mjs
/// gives the browser route the same).
pub fn facts_head(facts: &[(String, [f64; 4])]) -> String {
    if facts.is_empty() {
        return String::new();
    }
    let (mut css, mut js) = (String::new(), Vec::new());
    for (k, [x0, y0, x1, y1]) in facts {
        let w = x1 - x0;
        let h = y1 - y0;
        css.push_str(&format!("--{k}-left:{x0}px;--{k}-top:{y0}px;--{k}-right:{x1}px;--{k}-bottom:{y1}px;--{k}-width:{w}px;--{k}-height:{h}px;"));
        js.push(format!("{k}:[{x0},{y0},{x1},{y1}]"));
    }
    format!("<style>:root{{{css}}}</style><script>window.assembly=Object.assign(window.assembly||{{}},{{{}}});</script>", js.join(","))
}

/// `window.assembly.slots` from the `--slots` table: one getter per slot, read at the page clock (capture-page.js
/// `__capVT`, set before every `renderAt(t)` / seek), so a layout keyed to source seconds or speaker follows any re-cut.
pub fn slots_head(slots: Option<&serde_json::Value>) -> String {
    let Some(t) = slots.filter(|v| v.as_object().is_some_and(|o| !o.is_empty())) else { return String::new() };
    format!(
        "<script>(()=>{{const T={t},A=window.assembly=window.assembly||{{}},S=A.slots={{}};for(const k in T)Object.defineProperty(S,k,{{enumerable:true,get(){{const t=window.__capVT?window.__capVT():0;for(const r of T[k])if(t>=r[0]-1e-4&&t<r[1]-1e-4)return{{src:Math.round((r[2]+(t-r[0])*r[3])*1000)/1000,media:r[4],speaker:r[5]}};return null}}}})}})();</script>"
    )
}

/// `window.assembly.seconds` (how long the page plays) and `window.assembly.times` (`--page-times`), so a page's script
/// times itself from them instead of seconds typed into it (capture.mjs gives the browser route the same).
pub fn times_head(seconds: f64, times: Option<&serde_json::Value>) -> String {
    let t = times.filter(|v| v.is_object()).map_or(String::new(), |v| format!(",times:{v}"));
    format!("<script>window.assembly=Object.assign(window.assembly||{{}},{{seconds:{seconds}{t}}});</script>")
}

/// `~/.cache/assembly-pro/web` (capture.mjs uses the same folder).
pub fn default_cache() -> PathBuf {
    std::env::var_os("APPA_NOBROWSER_CACHE").map(PathBuf::from).unwrap_or_else(|| {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        home.join(".cache/assembly-pro/web")
    })
}

/// How a run ended.
#[derive(Debug)]
pub enum Outcome {
    /// Done; the run's stats (nobrowser-stats.json for a capture, stats.json otherwise).
    Done(serde_json::Value),
    /// The page uses something this renderer does not support (WebGL, video, iframe, canvas read-back...): why.
    /// Nothing usable was written; record it with the browser.
    Unsupported(String),
}

/// The built-in copy of the capture tools' page script.
pub const CAPTURE_PAGE_JS: &str = include_str!("../../../tools/capture/capture-page.js");

/// Run the renderer on one page (see [`Opts`]).
pub fn run(o: &Opts) -> Result<Outcome, String> {
    let page = std::fs::canonicalize(&o.page).map_err(|e| format!("{}: {e}", o.page.display()))?;
    let out = o.out.clone();
    std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    let (seconds, fps, (w, h)) = (o.seconds, o.fps, o.size);
    if !(seconds > 0.0 && fps > 0.0 && w > 0 && h > 0) {
        return Err(format!("bad length / size: {seconds} s at {fps} fps, {w}x{h}"));
    }
    let times = &o.times;
    let cache = o.cache.clone();
    let cap_js = o.capture_page.clone().unwrap_or_else(|| CAPTURE_PAGE_JS.to_string());
    let snap = o.snap;
    let t_start = Instant::now();

    // the page source, as capture.mjs serves it: an SVG file inline in a page; capture script first in <head>
    let src_text = match &o.source {
        Some(s) => s.clone(),
        None => std::fs::read_to_string(&page).map_err(|e| format!("{}: {e}", page.display()))?,
    };
    let mut html = rewrite_text_stroke(src_text.clone());
    if page.extension().is_some_and(|e| e == "svg") {
        let svg = html.split_once("?>").map(|x| x.1.to_string()).unwrap_or(html.clone());
        html = format!(
            "<!doctype html><html><head><meta charset=\"utf-8\"><style>html,body{{margin:0}}svg{{display:block}}</style></head><body>{svg}</body></html>"
        );
    }
    if html.contains("data-captions") {
        html = with_caption_probes(&html);
    }
    let mut head_tags = facts_head(&o.facts);
    head_tags.push_str(&slots_head(o.slots.as_ref()));
    head_tags.push_str(&times_head(o.seconds, o.page_times.as_ref()));
    head_tags.push_str("<script src=\"/__appa/preshim.js\"></script><script src=\"/__appa/capture-page.js\"></script>");
    // HyperFrames root: its runtime first (capture.mjs does the same)
    let hf = html.contains("data-composition-id");
    if hf {
        head_tags.push_str(&format!("<script src=\"{}\"></script>", hyperframes_runtime(&page)));
    }
    html = match html.find("<head") {
        Some(p) => {
            let e = p + html[p..].find('>').map_or(5, |x| x + 1);
            format!("{}{}{}", &html[..e], head_tags, &html[e..])
        }
        None => format!("{head_tags}{html}"),
    };

    // the engine's bundled font library (the fonts a replayed text layer draws with), then any --fonts folder
    let mut font_ctx = parley::FontContext::default();
    let mut nfonts = 0;
    for data in assembly_text::fonts::LIBRARY.iter() {
        font_ctx.collection.register_fonts(peniko::Blob::new(Arc::new(*data)), None);
        nfonts += 1;
    }
    // Apple's system fonts under the names designers use ("SF Pro", "SF Pro Rounded"): the files only carry hidden
    // names ("System Font", ".SF NS Rounded"), so a page naming them would lay out in a fallback; the replayed text
    // and captions resolve the same names to the same files (assembly_text::fonts)
    let mut apple: HashMap<PathBuf, peniko::Blob<u8>> = HashMap::new();
    for (name, file) in assembly_text::fonts::apple_system_fonts() {
        let blob = match apple.get(&file) {
            Some(b) => b.clone(),
            None => match std::fs::read(&file) {
                Ok(data) => apple.entry(file).or_insert_with(|| peniko::Blob::new(Arc::new(data))).clone(),
                Err(_) => continue,
            },
        };
        font_ctx.collection.register_fonts(blob, Some(parley::fontique::FontInfoOverride { family_name: Some(name), ..Default::default() }));
        nfonts += 1;
    }
    if let Some(dir) = &o.fonts {
        for p in std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()) {
            if p.extension().is_some_and(|x| x == "ttf" || x == "otf")
                && let Ok(data) = std::fs::read(&p)
            {
                font_ctx.collection.register_fonts(peniko::Blob::new(Arc::new(data)), None);
                nfonts += 1;
            }
        }
    }
    let loaded: Loaded = Default::default();
    let net = Arc::new(Net { cache: cache.clone(), log: Default::default(), loaded: loaded.clone() });
    let base = Url::from_file_path(&page).map_err(|_| format!("{}: not a file path", page.display()))?;
    let config = DocumentConfig {
        base_url: Some(base.to_string()),
        font_ctx: Some(font_ctx),
        net_provider: Some(net.clone() as _),
        html_parser_provider: Some(Arc::new(HtmlProvider)),
        viewport: Some(Viewport::new(w, h, 1.0, ColorScheme::Light)),
        // NB_INCREMENTAL=0: relayout everything every frame (rules out stale incremental layout)
        incremental: std::env::var("NB_INCREMENTAL").ok().map(|v| v != "0"),
        ..Default::default()
    };
    let mut doc = HtmlDocument::from_html(&html, config);
    doc.as_mut().resolve(0.0);
    let doc: BaseDocument = doc.into();
    let mut inject = HashMap::new();
    inject.insert("/__appa/preshim.js".to_string(), PRESHIM.to_string());
    inject.insert("/__appa/capture-page.js".to_string(), cap_js);
    let root = page.parent().map(Path::to_path_buf).unwrap_or_default();
    let img_root = root.clone();
    let mut sd = ScriptDocument::from_base_document(doc).without_timer_thread().with_virtual_time().with_fetcher(Fetcher { net: net.clone(), root, inject });
    crate::tools::set_limits(sd.runtime_limits_mut());
    sd.runtime_limits_mut().set_loop_iteration_limit(LOOP_LIMIT);
    // Canvas 2D drawn natively (canvas.rs); an <img> drawn into a canvas can be read back by script, so it loads under
    // the same rule as script data ([`may_load`])
    let fonts = sd.inner_mut().font_context();
    let img_cache = cache.clone();
    crate::canvas::install(
        sd.js_context_mut(),
        fonts,
        Box::new(move |u: &str| Url::parse(u).ok().and_then(|u| may_load(&u, &img_root, true).and_then(|()| load_url(&u, &img_cache)).ok())),
    );
    sd.execute_scripts();
    // load settles (capture.mjs waits for network idle + fonts + 300 ms of real time; here: resources, then a resolve)
    sd.inner_mut().resolve(0.0);
    let load_ms = t_start.elapsed().as_secs_f64() * 1000.0;

    let mut errors: Vec<String> = sd.take_js_errors();
    let stuck = || format!("{}: {NEVER_FINISHES} (a loop ran past {LOOP_LIMIT} steps); stopped", page.display());
    if errors.iter().any(|e| e.contains(LOOP_ERROR)) {
        return Err(stuck());
    }
    // JS errors from calls, kept for the run's log; a call that hit the loop limit answers STUCK
    let js_errors = std::cell::RefCell::new(Vec::new());
    let mut call = |sd: &mut ScriptDocument, code: &str| -> Option<String> {
        sd.eval(&format!("(async () => {{ {code} }})().then((r) => __blitz_send_message('ok:' + (r === undefined ? '' : (typeof r === 'string' ? r : JSON.stringify(r)))), (e) => __blitz_send_message('err:' + String(e) + ' | ' + (e && e.stack || '')))"));
        // drain promise jobs / microtasks / zero-delay tasks until the call settles (a seek may await tasks)
        let mut answer = None;
        for _ in 0..2000 {
            sd.poll(None);
            let msgs = sd.take_messages();
            if let Some(m) = msgs.into_iter().rev().find(|m| m.starts_with("ok:") || m.starts_with("err:")) {
                answer = Some(m);
                break;
            }
        }
        let errs = sd.take_js_errors();
        let hung = errs.iter().any(|e| e.contains(LOOP_ERROR));
        js_errors.borrow_mut().extend(errs);
        if hung { Some(STUCK.to_string()) } else { answer }
    };

    // time control, same rule as capture.mjs
    let want = o.control.clone().unwrap_or_else(|| "auto".into());
    let control = call(
        &mut sd,
        &format!(
            r#"
      const want = {want:?};
      const fnNames = ['renderAt', 'seek', '__seek', 'setTime', 'renderFrame', 'render'];
      if (want && want !== 'auto') return want;
      const loop = (f) => window.__capIsLoop(f);
      for (const n of fnNames) if (typeof window[n] === 'function' && !loop(window[n]) && (n !== 'render' || window[n].length >= 1)) return 'fn:' + n;
      if (window.__player && typeof window.__player.renderSeek === 'function') return 'hyperframes';
      if (window.gsap) return 'gsap';
      return 'clock';"#
        ),
    )
    .unwrap_or_default();
    if control == STUCK {
        return Err(stuck());
    }
    let control = control.strip_prefix("ok:").unwrap_or("clock(err)").to_string();
    // debug: evaluate JS after load (and after a seek to --probe-t) and print what it returns
    if let Some((code, probe_t)) = &o.probe {
        let code = std::fs::read_to_string(code).unwrap_or_else(|_| code.clone());
        if let Some(t) = probe_t {
            call(&mut sd, &format!("window.__capSetClock({t}); await window.__capAdvance({t}); if (window.__player) await window.__player.renderSeek({t});"));
        }
        eprintln!("PROBE: {}", call(&mut sd, &code).unwrap_or_default());
        for e in js_errors.take() {
            eprintln!("JSERR: {e}");
        }
        return Ok(Outcome::Done(serde_json::Value::Null));
    }

    if o.capture {
        // what the page could not load (or was refused) at load time, in the capture's logs
        errors.extend(net.log.lock().map(|mut l| l.drain(..).collect::<Vec<_>>()).unwrap_or_default());
        let done = capture_native(&mut sd, &mut call, &out, w, h, fps, o.start, seconds, o.refs, &control, &src_text, &mut errors, load_ms, t_start, o.svg_fix);
        if done.as_ref().is_err_and(|e| e == STUCK) {
            return Err(stuck());
        }
        let files: Vec<String> = loaded.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter().map(|p| p.to_string_lossy().into_owned()).collect();
        let _ = std::fs::write(out.join(LOADED), serde_json::to_string(&files).unwrap_or_default());
        return done;
    }
    let n = (seconds * fps).round() as usize;
    let want_frames: Vec<usize> = times.iter().map(|t| (t * fps).round() as usize).collect();
    let mut frames_json = vec![];
    let mut script_ms = 0.0;
    let mut style_ms = 0.0;
    let mut paint_ms = 0.0;
    let mut snap_ms = 0.0;
    let mut painted = 0;
    let mut snap_errors = 0;
    let mut renderer = anyrender_vello_cpu::VelloCpuImageRenderer::new(w, h);
    let mut buf = Vec::new();
    let last = want_frames.iter().copied().max().unwrap_or(0).max(if snap { n.saturating_sub(1) } else { 0 });
    for fi in 0..=last {
        let t = fi as f64 / fps;
        let t0 = Instant::now();
        sd.inner_mut().anim_time = t;
        let r = call(
            &mut sd,
            &format!(
                r#"
          const t = {t}, control = {control:?}, unit = 's', fps = {fps};
          const arg = t;
          if (control.startsWith('fn:')) {{ window.__capSetClock(t); const r = window[control.slice(3)](arg); if (r && r.then) await r; }}
          else if (control === 'hyperframes') {{ window.__capSetClock(t); const r = window.__player.renderSeek(t); if (r && r.then) await r; }}
          else if (control === 'gsap') {{ await window.__capAdvance(t); window.gsap.globalTimeline.pause(); window.gsap.globalTimeline.seek(t, false); }}
          else await window.__capAdvance(t);
          for (const svg of document.querySelectorAll('svg')) {{ try {{ svg.pauseAnimations(); svg.setCurrentTime(t); }} catch (e) {{}} }}"#
            ),
        );
        if r.as_deref() == Some(STUCK) {
            return Err(stuck());
        }
        if let Some(m) = r.filter(|m| m.starts_with("err:") && errors.len() < 50) {
            errors.push(format!("seek {t}: {m}"));
        }
        script_ms += t0.elapsed().as_secs_f64() * 1000.0;
        let t1 = Instant::now();
        sd.inner_mut().resolve(t); // CSS animations / transitions at page time t
        style_ms += t1.elapsed().as_secs_f64() * 1000.0;
        if snap {
            let t2 = Instant::now();
            match call(&mut sd, "return window.__capSnap({});") {
                Some(m) if m.starts_with("ok:") => {
                    let mut v: serde_json::Value = serde_json::from_str(&m[3..]).unwrap_or(serde_json::Value::Null);
                    let items = v.get_mut("items").map(|x| x.take()).unwrap_or(serde_json::json!([]));
                    frames_json.push(serde_json::json!({ "t": t, "items": items }));
                }
                other => {
                    snap_errors += 1;
                    if errors.len() < 50 {
                        errors.push(format!("snap {t}: {}", other.unwrap_or_default().chars().take(300).collect::<String>()));
                    }
                    frames_json.push(serde_json::json!({ "t": t, "items": [] }));
                }
            }
            snap_ms += t2.elapsed().as_secs_f64() * 1000.0;
        }
        for (k, &wf) in want_frames.iter().enumerate() {
            if wf != fi {
                continue;
            }
            let t3 = Instant::now();
            let saved = prep(&mut sd, &mut call, t, o.svg_fix);
            draw(&mut sd, &mut renderer, w, h, None, &mut buf);
            unprep(&mut sd, &mut call, t, saved);
            paint_ms += t3.elapsed().as_secs_f64() * 1000.0;
            painted += 1;
            write_png(&out.join(format!("frame_{k}.png")), w, h, &buf);
        }
    }
    errors.extend(js_errors.take());
    errors.extend(sd.take_js_errors());
    errors.extend(net.log.lock().map(|mut l| l.drain(..).collect::<Vec<_>>()).unwrap_or_default());
    let steps = (last + 1) as f64;
    let stats = serde_json::json!({
        "page": page, "control": control, "W": w, "H": h, "fps": fps, "frames_stepped": last + 1, "fonts_registered": nfonts,
        "load_ms": load_ms, "script_ms_per_frame": script_ms / steps, "style_layout_ms_per_frame": style_ms / steps,
        "paint_ms_per_frame": if painted > 0 { paint_ms / painted as f64 } else { 0.0 },
        "snap_ms_per_frame": if snap { snap_ms / steps } else { 0.0 }, "snap_errors": snap_errors,
        "total_ms": t_start.elapsed().as_secs_f64() * 1000.0, "errors": errors,
    });
    std::fs::write(out.join("stats.json"), serde_json::to_string_pretty(&stats).unwrap_or_default()).map_err(|e| e.to_string())?;
    if snap {
        let cap = serde_json::json!({ "format": "appa-capture-1", "route": "page", "id": page.file_stem().unwrap_or_default().to_string_lossy(),
            "W": w, "H": h, "fps": fps, "sampleFps": fps, "t0": 0, "t1": seconds, "control": control, "unit": "s", "frames": frames_json, "engine": "nobrowser-js-snap" });
        std::fs::write(out.join("capture.json"), serde_json::to_string(&cap).unwrap_or_default()).map_err(|e| e.to_string())?;
    }
    Ok(Outcome::Done(stats))
}

/// Write an RGBA PNG (a failure is logged once per file: the capture goes on without that still). The renderer's
/// pixels are premultiplied by alpha; PNG stores them straight, so a half-transparent pixel is divided back out
/// (else every soft edge, glow and transparent shot came out too dark).
/// What a raster element's still depends on besides where it is drawn: its background (image, position, size,
/// repeat, colour) and an img's src.
fn look_of(it: &serde_json::Value) -> String {
    ["bgi", "bgPos", "bgSize", "bgRepeat", "bg", "src"].iter().map(|k| it.get(*k).map(|v| v.to_string()).unwrap_or_default()).collect::<Vec<_>>().join("\u{1}")
}

fn write_png(path: &Path, w: u32, h: u32, rgba: &[u8]) {
    let straight;
    let rgba = if rgba.chunks_exact(4).any(|p| p[3] != 255) {
        straight = unpremultiply(rgba);
        &straight[..]
    } else {
        rgba
    };
    let r = std::fs::File::create(path).map_err(|e| e.to_string()).and_then(|f| {
        let mut e = png::Encoder::new(std::io::BufWriter::new(f), w, h);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        e.set_compression(png::Compression::Fast);
        e.write_header().and_then(|mut wr| wr.write_image_data(rgba)).map_err(|e| e.to_string())
    });
    if let Err(e) = r {
        eprintln!("{}: {e}", path.display());
    }
}

/// Before painting: canvas drawings shown as images and page CSS copied into inline SVG (the SVG style pass,
/// [`svg_flatten`]). Returns what [`unprep`] puts back.
fn prep<C: FnMut(&mut ScriptDocument, &str) -> Option<String>>(sd: &mut ScriptDocument, call: &mut C, t: f64, svg_fix: bool) -> SvgSaved {
    call(sd, "window.__nbCanvasPaint && __nbCanvasPaint();");
    // the canvases drawn since the last paint, as images their background URLs find in the cache
    {
        let mut d = sd.inner_mut();
        for p in crate::canvas::take_published() {
            if let Some(old) = &p.old {
                d.forget_images(|u| u == old.as_str());
            }
            d.put_raster_image(&p.url, p.w, p.h, p.rgba);
        }
    }
    let saved = if svg_fix { svg_flatten(&mut sd.inner_mut()) } else { vec![] };
    sd.inner_mut().resolve(t);
    sd.inner_mut().resolve(t); // a data: background image arrives as a message handled by the next resolve
    saved
}

/// Undo [`prep`].
fn unprep<C: FnMut(&mut ScriptDocument, &str) -> Option<String>>(sd: &mut ScriptDocument, call: &mut C, t: f64, saved: SvgSaved) {
    svg_restore(&mut sd.inner_mut(), saved);
    call(sd, "window.__nbCanvasRestore && __nbCanvasRestore();");
    sd.inner_mut().resolve(t);
    // the canvases' drawings were shown as data: SVG images, a new one each frame: don't keep them
    sd.inner_mut().forget_images(|u| u.starts_with("data:image/svg+xml"));
}

/// Each SVG element's own `style` attribute before [`svg_flatten`] (None: it had none).
type SvgSaved = Vec<(blitz_dom::NodeId, Option<String>)>;

/// SVG properties the SVG renderer reads from `style`, copied from the page's CSS.
const SVG_PROPS: &[&str] = &[
    "fill",
    "fill-opacity",
    "stroke",
    "stroke-width",
    "stroke-opacity",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "opacity",
    "font-family",
    "font-size",
    "font-weight",
    "font-style",
    "letter-spacing",
    "text-anchor",
    "dominant-baseline",
    "visibility",
    "display",
];

/// The SVG style pass: an inline `<svg>` paints through the SVG renderer from its markup, so the page's CSS on its
/// elements (class rules, inherited fonts, values set from script) would be lost. Each element's computed SVG
/// properties are written into its `style` attribute before a paint and put back after ([`svg_restore`]).
/// Rules: a value the style engine only knows as the initial one (`text-anchor`, `dominant-baseline`) is left to
/// the markup; content under `<defs>` / `<symbol>` / ... keeps only what it sets itself (what differs from its
/// parent), so a `<use>` of it still inherits from where it is used; dashes written in `pathLength` units become
/// real lengths (the SVG renderer ignores `pathLength`). Native: the same pass in page JavaScript took most of a
/// frame on pages with big inline SVG maps.
fn svg_flatten(d: &mut BaseDocument) -> SvgSaved {
    use blitz_dom::local_name;
    const SVG_NS: &str = "http://www.w3.org/2000/svg";
    const REF: &[&str] = &["defs", "symbol", "clipPath", "mask", "pattern", "marker"];
    let is_svg = |n: &blitz_dom::Node| n.element_data().is_some_and(|e| &*e.name.ns == SVG_NS);
    // every element inside an inline <svg> (`svg *`), in document order
    let mut els = vec![];
    let mut stack: Vec<(blitz_dom::NodeId, bool, bool)> = d.try_root_element().map(|r| vec![(r.id, false, false)]).unwrap_or_default();
    while let Some((id, in_svg, in_ref)) = stack.pop() {
        let Some(n) = d.get_node(id) else { continue };
        let svg_el = is_svg(n);
        if in_svg && svg_el {
            els.push((id, in_ref));
        }
        let tag = n.element_data().map(|e| e.name.local.to_string()).unwrap_or_default();
        let child_in_svg = in_svg || (svg_el && tag == "svg");
        let child_in_ref = in_ref || (svg_el && REF.contains(&tag.as_str()));
        for &c in n.children.iter().rev() {
            if d.get_node(c).is_some_and(|c| c.is_element()) && els.len() < 200_000 {
                stack.push((c, child_in_svg, child_in_ref));
            }
        }
    }
    // read everything first: a write dirties the document and the next read would resolve it again
    let mut writes = Vec::with_capacity(els.len());
    for &(id, in_ref) in &els {
        let Some(n) = d.get_node(id) else { continue };
        let orig = n.attr(local_name!("style")).map(str::to_string);
        let parent = n.parent.filter(|_| in_ref);
        let mut decl: Vec<String> = Vec::with_capacity(SVG_PROPS.len());
        for p in SVG_PROPS {
            let mut v = d.resolved_style_value(id, p);
            if v.is_empty() || (*p == "text-anchor" && v == "start") || (*p == "dominant-baseline" && v == "auto") {
                continue;
            }
            if let Some(pid) = parent
                && d.resolved_style_value(pid, p) == v
            {
                continue;
            }
            if v.contains("url(") {
                v = url_to_fragment(&v);
            }
            decl.push(format!("{p}:{v}"));
        }
        let mut style = decl.join(";");
        if let Some(o) = &orig {
            style.push(';');
            style.push_str(o);
        }
        // dashes in pathLength units -> real lengths
        let path_len = n.attr(local_name!("pathLength")).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| *v > 0.0);
        if let Some(pl) = path_len {
            let k = svg_length(n) / pl;
            let da = Some(d.resolved_style_value(id, "stroke-dasharray"))
                .filter(|v| !v.is_empty())
                .or_else(|| n.attr(local_name!("stroke-dasharray")).map(str::to_string))
                .unwrap_or_default();
            if !da.is_empty() && da != "none" {
                let scaled: Vec<String> =
                    da.split([' ', ',']).filter(|x| !x.is_empty()).map(|x| format!("{}", x.trim_end_matches("px").parse::<f64>().unwrap_or(0.0) * k)).collect();
                style.push_str(&format!(";stroke-dasharray:{}", scaled.join(" ")));
            }
            let off = Some(d.resolved_style_value(id, "stroke-dashoffset"))
                .filter(|v| !v.is_empty())
                .or_else(|| n.attr(local_name!("stroke-dashoffset")).map(str::to_string))
                .and_then(|v| v.trim_end_matches("px").trim().parse::<f64>().ok())
                .unwrap_or(0.0);
            style.push_str(&format!(";stroke-dashoffset:{}", off * k));
        }
        writes.push((id, orig, style));
    }
    let mut m = d.mutate();
    let name = || blitz_dom::QualName::new(None, blitz_dom::ns!(), local_name!("style"));
    let mut saved = Vec::with_capacity(writes.len());
    for (id, orig, style) in writes {
        if orig.as_deref() != Some(style.as_str()) {
            m.set_attribute(id, name(), &style);
            saved.push((id, orig));
        }
    }
    saved
}

/// Put back what [`svg_flatten`] changed.
fn svg_restore(d: &mut BaseDocument, saved: SvgSaved) {
    let mut m = d.mutate();
    let name = || blitz_dom::QualName::new(None, blitz_dom::ns!(), blitz_dom::local_name!("style"));
    for (id, orig) in saved {
        match orig {
            Some(o) => m.set_attribute(id, name(), &o),
            None => m.clear_attribute(id, name()),
        }
    }
}

/// `url("page.html#g")` -> `url(#g)`: the SVG renderer resolves only local references.
fn url_to_fragment(v: &str) -> String {
    let mut out = String::new();
    let mut rest = v;
    while let Some(i) = rest.find("url(") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 4..];
        let Some(end) = after.find(')') else {
            out.push_str(&rest[i..]);
            return out;
        };
        let inner = after[..end].trim().trim_matches(|c| c == '"' || c == '\'');
        match inner.find('#') {
            Some(h) => out.push_str(&format!("url({})", &inner[h..])),
            None => out.push_str(&format!("url({inner})")),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Total length of an SVG shape's outline (path, line, polyline, polygon, rect, circle, ellipse), for `pathLength`.
fn svg_length(n: &blitz_dom::Node) -> f64 {
    use peniko::kurbo::{BezPath, ParamCurveArclen};
    let num = |k: &str| {
        n.attrs().and_then(|a| a.iter().find(|x| &*x.name.local == k)).and_then(|a| a.value.trim().trim_end_matches("px").parse::<f64>().ok()).unwrap_or(0.0)
    };
    let tag = n.element_data().map(|e| e.name.local.to_string()).unwrap_or_default();
    let d = match tag.as_str() {
        "path" => n.attrs().and_then(|a| a.iter().find(|x| &*x.name.local == "d")).map(|a| a.value.to_string()).unwrap_or_default(),
        "line" => format!("M{} {}L{} {}", num("x1"), num("y1"), num("x2"), num("y2")),
        "polyline" | "polygon" => {
            let pts = n.attrs().and_then(|a| a.iter().find(|x| &*x.name.local == "points")).map(|a| a.value.to_string()).unwrap_or_default();
            let v: Vec<&str> = pts.split([' ', ',', '\n', '\t']).filter(|x| !x.is_empty()).collect();
            let mut d = String::new();
            for (i, p) in v.chunks_exact(2).enumerate() {
                d.push_str(&format!("{}{} {}", if i == 0 { "M" } else { "L" }, p[0], p[1]));
            }
            if tag == "polygon" && !d.is_empty() {
                d.push('Z');
            }
            d
        }
        "rect" => {
            let (x, y, w, h) = (num("x"), num("y"), num("width"), num("height"));
            format!("M{x} {y}H{}V{}H{x}Z", x + w, y + h)
        }
        "circle" | "ellipse" => {
            let (cx, cy) = (num("cx"), num("cy"));
            let (rx, ry) = if tag == "circle" { (num("r"), num("r")) } else { (num("rx"), num("ry")) };
            format!("M{} {cy}A{rx} {ry} 0 0 1 {} {cy}A{rx} {ry} 0 0 1 {} {cy}Z", cx + rx, cx - rx, cx + rx)
        }
        _ => String::new(),
    };
    BezPath::from_svg(&d).map(|p| p.segments().map(|s| s.arclen(1e-3)).sum()).unwrap_or(0.0)
}

/// Draw the document as it stands into `buf` (RGBA): the whole page, or with `solo` one element alone (painted
/// alone by the painter, the document unchanged). Returns what the solo paint found.
fn draw(
    sd: &mut ScriptDocument,
    renderer: &mut anyrender_vello_cpu::VelloCpuImageRenderer,
    w: u32,
    h: u32,
    solo: Option<(blitz_dom::NodeId, blitz_paint::SoloMode)>,
    buf: &mut Vec<u8>,
) -> Option<blitz_paint::SoloOutcome> {
    let mut d = sd.inner_mut();
    let mut out = None;
    renderer.render_to_vec(
        |scene| {
            scene.reset();
            match solo {
                Some((id, mode)) => out = Some(blitz_paint::paint_scene_solo(scene, &mut d, 1.0, w, h, id, mode)),
                None => blitz_paint::paint_scene(scene, &mut d, 1.0, w, h, 0, 0),
            }
        },
        buf,
    );
    out
}

/// The document's `<body>`.
fn body_id(sd: &mut ScriptDocument) -> Option<blitz_dom::NodeId> {
    let d = sd.inner_mut();
    let root = d.try_root_element()?;
    root.children.iter().copied().find(|id| d.get_node(*id).is_some_and(|n| n.data.is_element_with_tag_name(&blitz_dom::local_name!("body"))))
}

/// Premultiplied RGBA to straight RGBA.
fn unpremultiply(px: &[u8]) -> Vec<u8> {
    let mut out = px.to_vec();
    for p in out.chunks_exact_mut(4) {
        let a = u32::from(p[3]);
        if a != 0 && a != 255 {
            for c in &mut p[..3] {
                *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    out
}

fn link_or_copy(from: &Path, to: &Path) {
    let _ = std::fs::remove_file(to);
    if std::fs::hard_link(from, to).is_err() {
        let _ = std::fs::copy(from, to);
    }
}

fn crop(buf: &[u8], w: u32, x: u32, y: u32, cw: u32, ch: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((cw * ch * 4) as usize);
    for row in y..y + ch {
        let a = ((row * w + x) * 4) as usize;
        out.extend_from_slice(&buf[a..a + (cw * 4) as usize]);
    }
    out
}

/// `--capture`: record every frame natively (snap.rs) into capture.json in the `appa-capture-1` page format, shoot
/// flat elements per frame and raster elements once, as capture.mjs does with the browser. Writes media.json (the
/// page's sound samples per frame, for capture.mjs to turn into audio clips) and ref_<i>.png with --refs.
/// Exit code 0 = done; 3 = the page uses something the no-browser route does not support (reason on stderr).
#[allow(clippy::too_many_arguments)]
fn capture_native<C: FnMut(&mut ScriptDocument, &str) -> Option<String>>(
    sd: &mut ScriptDocument,
    call: &mut C,
    out: &Path,
    w: u32,
    h: u32,
    fps: f64,
    t0: f64,
    seconds: f64,
    refs: usize,
    control: &str,
    src_text: &str,
    errors: &mut Vec<String>,
    load_ms: f64,
    t_start: Instant,
    svg_fix: bool,
) -> Result<Outcome, String> {
    let n = (seconds * fps).round().max(1.0) as usize;
    let t1 = t0 + seconds;
    let ctimes: Vec<f64> = (0..refs)
        .map(|i| {
            let t = t0 + (t1 - t0) * (i as f64 + 0.5) / refs as f64;
            ((t * 1000.0).round() / 1000.0 * fps).round() / fps
        })
        .collect();
    let mut frames = vec![];
    let mut media = vec![];
    let mut flags: std::collections::BTreeSet<String> = Default::default();
    let mut rasters = serde_json::Map::new();
    let mut best: HashMap<String, f64> = HashMap::new(); // raster key + look -> opacity shot at
    // A raster element's looks (its background image / position / size / colour, an img's src): one still per look it
    // shows, and which look each frame shows. A look that changes (a sprite sheet stepped by background-position, an img
    // whose src changes) plays back as an image sequence; before, the first look stayed for the whole capture and an
    // edit to the sprite's frames looked like a stale capture (crab bench 2026-12-17, scenes 7 and 9).
    struct Looks {
        base: usize,
        shots: Vec<(String, PathBuf, [f64; 4], [u32; 4])>,
        shown: Vec<Option<usize>>,
    }
    let mut looks: HashMap<String, Looks> = HashMap::new();
    struct Flat {
        slot: usize,
        files: Vec<Option<PathBuf>>,
        last: Option<Vec<u8>>,
        last_file: Option<PathBuf>,
        changed: usize,
    }
    let mut flats: HashMap<String, Flat> = HashMap::new();
    let mut lives: HashMap<String, Flat> = HashMap::new();
    let mut live_order: Vec<String> = vec![];
    let mut live_size: HashMap<String, (u32, u32)> = HashMap::new();
    let mut flat_order: Vec<String> = vec![];
    let (mut seek_ms, mut snap_ms, mut shot_ms, mut ref_ms) = (0.0, 0.0, 0.0, 0.0);
    let (mut bg_body, mut bg_html, mut inline_clear) = (None, None, false);
    // the page background over time: [frame, html, body, body covers the frame] wherever it changes
    let mut bg_runs: Vec<serde_json::Value> = vec![];
    let mut buf = Vec::new();
    let mut renderer = anyrender_vello_cpu::VelloCpuImageRenderer::new(w, h);
    let mut css_isolated_paints = 0usize;
    let mut refs_done = vec![false; ctimes.len()];
    for i in 0..n {
        let t = ((t0 + i as f64 / fps) * 1e6).round() / 1e6;
        let a = Instant::now();
        sd.inner_mut().anim_time = t;
        let r = call(
            sd,
            &format!(
                r#"
          const t = {t}, control = {control:?};
          if (control.startsWith('fn:')) {{ window.__capSetClock(t); const r = window[control.slice(3)](t); if (r && r.then) await r; }}
          else if (control === 'hyperframes') {{ window.__capSetClock(t); const r = window.__player.renderSeek(t); if (r && r.then) await r; }}
          else if (control === 'gsap') {{ await window.__capAdvance(t); window.gsap.globalTimeline.pause(); window.gsap.globalTimeline.seek(t, false); }}
          else await window.__capAdvance(t);
          for (const svg of document.querySelectorAll('svg')) {{ try {{ svg.pauseAnimations(); svg.setCurrentTime(t); }} catch (e) {{}} }}
          return JSON.stringify(window.__capMedia());"#
            ),
        );
        match r {
            Some(m) if m == STUCK => return Err(STUCK.to_string()),
            Some(m) if m.starts_with("ok:") => media.push(serde_json::from_str::<serde_json::Value>(&m[3..]).unwrap_or(serde_json::Value::Null)),
            other => {
                media.push(serde_json::Value::Null);
                if errors.len() < 50 {
                    errors.push(format!("seek {t}: {}", other.unwrap_or_default().chars().take(400).collect::<String>()));
                }
            }
        }
        sd.inner_mut().resolve(t);
        seek_ms += a.elapsed().as_secs_f64() * 1000.0;
        let b = Instant::now();
        let s = snap::snapshot(&sd.inner_mut(), w, h, src_text);
        snap_ms += b.elapsed().as_secs_f64() * 1000.0;
        if let Some(why) = s.unsupported {
            let stats = serde_json::json!({ "unsupported": why, "frame": i, "errors": errors });
            let _ = std::fs::write(out.join("nobrowser-stats.json"), serde_json::to_string_pretty(&stats).unwrap_or_default());
            return Ok(Outcome::Unsupported(why));
        }
        flags.extend(s.flags);
        if bg_body.is_none() {
            bg_body = Some(s.body_bg.clone());
            bg_html = Some(s.html_bg.clone());
            inline_clear = s.inline_clear;
        }
        let same = |r: &serde_json::Value| r[1] == s.html_bg.as_str() && r[2] == s.body_bg.as_str() && r[3] == s.body_covers;
        if !bg_runs.last().is_some_and(same) {
            bg_runs.push(serde_json::json!([i, s.html_bg, s.body_bg, s.body_covers]));
        }
        // Stills of this frame: reference stills of the page, raster elements (at their most visible frame so far)
        // and flat elements (every frame). The page is prepared once for all of them; each element is painted
        // alone by the painter, with no change to the document (so no CSS transition starts or stops). An element
        // the painter cannot reach alone (an inline element drawn with its parent's text) is isolated with page
        // CSS instead, as the browser capture does.
        let c = Instant::now();
        let refs_now: Vec<usize> = (0..ctimes.len()).filter(|&j| !refs_done[j] && (ctimes[j] - t).abs() < 0.5 / fps).collect();
        let look_now: HashMap<&str, String> = {
            let keys: std::collections::HashSet<&str> = s.shots.raster.iter().map(|r| r.0.as_str()).collect();
            s.items.iter().filter_map(|it| it["key"].as_str().filter(|k| keys.contains(k)).map(|k| (k, look_of(it)))).collect()
        };
        let look_key = |key: &str| format!("{key}\u{0}{}", look_now.get(key).map(String::as_str).unwrap_or_default());
        let raster_now: Vec<_> = s.shots.raster.iter().filter(|(key, _, op, _)| !best.get(&look_key(key)).is_some_and(|b| *op <= b + 1e-6)).collect();
        if !refs_now.is_empty() || !raster_now.is_empty() || !s.shots.flat.is_empty() || !s.shots.live.is_empty() {
            let saved = prep(sd, call, t, svg_fix);
            for j in refs_now {
                let r = Instant::now();
                draw(sd, &mut renderer, w, h, None, &mut buf);
                write_png(&out.join(format!("ref_{j}.png")), w, h, &buf);
                refs_done[j] = true;
                ref_ms += r.elapsed().as_secs_f64() * 1000.0;
            }
            for (key, sig, op, node) in raster_now {
                let mode = if sig == "page-bg" {
                    "page-bg"
                } else if key.ends_with("|box") {
                    "box"
                } else {
                    "raster"
                };
                let solo_mode = match mode {
                    "page-bg" => blitz_paint::SoloMode::PageBg,
                    "box" => blitz_paint::SoloMode::Box,
                    _ => blitz_paint::SoloMode::Raster,
                };
                let target = node.or_else(|| body_id(sd));
                let mut solo = target.and_then(|id| draw(sd, &mut renderer, w, h, Some((id, solo_mode)), &mut buf)).filter(|o| o.found);
                // An element bigger than the frame (a grain or texture layer that jitters past the edges) is shot
                // whole on a canvas its size: cut at the frame, its moving image would run out and show a strip
                // along an edge (no-move-edge lane 2026-12-07). Capped at twice the frame.
                let (mut bw, mut bh) = (w, h);
                if mode != "page-bg"
                    && let (Some(id), Some(r)) = (target, solo.and_then(|o| o.rect))
                    && (r.width() > f64::from(w) + 0.5 || r.height() > f64::from(h) + 0.5)
                {
                    let (cw, ch) = ((r.width().ceil() as u32).clamp(w, 2 * w), (r.height().ceil() as u32).clamp(h, 2 * h));
                    let mut big = anyrender_vello_cpu::VelloCpuImageRenderer::new(cw, ch);
                    if let Some(o) = draw(sd, &mut big, cw, ch, Some((id, solo_mode)), &mut buf).filter(|o| o.found) {
                        (solo, bw, bh) = (Some(o), cw, ch);
                    } else {
                        solo = draw(sd, &mut renderer, w, h, Some((id, solo_mode)), &mut buf).filter(|o| o.found);
                    }
                }
                let rect: Option<[f64; 4]> = match solo {
                    Some(_) if mode == "page-bg" => Some([0.0, 0.0, w as f64, h as f64]),
                    Some(o) => o.rect.map(|r| [r.x0, r.y0, r.width(), r.height()]),
                    None => {
                        css_isolated_paints += 1;
                        let r = call(sd, &format!("return JSON.stringify(window.__nbIsolate({sig:?}, {mode:?}));"));
                        sd.inner_mut().resolve(t);
                        let r: Option<[f64; 4]> = r.and_then(|m| m.strip_prefix("ok:").and_then(|j| serde_json::from_str(j).ok()));
                        if r.is_some() {
                            draw(sd, &mut renderer, w, h, None, &mut buf);
                        }
                        call(sd, "window.__nbUnisolate();");
                        sd.inner_mut().resolve(t);
                        r
                    }
                };
                if let Some(bx) = rect {
                    let (x0, y0) = (bx[0].max(0.0), bx[1].max(0.0));
                    let (x1, y1) = ((bx[0] + bx[2]).min(bw as f64), (bx[1] + bx[3]).min(bh as f64));
                    if x1 - x0 >= 1.0 && y1 - y0 >= 1.0 {
                        let (cx, cy, cw, ch) = (x0.floor() as u32, y0.floor() as u32, (x1 - x0.floor()).ceil() as u32, (y1 - y0.floor()).ceil() as u32);
                        let (cw, ch) = (cw.min(bw - cx), ch.min(bh - cy));
                        let look = look_now.get(key.as_str()).cloned().unwrap_or_default();
                        let ls = looks.entry(key.clone()).or_insert_with(|| Looks { base: rasters.len(), shots: vec![], shown: vec![None; n] });
                        let j = ls.shots.iter().position(|l| l.0 == look).unwrap_or(ls.shots.len());
                        let file = match ls.shots.get(j) {
                            Some(l) => l.1.clone(),
                            None if j == 0 => out.join(format!("raster_{}.png", ls.base)),
                            None => out.join(format!("raster_{}_{j}.png", ls.base)),
                        };
                        write_png(&file, cw, ch, &crop(&buf, bw, cx, cy, cw, ch));
                        let shot = (look, file.clone(), bx, [cx, cy, cw, ch]);
                        if j < ls.shots.len() {
                            ls.shots[j] = shot
                        } else {
                            ls.shots.push(shot)
                        }
                        if j == 0 {
                            rasters.insert(key.clone(), serde_json::json!({ "file": file, "box": bx, "clip": [cx, cy, cw, ch], "t": t }));
                        }
                        best.insert(look_key(key), *op);
                    }
                }
            }
            // canvases: this frame's pixels at the element's box, untransformed (the browser capture's __capGrab)
            for (key, node) in &s.shots.live {
                let Some(o) = draw(sd, &mut renderer, w, h, Some((*node, blitz_paint::SoloMode::Raster)), &mut buf).filter(|o| o.found) else { continue };
                let Some(r) = o.rect else { continue };
                let (x0, y0) = (r.x0.max(0.0).floor(), r.y0.max(0.0).floor());
                let (x1, y1) = (r.x1.min(w as f64).ceil(), r.y1.min(h as f64).ceil());
                if x1 - x0 < 1.0 || y1 - y0 < 1.0 {
                    continue;
                }
                let (cx, cy, cw, ch) = (x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32);
                let px = crop(&buf, w, cx, cy, cw.min(w - cx), ch.min(h - cy));
                if !lives.contains_key(key) {
                    lives.insert(key.clone(), Flat { slot: live_order.len(), files: vec![None; n], last: None, last_file: None, changed: 0 });
                    live_order.push(key.clone());
                }
                let Some(f) = lives.get_mut(key) else { continue };
                let file = out.join(format!("frames_{}_{:05}.png", f.slot, i));
                if f.last.as_deref() == Some(&px[..]) {
                    if let Some(lf) = &f.last_file {
                        link_or_copy(lf, &file);
                    }
                } else {
                    write_png(&file, cw.min(w - cx), ch.min(h - cy), &px);
                    if f.last.is_some() {
                        f.changed += 1;
                    }
                    f.last = Some(px);
                }
                live_size.insert(key.clone(), (cw.min(w - cx), ch.min(h - cy)));
                f.last_file = Some(file.clone());
                f.files[i] = Some(file);
            }
            // flat elements: this frame's look of each, in place, full frame
            for (key, sig, node) in &s.shots.flat {
                if !flats.contains_key(key) {
                    flats.insert(key.clone(), Flat { slot: flat_order.len(), files: vec![None; n], last: None, last_file: None, changed: 0 });
                    flat_order.push(key.clone());
                }
                let solo = draw(sd, &mut renderer, w, h, Some((*node, blitz_paint::SoloMode::Flat)), &mut buf).is_some_and(|o| o.found);
                if !solo {
                    css_isolated_paints += 1;
                    let ok = call(sd, &format!("return window.__nbIsolate({sig:?}, 'flat') ? 'y' : '';")).is_some_and(|m| m == "ok:y");
                    if ok {
                        sd.inner_mut().resolve(t);
                        draw(sd, &mut renderer, w, h, None, &mut buf);
                    }
                    call(sd, "window.__nbUnisolate();");
                    sd.inner_mut().resolve(t);
                    if !ok {
                        continue;
                    }
                }
                let Some(f) = flats.get_mut(key) else { continue };
                let file = out.join(format!("flat_{}_{:05}.png", f.slot, i));
                if f.last.as_deref() == Some(&buf[..]) {
                    if let Some(lf) = &f.last_file {
                        link_or_copy(lf, &file);
                    }
                } else {
                    write_png(&file, w, h, &buf);
                    if f.last.is_some() {
                        f.changed += 1;
                    }
                    f.last = Some(buf.clone());
                }
                f.last_file = Some(file.clone());
                f.files[i] = Some(file);
            }
            unprep(sd, call, t, saved);
        }
        for (key, ..) in &s.shots.raster {
            if let Some(ls) = looks.get_mut(key) {
                let look = look_now.get(key.as_str()).map(String::as_str).unwrap_or_default();
                ls.shown[i] = ls.shots.iter().position(|l| l.0 == look);
            }
        }
        shot_ms += c.elapsed().as_secs_f64() * 1000.0;
        frames.push(serde_json::json!({ "t": t, "items": s.items }));
    }
    for (j, done) in refs_done.iter().enumerate() {
        if !done {
            errors.push(format!("ref {j} at {} outside the captured range: not written", ctimes[j]));
        }
    }
    // a raster element shown in more than one look plays back as an image sequence of its looks (frames where it was
    // not shown repeat the nearest look); looks of different sizes can't share one sequence: the first one stays
    for (key, ls) in &looks {
        if ls.shots.len() < 2 {
            continue;
        }
        let (b0, c0) = (ls.shots[0].2, ls.shots[0].3);
        let same = |b: &[f64; 4], c: &[u32; 4]| {
            c[2] == c0[2]
                && c[3] == c0[3]
                && (b[0] - c[0] as f64 - (b0[0] - c0[0] as f64)).abs() < 0.5
                && (b[1] - c[1] as f64 - (b0[1] - c0[1] as f64)).abs() < 0.5
        };
        if !ls.shots.iter().all(|(_, _, b, c)| same(b, c)) {
            flags.insert("background image changes size over time (first look kept)".to_string());
            for (_, f, ..) in &ls.shots[1..] {
                let _ = std::fs::remove_file(f);
            }
            continue;
        }
        let first = ls.shown.iter().flatten().next().copied().unwrap_or(0);
        let mut near = first;
        let files: Vec<PathBuf> = (0..n)
            .map(|i| {
                near = ls.shown[i].unwrap_or(near);
                let file = out.join(format!("raster_{}_{i:05}.png", ls.base));
                link_or_copy(&ls.shots[near].1, &file);
                file
            })
            .collect();
        if let Some(r) = rasters.get_mut(key) {
            r["frames"] = serde_json::json!(files);
        }
    }
    // a canvas whose pixels changed plays back as an image sequence (frames where it was not drawn repeat the
    // nearest one); one that never changed keeps its still
    for key in &live_order {
        let Some(f) = lives.get(key) else { continue };
        let Some(first) = f.files.iter().flatten().next().cloned() else { continue };
        if f.changed == 0 {
            for p in f.files.iter().flatten() {
                let _ = std::fs::remove_file(p);
            }
            continue;
        }
        let mut near = first.clone();
        let files: Vec<PathBuf> = f
            .files
            .iter()
            .enumerate()
            .map(|(i, p)| match p {
                Some(p) => {
                    near = p.clone();
                    p.clone()
                }
                None => {
                    let file = out.join(format!("frames_{}_{:05}.png", f.slot, i));
                    link_or_copy(&near, &file);
                    file
                }
            })
            .collect();
        let (lw, lh) = live_size.get(key).copied().unwrap_or((w, h));
        rasters.insert(key.clone(), serde_json::json!({ "file": first, "box": [0, 0, lw, lh], "clip": [0, 0, lw, lh], "t": t0, "frames": files }));
    }
    for key in &flat_order {
        let Some(f) = flats.get(key) else { continue };
        let Some(first) = f.files.iter().flatten().next().cloned() else { continue };
        if f.changed == 0 {
            for p in f.files.iter().flatten() {
                if *p != first {
                    let _ = std::fs::remove_file(p);
                }
            }
            rasters.insert(key.clone(), serde_json::json!({ "file": first, "box": [0, 0, w, h], "clip": [0, 0, w, h], "t": t0, "stage": true }));
            continue;
        }
        let mut near = first.clone();
        let files: Vec<PathBuf> = f
            .files
            .iter()
            .enumerate()
            .map(|(i, p)| match p {
                Some(p) => {
                    near = p.clone();
                    p.clone()
                }
                None => {
                    let file = out.join(format!("flat_{}_{:05}.png", f.slot, i));
                    link_or_copy(&near, &file);
                    file
                }
            })
            .collect();
        rasters.insert(key.clone(), serde_json::json!({ "file": first, "box": [0, 0, w, h], "clip": [0, 0, w, h], "t": t0, "stage": true, "frames": files }));
    }
    let body = bg_body.unwrap_or_default();
    let html = bg_html.unwrap_or_default();
    // an rgba() with alpha 0 (opaque black `rgb(0, 0, 0)` ends in ",0)" too)
    let clear = |c: &str| c.is_empty() || c == "transparent" || (c.starts_with("rgba(") && c.replace(' ', "").ends_with(",0)"));
    let mut bg = serde_json::json!({ "body": body, "html": html });
    if bg_runs.first().and_then(|r| r.get(3)) == Some(&serde_json::json!(true)) {
        bg["covers"] = serde_json::json!(true);
    }
    if bg_runs.len() > 1 {
        bg["frames"] = serde_json::json!(bg_runs);
    }
    if clear(&body) && clear(&html) && (inline_clear || snap::says_transparent(src_text)) {
        bg["transparent"] = serde_json::json!(true);
    }
    let total = t_start.elapsed().as_secs_f64() * 1000.0;
    let cap = serde_json::json!({ "format": "appa-capture-1", "route": "page", "W": w, "H": h, "fps": fps, "sampleFps": fps, "t0": t0, "t1": t1,
        "control": control, "unit": "s", "ctimes": ctimes, "bg": bg, "flags": flags, "rasters": rasters, "logs": errors.iter().take(20).collect::<Vec<_>>(),
        "frames": frames, "renderer": "no-browser", "ms": { "total": total.round(), "snap": snap_ms.round(), "load": load_ms.round() } });
    let _ = std::fs::write(out.join("capture.json"), serde_json::to_string(&cap).unwrap_or_default());
    let _ = std::fs::write(out.join("media.json"), serde_json::to_string(&media).unwrap_or_default());
    let per = |v: f64| (v / n as f64 * 100.0).round() / 100.0;
    let stats = serde_json::json!({ "frames": n, "load_ms": load_ms.round(), "seek_style_ms_per_frame": per(seek_ms), "snapshot_ms_per_frame": per(snap_ms),
        "shots_ms_per_frame": per(shot_ms), "refs_ms": ref_ms.round(), "total_ms": total.round(), "flat_elements": flat_order.len(), "css_isolated_paints": css_isolated_paints, "rasters": cap["rasters"].as_object().map(|o| o.len()), "errors": errors });
    let _ = std::fs::write(out.join("nobrowser-stats.json"), serde_json::to_string_pretty(&stats).unwrap_or_default());
    Ok(Outcome::Done(stats))
}

#[cfg(test)]
mod tests {

    /// What page script may read: files in the page's folder (links resolved), scripts (.js) from anywhere, never
    /// another file as data; nothing on this computer's or the local network's web addresses.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn page_script_reads_only_its_own_folder_and_no_local_network() {
        use blitz_vibey_script::ScriptFetcher;
        use url::Url;
        let dir = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nb-policy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (page_dir, other) = (dir.join("page"), dir.join("brand"));
        std::fs::create_dir_all(page_dir.join("data")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(page_dir.join("data/words.json"), "[1]").unwrap();
        std::fs::write(other.join("secret.txt"), "TOPSECRET").unwrap();
        std::fs::write(other.join("lib.js"), "window.lib = 1;").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(other.join("secret.txt"), page_dir.join("link.js")).unwrap();
        let net = std::sync::Arc::new(super::Net { cache: dir.join("cache"), log: Default::default(), loaded: Default::default() });
        let f = super::Fetcher { net: net.clone(), root: page_dir.clone(), inject: Default::default() };
        let u = |p: &std::path::Path| Url::from_file_path(p).unwrap();
        assert_eq!(f.fetch_data(&u(&page_dir.join("data/words.json"))).unwrap(), "[1]");
        assert!(f.fetch_data(&u(&other.join("secret.txt"))).is_err(), "data outside the page folder");
        assert!(f.fetch_data(&u(&other.join("lib.js"))).is_err(), "a script file is not data outside the folder");
        assert!(f.fetch_data(&Url::parse("file:///etc/passwd").unwrap()).is_err());
        assert_eq!(f.fetch(&u(&other.join("lib.js"))).unwrap(), "window.lib = 1;", "a script runs from anywhere");
        assert!(f.fetch(&u(&other.join("secret.txt"))).is_err(), "only a script file runs from outside");
        #[cfg(unix)]
        {
            assert!(f.fetch(&u(&page_dir.join("link.js"))).is_err(), "a .js link to another file outside");
            assert!(f.fetch_data(&u(&page_dir.join("link.js"))).is_err());
        }
        for a in [
            "http://127.0.0.1:1/x",
            "http://localhost:1/",
            "http://169.254.169.254/latest",
            "http://[::1]:1/",
            "http://10.0.0.1/",
            "http://192.168.1.1/",
            "http://0.0.0.0:1/",
            "http://2130706433/",
            "http://[::ffff:127.0.0.1]/",
            "https://172.16.0.1/",
        ] {
            let e = f.fetch_data(&Url::parse(a).unwrap()).unwrap_err().to_string();
            assert!(e.contains("local or private network"), "{a}: {e}");
        }
        assert!(!super::private_host(&Url::parse("https://cdn.jsdelivr.net/npm/gsap").unwrap()));
        assert!(!super::private_ip("8.8.8.8".parse().unwrap()) && !super::private_ip("2606:4700::1111".parse().unwrap()));
        let log = net.log.lock().unwrap().join("\n");
        assert!(log.contains("outside the page's folder") && log.contains("local or private network"), "{log}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A script that never ends stops with a message naming the page, in seconds, instead of hanging the run.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn a_page_script_that_never_ends_is_stopped() {
        let dir = std::env::temp_dir().join(format!("nb-spin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, body) in
            [("load.html", "<script>while (true) {}</script>"), ("frame.html", "<script>function renderAt(t) { if (t > 0.05) for (;;) {} }</script>")]
        {
            let page = dir.join(name);
            std::fs::write(&page, format!("<!doctype html><html><body><div>x</div>{body}</body></html>")).unwrap();
            let mut o = super::Opts::new(&page, dir.join("cap"));
            o.seconds = 0.5;
            o.size = (64, 36);
            o.capture = true;
            o.cache = dir.join("cache");
            let t = std::time::Instant::now();
            let e = super::run(&o).unwrap_err();
            assert!(e.contains(name) && e.contains("never finishes"), "{e}");
            assert!(t.elapsed().as_secs() < 60, "{:?}", t.elapsed());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn caption_regions_get_hidden_probes_only_in_tags() {
        let html = "<style>[data-captions] .active{color:red} .a>b{}</style><div class=\"band\" data-captions=\"camera\" title=\"a>b\"></div><script>q('[data-captions]')</script>";
        let out = super::with_caption_probes(html);
        assert_eq!(out.matches("data-cap-probe").count(), 2, "{out}");
        assert!(out.contains("title=\"a>b\"><span data-cap-probe=\"word\""), "{out}");
        assert!(out.starts_with("<style>[data-captions] .active{color:red} .a>b{}</style>"));
    }
    #[test]
    fn shots_are_written_with_straight_alpha() {
        // a half-transparent mid blue, premultiplied as the renderer paints it
        assert_eq!(super::unpremultiply(&[35, 55, 70, 128, 0, 0, 0, 0, 10, 20, 30, 255]), vec![70, 110, 139, 128, 0, 0, 0, 0, 10, 20, 30, 255]);
    }
    /// A canvas redrawn every frame keeps one frame's recording (2026-12-04: a 30 s canvas explainer that painted its
    /// background with an opaque gradient fillRect kept every frame's drawing, re-rendered all of it each frame and grew
    /// to ~69 GB). The page marks its canvas unsupported if a recording ever holds more than one frame.
    #[test]
    fn paint_order_declarations_become_the_custom_property() {
        let css = ".a{-webkit-text-stroke:8px #000;paint-order:stroke fill}.b{paint-order : stroke}".to_string();
        assert_eq!(super::rewrite_text_stroke(css), ".a{--nb-text-stroke:8px #000;--nb-paint-order:stroke fill}.b{--nb-paint-order : stroke}");
        // already rewritten, an SVG attribute, a longer name: left alone
        let other = r#"--nb-paint-order:stroke; <text paint-order="stroke"> x-paint-order:1"#.to_string();
        assert_eq!(super::rewrite_text_stroke(other.clone()), other);
    }

    /// 2026-12-16 launch-film bench: 3 of 3 runs drew a glowing chip with canvas `clip()` (and `arcTo` corners, dashes,
    /// `shadowBlur`, `lighter`). The canvas is drawn natively now (canvas.rs, 2026-12-18); the page reads its own
    /// pixels back and marks the canvas unsupported (a failed run) if any is wrong.
    #[test]
    #[allow(clippy::unwrap_used, clippy::panic)]
    fn canvas_clip_dashes_shadows_and_lighter_draw_their_pixels() {
        let dir = std::env::temp_dir().join(format!("nb-canvas-clip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let page = dir.join("p.html");
        std::fs::write(
            &page,
            r#"<!doctype html><html><body style="margin:0;background:#000"><canvas id="a" width="64" height="36"></canvas>
<script>
const a = document.getElementById('a'), g = a.getContext('2d');
const px = (x, y) => Array.from(g.getImageData(x, y, 1, 1).data);
const same = (p, q) => p.every((v, i) => Math.abs(v - q[i]) <= 1);
function renderAt(t) {
  g.fillStyle = '#111'; g.fillRect(0, 0, 64, 36);
  g.save(); g.beginPath(); g.roundRect(4, 4, 20, 20, 4); g.clip(); g.globalCompositeOperation = 'lighter';
  g.fillStyle = '#f80'; g.fillRect(0, 0, 64, 36);                        // clipped, additive
  g.restore(); g.fillStyle = '#fff'; g.fillRect(40, 2, 4, 4);            // no clip after restore
  g.strokeStyle = '#fff'; g.setLineDash([3, 1, 2]); g.beginPath(); g.moveTo(0, 30.5); g.lineTo(64, 30.5); g.stroke(); g.setLineDash([]);
  g.shadowColor = 'rgba(255,128,0,1)'; g.shadowBlur = 8; g.fillRect(28, 14, 4, 4); g.shadowBlur = 0;
  const bad = [];
  if (!same(px(12, 12), [255, 153, 17, 255])) bad.push('lighter in clip ' + px(12, 12));
  if (!same(px(30, 2), [17, 17, 17, 255])) bad.push('outside clip ' + px(30, 2));
  if (!same(px(41, 3), [255, 255, 255, 255])) bad.push('after restore ' + px(41, 3));
  if (!same(px(1, 30), [255, 255, 255, 255]) || !same(px(3, 30), [17, 17, 17, 255])) bad.push('dashes ' + px(1, 30) + ' / ' + px(3, 30));
  if (!(px(26, 16)[0] > 25 && px(26, 16)[0] < 80)) bad.push('shadow ' + px(26, 16)); // a Gaussian of sigma 4 gives ~41
  if (g.getLineDash().length !== 0) bad.push('dash reset');
  if (bad.length) a.setAttribute('data-nb-unsupported', 'pixels: ' + bad.join('; '));
}
window.renderAt = renderAt;
renderAt(0);
</script></body></html>"#,
        )
        .unwrap();
        let mut o = super::Opts::new(&page, dir.join("cap"));
        o.seconds = 1.0;
        o.size = (64, 36);
        o.capture = true;
        o.cache = dir.join("cache");
        let r = super::run(&o);
        let _ = std::fs::remove_dir_all(&dir);
        match r {
            Ok(super::Outcome::Done(_)) => {}
            other => panic!("{other:?}"),
        }
    }

    /// 2026-12-17 (5 of 9 launch-film runs built a chip with CSS 3D; the page went to the browser route): a perspective
    /// scene with preserve-3d, a hidden back face and a 3D-rotated element without perspective is recorded by the built-in
    /// renderer, each 3D element's corners landing where Chromium puts them (its getBoundingClientRect, below).
    #[test]
    #[allow(clippy::unwrap_used, clippy::panic)]
    fn css_3d_lands_where_the_browser_draws_it() {
        let dir = std::env::temp_dir().join(format!("nb-css3d-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let page = dir.join("p.html");
        let b = "position:absolute;left:0;top:0;width:200px;height:200px";
        std::fs::write(
            &page,
            format!(
                r#"<!doctype html><html><body style="margin:0;background:#000">
<div id="s" style="position:absolute;left:100px;top:50px;width:200px;height:200px;perspective:500px">
<div id="c" style="{b};transform-style:preserve-3d;transform:rotateX(50deg) rotateZ(30deg)">
<div id="t" style="{b};background:#f80;transform:translateZ(20px)"></div>
<div id="b" style="{b};background:#08f;backface-visibility:hidden;transform:rotateY(180deg)"></div>
</div></div>
<div id="o" style="position:absolute;left:20px;top:20px;width:60px;height:40px;background:#0f0;transform:rotateY(60deg)"></div>
<script>window.renderAt = function (t) {{}};</script></body></html>"#
            ),
        )
        .unwrap();
        let mut o = super::Opts::new(&page, dir.join("cap"));
        o.seconds = 0.1;
        o.size = (400, 300);
        o.capture = true;
        o.cache = dir.join("cache");
        let r = super::run(&o);
        let cap: serde_json::Value = std::fs::read_to_string(dir.join("cap/capture.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(matches!(r, Ok(super::Outcome::Done(_))), "{r:?}");
        let items = cap["frames"][0]["items"].as_array().cloned().unwrap_or_default();
        let item = |k: &str| items.iter().find(|i| i["key"] == k).cloned();
        // the item's box through m (flat), p3 (3D) and the scene's camera, as the replayed layers draw it
        let bbox = |it: &serde_json::Value| {
            let f = |v: &serde_json::Value| v.as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect::<Vec<f64>>();
            let (m, p, c) = (f(&it["m"]), f(&it["p3"]), &it["c3"]);
            let (d, ox, oy) = (c["d"].as_f64().unwrap(), c["o"][0].as_f64().unwrap(), c["o"][1].as_f64().unwrap());
            let (w, h) = (it["w"].as_f64().unwrap(), it["h"].as_f64().unwrap());
            let mut bb = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
            for (x, y) in [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)] {
                let (sx, sy) = (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
                let q: Vec<f64> = (0..3).map(|i| p[i * 4] * sx + p[i * 4 + 1] * sy + p[i * 4 + 3]).collect();
                let k = if d > 0.0 { d / (d - q[2]) } else { 1.0 };
                let (px, py) = (ox + (q[0] - ox) * k, oy + (q[1] - oy) * k);
                bb = [bb[0].min(px), bb[1].min(py), bb[2].max(px), bb[3].max(py)];
            }
            bb
        };
        let near = |a: [f64; 4], b: [f64; 4]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.5);
        let t = item("#t|box").unwrap_or_else(|| panic!("no #t: {items:?}"));
        assert!(near(bbox(&t), [51.23, 62.87, 332.58, 244.75]), "{:?} {t}", bbox(&t));
        let o3 = item("#o|box").unwrap_or_else(|| panic!("no #o: {items:?}"));
        assert!(near(bbox(&o3), [35.0, 20.0, 65.0, 60.0]), "{:?} {o3}", bbox(&o3));
        assert!(item("#b|box").is_none(), "the back face is hidden");
        assert_eq!(t["c3"]["k"], "#s");
    }

    /// Pixels in and out of a canvas: putImageData, a canvas and an `<img>` drawn into another (unsmoothed, scaled),
    /// text, and getImageData reading them back. A canvas never cleared keeps its pixels and stays one buffer (the
    /// old SVG recording grew every frame: a 4 s test page passed 8 GB).
    #[test]
    #[allow(clippy::unwrap_used, clippy::panic)]
    fn canvas_pixels_images_and_text_are_drawn() {
        let dir = std::env::temp_dir().join(format!("nb-canvas-px-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        {
            let f = std::fs::File::create(dir.join("g.png")).unwrap();
            let mut e = png::Encoder::new(std::io::BufWriter::new(f), 2, 2);
            e.set_color(png::ColorType::Rgba);
            e.set_depth(png::BitDepth::Eight);
            e.write_header().unwrap().write_image_data(&[0, 255, 0, 255].repeat(4)).unwrap();
        }
        let page = dir.join("p.html");
        std::fs::write(
            &page,
            r#"<!doctype html><html><body style="margin:0;background:#000"><img id="i" src="g.png" style="display:none">
<canvas id="a" width="64" height="36"></canvas>
<script>
const a = document.getElementById('a'), g = a.getContext('2d');
const px = (x, y) => Array.from(g.getImageData(x, y, 1, 1).data);
const same = (p, q) => p.every((v, i) => Math.abs(v - q[i]) <= 1);
function renderAt(t) {
  const o = document.createElement('canvas'); o.width = 4; o.height = 4; const q = o.getContext('2d');
  const d = q.createImageData(4, 4); for (let k = 0; k < 64; k += 4) { d.data[k] = 255; d.data[k + 3] = 255; } q.putImageData(d, 0, 0);
  g.imageSmoothingEnabled = false; g.drawImage(o, 0, 0, 4, 4, 10, 10, 8, 8);
  g.drawImage(document.getElementById('i'), 30, 10);
  g.font = 'bold 20px sans-serif'; g.fillStyle = '#fff'; g.fillText('M', 40, 30);
  g.fillStyle = '#00f'; g.fillRect(t * 60, 0, 2, 2);                       // never cleared: every frame's mark stays
  const bad = [];
  if (!same(px(12, 12), [255, 0, 0, 255]) || !same(px(17, 17), [255, 0, 0, 255]) || px(18, 18)[3] !== 0) bad.push('canvas drawn ' + px(17, 17) + ' / ' + px(18, 18));
  if (!same(px(31, 11), [0, 255, 0, 255])) bad.push('img drawn ' + px(31, 11));
  const txt = g.getImageData(38, 10, 24, 22).data; let ink = 0; for (let k = 3; k < txt.length; k += 4) if (txt[k] > 128) ink++;
  if (ink < 20) bad.push('text ink ' + ink);
  if (t > 0.5 && !same(px(0, 0), [0, 0, 255, 255])) bad.push('first frame mark lost');
  if (bad.length) a.setAttribute('data-nb-unsupported', 'pixels: ' + bad.join('; '));
}
window.renderAt = renderAt;
renderAt(0);
</script></body></html>"#,
        )
        .unwrap();
        let mut o = super::Opts::new(&page, dir.join("cap"));
        o.seconds = 1.0;
        o.size = (64, 36);
        o.capture = true;
        o.cache = dir.join("cache");
        let r = super::run(&o);
        let _ = std::fs::remove_dir_all(&dir);
        match r {
            Ok(super::Outcome::Done(_)) => {}
            other => panic!("{other:?}"),
        }
    }

    /// crab bench (2026-12-17): a sprite sheet stepped by background-position kept its first frame for the whole capture
    /// (each raster element was shot once), so edits to the sprite's poses looked like a stale capture. Each look it
    /// shows is shot and it plays back as an image sequence; a box whose background never changes keeps one still.
    #[test]
    fn a_sprite_stepped_by_background_position_plays_every_frame() {
        let dir = std::env::temp_dir().join(format!("nb-sprite-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // a 4-frame sheet: red, green, blue, yellow 10x10 cells
        let mut px = vec![0u8; 40 * 10 * 4];
        for (i, c) in [[255u8, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0]].iter().enumerate() {
            for y in 0..10 {
                for x in 0..10 {
                    let o = (y * 40 + i * 10 + x) * 4;
                    px[o..o + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
                }
            }
        }
        super::write_png(&dir.join("sheet.png"), 40, 10, &px);
        let page = dir.join("p.html");
        std::fs::write(
            &page,
            r#"<!doctype html><html><body style="margin:0;background:#000">
<div id="s" style="position:absolute;left:0;top:0;width:10px;height:10px;background-image:url(sheet.png)"></div>
<div style="position:absolute;left:20px;top:0;width:10px;height:10px;background-image:url(sheet.png)"></div>
<script>
window.renderAt = function (t) { document.getElementById('s').style.backgroundPosition = (-10 * (Math.floor(t * 10) % 4)) + 'px 0px'; };
renderAt(0);
</script></body></html>"#,
        )
        .unwrap();
        let mut o = super::Opts::new(&page, dir.join("cap"));
        o.seconds = 0.4;
        o.fps = 10.0;
        o.size = (32, 18);
        o.capture = true;
        o.cache = dir.join("cache");
        let r = super::run(&o);
        let cap: serde_json::Value = std::fs::read(dir.join("cap/capture.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let colour = |f: &serde_json::Value| -> Option<[u8; 3]> {
            let mut r = png::Decoder::new(std::fs::File::open(f.as_str()?).ok()?).read_info().ok()?;
            let mut px = vec![0; r.output_buffer_size()];
            let info = r.next_frame(&mut px).ok()?;
            let ch = info.color_type.samples();
            let o = ((info.height / 2 * info.width + info.width / 2) as usize) * ch;
            Some([px[o], px[o + 1], px[o + 2]])
        };
        let rasters = cap["rasters"].as_object().cloned().unwrap_or_default();
        let seqs: Vec<Vec<Option<[u8; 3]>>> = rasters.values().filter_map(|r| r["frames"].as_array().map(|f| f.iter().map(colour).collect())).collect();
        let stills = rasters.values().filter(|r| r["frames"].is_null()).count();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(matches!(r, Ok(super::Outcome::Done(_))), "{r:?}");
        assert_eq!(seqs, vec![vec![Some([255, 0, 0]), Some([0, 255, 0]), Some([0, 0, 255]), Some([255, 255, 0])]], "{rasters:?}");
        assert_eq!(stills, 1, "the box that never changes keeps its one still");
    }
}

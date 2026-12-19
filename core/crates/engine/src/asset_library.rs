//! Asset library (`assets.search`, `assets.import`; docs/asset-library.md): openly licensed lighting
//! environments (HDRIs), textures and 3D models from CC0 catalogs, found by Chat or the user and
//! copied next to the project, where a 3D scene uses them as its assets folder and a texture goes on
//! the timeline with `file.import`.
//!
//! Sources (terms checked 2026-11-19):
//! - Poly Haven (`api.polyhaven.com`): HDRIs, textures, models. Every asset is CC0. The API is free
//!   for commercial use; its terms ask for a User-Agent naming the app ([`USER_AGENT`]) and a visible
//!   credit wherever live results are shown ("Powered by Poly Haven": the `credit` of a search).
//! - ambientCG (`ambientcg.com/api/v3`): textures (materials), CC0. Files come as one zip per
//!   resolution; only the texture maps are kept.
//!
//! Network and the cache folder come from [`Services::http_get`] and [`Services::asset_library_dir`]
//! (native: `<per-user Assembly Pro folder>/Asset Library`), so tests run offline on a fixture
//! catalog. The cache holds `catalogs/` (Poly Haven's per-kind lists, refreshed weekly),
//! `blobs/<sha256>` (each downloaded file once, content-addressed) and
//! `manifests/<source>/<slug>-<resolution>.json` (an import's files, licence and author), so
//! importing again needs no network. `assets.import` copies the files into `<project folder>/Assets/`
//! (or `into`) with `<slug>.asset.json` (the manifest) and `<slug>.attribution` (the bundled-font
//! sidecar format) beside them: one flat folder for every asset of the project. A different file of
//! the same name already there (perhaps the user's edit) is moved to the Trash first, never overwritten.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::commands::{CommandSpec, always, bad, bool_p, str_p};
use crate::{EngineError, Result, Services, Session};

const SEARCH: &str = "assets.search";
const IMPORT: &str = "assets.import";
/// The app name Poly Haven's API terms ask every request to carry.
pub const USER_AGENT: &str = concat!("AssemblyPro-AssetLibrary/", env!("CARGO_PKG_VERSION"));
const POLYHAVEN_API: &str = "https://api.polyhaven.com";
const AMBIENTCG_API: &str = "https://ambientcg.com/api/v3/assets";
/// Hosts asset files may come from; a catalog entry pointing anywhere else is refused.
const FILE_HOSTS: [&str; 2] = ["dl.polyhaven.org", "ambientcg.com"];
const CATALOG_MAX: u64 = 32 << 20;
const FILE_MAX: u64 = 512 << 20;
const CATALOG_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
const RESOLUTIONS: [&str; 3] = ["1k", "2k", "4k"];
const MAX_IDS: usize = 16;
const CC0: &str = "CC0-1.0";
const CC0_URL: &str = "https://creativecommons.org/publicdomain/zero/1.0/";
/// Poly Haven texture maps kept by an import (key in its file list, role).
const POLYHAVEN_MAPS: [(&str, &str); 5] = [("Diffuse", "color"), ("nor_gl", "normal"), ("Rough", "roughness"), ("AO", "ao"), ("Displacement", "displacement")];
/// ambientCG map files kept by an import (file name suffix, role); NormalDX, previews and material files are dropped.
const AMBIENTCG_MAPS: [(&str, &str); 7] = [
    ("_Color", "color"),
    ("_NormalGL", "normal"),
    ("_Roughness", "roughness"),
    ("_AmbientOcclusion", "ao"),
    ("_Displacement", "displacement"),
    ("_Metalness", "metalness"),
    ("_Opacity", "opacity"),
];

type Run = fn(&mut Session, &Value) -> Result<Value>;
fn query(id: &'static str, label: &'static str, params: &'static str, run: Run) -> CommandSpec {
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled: always, run, journal: false }
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        query(
            "assets.search",
            "Search Asset Library",
            r#"{"kind":"hdri"|"texture"|"model","query":str? (words; empty = most popular),"limit":n=8 (max 50),"source":"polyhaven"|"ambientcg"?,"refresh":bool? (reload the catalog)} -> {results:[{id,name,kind,source,license,author,preview (thumbnail URL),resolution,bytes?,imported}],credit (show it with the results),warnings?}; CC0 assets"#,
            search,
        ),
        query(
            "assets.import",
            "Import From Asset Library",
            r#"{"id":str | "ids":[str] (assets.search ids),"resolution":"1k"|"2k"|"4k"="1k","into":folder? (default <project folder>/Assets)} -> {folder,assets:[{id,name,kind,license,author,source,sourceUrl,main,files:{role:path},cached}],trashed:[{path,...}] (a different file of the same name already there goes into the Trash first, never overwritten; each entry says where it went)}; folder = a 3D scene's assets (scene3d.add {assets}, load files by name); textures go on the timeline with file.import"#,
            import,
        ),
    ]
}

// ---------------------------------------------------------------- kinds and sources

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Hdri,
    Texture,
    Model,
}

impl Kind {
    fn parse(s: &str) -> Option<Kind> {
        match s.trim().to_ascii_lowercase().as_str() {
            "hdri" | "hdris" | "environment" | "lighting" => Some(Kind::Hdri),
            "texture" | "textures" | "material" => Some(Kind::Texture),
            "model" | "models" | "3d" => Some(Kind::Model),
            _ => None,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Kind::Hdri => "hdri",
            Kind::Texture => "texture",
            Kind::Model => "model",
        }
    }
    /// Poly Haven's `type` (the `assets?type=` value and its numeric `type` field).
    fn polyhaven(self) -> (&'static str, u64) {
        match self {
            Kind::Hdri => ("hdris", 0),
            Kind::Texture => ("textures", 1),
            Kind::Model => ("models", 2),
        }
    }
    /// The role of the file a scene or the timeline uses first.
    fn main_role(self) -> &'static str {
        match self {
            Kind::Hdri => "environment",
            Kind::Texture => "color",
            Kind::Model => "model",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Source {
    PolyHaven,
    AmbientCg,
}

impl Source {
    fn key(self) -> &'static str {
        match self {
            Source::PolyHaven => "polyhaven",
            Source::AmbientCg => "ambientcg",
        }
    }
    fn name(self) -> &'static str {
        match self {
            Source::PolyHaven => "Poly Haven",
            Source::AmbientCg => "ambientCG",
        }
    }
    fn parse(s: &str) -> Option<Source> {
        match s.trim().to_ascii_lowercase().as_str() {
            "polyhaven" | "poly haven" => Some(Source::PolyHaven),
            "ambientcg" => Some(Source::AmbientCg),
            _ => None,
        }
    }
    fn serves(self, k: Kind) -> bool {
        self == Source::PolyHaven || k == Kind::Texture
    }
    fn page(self, slug: &str) -> String {
        match self {
            Source::PolyHaven => format!("https://polyhaven.com/a/{slug}"),
            Source::AmbientCg => format!("https://ambientcg.com/view?id={slug}"),
        }
    }
    fn credit(self) -> &'static str {
        match self {
            Source::PolyHaven => "Powered by Poly Haven (polyhaven.com), CC0",
            Source::AmbientCg => "Textures from ambientCG (ambientcg.com), CC0",
        }
    }
}

/// `source:slug` with a plain slug (letters, digits, `_`, `-`).
fn parse_id(cmd: &str, id: &str) -> Result<(Source, String)> {
    let (src, slug) = id.split_once(':').ok_or_else(|| bad(cmd, format!("`{id}` is not an asset id (use one from assets.search)")))?;
    let src = Source::parse(src).ok_or_else(|| bad(cmd, format!("`{id}`: unknown source (polyhaven or ambientcg)")))?;
    if slug.is_empty() || slug.len() > 100 || !slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        return Err(bad(cmd, format!("`{id}` is not an asset id (use one from assets.search)")));
    }
    Ok((src, slug.to_string()))
}

// ---------------------------------------------------------------- the library (cache + network)

struct Library {
    dir: PathBuf,
    net: Arc<dyn Services>,
}

impl Library {
    fn open(s: &Session, cmd: &str) -> Result<Library> {
        let dir = s.services.asset_library_dir().ok_or_else(|| bad(cmd, "the asset library is not available on this host"))?;
        Ok(Library { dir, net: s.services.clone() })
    }

    fn get(&self, url: &str, max: u64) -> std::result::Result<Vec<u8>, String> {
        let bytes = self.net.http_get(url, max).unwrap_or_else(|| Err("no network on this host".into()))?;
        if bytes.len() as u64 > max {
            return Err(format!("{url} is larger than {} MB", max >> 20));
        }
        Ok(bytes)
    }

    fn get_json(&self, url: &str) -> std::result::Result<Value, String> {
        let b = self.get(url, CATALOG_MAX)?;
        serde_json::from_slice(&b).map_err(|e| format!("{url}: not JSON ({e})"))
    }

    fn manifest_path(&self, src: Source, slug: &str, res: &str) -> PathBuf {
        self.dir.join("manifests").join(src.key()).join(format!("{slug}-{res}.json"))
    }

    fn blob_path(&self, sha: &str) -> PathBuf {
        self.dir.join("blobs").join(sha)
    }

    fn imported(&self, src: Source, slug: &str) -> bool {
        RESOLUTIONS.iter().any(|r| self.manifest_path(src, slug, r).is_file())
    }

    /// Poly Haven's whole list for a kind (one request, about 1 MB), cached for a week; a failed
    /// refresh falls back to the cached copy.
    fn polyhaven_catalog(&self, kind: Kind, refresh: bool) -> std::result::Result<Value, String> {
        let (t, _) = kind.polyhaven();
        let path = self.dir.join("catalogs").join(format!("polyhaven-{t}.json"));
        let fresh = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|m| SystemTime::now().duration_since(m).ok())
            .is_some_and(|age| age < CATALOG_TTL);
        let cached = || std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).filter(Value::is_object);
        if fresh
            && !refresh
            && let Some(v) = cached()
        {
            return Ok(v);
        }
        match self.get_json(&format!("{POLYHAVEN_API}/assets?type={t}")) {
            Ok(v) if v.is_object() => {
                write(&path, &serde_json::to_vec(&v).unwrap_or_default())?;
                Ok(v)
            }
            Ok(_) => cached().ok_or_else(|| "Poly Haven sent an unexpected catalog".to_string()),
            Err(e) => cached().ok_or(e),
        }
    }

    fn polyhaven_search(&self, kind: Kind, words: &[String], limit: usize, refresh: bool) -> std::result::Result<Vec<Value>, String> {
        let cat = self.polyhaven_catalog(kind, refresh)?;
        let (_, ty) = kind.polyhaven();
        let mut hits: Vec<(usize, u64, Value)> = Vec::new();
        for (slug, a) in cat.as_object().into_iter().flatten() {
            if a["type"].as_u64().is_some_and(|t| t != ty) || parse_id(SEARCH, &format!("polyhaven:{slug}")).is_err() {
                continue;
            }
            let name = a["name"].as_str().unwrap_or(slug);
            let mut own = tokens_of(slug);
            own.extend(tokens_of(name));
            let mut tags = Vec::new();
            for k in ["tags", "categories"] {
                tags.extend(a[k].as_array().into_iter().flatten().filter_map(Value::as_str).flat_map(tokens_of));
            }
            // A word in the asset's own name counts double: "chair" ranks chairs above sofas tagged chair.
            let hit = |ts: &[String], w: &str| ts.iter().any(|t| t.starts_with(w));
            let score: usize = words.iter().map(|w| if hit(&own, w) { 2 } else { usize::from(hit(&tags, w)) }).sum();
            if !words.is_empty() && score == 0 {
                continue;
            }
            let res = a["max_resolution"].as_array().map(|r| r.iter().filter_map(Value::as_u64).map(|n| n.to_string()).collect::<Vec<_>>().join("x"));
            let thumb = a["thumbnail_url"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| format!("https://cdn.polyhaven.com/asset_img/thumbs/{slug}.png?width=256&height=256"));
            hits.push((
                score,
                a["download_count"].as_u64().unwrap_or(0),
                json!({
                    "id": format!("polyhaven:{slug}"), "name": name, "kind": kind.name(), "source": Source::PolyHaven.name(),
                    "license": CC0, "author": authors(&a["authors"]), "preview": thumb, "resolution": res, "bytes": null,
                    "imported": self.imported(Source::PolyHaven, slug),
                }),
            ));
        }
        hits.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then_with(|| a.2["id"].as_str().cmp(&b.2["id"].as_str())));
        Ok(hits.into_iter().take(limit).map(|h| h.2).collect())
    }

    fn ambientcg_search(&self, words: &[String], limit: usize) -> std::result::Result<Vec<Value>, String> {
        let url = format!("{AMBIENTCG_API}?type=material&q={}&limit={limit}&include=title,tags,downloads,thumbnails", encode(&words.join(" ")));
        let v = self.get_json(&url)?;
        let rows = v["assets"].as_array().ok_or("ambientCG sent an unexpected result")?;
        Ok(rows
            .iter()
            .filter_map(|a| {
                let slug = a["id"].as_str()?;
                parse_id(SEARCH, &format!("ambientcg:{slug}")).ok()?;
                let bytes = a["downloads"].as_array().into_iter().flatten().find(|d| d["attributes"] == "1K-JPG").and_then(|d| d["size"].as_u64());
                Some(json!({
                    "id": format!("ambientcg:{slug}"), "name": a["title"].as_str().unwrap_or(slug), "kind": "texture",
                    "source": Source::AmbientCg.name(), "license": CC0, "author": "ambientCG",
                    "preview": a["thumbnails"]["256-PNG"], "resolution": null, "bytes": bytes,
                    "imported": self.imported(Source::AmbientCg, slug),
                }))
            })
            .take(limit)
            .collect())
    }

    /// The manifest of `slug` at `res`: the cached one when its files are all in the cache, else
    /// downloaded now. Returns (manifest, cached).
    fn fetch(&self, src: Source, slug: &str, res: &str) -> std::result::Result<(Value, bool), String> {
        let mpath = self.manifest_path(src, slug, res);
        if let Some(m) = std::fs::read(&mpath).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            && let Some(files) = m["files"].as_array()
            && !files.is_empty()
            && files.iter().all(|f| f["sha256"].as_str().is_some_and(|h| is_sha(h) && self.blob_path(h).is_file()))
        {
            return Ok((m, true));
        }
        let (kind, name, author, planned) = match src {
            Source::PolyHaven => self.plan_polyhaven(slug, res)?,
            Source::AmbientCg => self.plan_ambientcg(slug, res)?,
        };
        let mut files = Vec::new();
        for f in planned {
            let bytes = match f.bytes {
                Some(b) => b,
                None => {
                    check_host(&f.url)?;
                    let b = self.get(&f.url, FILE_MAX)?;
                    if let Some(n) = f.size
                        && n != b.len() as u64
                    {
                        return Err(format!("{}: got {} bytes, the catalog says {n}", f.url, b.len()));
                    }
                    b
                }
            };
            let sha = hex(&Sha256::digest(&bytes));
            let blob = self.blob_path(&sha);
            if !blob.is_file() {
                write(&blob, &bytes)?;
            }
            files.push(json!({"path": f.path, "role": f.role, "url": f.url, "bytes": bytes.len(), "sha256": sha}));
        }
        if files.is_empty() {
            return Err(format!("{} {slug} has no usable files at {res}", src.name()));
        }
        let m = json!({
            "version": 1, "id": format!("{}:{slug}", src.key()), "source": src.name(), "sourceUrl": src.page(slug),
            "name": name, "kind": kind.name(), "license": CC0, "licenseUrl": CC0_URL, "author": author,
            "attribution": format!("{name} by {author}, from {} ({}), licensed CC0 1.0 (public domain).", src.name(), src.page(slug)),
            "resolution": res, "downloaded": crate::autosave::unix_now(), "files": files,
        });
        write(&mpath, &serde_json::to_vec_pretty(&m).unwrap_or_default())?;
        Ok((m, false))
    }

    fn plan_polyhaven(&self, slug: &str, res: &str) -> std::result::Result<(Kind, String, String, Vec<Planned>), String> {
        let info = self.get_json(&format!("{POLYHAVEN_API}/info/{slug}"))?;
        let kind = match info["type"].as_u64() {
            Some(0) => Kind::Hdri,
            Some(1) => Kind::Texture,
            Some(2) => Kind::Model,
            _ => return Err(format!("Poly Haven has no asset `{slug}`")),
        };
        let files = self.get_json(&format!("{POLYHAVEN_API}/files/{slug}"))?;
        let at = |key: &str| -> std::result::Result<&Value, String> {
            let by_res = &files[key];
            by_res.get(res).ok_or_else(|| {
                let have: Vec<&str> = by_res.as_object().into_iter().flatten().map(|(k, _)| k.as_str()).filter(|k| RESOLUTIONS.contains(k)).collect();
                format!("{slug} has no {res} files (has: {})", if have.is_empty() { "none".into() } else { have.join(", ") })
            })
        };
        let one = |v: &Value, role: &str| -> std::result::Result<Planned, String> {
            let url = v["url"].as_str().ok_or_else(|| format!("{slug}: a file without a URL"))?;
            Ok(Planned { path: file_name(url)?, role: role.into(), url: url.into(), size: v["size"].as_u64(), bytes: None })
        };
        let mut planned = Vec::new();
        match kind {
            Kind::Hdri => planned.push(one(&at("hdri")?["hdr"], "environment")?),
            Kind::Texture => {
                at(POLYHAVEN_MAPS[0].0)?;
                for (key, role) in POLYHAVEN_MAPS {
                    if let Some(by_fmt) = files[key].get(res) {
                        let f = if by_fmt["jpg"].is_object() { &by_fmt["jpg"] } else { &by_fmt["png"] };
                        if f.is_object() {
                            planned.push(one(f, role)?);
                        }
                    }
                }
            }
            Kind::Model => {
                let g = &at("gltf")?["gltf"];
                planned.push(one(g, "model")?);
                for (rel, f) in g["include"].as_object().into_iter().flatten() {
                    let url = f["url"].as_str().ok_or_else(|| format!("{slug}: a model file without a URL"))?;
                    planned.push(Planned { path: rel_path(rel)?, role: "model-file".into(), url: url.into(), size: f["size"].as_u64(), bytes: None });
                }
            }
        }
        Ok((kind, info["name"].as_str().unwrap_or(slug).to_string(), authors(&info["authors"]), planned))
    }

    fn plan_ambientcg(&self, slug: &str, res: &str) -> std::result::Result<(Kind, String, String, Vec<Planned>), String> {
        let v = self.get_json(&format!("{AMBIENTCG_API}?id={slug}&include=title,downloads"))?;
        let a = v["assets"].as_array().into_iter().flatten().find(|a| a["id"] == slug).ok_or_else(|| format!("ambientCG has no asset `{slug}`"))?;
        let want = format!("{}-JPG", res.to_ascii_uppercase());
        let d = a["downloads"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|d| d["attributes"] == want.as_str())
            .ok_or_else(|| format!("{slug} has no {res} JPG download"))?;
        let url = d["url"].as_str().ok_or_else(|| format!("{slug}: a download without a URL"))?;
        check_host(url)?;
        let zip = self.get(url, FILE_MAX)?;
        let mut planned = Vec::new();
        for (name, bytes) in unzip(&zip)? {
            let lower = name.to_ascii_lowercase();
            if !(lower.ends_with(".jpg") || lower.ends_with(".png")) {
                continue;
            }
            let stem = &name[..name.len() - 4];
            if let Some((_, role)) = AMBIENTCG_MAPS.iter().find(|(suffix, _)| stem.ends_with(suffix)) {
                planned.push(Planned { path: rel_path(&name)?, role: (*role).into(), url: format!("{url}#{name}"), size: None, bytes: Some(bytes) });
            }
        }
        if !planned.iter().any(|p| p.role == "color") {
            return Err(format!("{slug}: the download holds no colour map"));
        }
        Ok((Kind::Texture, a["title"].as_str().unwrap_or(slug).to_string(), "ambientCG".into(), planned))
    }
}

/// One file of an import: where it goes (relative), its role, where it comes from, and its bytes
/// when already in hand (extracted from a zip).
struct Planned {
    path: String,
    role: String,
    url: String,
    size: Option<u64>,
    bytes: Option<Vec<u8>>,
}

// ---------------------------------------------------------------- commands

fn search(s: &mut Session, p: &Value) -> Result<Value> {
    let kind = str_p(p, "kind").and_then(Kind::parse).ok_or_else(|| bad(SEARCH, "need `kind`: \"hdri\", \"texture\" or \"model\""))?;
    let only = match str_p(p, "source") {
        None => None,
        Some(x) => Some(Source::parse(x).ok_or_else(|| bad(SEARCH, "`source` is \"polyhaven\" or \"ambientcg\""))?),
    };
    if only.is_some_and(|o| !o.serves(kind)) {
        return Err(bad(SEARCH, format!("ambientCG is searched for textures only, not {}", kind.name())));
    }
    let words = tokens_of(str_p(p, "query").unwrap_or(""));
    let limit = p.get("limit").and_then(Value::as_u64).unwrap_or(8).clamp(1, 50) as usize;
    let refresh = bool_p(p, "refresh").unwrap_or(false);
    let lib = Library::open(s, SEARCH)?;
    let mut lists = Vec::new();
    let mut warnings = Vec::new();
    let mut credits = Vec::new();
    for src in [Source::PolyHaven, Source::AmbientCg].into_iter().filter(|x| x.serves(kind) && only.is_none_or(|o| o == *x)) {
        let r = match src {
            Source::PolyHaven => lib.polyhaven_search(kind, &words, limit, refresh),
            Source::AmbientCg => lib.ambientcg_search(&words, limit),
        };
        match r {
            Ok(rows) => {
                credits.push(src.credit());
                lists.push(rows);
            }
            Err(e) => warnings.push(format!("{}: {e}", src.name())),
        }
    }
    if lists.is_empty() {
        return Err(EngineError::Other(format!("The asset library could not be searched: {}", warnings.join("; "))));
    }
    // Sources alternate so one catalog never hides the other.
    let mut results = Vec::new();
    let mut iters: Vec<_> = lists.into_iter().map(Vec::into_iter).collect();
    while results.len() < limit {
        let before = results.len();
        for it in &mut iters {
            if results.len() < limit
                && let Some(r) = it.next()
            {
                results.push(r);
            }
        }
        if results.len() == before {
            break;
        }
    }
    let mut out = json!({"results": results, "credit": credits.join("; ")});
    if !warnings.is_empty() {
        out["warnings"] = json!(warnings);
    }
    Ok(out)
}

fn import(s: &mut Session, p: &Value) -> Result<Value> {
    let ids: Vec<String> = match (str_p(p, "id"), p.get("ids").and_then(Value::as_array)) {
        (Some(id), None) => vec![id.to_string()],
        (None, Some(a)) if !a.is_empty() && a.len() <= MAX_IDS => {
            a.iter().map(|v| v.as_str().map(str::to_string).ok_or_else(|| bad(IMPORT, "`ids` holds asset id strings"))).collect::<Result<_>>()?
        }
        _ => return Err(bad(IMPORT, format!("give `id` or `ids` (1 to {MAX_IDS} ids from assets.search)"))),
    };
    let parsed = ids.iter().map(|id| parse_id(IMPORT, id)).collect::<Result<Vec<_>>>()?;
    let res = str_p(p, "resolution").unwrap_or("1k").to_ascii_lowercase();
    if !RESOLUTIONS.contains(&res.as_str()) {
        return Err(bad(IMPORT, format!("`resolution` is one of {} (larger files are not offered)", RESOLUTIONS.join(", "))));
    }
    let dest = destination(s, p)?;
    let lib = Library::open(s, IMPORT)?;
    let (mut assets, mut trashed) = (Vec::new(), Vec::new());
    for (src, slug) in parsed {
        let (m, cached) = lib.fetch(src, &slug, &res).map_err(|e| EngineError::Other(format!("Could not import {}:{slug}: {e}", src.key())))?;
        let files = place(&lib, &m, &slug, &dest, &mut trashed)
            .map_err(|e| EngineError::Other(format!("Could not copy {}:{slug} into {}: {e}", src.key(), dest.display())))?;
        let kind = m["kind"].as_str().and_then(Kind::parse).unwrap_or(Kind::Texture);
        let main = files.get(kind.main_role()).cloned().unwrap_or(Value::Null);
        assets.push(json!({
            "id": m["id"], "name": m["name"], "kind": m["kind"], "license": m["license"], "author": m["author"],
            "source": m["source"], "sourceUrl": m["sourceUrl"], "attribution": m["attribution"], "main": main, "files": files, "cached": cached,
        }));
    }
    Ok(json!({"folder": dest.to_string_lossy(), "assets": assets, "trashed": trashed}))
}

/// Where imported files go: `into` (an existing folder inside the approved import folders), else
/// `<project folder>/Assets` (created).
fn destination(s: &Session, p: &Value) -> Result<PathBuf> {
    if let Some(into) = str_p(p, "into") {
        let real = crate::media_import::resolve_any(into, &crate::media_import::approved_roots(s)).map_err(|e| bad(IMPORT, e))?;
        if !real.is_dir() {
            return Err(bad(IMPORT, format!("{into} is not a folder")));
        }
        return Ok(real);
    }
    let project = s
        .path
        .as_deref()
        .and_then(|p| Path::new(p).parent())
        .filter(|d| d.is_absolute())
        .ok_or_else(|| bad(IMPORT, "save the project first (assets are copied next to it), or give `into`"))?;
    let dir = project.join("Assets");
    std::fs::create_dir_all(&dir).map_err(|e| bad(IMPORT, format!("{}: {e}", dir.display())))?;
    std::fs::canonicalize(&dir).map_err(|e| bad(IMPORT, format!("{}: {e}", dir.display())))
}

/// Copy a manifest's files from the cache into `dest` (keeping relative folders such as a model's
/// `textures/`), with the manifest and an attribution sidecar beside them. Returns {role: path}
/// (the first file of each role; a model's own files are listed under `model-file` as an array).
fn place(lib: &Library, m: &Value, slug: &str, dest: &Path, trashed: &mut Vec<Value>) -> std::result::Result<Value, String> {
    let mut out = serde_json::Map::new();
    for f in m["files"].as_array().into_iter().flatten() {
        let rel = rel_path(f["path"].as_str().unwrap_or(""))?;
        let sha = f["sha256"].as_str().filter(|h| is_sha(h)).ok_or("a damaged manifest (bad sha256)")?;
        let target = dest.join(&rel);
        let same = std::fs::read(&target).is_ok_and(|b| hex(&Sha256::digest(&b)) == sha);
        if !same {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            // A different file already there (another asset's, or the user's edit) goes to the Trash
            // first, never overwritten or written through (the new file is a copy, not a link).
            if target.symlink_metadata().is_ok() {
                let to = crate::relink::trash(&target)
                    .map_err(|e| format!("{rel}: a different file is already there and could not be moved to the Trash ({e}), so nothing was replaced"))?;
                trashed.push(json!({"path": target.to_string_lossy(), "to": to.to_string_lossy()}));
            }
            std::fs::copy(lib.blob_path(sha), &target).map_err(|e| format!("{rel}: {e}"))?;
        }
        let path = json!(target.to_string_lossy());
        match f["role"].as_str().unwrap_or("file") {
            "model-file" => out.entry("model-file").or_insert_with(|| json!([])).as_array_mut().into_iter().for_each(|a| a.push(path.clone())),
            role => drop(out.entry(role).or_insert(path)),
        }
    }
    write(&dest.join(format!("{slug}.asset.json")), &serde_json::to_vec_pretty(m).unwrap_or_default())?;
    let main = m["files"].as_array().and_then(|f| f.first()).and_then(|f| f["path"].as_str()).unwrap_or(slug);
    let sidecar = format!(
        "asset:        {main}\ntitle:        {} (asset library)\nauthor:       {}\nsource:       {}\nlicense:      {CC0}\nlicense-url:  {CC0_URL}\nadded:        {} via assets.import\nnotes:        Unmodified files from {}; manifest {slug}.asset.json lists every file with its sha256.\n",
        m["name"].as_str().unwrap_or(slug),
        m["author"].as_str().unwrap_or(""),
        m["sourceUrl"].as_str().unwrap_or(""),
        m["downloaded"],
        m["source"].as_str().unwrap_or(""),
    );
    write(&dest.join(format!("{slug}.attribution")), sidecar.as_bytes())?;
    Ok(Value::Object(out))
}

// ---------------------------------------------------------------- helpers

fn write(path: &Path, data: &[u8]) -> std::result::Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    assembly_format::atomic_write(path, data).map_err(|e| format!("{}: {e}", path.display()))
}

/// Lower-case words of `s` (letters and digits).
fn tokens_of(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

fn authors(v: &Value) -> String {
    match v {
        Value::Object(m) => m.keys().cloned().collect::<Vec<_>>().join(", "),
        Value::String(s) => s.clone(),
        _ => String::new(),
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
fn is_sha(h: &str) -> bool {
    h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Percent-encoding for a query value.
fn encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// Asset files come only from the sources' own download hosts, over https.
fn check_host(url: &str) -> std::result::Result<(), String> {
    let host = url.strip_prefix("https://").and_then(|r| r.split(['/', '?', '#']).next()).unwrap_or("");
    if FILE_HOSTS.contains(&host.to_ascii_lowercase().as_str()) { Ok(()) } else { Err(format!("{url}: not a download host the library trusts")) }
}

/// The last path segment of a URL, as a plain file name.
fn file_name(url: &str) -> std::result::Result<String, String> {
    let path = url.split(['?', '#']).next().unwrap_or("");
    rel_path(path.rsplit('/').next().unwrap_or(""))
}

/// A relative path inside the destination: at most 3 plain parts, no `..`, no root, no hidden or
/// odd names.
fn rel_path(p: &str) -> std::result::Result<String, String> {
    let path = Path::new(p);
    let parts: Vec<_> = path.components().collect();
    let ok = !parts.is_empty()
        && parts.len() <= 3
        && parts.iter().all(|c| {
            matches!(c, Component::Normal(n) if n.to_str().is_some_and(|n| !n.starts_with('.') && n.len() <= 128 && n.chars().all(|ch| ch.is_ascii_alphanumeric() || "_-. ".contains(ch))))
        });
    if ok { Ok(parts.iter().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")) } else { Err(format!("{p:?} is not a safe file name")) }
}

#[cfg(not(target_arch = "wasm32"))]
fn unzip(zip: &[u8]) -> std::result::Result<Vec<(String, Vec<u8>)>, String> {
    use std::io::Read;
    let mut a = zip::ZipArchive::new(std::io::Cursor::new(zip)).map_err(|e| format!("not a zip: {e}"))?;
    let mut out = Vec::new();
    let mut total = 0u64;
    for i in 0..a.len() {
        let mut f = a.by_index(i).map_err(|e| e.to_string())?;
        if f.is_dir() {
            continue;
        }
        // Flatten: maps sit at the zip's top level; a nested or `..` name keeps only its file name.
        let Some(name) = f.name().rsplit(['/', '\\']).next().map(str::to_string).filter(|n| !n.is_empty()) else { continue };
        let mut b = Vec::new();
        (&mut f).take(FILE_MAX + 1).read_to_end(&mut b).map_err(|e| e.to_string())?;
        total += b.len() as u64;
        if b.len() as u64 > FILE_MAX || total > 4 * FILE_MAX {
            return Err("the download unpacks to too much data".into());
        }
        out.push((name, b));
    }
    Ok(out)
}
#[cfg(target_arch = "wasm32")]
fn unzip(_: &[u8]) -> std::result::Result<Vec<(String, Vec<u8>)>, String> {
    Err("ambientCG downloads need the desktop app".into())
}

/// Native GET for [`crate::FsServices::http_get`]: TLS with the platform's roots, the library's
/// User-Agent, at most `max` bytes.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn http_get(url: &str, max: u64) -> std::result::Result<Vec<u8>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .unversioned_rustls_crypto_provider(Arc::new(rustls_rustcrypto::provider()))
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .user_agent(USER_AGENT)
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_global(Some(Duration::from_secs(600)))
        .build()
        .into();
    let mut r = agent.get(url).call().map_err(|e| format!("{url}: {e}"))?;
    r.body_mut().with_config().limit(max).read_to_vec().map_err(|e| format!("{url}: {e}"))
}

#[cfg(test)]
#[path = "asset_library_tests.rs"]
mod tests;

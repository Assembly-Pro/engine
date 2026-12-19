//! The font database: bundled fonts (always available, also on the web) plus fonts discovered by
//! [`FontSource`]s (system font folders on native platforms).
//!
//! Faces are addressed by [`FaceId`] (an index that never changes for the life of the process).
//! [`resolve`] maps a family + style name (as stored in projects) to a face and the synthetic
//! bold/italic needed when the family lacks that style.
//!
//! Resolution order (docs/graphics.md "Bundled fonts"): a family the app carries (bundled, or
//! registered from memory by the project/host) is resolved only among those faces, so it renders
//! the same on every machine whatever is installed; otherwise the system font folders are scanned
//! once and searched; otherwise the text falls back to Inter (reported as missing). Setting
//! `ASSEMBLY_NO_SYSTEM_FONTS=1` turns the system scan off (headless, reproducible renders).

use std::path::PathBuf;
use std::sync::{Arc, OnceLock, RwLock};

use skrifa::instance::{LocationRef, Size};
use skrifa::{FontRef, MetadataProvider};

use crate::sfnt::{FaceNames, read_faces, read_faces_bytes};

/// Bundled fonts (SIL OFL 1.1; see `assets/fonts/*.attribution` and ATTRIBUTION.md).
pub static INTER_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/Inter-Regular.ttf");
pub static INTER_MEDIUM: &[u8] = include_bytes!("../../../assets/fonts/Inter-Medium.ttf");
pub static INTER_SEMIBOLD: &[u8] = include_bytes!("../../../assets/fonts/Inter-SemiBold.ttf");
pub static INTER_BOLD: &[u8] = include_bytes!("../../../assets/fonts/Inter-Bold.ttf");
pub static INTER_ITALIC: &[u8] = include_bytes!("../../../assets/fonts/Inter-Italic.ttf");
pub static JETBRAINS_MONO_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf");
pub static NOTO_SERIF_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/NotoSerif-Regular.ttf");
/// The bundled colour emoji font: Noto Color Emoji, vector COLRv1 build (SIL OFL 1.1, 5 MB,
/// `assets/fonts/emoji/`). Native builds only, packed with the library (`library.rs`); empty on the web.
pub use crate::library::EMOJI;
pub use crate::library::LIBRARY;

/// The default family for new text.
pub const DEFAULT_FAMILY: &str = "Inter";

/// Index of a face in the database.
pub type FaceId = usize;

/// Where a face's bytes come from.
#[derive(Clone, Debug)]
pub enum FaceData {
    Static(&'static [u8]),
    Shared(Arc<Vec<u8>>),
    /// A file read on first use.
    File(PathBuf),
}

/// Description of a face offered by a [`FontSource`].
#[derive(Clone, Debug)]
pub struct FaceInfo {
    pub family: String,
    pub style: String,
    pub weight: u16,
    pub italic: bool,
    pub index: u32,
    pub data: FaceData,
    /// "bundled", "system", …
    pub origin: &'static str,
    /// A variable font drawn at these axis values (tag, user units): a named instance (SF Pro Bold) or a CSS
    /// weight. Empty = the font's default design.
    pub coords: Vec<(String, f32)>,
}

/// Something that can list fonts (system folders, a web font picker, a project's font folder…).
pub trait FontSource: Send + Sync {
    fn faces(&self) -> Vec<FaceInfo>;
}

/// Scans font folders on disk (reading only name tables). Native only; on the web there are no
/// folders and the scan finds nothing.
pub struct DirectorySource {
    pub dirs: Vec<PathBuf>,
}

impl DirectorySource {
    /// The platform's standard font folders.
    pub fn system() -> Self {
        let mut dirs: Vec<PathBuf> = Vec::new();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        if cfg!(target_os = "macos") {
            dirs.extend(["/System/Library/Fonts", "/Library/Fonts"].map(PathBuf::from));
            if let Some(h) = &home {
                dirs.push(h.join("Library/Fonts"));
            }
        } else if cfg!(windows) {
            let win = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows"));
            dirs.push(win.join("Fonts"));
            if let Some(l) = std::env::var_os("LOCALAPPDATA") {
                dirs.push(PathBuf::from(l).join("Microsoft\\Windows\\Fonts"));
            }
        } else if cfg!(unix) && !cfg!(target_arch = "wasm32") {
            dirs.extend(["/usr/share/fonts", "/usr/local/share/fonts"].map(PathBuf::from));
            if let Some(h) = &home {
                dirs.push(h.join(".local/share/fonts"));
                dirs.push(h.join(".fonts"));
            }
        }
        Self { dirs }
    }
}

fn walk(dir: &std::path::Path, depth: u32, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if depth < 4 {
                walk(&p, depth + 1, out);
            }
        } else if p.extension().and_then(|x| x.to_str()).is_some_and(|x| matches!(x.to_ascii_lowercase().as_str(), "ttf" | "otf" | "ttc" | "otc")) {
            out.push(p);
        }
    }
}

impl FontSource for DirectorySource {
    fn faces(&self) -> Vec<FaceInfo> {
        let mut files = Vec::new();
        for d in &self.dirs {
            walk(d, 0, &mut files);
        }
        files.sort();
        let mut out = Vec::new();
        for f in files {
            let Ok(mut file) = std::fs::File::open(&f) else { continue };
            let aliases = apple_aliases(&f);
            for n in read_faces(&mut file) {
                let faces = with_instances(n, FaceData::File(f.clone()), "system");
                for a in aliases {
                    out.extend(faces.iter().map(|i| FaceInfo { family: a.to_string(), ..i.clone() }));
                }
                out.extend(faces);
            }
        }
        out
    }
}

/// Apple's own system fonts ship under hidden names ("System Font", ".SF NS Rounded"); pages, captions and the
/// fonts listing name them the way designers do. File name -> the families it stands for.
const APPLE_SYSTEM_FONTS: &[(&str, &[&str])] = &[
    ("SFNS.ttf", &["SF Pro", "SF Pro Display", "SF Pro Text"]),
    ("SFNSItalic.ttf", &["SF Pro", "SF Pro Display", "SF Pro Text"]),
    ("SFNSRounded.ttf", &["SF Pro Rounded"]),
    ("SFNSMono.ttf", &["SF Mono"]),
    ("SFNSMonoItalic.ttf", &["SF Mono"]),
    ("SFCompact.ttf", &["SF Compact", "SF Compact Display", "SF Compact Text"]),
    ("SFCompactItalic.ttf", &["SF Compact", "SF Compact Display", "SF Compact Text"]),
    ("SFCompactRounded.ttf", &["SF Compact Rounded"]),
];

/// The usual names of an Apple system font file (only in a `Fonts` folder of the system).
fn apple_aliases(path: &std::path::Path) -> &'static [&'static str] {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if !path.starts_with("/System/Library/Fonts") {
        return &[];
    }
    APPLE_SYSTEM_FONTS.iter().find(|(f, _)| *f == name).map_or(&[], |(_, a)| a)
}

/// The usual family names of Apple's system fonts on this Mac with their files (`SF Pro` ->
/// `/System/Library/Fonts/SFNS.ttf`), for a renderer that registers fonts by file (the page renderer).
pub fn apple_system_fonts() -> Vec<(&'static str, PathBuf)> {
    if !cfg!(target_os = "macos") || system_fonts_disabled() {
        return Vec::new();
    }
    APPLE_SYSTEM_FONTS
        .iter()
        .flat_map(|(f, names)| names.iter().map(move |n| (*n, PathBuf::from("/System/Library/Fonts").join(f))))
        .filter(|(_, p)| p.is_file())
        .collect()
}

/// A face plus one face per named instance of a variable font (its other weights).
fn with_instances(n: FaceNames, data: FaceData, origin: &'static str) -> Vec<FaceInfo> {
    let inst = n.instances.clone();
    let base = info_from(n, data, origin);
    let mut v = vec![base.clone()];
    for i in inst {
        if !v.iter().any(|f| f.style.eq_ignore_ascii_case(&i.style)) {
            v.push(FaceInfo { style: i.style, weight: i.weight, coords: i.coords, ..base.clone() });
        }
    }
    v
}

fn info_from(n: FaceNames, data: FaceData, origin: &'static str) -> FaceInfo {
    FaceInfo { family: n.family, style: n.style, weight: n.weight, italic: n.italic, index: n.index, data, origin, coords: Vec::new() }
}

/// A loaded (or loadable) face.
pub struct Face {
    pub id: FaceId,
    pub info: FaceInfo,
    bytes: OnceLock<Option<FaceBytes>>,
    shaper: OnceLock<harfrust::ShaperData>,
    colr: OnceLock<bool>,
    location: OnceLock<skrifa::instance::Location>,
}

#[derive(Clone)]
enum FaceBytes {
    Static(&'static [u8]),
    Shared(Arc<Vec<u8>>),
}

impl FaceBytes {
    fn get(&self) -> &[u8] {
        match self {
            FaceBytes::Static(b) => b,
            FaceBytes::Shared(b) => b,
        }
    }
}

/// Vertical metrics at a pixel size (all positive distances, y down from the baseline for the
/// underline position).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VMetrics {
    pub ascent: f32,
    pub descent: f32,
    pub line_gap: f32,
    pub cap_height: f32,
    pub x_height: f32,
    pub underline_pos: f32,
    pub underline_thickness: f32,
}

impl Face {
    fn bytes(&self) -> Option<&[u8]> {
        self.bytes
            .get_or_init(|| match &self.info.data {
                FaceData::Static(b) => Some(FaceBytes::Static(b)),
                FaceData::Shared(b) => Some(FaceBytes::Shared(b.clone())),
                FaceData::File(p) => std::fs::read(p).ok().map(|v| FaceBytes::Shared(Arc::new(v))),
            })
            .as_ref()
            .map(FaceBytes::get)
    }
    /// A copy of the font file's bytes (None if it is missing or unreadable).
    pub fn data(&self) -> Option<Vec<u8>> {
        self.bytes().map(<[u8]>::to_vec)
    }
    /// The parsed font (None if the file is missing or unreadable).
    pub fn font(&self) -> Option<FontRef<'_>> {
        FontRef::from_index(self.bytes()?, self.info.index).ok()
    }
    /// Where in a variable font's design space this face draws (the default design for a static font).
    pub fn location(&self) -> LocationRef<'_> {
        if self.info.coords.is_empty() {
            return LocationRef::default();
        }
        LocationRef::from(self.location.get_or_init(|| match self.font() {
            Some(f) => f.axes().location(self.info.coords.iter().map(|(t, v)| (tag_of(t), *v))),
            None => Default::default(),
        }))
    }
    /// The shaper's instance for a variable face's axis values (None: the default design).
    pub(crate) fn shaper_instance(&self) -> Option<harfrust::ShaperInstance> {
        let f = self.font()?;
        (!self.info.coords.is_empty())
            .then(|| harfrust::ShaperInstance::from_variations(&f, self.info.coords.iter().map(|(t, v)| harfrust::Variation { tag: tag_of(t), value: *v })))
    }
    pub(crate) fn shaper_data(&self) -> Option<&harfrust::ShaperData> {
        let f = self.font()?;
        Some(self.shaper.get_or_init(|| harfrust::ShaperData::new(&f)))
    }
    pub fn units_per_em(&self) -> f32 {
        self.font().map(|f| f.metrics(Size::unscaled(), LocationRef::default()).units_per_em as f32).filter(|u| *u > 0.0).unwrap_or(1000.0)
    }
    /// Glyph for a character (None when the face does not cover it).
    pub fn glyph(&self, c: char) -> Option<u32> {
        self.font()?.charmap().map(c).map(|g| g.to_u32()).filter(|g| *g != 0)
    }
    pub fn has_char(&self, c: char) -> bool {
        self.glyph(c).is_some()
    }
    pub fn metrics(&self, px: f32) -> VMetrics {
        let Some(f) = self.font() else {
            return VMetrics {
                ascent: px * 0.8,
                descent: px * 0.2,
                cap_height: px * 0.7,
                x_height: px * 0.5,
                underline_pos: px * 0.1,
                underline_thickness: px * 0.06,
                ..Default::default()
            };
        };
        let m = f.metrics(Size::new(px), self.location());
        VMetrics {
            ascent: m.ascent,
            descent: -m.descent,
            line_gap: m.leading,
            cap_height: m.cap_height.unwrap_or(m.ascent * 0.7),
            x_height: m.x_height.unwrap_or(m.ascent * 0.5),
            underline_pos: m.underline.map_or(px * 0.1, |u| -u.offset),
            underline_thickness: m.underline.map_or(px * 0.06, |u| u.thickness.max(px * 0.03)),
        }
    }
    /// Whether the face has colour glyphs (a `COLR` table).
    pub fn has_colr(&self) -> bool {
        *self.colr.get_or_init(|| {
            use skrifa::raw::TableProvider;
            self.font().is_some_and(|f| f.colr().is_ok())
        })
    }
    /// Whether the face's GSUB offers an OpenType feature (e.g. `smcp`).
    pub fn has_feature(&self, tag: &[u8; 4]) -> bool {
        use skrifa::raw::TableProvider;
        let Some(f) = self.font() else { return false };
        let Ok(gsub) = f.gsub() else { return false };
        let Ok(list) = gsub.feature_list() else { return false };
        list.feature_records().iter().any(|r| r.feature_tag().to_be_bytes() == *tag)
    }
}

struct Db {
    faces: Vec<Arc<Face>>,
    scanned: bool,
}

fn db() -> &'static RwLock<Db> {
    static DB: OnceLock<RwLock<Db>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = Db { faces: Vec::new(), scanned: false };
        let core = [INTER_REGULAR, INTER_MEDIUM, INTER_SEMIBOLD, INTER_BOLD, INTER_ITALIC, JETBRAINS_MONO_REGULAR, NOTO_SERIF_REGULAR];
        for b in core.into_iter().chain(LIBRARY.iter().copied()).chain([*EMOJI]) {
            for n in read_faces_bytes(b) {
                for f in with_instances(n, FaceData::Static(b), "bundled") {
                    push(&mut db, f);
                }
            }
        }
        RwLock::new(db)
    })
}

fn push(db: &mut Db, info: FaceInfo) -> FaceId {
    let id = db.faces.len();
    db.faces.push(Arc::new(Face { id, info, bytes: OnceLock::new(), shaper: OnceLock::new(), colr: OnceLock::new(), location: OnceLock::new() }));
    id
}

/// Add faces from a source (skipping family+style pairs already present). Returns how many were
/// added.
pub fn add_source(src: &dyn FontSource) -> usize {
    let faces = src.faces();
    let mut d = db().write().unwrap_or_else(|e| e.into_inner());
    let mut n = 0;
    for f in faces {
        let dup = d.faces.iter().any(|g| g.info.family.eq_ignore_ascii_case(&f.family) && g.info.style.eq_ignore_ascii_case(&f.style));
        if !dup {
            push(&mut d, f);
            n += 1;
        }
    }
    n
}

/// Register a font from memory (e.g. a font file the user picked on the web). Returns its faces.
pub fn add_font_data(data: Vec<u8>) -> Vec<FaceId> {
    let data = Arc::new(data);
    let names = read_faces_bytes(&data);
    let mut d = db().write().unwrap_or_else(|e| e.into_inner());
    names.into_iter().flat_map(|n| with_instances(n, FaceData::Shared(data.clone()), "user")).map(|f| push(&mut d, f)).collect()
}

/// Scan the system font folders once (native only; a no-op on wasm). Returns the number of faces
/// added by this call.
pub fn scan_system() -> usize {
    // Held for the whole scan: a concurrent caller waits for the complete list instead of
    // returning early and resolving against a half-filled database.
    static SCAN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _scan = SCAN.lock().unwrap_or_else(|e| e.into_inner());
    if system_scanned() {
        return 0;
    }
    let n = if cfg!(target_arch = "wasm32") || system_fonts_disabled() { 0 } else { add_source(&DirectorySource::system()) };
    db().write().unwrap_or_else(|e| e.into_inner()).scanned = true;
    n
}

static NO_SYSTEM_FONTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Never read the system font folders from now on (what `ASSEMBLY_NO_SYSTEM_FONTS=1` does).
pub fn disable_system_fonts() {
    NO_SYSTEM_FONTS.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// System fonts are off: [`disable_system_fonts`] was called or `ASSEMBLY_NO_SYSTEM_FONTS` is
/// set (and not `0`).
pub fn system_fonts_disabled() -> bool {
    NO_SYSTEM_FONTS.load(std::sync::atomic::Ordering::Relaxed)
        || std::env::var_os("ASSEMBLY_NO_SYSTEM_FONTS").or_else(|| std::env::var_os("FILMCRAFT_NO_SYSTEM_FONTS")).is_some_and(|v| !v.is_empty() && v != "0")
}

pub fn system_scanned() -> bool {
    db().read().unwrap_or_else(|e| e.into_inner()).scanned
}

/// A face by id (unknown ids give the default face).
// The bundled faces are compiled in (`include_bytes!`) and registered when the database is
// created, so `faces` is never empty.
#[allow(clippy::expect_used)]
pub fn face(id: FaceId) -> Arc<Face> {
    let d = db().read().unwrap_or_else(|e| e.into_inner());
    d.faces.get(id).or_else(|| d.faces.first()).cloned().expect("bundled fonts present")
}

/// All faces (bundled first).
pub fn all_faces() -> Vec<Arc<Face>> {
    db().read().unwrap_or_else(|e| e.into_inner()).faces.clone()
}

/// Families with their style names, sorted by family; styles in weight order. A family the app
/// carries lists only its own styles (installed copies are never used, see [`resolve`]). The
/// bundled emoji face is a fallback for emoji only and is not listed.
pub fn families() -> Vec<(String, Vec<String>)> {
    let mut m: std::collections::BTreeMap<String, Vec<(bool, u16, String)>> = Default::default();
    let faces = all_faces();
    let emoji = emoji_face();
    // (a CSS weight drawn from a variable font, "650", is not a style of its own)
    let made = |f: &Face| f.info.style.starts_with(|c: char| c.is_ascii_digit());
    for f in faces.iter().filter(|f| Some(f.id) != emoji && !made(f) && (f.info.origin != "system" || !carried(&faces, &f.info.family))) {
        let v = m.entry(f.info.family.clone()).or_default();
        if !v.iter().any(|(_, _, s)| s == &f.info.style) {
            v.push((f.info.italic, f.info.weight, f.info.style.clone()));
        }
    }
    m.into_iter()
        .map(|(k, mut v)| {
            v.sort();
            (k, v.into_iter().map(|(_, _, s)| s).collect())
        })
        .collect()
}

/// The face chosen for a family/style request, plus synthetic emboldening / slant when the family
/// lacks a real bold / italic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Resolved {
    pub face: FaceId,
    pub synth_bold: bool,
    pub synth_italic: bool,
    /// The requested family was not found (the reference editor shows such fonts as missing).
    pub missing: bool,
}

fn style_wants(style: &str) -> (u16, bool) {
    let s = style.to_ascii_lowercase().replace([' ', '-'], "");
    let italic = s.contains("italic") || s.contains("oblique");
    // a CSS weight (`"800"`, `"900 italic"`) wins over the words
    let digits: String = s.chars().take_while(char::is_ascii_digit).collect();
    if let Some(w) = digits.parse::<u16>().ok().filter(|w| (1..=1000).contains(w)) {
        return (w, italic);
    }
    let w = if s.contains("thin") || s.contains("hairline") {
        100
    } else if s.contains("extralight") || s.contains("ultralight") {
        200
    } else if s.contains("light") {
        300
    } else if s.contains("medium") {
        500
    } else if s.contains("semibold") || s.contains("demibold") {
        600
    } else if s.contains("extrabold") || s.contains("ultrabold") {
        800
    } else if s.contains("black") || s.contains("heavy") {
        900
    } else if s.contains("bold") {
        700
    } else {
        400
    };
    (w, italic)
}

/// Family names that stand for another family the host registered (`"DM Sans"` -> `"DM Sans 9pt"`,
/// the name inside the bundled files). A request for the alias draws with that family when it is
/// there, before installed fonts are searched, so it looks the same on every machine.
static FAMILY_ALIASES: RwLock<Vec<(String, String)>> = RwLock::new(Vec::new());

/// Make requests for family `from` resolve to family `to` (see [`resolve`]).
pub fn add_family_alias(from: &str, to: &str) {
    let mut a = FAMILY_ALIASES.write().unwrap_or_else(|e| e.into_inner());
    if !a.iter().any(|(f, _)| f.eq_ignore_ascii_case(from)) {
        a.push((from.to_string(), to.to_string()));
    }
}

fn resolve_alias(family: &str, style: &str) -> Option<Resolved> {
    let to = FAMILY_ALIASES.read().unwrap_or_else(|e| e.into_inner()).iter().find(|(f, _)| f.eq_ignore_ascii_case(family)).map(|(_, t)| t.clone())?;
    resolve_in(&to, style)
}

/// Resolve a family + style name. Family matching is case-insensitive; a style that the family
/// lacks picks the nearest weight and synthesises bold (≥ 600 requested, ≤ 500 found) or italic.
pub fn resolve(family: &str, style: &str) -> Resolved {
    if let Some(r) = resolve_alias(family, style).or_else(|| resolve_in(family, style)) {
        return r;
    }
    if !system_scanned() && !family.is_empty() && !family.eq_ignore_ascii_case(DEFAULT_FAMILY) {
        scan_system();
        if let Some(r) = resolve_in(family, style) {
            return r;
        }
    }
    let mut r = resolve_in(DEFAULT_FAMILY, style).unwrap_or(Resolved { face: 0, synth_bold: false, synth_italic: false, missing: true });
    r.missing = !family.is_empty() && !family.eq_ignore_ascii_case(DEFAULT_FAMILY);
    r
}

/// The app carries this family (a bundled or registered face has it), so system copies are ignored.
fn carried(faces: &[Arc<Face>], family: &str) -> bool {
    faces.iter().any(|f| f.info.origin != "system" && f.info.family.eq_ignore_ascii_case(family))
}

fn resolve_in(family: &str, style: &str) -> Option<Resolved> {
    let faces = all_faces();
    let own = carried(&faces, family);
    let fam: Vec<&Arc<Face>> = faces.iter().filter(|f| f.info.family.eq_ignore_ascii_case(family) && (!own || f.info.origin != "system")).collect();
    if fam.is_empty() {
        return None;
    }
    if let Some(f) = fam.iter().find(|f| f.info.style.eq_ignore_ascii_case(style)) {
        return Some(Resolved { face: f.id, synth_bold: false, synth_italic: false, missing: false });
    }
    let (w, it) = style_wants(style);
    let best = fam.iter().min_by_key(|f| {
        let italic_pen = if f.info.italic == it { 0 } else { 1000 };
        italic_pen + (f.info.weight as i32 - w as i32).unsigned_abs()
    })?;
    // a variable font draws any weight from its own design (a CSS 650), never a synthetic bold
    if best.info.weight != w
        && best.info.italic == it
        && let Some(id) = variable_weight(best, w)
    {
        return Some(Resolved { face: id, synth_bold: false, synth_italic: false, missing: false });
    }
    Some(Resolved { face: best.id, synth_bold: w >= 600 && best.info.weight <= 500, synth_italic: it && !best.info.italic, missing: false })
}

/// The face of `like`'s variable font at weight `w` (made once, then reused), when the font has a `wght` axis
/// that reaches `w`.
fn variable_weight(like: &Face, w: u16) -> Option<FaceId> {
    let font = like.font()?;
    let axis = font.axes().iter().find(|a| a.tag() == skrifa::Tag::new(b"wght"))?;
    if !(axis.min_value()..=axis.max_value()).contains(&(w as f32)) {
        return None;
    }
    let style = format!("{w}{}", if like.info.italic { " Italic" } else { "" });
    let mut coords: Vec<(String, f32)> = like.info.coords.iter().filter(|(t, _)| t != "wght").cloned().collect();
    coords.push(("wght".into(), w as f32));
    let mut d = db().write().unwrap_or_else(|e| e.into_inner());
    if let Some(f) = d
        .faces
        .iter()
        .find(|f| f.info.family.eq_ignore_ascii_case(&like.info.family) && f.info.origin == like.info.origin && f.info.style.eq_ignore_ascii_case(&style))
    {
        return Some(f.id);
    }
    let info = FaceInfo { style, weight: w, coords, ..like.info.clone() };
    Some(push(&mut d, info))
}

fn tag_of(s: &str) -> skrifa::Tag {
    let mut b = [b' '; 4];
    for (i, c) in s.bytes().take(4).enumerate() {
        b[i] = c;
    }
    skrifa::Tag::new(&b)
}

/// The bundled colour emoji face (None on the web, where it is not bundled).
pub fn emoji_face() -> Option<FaceId> {
    static E: OnceLock<Option<FaceId>> = OnceLock::new();
    *E.get_or_init(|| {
        all_faces().iter().find(|f| matches!(f.info.data, FaceData::Static(b) if !EMOJI.is_empty() && std::ptr::eq(b.as_ptr(), EMOJI.as_ptr()))).map(|f| f.id)
    })
}

/// A face that covers `c`, preferring `prefer`; bundled and already-registered faces are searched.
pub fn fallback_for(c: char, prefer: FaceId) -> FaceId {
    let p = face(prefer);
    if p.has_char(c) || c.is_control() {
        return prefer;
    }
    let faces = all_faces();
    // faces the app carries first (bundled, then registered: the same on every machine), then
    // installed faces that are loaded already
    for f in faces.iter().filter(|f| f.info.origin != "system") {
        if f.has_char(c) {
            return f.id;
        }
    }
    for f in faces.iter().filter(|f| f.info.origin == "system" && f.bytes.get().is_some()) {
        if f.has_char(c) {
            return f.id;
        }
    }
    prefer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_families_and_resolution() {
        let fams = families();
        let inter = fams.iter().find(|(f, _)| f == "Inter").expect("Inter");
        for s in ["Regular", "Medium", "SemiBold", "Bold", "Italic"] {
            assert!(inter.1.iter().any(|x| x == s), "{s} in {:?}", inter.1);
        }
        assert!(fams.iter().any(|(f, _)| f == "Noto Serif"));
        assert!(fams.iter().any(|(f, _)| f == "JetBrains Mono"));
        let b = resolve("inter", "bold");
        assert_eq!(face(b.face).info.style, "Bold");
        assert!(!b.synth_bold);
        // a family with only Regular (Noto Serif on the web, Anton natively): Bold Italic is synthesised
        let one = if LIBRARY.is_empty() { "Noto Serif" } else { "Anton" };
        let s = resolve(one, "Bold Italic");
        assert_eq!(face(s.face).info.family, one);
        assert!(s.synth_bold && s.synth_italic);
        if !LIBRARY.is_empty() {
            let n = resolve("Noto Serif", "Bold Italic");
            assert!(face(n.face).info.style == "Bold Italic" && !n.synth_bold && !n.synth_italic);
        }
        // Inter Bold Italic: nearest is Italic (400) → synth bold
        let bi = resolve("Inter", "Bold Italic");
        assert!(face(bi.face).info.italic && bi.synth_bold && !bi.synth_italic);
    }

    #[test]
    fn missing_family_falls_back_to_inter() {
        let r = resolve("No Such Font Family 123", "Regular");
        assert_eq!(face(r.face).info.family, "Inter");
        assert!(r.missing);
    }

    /// Native: the system scan reads name tables only and resolves families installed there.
    #[test]
    fn system_scan_finds_fonts() {
        let t = std::time::Instant::now();
        scan_system(); // (another test may have triggered the scan already)
        let n = all_faces().iter().filter(|f| f.info.origin == "system").count();
        eprintln!("system fonts: {n} faces in {:?}", t.elapsed());
        assert_eq!(scan_system(), 0, "scans once");
        if cfg!(target_os = "macos") {
            assert!(n > 20, "{n}");
            let r = resolve("Helvetica", "Bold");
            assert_eq!(face(r.face).info.family, "Helvetica");
            let l = crate::layout("Helvetica", &crate::TextStyle { family: "Helvetica".into(), size: 30.0, ..Default::default() }, &Default::default());
            assert!(!l.missing_font && l.glyphs.iter().all(|g| g.id != 0));
        }
    }

    /// macOS: Apple's own system fonts resolve by the names designers use ("SF Pro Rounded"), each weight drawn from
    /// the variable font's design (wider glyphs, no synthetic bold), CSS weights included.
    #[test]
    fn apple_system_fonts_resolve_by_their_usual_names() {
        if apple_system_fonts().is_empty() {
            return;
        }
        let r = resolve("SF Pro Rounded", "Bold");
        let f = face(r.face);
        assert!(!r.missing && !r.synth_bold, "{r:?}");
        assert_eq!(f.info.style, "Bold");
        assert!(matches!(&f.info.data, FaceData::File(p) if p.ends_with("SFNSRounded.ttf")), "{:?}", f.info.data);
        let css = resolve("SF Pro", "650");
        let c = face(css.face);
        assert!(!css.missing && !css.synth_bold);
        assert!(c.info.coords.iter().any(|(t, v)| t == "wght" && *v == 650.0), "{:?}", c.info.coords);
        let wide = |st: &str| crate::measure("Drew DeMora", &crate::TextStyle { family: "SF Pro".into(), style: st.into(), size: 40.0, ..Default::default() });
        let (reg, black) = (wide("Regular"), wide("Black"));
        assert!(black > reg * 1.05, "Black is drawn from the font's own heavy design: {reg} vs {black}");
        assert!(families().iter().any(|(f, st)| f == "SF Pro" && st.iter().any(|s| s == "Heavy") && !st.iter().any(|s| s == "650")));
    }

    /// A system face claiming a bundled family (an installed Montserrat Thin, say) is ignored:
    /// the family resolves among the bundled faces on every machine, and `families()` hides it.
    #[test]
    fn carried_family_ignores_installed_copies() {
        struct Fake;
        impl FontSource for Fake {
            fn faces(&self) -> Vec<FaceInfo> {
                let n = read_faces_bytes(INTER_BOLD).remove(0);
                vec![FaceInfo { family: "Montserrat".into(), style: "Thin".into(), weight: 100, ..info_from(n, FaceData::Static(INTER_BOLD), "system") }]
            }
        }
        if LIBRARY.is_empty() {
            return;
        }
        assert_eq!(add_source(&Fake), 1);
        let r = resolve("Montserrat", "Thin");
        let f = face(r.face);
        assert_eq!((f.info.family.as_str(), f.info.origin, f.info.style.as_str()), ("Montserrat", "bundled", "Regular"));
        assert!(!r.missing && !r.synth_bold);
        let m = families().into_iter().find(|(f, _)| f == "Montserrat").expect("Montserrat");
        assert!(!m.1.iter().any(|s| s == "Thin"), "{:?}", m.1);
        // a character no face covers in the requested face falls back to a carried face first
        let arabic = fallback_for('\u{0627}', resolve("Montserrat", "Regular").face);
        assert_eq!(face(arabic).info.family, "Noto Sans Arabic");
    }

    #[test]
    fn metrics_and_coverage() {
        let f = face(resolve("Inter", "Regular").face);
        let m = f.metrics(100.0);
        assert!(m.ascent > 80.0 && m.ascent < 110.0, "{m:?}");
        assert!(m.descent > 10.0 && m.descent < 40.0);
        assert!(m.cap_height > 60.0 && m.cap_height < 80.0);
        assert!(f.has_char('A') && f.has_char('Ж'));
        assert!(!f.has_char('\u{5d0}'), "Inter has no Hebrew");
        assert!(f.has_feature(b"liga") || f.has_feature(b"calt"));
    }
}

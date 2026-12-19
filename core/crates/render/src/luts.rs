//! LUT resolution for colour grade (Input LUT, Creative Look) and the built-in LUTs.
//!
//! Colour grade stores a LUT reference as text:
//! * `""` — none;
//! * `lib:<id>` — a LUT in the project's LUT library (`Project::luts`, imported `.cube`/`.3dl`);
//! * `builtin:<id>` — a LUT Assembly Pro Engine generates from code: camera log → Rec. 709 conversions
//!   (from the published curves in `assembly-color`; input is video-range normalised, as camera
//!   LUTs expect), the procedural Creative looks and our own film-emulation looks ([`FILM`]).
//!
//! Parsed LUTs are cached by content, so a library LUT is parsed once however many clips use it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use assembly_color::{ColorSpace, Lut, Lut3d, LutFormat, Range};
use assembly_project::Project;

/// A built-in LUT: id, label, and how it is made.
pub struct Builtin {
    pub id: String,
    pub label: String,
    kind: BuiltinKind,
}

#[derive(Clone, Copy)]
enum BuiltinKind {
    LogTo709(ColorSpace),
    Look(u32),
    Film(usize),
}

/// A film-emulation look (CLR-032): our own simple model of a stock and its print, original
/// values chosen by eye (no third-party LUTs, measurements or stock names).
pub struct Stock {
    pub name: &'static str,
    /// Characteristic-curve S per channel (−1 … 1; unequal values give film's colour crossover).
    contrast: [f32; 3],
    /// Print black and white (density range).
    toe: f32,
    shoulder: f32,
    /// Saturation, and how much of it the highlights lose.
    sat: f32,
    hl_desat: f32,
    /// Colour added in the shadows / highlights.
    shadow: [f32; 3],
    high: [f32; 3],
    mono: bool,
}

const fn stock(name: &'static str, contrast: [f32; 3], toe: f32, shoulder: f32, sat: f32, hl_desat: f32, shadow: [f32; 3], high: [f32; 3]) -> Stock {
    Stock { name, contrast, toe, shoulder, sat, hl_desat, shadow, high, mono: false }
}

/// The film-emulation looks (Look LUT menu, colour presets ▸ Film Emulation, the Look preview).
pub const FILM: [Stock; 12] = [
    stock("Daylight Negative", [0.25, 0.22, 0.2], 0.03, 0.97, 0.95, 0.3, [0.0, 0.01, 0.02], [0.02, 0.01, -0.01]),
    stock("Tungsten Negative", [0.2, 0.22, 0.28], 0.04, 0.96, 0.9, 0.35, [-0.01, 0.0, 0.03], [0.0, 0.0, 0.02]),
    stock("Vivid Slide", [0.5, 0.5, 0.45], 0.0, 1.0, 1.3, 0.2, [0.0, 0.0, 0.02], [0.01, 0.01, 0.0]),
    stock("Neutral Slide", [0.4, 0.4, 0.4], 0.01, 0.99, 1.1, 0.2, [0.0; 3], [0.0; 3]),
    stock("Warm Print", [0.35, 0.3, 0.25], 0.02, 0.96, 1.0, 0.3, [0.02, 0.0, -0.01], [0.04, 0.02, -0.03]),
    stock("Cool Print", [0.3, 0.32, 0.36], 0.02, 0.97, 0.92, 0.3, [-0.01, 0.01, 0.03], [-0.01, 0.0, 0.02]),
    stock("Expired Stock", [0.1, 0.15, 0.05], 0.08, 0.92, 0.75, 0.4, [0.0, 0.04, 0.02], [0.05, 0.03, -0.04]),
    stock("Instant Film", [0.15, 0.15, 0.1], 0.1, 0.93, 0.85, 0.5, [-0.01, 0.02, 0.04], [0.04, 0.03, 0.0]),
    stock("Home Movie Reversal", [0.55, 0.5, 0.45], 0.03, 0.95, 1.2, 0.3, [0.02, 0.0, -0.02], [0.03, 0.02, -0.04]),
    stock("Pushed Night Stock", [0.45, 0.45, 0.5], 0.05, 0.95, 0.8, 0.4, [-0.01, 0.0, 0.03], [0.02, 0.01, 0.0]),
    Stock { mono: true, ..stock("Silver Mono", [0.35; 3], 0.02, 0.98, 0.0, 0.0, [0.0; 3], [0.0; 3]) },
    Stock { mono: true, ..stock("Soft Mono Negative", [0.1; 3], 0.06, 0.94, 0.0, 0.0, [0.0, 0.0, 0.005], [0.015, 0.01, 0.0]) },
];

impl Stock {
    /// The look on a display-referred 0 … 1 colour.
    pub fn apply(&self, c: [f32; 3]) -> [f32; 3] {
        let l = (0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]).clamp(0.0, 1.0);
        let sat = if self.mono { 0.0 } else { self.sat * (1.0 - self.hl_desat * l * l) };
        let (ws, wh) = ((1.0 - l) * (1.0 - l), l * l);
        std::array::from_fn(|k| {
            let x = (l + (c[k] - l) * sat + self.shadow[k] * ws + self.high[k] * wh).clamp(0.0, 1.0);
            let y = x + (x * x * (3.0 - 2.0 * x) - x) * self.contrast[k];
            self.toe + y * (self.shoulder - self.toe)
        })
    }
}

/// Built-in LUTs offered in the Input LUT menu (camera conversions) and the Look menu.
pub fn builtins() -> &'static [Builtin] {
    static B: OnceLock<Vec<Builtin>> = OnceLock::new();
    B.get_or_init(|| {
        let mut v: Vec<Builtin> = ColorSpace::ALL
            .into_iter()
            .filter(|c| c.is_log())
            .map(|c| Builtin { id: format!("{}-to-rec709", c.id()), label: format!("{} to Rec. 709", c.label()), kind: BuiltinKind::LogTo709(c) })
            .collect();
        let looks = assembly_project::find_effect("color_grade")
            .and_then(|d| d.param("look"))
            .and_then(|p| if let assembly_project::ParamKind::Choice(o) = p.kind { Some(o) } else { None })
            .unwrap_or(&[]);
        for (i, name) in looks.iter().enumerate().skip(1) {
            v.push(Builtin { id: format!("look-{}", slug(name)), label: (*name).to_string(), kind: BuiltinKind::Look(i as u32) });
        }
        for (i, f) in FILM.iter().enumerate() {
            v.push(Builtin { id: format!("film-{}", slug(f.name)), label: f.name.to_string(), kind: BuiltinKind::Film(i) });
        }
        v
    })
}

/// The looks (Look LUT menu): the procedural looks, then the film emulations.
pub fn look_builtins() -> impl Iterator<Item = &'static Builtin> {
    builtins().iter().filter(|b| !matches!(b.kind, BuiltinKind::LogTo709(_)))
}

/// The film-emulation looks only.
pub fn film_builtins() -> impl Iterator<Item = &'static Builtin> {
    builtins().iter().filter(|b| matches!(b.kind, BuiltinKind::Film(_)))
}

/// The camera conversions only (Input LUT menu).
pub fn input_builtins() -> impl Iterator<Item = &'static Builtin> {
    builtins().iter().filter(|b| matches!(b.kind, BuiltinKind::LogTo709(_)))
}

fn slug(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            o.push(c.to_ascii_lowercase());
        } else if !o.ends_with('-') {
            o.push('-');
        }
    }
    o.trim_matches('-').to_string()
}

impl Builtin {
    /// The camera log space a conversion reads (None for the looks).
    pub fn log_space(&self) -> Option<ColorSpace> {
        match self.kind {
            BuiltinKind::LogTo709(cs) => Some(cs),
            BuiltinKind::Look(_) | BuiltinKind::Film(_) => None,
        }
    }

    /// Generate the LUT (33³; our own procedural work).
    pub fn generate(&self) -> Lut {
        let mut cube = match self.kind {
            BuiltinKind::LogTo709(cs) => {
                let t = assembly_color::InputTransform::new(cs, Range::Limited, &assembly_color::ColorPipeline::REC709, None);
                Lut3d::from_fn(33, |c| t.convert(c).map(|v| assembly_color::linear_to_srgb(v.clamp(0.0, 1.0))))
            }
            BuiltinKind::Look(n) => Lut3d::from_fn(33, |c| crate::effects::apply_look(n, c).map(|v| v.clamp(0.0, 1.0))),
            BuiltinKind::Film(i) => Lut3d::from_fn(33, |c| FILM[i].apply(c)),
        };
        cube.title = format!("Assembly Pro {}", self.label);
        Lut::from_cube(cube)
    }
}

fn cache() -> &'static Mutex<HashMap<String, Arc<Lut>>> {
    static C: OnceLock<Mutex<HashMap<String, Arc<Lut>>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

fn cached(key: String, make: impl FnOnce() -> Option<Lut>) -> Option<Arc<Lut>> {
    if let Some(l) = cache().lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Some(l.clone());
    }
    let l = Arc::new(make()?);
    let mut c = cache().lock().unwrap_or_else(|e| e.into_inner());
    if c.len() > 64 {
        c.clear();
    }
    c.insert(key, l.clone());
    Some(l)
}

/// Resolve a colour grade LUT reference (see module docs). `None` for "" or unknown references.
pub fn resolve(project: Option<&Project>, spec: &str) -> Option<Arc<Lut>> {
    let spec = spec.trim();
    if let Some(id) = spec.strip_prefix("builtin:") {
        let b = builtins().iter().find(|b| b.id == id)?;
        return cached(format!("builtin:{id}"), || Some(b.generate()));
    }
    let id = spec.strip_prefix("lib:")?;
    let entry = project?.luts.iter().find(|l| l.id == id)?;
    let key = format!("lib:{:016x}", hash(&entry.text));
    let fmt = LutFormat::from_path(&format!("x.{}", entry.format));
    cached(key, || Lut::parse(&entry.text, fmt).ok())
}

fn hash(s: &str) -> u64 {
    // FNV-1a
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h ^ s.len() as u64
}

/// Human-readable name of a LUT reference (for panels).
pub fn label(project: Option<&Project>, spec: &str) -> String {
    if spec.is_empty() {
        return "None".into();
    }
    if let Some(id) = spec.strip_prefix("builtin:") {
        return builtins().iter().find(|b| b.id == id).map(|b| b.label.clone()).unwrap_or_else(|| id.to_string());
    }
    if let Some(id) = spec.strip_prefix("lib:") {
        return project.and_then(|p| p.luts.iter().find(|l| l.id == id)).map(|l| l.name.clone()).unwrap_or_else(|| format!("{id} (missing)"));
    }
    spec.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_generate_and_resolve() {
        assert!(input_builtins().count() >= 9);
        let b = builtins().iter().find(|b| b.id == "slog3-sgamut3cine-to-rec709").unwrap();
        let l = b.generate();
        // S-Log3 mid grey (code 420; the LUT sees video-range normalised values like the rest of
        // Colour grade) → ≈ 18 % linear on the sRGB curve
        let g = l.apply([(420.0 - 64.0) / 876.0; 3]);
        assert!((g[0] - assembly_color::linear_to_srgb(0.18)).abs() < 0.03, "{g:?}");
        assert!(resolve(None, "builtin:slog3-sgamut3cine-to-rec709").is_some());
        assert!(resolve(None, "builtin:look-teal-orange").is_some());
        assert!(resolve(None, "").is_none() && resolve(None, "lib:nope").is_none());
        // a look LUT reproduces the procedural look
        let lk = resolve(None, "builtin:look-teal-orange").unwrap();
        let c = [0.3, 0.5, 0.7];
        let (a, want) = (lk.apply(c), crate::effects::apply_look(1, c));
        assert!((0..3).all(|k| (a[k] - want[k]).abs() < 0.01), "{a:?} vs {want:?}");
    }

    #[test]
    fn film_looks_are_distinct_monotone_and_resolve() {
        // CLR-032: every film look is a built-in Look LUT that changes the picture, keeps the
        // grey ramp in order, and differs from every other film look
        let films: Vec<_> = film_builtins().collect();
        assert_eq!(films.len(), FILM.len());
        assert!(look_builtins().count() >= films.len() + 8);
        let probe: Vec<[f32; 3]> = (0..27).map(|i| [(i % 3) as f32 * 0.45 + 0.05, ((i / 3) % 3) as f32 * 0.45 + 0.05, (i / 9) as f32 * 0.45 + 0.05]).collect();
        let mut outs = Vec::new();
        for b in &films {
            let l = resolve(None, &format!("builtin:{}", b.id)).unwrap_or_else(|| panic!("{}", b.id));
            assert!(label(None, &format!("builtin:{}", b.id)) == b.label);
            let o: Vec<[f32; 3]> = probe.iter().map(|c| l.apply(*c)).collect();
            let change: f32 = o.iter().zip(&probe).map(|(a, c)| (0..3).map(|k| (a[k] - c[k]).abs()).sum::<f32>()).sum::<f32>() / 81.0;
            assert!(change > 0.01, "{} barely changes colours ({change})", b.label);
            let ramp: Vec<f32> = (0..=10).map(|i| l.apply([i as f32 / 10.0; 3]).iter().sum::<f32>()).collect();
            assert!(ramp.windows(2).all(|w| w[1] > w[0]), "{}: grey ramp not increasing {ramp:?}", b.label);
            outs.push((b.label.clone(), o));
        }
        for i in 0..outs.len() {
            for j in i + 1..outs.len() {
                let d: f32 = outs[i].1.iter().zip(&outs[j].1).map(|(a, b)| (0..3).map(|k| (a[k] - b[k]).abs()).sum::<f32>()).sum::<f32>() / 81.0;
                assert!(d > 0.005, "{} and {} look the same ({d})", outs[i].0, outs[j].0);
            }
        }
        // the mono stocks are monochrome
        let m = resolve(None, "builtin:film-silver-mono").unwrap().apply([0.8, 0.3, 0.1]);
        assert!((m[0] - m[1]).abs() < 1e-3 && (m[1] - m[2]).abs() < 1e-3, "{m:?}");
    }

    #[test]
    fn library_luts_resolve_by_content() {
        let mut p = Project::new("t");
        let text = Lut::from_cube(Lut3d::from_fn(5, |c| [c[2], c[1], c[0]])).to_cube();
        p.luts.push(assembly_project::ProjectLut { id: "lut1".into(), name: "Swap".into(), source_path: None, format: "cube".into(), text: text.into() });
        let l = resolve(Some(&p), "lib:lut1").unwrap();
        assert_eq!(l.apply([1.0, 0.0, 0.0]), [0.0, 0.0, 1.0]);
        assert_eq!(label(Some(&p), "lib:lut1"), "Swap");
        assert_eq!(label(Some(&p), "lib:x"), "x (missing)");
    }
}

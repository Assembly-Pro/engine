//! Facts about a piece of footage, so an agent places text without looking (lane mid-facefacts, 2026-12-07): the
//! `source:` line in the replies of `add` and `probe`, one line per file, facts only, e.g.
//! `source: talk.mp4 · face centre x.40-.62 y.10-.50 · in front x.47-.82 y.69-1 · clear left 19%, right 18%`.
//!
//! - **Frames**: [`SAMPLES`] spread over the file (none from the first and last 3%), at most [`SAMPLE_W`] wide.
//! - **Face**: the system face finder (Apple Vision on macOS) on each; the range is the 10th-90th percentile of the
//!   boxes over the file (the face's usual spread, a stray lean left out) with room for hair and chin added (the
//!   area text should keep off), in shares of the frame.
//! - **In front**: something between the camera and the person (a mic, a bottle) found without any model: a hole in
//!   the person's segmentation mask (Apple Vision) below the middle of the face, inside the body's outline, with the
//!   body above it, big enough (1% of the frame) and in the same place in at least half of the frames
//!   ([`steady_box`]). Not reported when it moves (a gesturing arm), so a reported one is static.
//! - **Clear**: the widest bands along each frame edge where no person, face (with hair and chin room) or object in
//!   front shows in more than 1 frame in 5: where text can go without covering anyone.
//!
//! Analysis is cached per file (path, size, modified time) next to the audio analysis cache, so a second `add` or
//! `probe` of the same file reads one small file.

use std::path::PathBuf;

use assembly_media::MediaSource;
use assembly_time::Tick;

/// Frames looked at per file.
const SAMPLES: usize = 10;
/// Width the frames are looked at (they are downscaled to it).
const SAMPLE_W: u32 = 480;
/// A face smaller than this share of the frame height (a photo on a shelf, a crowd) is not counted.
const MIN_FACE: f32 = 0.05;
/// Room above / below a face box (shares of its height) for hair and chin, as captions keep (caption_place.rs).
const HAIR: f32 = 0.25;
const CHIN: f32 = 0.12;
/// An object in front smaller than this share of the frame is not counted.
const MIN_FRONT: f32 = 0.01;
/// Occupancy grid for the clear bands.
const GRID: (usize, usize) = (32, 18);
/// Bands narrower than this share of the frame are not worth naming.
const MIN_BAND: f32 = 0.15;
/// Bump when the analysis changes (old cache files are then ignored).
const VERSION: u32 = 4;

/// What the frames of one file show.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    /// People seen at once (the usual count over the frames that show a face).
    pub faces: usize,
    /// The face range `[x0, y0, x1, y1]` (shares of the frame).
    pub face: Option<[f32; 4]>,
    /// A static object in front of the person `[x0, y0, x1, y1]` (shares).
    pub front: Option<[f32; 4]>,
    /// Clear bands along the edges, widest first: ("left" | "right" | "top" | "bottom", share of the frame).
    pub clear: Vec<(&'static str, f32)>,
    /// Whether a person mask was available (else `clear` is unknown).
    pub masked: bool,
}

/// One frame's findings: faces `[x, y, w, h]` shares, the person mask's occupied grid cells, the object in front.
struct Frame {
    faces: Vec<[f32; 4]>,
    cells: Option<Vec<bool>>,
    front: Option<[f32; 4]>,
}

/// The facts of `src`'s picture; None without video or without a face finder on this system.
pub fn analyze(src: &dyn MediaSource) -> Option<Facts> {
    let info = src.info();
    let v = info.video.as_ref()?;
    if !assembly_media::faces::has_face_finder() || v.width == 0 {
        return None;
    }
    let dur = info.duration.seconds();
    let scale = (SAMPLE_W as f32 / v.width as f32).min(1.0);
    let n = if dur > 0.0 { SAMPLES } else { 1 };
    let mut frames = Vec::with_capacity(n);
    for i in 0..n {
        let t = dur * (0.03 + 0.94 * (i as f64 + 0.5) / n as f64);
        let Ok(f) = src.video_frame(assembly_media::FrameRequest { time: Tick::from_seconds_f64(t), scale }) else { continue };
        if f.width == 0 || f.height == 0 {
            continue;
        }
        let (rgba, w, h) = shrink(&f.to_rgba8(), f.width, f.height, SAMPLE_W);
        frames.push(look(&rgba, w, h));
    }
    (!frames.is_empty()).then(|| combine(&frames))
}

/// Downscale (nearest) to at most `max_w` wide.
pub(crate) fn shrink(rgba: &[u8], w: u32, h: u32, max_w: u32) -> (Vec<u8>, u32, u32) {
    if w <= max_w || rgba.len() < (w as usize).saturating_mul(h as usize).saturating_mul(4) {
        return (rgba.to_vec(), w, h);
    }
    let (nw, nh) = (max_w, ((h as u64 * max_w as u64) / w as u64).max(1) as u32);
    let mut out = Vec::with_capacity((nw * nh * 4) as usize);
    for y in 0..nh {
        let sy = (y as u64 * h as u64 / nh as u64) as usize;
        for x in 0..nw {
            let sx = (x as u64 * w as u64 / nw as u64) as usize;
            let i = (sy * w as usize + sx) * 4;
            out.extend_from_slice(rgba.get(i..i + 4).unwrap_or(&[0; 4]));
        }
    }
    (out, nw, nh)
}

/// Faces, the person mask and the object in front on one frame.
fn look(rgba: &[u8], w: u32, h: u32) -> Frame {
    let found = assembly_media::faces::find_faces(rgba, w, h).unwrap_or_default();
    let biggest = found.iter().map(|f| f[3]).fold(0.0f32, f32::max);
    let faces: Vec<[f32; 4]> = found.into_iter().filter(|f| f[3] >= MIN_FACE && f[3] >= biggest * 0.5).collect();
    let mask = assembly_media::cutout::mask(rgba, w, h, assembly_media::cutout::Kind::Person, &[]);
    let (cells, front) = match &mask {
        Some(m) => {
            let face = faces.iter().copied().max_by(|a, b| a[3].total_cmp(&b[3]));
            (Some(occupied(&m.alpha, w as usize, h as usize)), front_box(&m.alpha, w as usize, h as usize, face))
        }
        None => (None, None),
    };
    Frame { faces, cells, front }
}

/// The grid cells ([`GRID`]) where the person mask covers more than a tenth of the cell.
fn occupied(alpha: &[u8], w: usize, h: usize) -> Vec<bool> {
    let (gw, gh) = GRID;
    if w == 0 || h == 0 {
        return vec![false; gw * gh];
    }
    let mut n = vec![0usize; gw * gh];
    for y in 0..h {
        for x in 0..w {
            if alpha.get(y * w + x).is_some_and(|a| *a >= 128)
                && let Some(c) = n.get_mut((y * gh / h) * gw + x * gw / w)
            {
                *c += 1;
            }
        }
    }
    let cell = (w * h) as f32 / (gw * gh) as f32;
    n.into_iter().map(|c| c as f32 > cell * 0.1).collect()
}

/// Something in front of the person on one frame (`[x0, y0, x1, y1]` shares): the biggest hole in the person mask
/// below the middle of the face (`face`: `[x, y, w, h]` shares; else below 40% of the frame), between the body's
/// left and right edge on its row and with the body above it in its column. None when nothing big enough.
pub(crate) fn front_box(alpha: &[u8], w: usize, h: usize, face: Option<[f32; 4]>) -> Option<[f32; 4]> {
    if w == 0 || h == 0 || alpha.len() < w * h {
        return None;
    }
    let start = face.map_or(0.4, |f| f[1] + f[3] * 0.5).clamp(0.0, 1.0);
    let y0 = (start * h as f32) as usize;
    let on = |x: usize, y: usize| alpha[y * w + x] >= 128;
    let mut above = vec![false; w];
    for y in 0..y0.min(h) {
        for (x, a) in above.iter_mut().enumerate() {
            *a |= on(x, y);
        }
    }
    let mut hole = vec![false; w * h];
    for y in y0..h {
        let mut row = (0..w).filter(|&x| on(x, y));
        let (Some(l), Some(r)) = (row.clone().next(), row.next_back()) else { continue };
        for x in l + 1..r {
            hole[y * w + x] = !on(x, y) && above[x];
        }
        for (x, a) in above.iter_mut().enumerate() {
            *a |= on(x, y);
        }
    }
    // the 4-connected pieces; the biggest, with the pieces next to it (a mic's pop filter and its stem split by a
    // sliver of shirt)
    let mut seen = vec![false; w * h];
    let mut pieces: Vec<(usize, [usize; 4])> = Vec::new();
    let mut stack = Vec::new();
    for i in 0..w * h {
        if !hole[i] || seen[i] {
            continue;
        }
        seen[i] = true;
        stack.push(i);
        let (mut n, mut b) = (0usize, [usize::MAX, usize::MAX, 0, 0]);
        while let Some(j) = stack.pop() {
            let (x, y) = (j % w, j / w);
            n += 1;
            b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
            let mut go = |k: usize| {
                if hole[k] && !seen[k] {
                    seen[k] = true;
                    stack.push(k);
                }
            };
            if x > 0 {
                go(j - 1);
            }
            if x + 1 < w {
                go(j + 1);
            }
            if y > 0 {
                go(j - w);
            }
            if y + 1 < h {
                go(j + w);
            }
        }
        if n as f32 >= MIN_FRONT * 0.25 * (w * h) as f32 {
            pieces.push((n, b));
        }
    }
    pieces.sort_by_key(|p| std::cmp::Reverse(p.0));
    let (mut n, mut b) = *pieces.first()?;
    let near = ((w.min(h) as f32) * 0.03).ceil() as usize;
    let mut used = vec![false; pieces.len()];
    used[0] = true;
    while let Some(k) = (0..pieces.len()).find(|&k| {
        let c = pieces[k].1;
        !used[k] && c[0] <= b[2] + near && b[0] <= c[2] + near && c[1] <= b[3] + near && b[1] <= c[3] + near
    }) {
        used[k] = true;
        n += pieces[k].0;
        let c = pieces[k].1;
        b = [b[0].min(c[0]), b[1].min(c[1]), b[2].max(c[2]), b[3].max(c[3])];
    }
    (n as f32 >= MIN_FRONT * (w * h) as f32)
        .then(|| [b[0] as f32 / w as f32, b[1] as f32 / h as f32, (b[2] + 1) as f32 / w as f32, (b[3] + 1) as f32 / h as f32])
}

fn iou(a: [f32; 4], b: [f32; 4]) -> f32 {
    let i = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0) * (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
    let u = (a[2] - a[0]) * (a[3] - a[1]) + (b[2] - b[0]) * (b[3] - b[1]) - i;
    if u > 0.0 { i / u } else { 0.0 }
}

fn percentile(mut v: Vec<f32>, p: f32) -> f32 {
    v.sort_by(f32::total_cmp);
    v.get(((v.len().saturating_sub(1)) as f32 * p).round() as usize).copied().unwrap_or(0.0)
}

/// The box an object holds still in (`[x0, y0, x1, y1]`, any units): found in at least half of `boxes` (one per
/// frame looked at) and at least half of those in the same place as the median box. None when it moves or comes
/// and goes (a gesturing arm), so only a static thing is reported.
pub(crate) fn steady_box(boxes: &[Option<[f32; 4]>]) -> Option<[f32; 4]> {
    let got: Vec<[f32; 4]> = boxes.iter().flatten().copied().collect();
    if got.len() < 2 || got.len() * 2 < boxes.len() {
        return None;
    }
    let med = [0, 1, 2, 3].map(|i| percentile(got.iter().map(|b| b[i]).collect(), 0.5));
    let same = got.iter().filter(|b| iou(**b, med) >= 0.3).count();
    (same * 2 >= got.len()).then_some(med)
}

/// The boxes found in the same place at least twice (`[x0, y0, x1, y1]`, any units), joined into one; None when
/// every box is a one-off (an arm passing).
pub(crate) fn recurring(boxes: &[[f32; 4]]) -> Option<[f32; 4]> {
    let kept = boxes.iter().enumerate().filter(|(i, b)| boxes.iter().enumerate().any(|(j, c)| j != *i && iou(**b, *c) >= 0.3)).map(|(_, b)| *b);
    kept.fold(None, |u: Option<[f32; 4]>, b| Some(u.map_or(b, |u| [u[0].min(b[0]), u[1].min(b[1]), u[2].max(b[2]), u[3].max(b[3])])))
}

/// The facts over all frames.
fn combine(frames: &[Frame]) -> Facts {
    let with_face: Vec<&Frame> = frames.iter().filter(|f| !f.faces.is_empty()).collect();
    let all: Vec<[f32; 4]> = with_face.iter().flat_map(|f| f.faces.iter().copied()).collect();
    let fh = percentile(all.iter().map(|b| b[3]).collect(), 0.5);
    let face = (!all.is_empty()).then(|| {
        [
            percentile(all.iter().map(|b| b[0]).collect(), 0.1),
            (percentile(all.iter().map(|b| b[1]).collect(), 0.1) - HAIR * fh).max(0.0),
            percentile(all.iter().map(|b| b[0] + b[2]).collect(), 0.9),
            (percentile(all.iter().map(|b| b[1] + b[3]).collect(), 0.9) + CHIN * fh).min(1.0),
        ]
    });
    let faces = percentile(with_face.iter().map(|f| f.faces.len() as f32).collect(), 0.5).round() as usize;
    let masked: Vec<&Frame> = frames.iter().filter(|f| f.cells.is_some()).collect();
    let front = steady_box(&masked.iter().map(|f| f.front).collect::<Vec<_>>());
    // occupancy: person cells, face boxes (hair and chin room) and the object in front, in more than 1 frame in 5
    let (gw, gh) = GRID;
    let mut count = vec![0usize; gw * gh];
    for f in &masked {
        let mut busy = f.cells.clone().unwrap_or_default();
        let boxes = f.faces.iter().map(|b| [b[0], b[1] - HAIR * b[3], b[0] + b[2], b[1] + (1.0 + CHIN) * b[3]]).chain(front);
        for b in boxes {
            let (cx0, cx1) = ((b[0] * gw as f32).floor().max(0.0) as usize, ((b[2] * gw as f32).ceil() as usize).min(gw));
            let (cy0, cy1) = ((b[1] * gh as f32).floor().max(0.0) as usize, ((b[3] * gh as f32).ceil() as usize).min(gh));
            for y in cy0..cy1 {
                for x in cx0..cx1 {
                    busy[y * gw + x] = true;
                }
            }
        }
        for (c, b) in count.iter_mut().zip(busy) {
            *c += usize::from(b);
        }
    }
    let busy: Vec<bool> = count.iter().map(|c| *c * 5 > masked.len()).collect();
    let mut clear = Vec::new();
    if !masked.is_empty() {
        let col_free = |x: usize| (0..gh).all(|y| !busy[y * gw + x]);
        let row_free = |y: usize| (0..gw).all(|x| !busy[y * gw + x]);
        let left = (0..gw).take_while(|x| col_free(*x)).count();
        let right = (0..gw).rev().take_while(|x| col_free(*x)).count();
        let top = (0..gh).take_while(|y| row_free(*y)).count();
        let bottom = (0..gh).rev().take_while(|y| row_free(*y)).count();
        for (k, n, of) in [("left", left, gw), ("right", right, gw), ("top", top, gh), ("bottom", bottom, gh)] {
            let share = n as f32 / of as f32;
            if (MIN_BAND..1.0).contains(&share) {
                clear.push((k, share));
            }
        }
        clear.sort_by(|a, b| b.1.total_cmp(&a.1));
    }
    Facts { faces, face, front, clear, masked: !masked.is_empty() }
}

/// A share as `.48` (`0` / `1` at the ends).
fn share(v: f32) -> String {
    let v = (v.clamp(0.0, 1.0) * 100.0).round() / 100.0;
    if v <= 0.0 {
        "0".into()
    } else if v >= 1.0 {
        "1".into()
    } else {
        format!("{v:.2}").trim_start_matches('0').to_string()
    }
}

fn range(b: [f32; 4]) -> String {
    format!("x{}-{} y{}-{}", share(b[0]), share(b[2]), share(b[1]), share(b[3]))
}

/// The facts as tokens for the `source:` line (other lanes add theirs to the same line).
pub fn tokens(f: &Facts) -> Vec<String> {
    let mut out = Vec::new();
    match f.face {
        Some(b) => {
            let cx = (b[0] + b[2]) / 2.0;
            let at = match cx {
                c if c < 0.3 => "left",
                c if c < 0.45 => "centre-left",
                c if c <= 0.55 => "centre",
                c if c <= 0.7 => "centre-right",
                _ => "right",
            };
            let who = if f.faces > 1 { format!("{} faces", f.faces) } else { "face".into() };
            out.push(format!("{who} {at} {}", range(b)));
        }
        None => out.push("no face seen".into()),
    }
    if let Some(b) = f.front {
        out.push(format!("in front {}", range(b)));
    }
    if f.masked {
        let bands: Vec<String> = f
            .clear
            .iter()
            .take(2)
            .map(|(k, s)| match (*k, *s) {
                ("bottom", s) if (0.3..0.4).contains(&s) => "lower third".to_string(),
                (k, s) => format!("{k} {}%", (s * 100.0).round()),
            })
            .collect();
        out.push(if bands.is_empty() { "no clear edge band".into() } else { format!("clear {}", bands.join(", ")) });
    }
    out
}

/// The `source:` line for a file named `name` (facts after the name kept to about 160 characters).
pub fn line(name: &str, tokens: &[String]) -> Option<String> {
    if tokens.is_empty() {
        return None;
    }
    let mut facts = String::new();
    for t in tokens {
        if !facts.is_empty() && facts.len() + t.len() + 3 > 160 {
            break;
        }
        if !facts.is_empty() {
            facts.push_str(" · ");
        }
        facts.push_str(t);
    }
    Some(format!("source: {name} · {facts}"))
}

/// The facts tokens of `path` (cached per file), analysed from the source `open` gives (only opened on a cache miss).
/// `cache`: the media cache folder (None: the one in the default data folder).
pub fn cached_tokens(path: Option<&str>, cache: Option<&std::path::Path>, open: impl FnOnce() -> Option<assembly_media::SharedSource>) -> Vec<String> {
    cached(path, cache, open).0
}

/// The tokens and the object in front (`[x0, y0, x1, y1]` shares) of `path`, from its cache file, else analysed and
/// cached.
fn cached(path: Option<&str>, cache: Option<&std::path::Path>, open: impl FnOnce() -> Option<assembly_media::SharedSource>) -> (Vec<String>, Option<[f32; 4]>) {
    let file = path.and_then(|p| cache_file(p, cache));
    if let Some(v) = file.as_ref().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()) {
        let tokens = v["tokens"].as_array().map(|a| a.iter().filter_map(|t| t.as_str().map(str::to_string)).collect()).unwrap_or_default();
        let front = v["front"].as_array().map(|a| a.iter().filter_map(|x| x.as_f64().map(|x| x as f32)).collect::<Vec<f32>>());
        return (tokens, front.and_then(|f| <[f32; 4]>::try_from(f).ok()));
    }
    let Some(facts) = open().and_then(|src| analyze(&*src)) else { return (Vec::new(), None) };
    let out = tokens(&facts);
    if let Some(f) = file {
        let _ = f.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(f, serde_json::json!({"tokens": out, "front": facts.front}).to_string());
    }
    (out, facts.front)
}

/// The file behind footage item `item` (with a picture), for the cache key.
fn footage(s: &crate::Session, item: assembly_project::ItemId) -> Option<(String, Option<&str>)> {
    let it = s.project.item(item)?;
    let m = it.as_media()?;
    m.info.video.as_ref()?;
    let path = match &m.media {
        assembly_project::MediaRef::File { path } => Some(path.as_str()),
        _ => None,
    };
    Some((it.name.clone(), path))
}

/// `more` tokens (a green screen, the source's own black bars) joined right after the face, so the cap keeps them.
pub fn with_tokens(mut tokens: Vec<String>, more: impl IntoIterator<Item = String>) -> Vec<String> {
    let at = tokens.len().min(1);
    for (k, t) in more.into_iter().enumerate() {
        tokens.insert(at + k, t);
    }
    tokens
}

/// The `source:` line of media item `item` (footage with a picture): the picture facts plus the green screen
/// ([`crate::green_screen::item_token`]) and the source's own black bars ([`crate::edges::bars_token`]); None for
/// sound.
pub(crate) fn source_line(s: &mut crate::Session, item: assembly_project::ItemId) -> Option<String> {
    let (name, tokens) = {
        let (name, path) = footage(s, item)?;
        (name, cached_tokens(path, s.media_cache_dir().as_deref(), || s.source(item)))
    };
    let more: Vec<String> = [crate::green_screen::item_token(s, item), crate::edges::bars_token(s, item)].into_iter().flatten().collect();
    line(&name, &with_tokens(tokens, more))
}

/// The static object in front of the person in footage item `item` (`[x0, y0, x1, y1]` shares of its picture), as
/// its `source:` line measured it (cached; measured now when not yet).
pub(crate) fn source_front(s: &crate::Session, item: assembly_project::ItemId) -> Option<[f32; 4]> {
    let (_, path) = footage(s, item)?;
    cached(path, s.media_cache_dir().as_deref(), || s.source(item)).1
}

/// The cache file for `path`: `<data dir>/Media Cache/Source Facts/<name>.<key>.txt` (None in tests, on the web).
fn cache_file(path: &str, cache: Option<&std::path::Path>) -> Option<PathBuf> {
    if cfg!(test) || cfg!(target_arch = "wasm32") {
        return None;
    }
    let m = std::fs::metadata(path).ok()?;
    let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in format!("{path}\n{}\n{t}\n{VERSION}", m.len()).bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    let name = std::path::Path::new(path).file_name().map_or_else(|| "media".into(), |n| n.to_string_lossy().into_owned());
    let cache = match cache {
        Some(c) => c.to_path_buf(),
        None => crate::autosave::default_data_dir()?.join("Media Cache"),
    };
    Some(cache.join("Source Facts").join(format!("{name}.{h:016x}.txt")))
}

#[cfg(test)]
#[path = "source_facts_tests.rs"]
mod tests;

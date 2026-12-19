//! `captions.suggest`: scene-matched captions (v1). Looks at the footage on this computer (no AI, no tokens),
//! scores the bundled caption presets against it and returns a short shortlist, so the AI only picks.
//!
//! - **Analysis** (per source file, cached in `<media cache>/Picture Analysis`): up to [`MAX_SAMPLES`] frames of the
//!   asked range, each reduced to a [`GRID`]x[`GRID`] grid of cells: luminance, detail (mean gradient: busy vs calm)
//!   and mean colour. Samples are kept per file and reused by later calls over the same seconds. Neighbouring
//!   samples that differ a lot start a new shot.
//! - **Faces**: footage-analysis face tags (`<analysis>/tags/faces/<stem>.jsonl`, the boxes shot framing reads) when
//!   an analysis folder is given; else none, and the subject is the picture's detail centroid (Reframe's cue).
//! - **Frame**: for an aspect other than the source's (9:16 from 16:9), the window the viewer sees is a crop centred
//!   on the faces (else the subject), per shot.
//! - **Scoring** of every preset (and colourway) at a few heights: WCAG contrast of its text and key colour against
//!   the picture under its laid-out box (a background box counts in; an outline helps), detail under the box, overlap
//!   with faces, and the share of the box outside the platform safe zone (`assembly_project::safe_zone`). A key colour
//!   that matches the picture's main colours gets a palette tweak to an accent that stands off them.

use std::path::{Path, PathBuf};

use assembly_captions::presets;
use assembly_media::FrameRequest;
use assembly_project::safe_zone::SafePlatform;
use assembly_project::{Caption, CaptionStyle, ItemKind, MediaRef, Sequence, TrackItem};
use assembly_time::Tick;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::commands::{CommandSpec, bad, str_p};
use crate::qc_captions::{contrast, lum, outlined, ratio};
use crate::{Result, Session};

const CMD: &str = "captions.suggest";
/// Bump when [`Sample`] changes meaning: old cache files are then ignored.
const VERSION: u32 = 1;
/// Cells per side of a sample's grid.
pub(crate) const GRID: usize = 16;
/// Frames looked at per call (about one per second of the range, at most this many).
const MAX_SAMPLES: usize = 40;
/// Frames are reduced to this width before the grid is made.
const SAMPLE_W: usize = 192;
/// Mean cell luminance change (0-255) between neighbouring samples that starts a new shot.
const SHOT_CUT: f32 = 28.0;
/// Detail (mean gradient of 0-1 sRGB luma per pixel at [`SAMPLE_W`]) that counts as fully busy.
const BUSY: f32 = 0.06;
/// What the presets are laid out with: one typical short-form line.
const SAMPLE_TEXT: &str = "and that is why it works";
/// Caption heights tried (centre of the block, share of the frame height).
const HEIGHTS: [f64; 8] = [0.18, 0.28, 0.4, 0.5, 0.6, 0.7, 0.8, 0.88];
/// Key colours a palette tweak may switch to.
const ACCENTS: [[u8; 3]; 7] = [[255, 212, 0], [60, 255, 110], [255, 79, 163], [0, 209, 255], [255, 90, 54], [180, 107, 255], [255, 255, 255]];
/// A key colour this close (RGB distance) to one of the picture's main colours blends in.
const CLASH: f32 = 90.0;

// ---------------------------------------------------------------- analysis (per source file)

/// One analysed frame: per cell (row-major, [`GRID`]x[`GRID`]) the luminance (linear, stored sRGB-encoded),
/// the detail (mean gradient x1000, capped at 255) and the mean sRGB colour (3 bytes per cell).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Sample {
    pub t: f64,
    pub l: Vec<u8>,
    pub e: Vec<u8>,
    pub c: Vec<u8>,
}

/// What is cached per file: the frame size and every sample made so far.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct FileAnalysis {
    pub version: u32,
    pub key: String,
    pub w: u32,
    pub h: u32,
    pub samples: Vec<Sample>,
}

/// Reduce a straight-alpha sRGB RGBA8 frame to a [`Sample`].
pub(crate) fn sample_frame(rgba: &[u8], w: usize, h: usize, t: f64) -> Sample {
    let (w, h) = (w.max(1), h.max(1));
    let sw = w.clamp(GRID, SAMPLE_W);
    let sh = ((h * sw) / w).max(GRID);
    // box-reduce to sw x sh (every pixel of small frames, a strided subset of big ones)
    let mut srgb = vec![[0f32; 3]; sw * sh];
    for (y, row) in srgb.chunks_mut(sw).enumerate() {
        let (y0, y1) = (y * h / sh, ((y + 1) * h / sh).max(y * h / sh + 1).min(h));
        let ys = ((y1 - y0) / 4).max(1);
        for (x, px) in row.iter_mut().enumerate() {
            let (x0, x1) = (x * w / sw, ((x + 1) * w / sw).max(x * w / sw + 1).min(w));
            let xs = ((x1 - x0) / 4).max(1);
            let (mut acc, mut n) = ([0f32; 3], 0f32);
            for yy in (y0..y1).step_by(ys) {
                for xx in (x0..x1).step_by(xs) {
                    let i = (yy * w + xx) * 4;
                    if let Some(p) = rgba.get(i..i + 3) {
                        for k in 0..3 {
                            acc[k] += f32::from(p[k]) / 255.0;
                        }
                        n += 1.0;
                    }
                }
            }
            *px = acc.map(|v| v / n.max(1.0));
        }
    }
    let luma = |p: [f32; 3]| 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2];
    let cells = GRID * GRID;
    let (mut l, mut e, mut c, mut n) = (vec![0f32; cells], vec![0f32; cells], vec![[0f32; 3]; cells], vec![0f32; cells]);
    for y in 0..sh {
        for x in 0..sw {
            let p = srgb[y * sw + x];
            let k = (y * GRID / sh) * GRID + x * GRID / sw;
            let lin = p.map(assembly_color::srgb_to_linear);
            l[k] += luma(lin);
            let g = |xx: usize, yy: usize| luma(srgb[yy * sw + xx]);
            let gx = (g((x + 1).min(sw - 1), y) - g(x.saturating_sub(1), y)).abs();
            let gy = (g(x, (y + 1).min(sh - 1)) - g(x, y.saturating_sub(1))).abs();
            e[k] += (gx + gy) / 2.0;
            for i in 0..3 {
                c[k][i] += p[i];
            }
            n[k] += 1.0;
        }
    }
    let byte = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
    Sample {
        t,
        l: (0..cells).map(|k| byte(assembly_color::linear_to_srgb((l[k] / n[k].max(1.0)).clamp(0.0, 1.0)))).collect(),
        e: (0..cells).map(|k| (e[k] / n[k].max(1.0) * 1000.0).round().clamp(0.0, 255.0) as u8).collect(),
        c: (0..cells).flat_map(|k| c[k].map(|v| byte(v / n[k].max(1.0)))).collect(),
    }
}

/// The cache key of a file: its path, size and modified time, and [`VERSION`].
fn file_key(path: &str) -> String {
    let mut h = Sha256::new();
    h.update(path.as_bytes());
    if let Ok(m) = std::fs::metadata(path) {
        h.update(m.len().to_le_bytes());
        let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        h.update(t.to_le_bytes());
    }
    h.update(VERSION.to_le_bytes());
    h.finalize().iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// Where picture analyses live: `<media cache>/Picture Analysis` (None in tests and on the web).
fn cache_dir(s: &Session) -> Option<PathBuf> {
    if cfg!(test) || cfg!(target_arch = "wasm32") {
        return None;
    }
    s.media_cache_dir().or_else(|| crate::autosave::default_data_dir().map(|d| d.join("Media Cache"))).map(|d| d.join("Picture Analysis"))
}

pub(crate) fn cache_file(dir: &Path, path: &str) -> PathBuf {
    let name = Path::new(path).file_name().map_or_else(|| "media".into(), |n| n.to_string_lossy().into_owned());
    dir.join(format!("{name}.{}.picture.json", &file_key(path)[..8]))
}

pub(crate) fn load(file: &Path, key: &str) -> Option<FileAnalysis> {
    let a: FileAnalysis = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    (a.version == VERSION && a.key == key).then_some(a)
}

pub(crate) fn save(file: &Path, a: &FileAnalysis) {
    if let Some(d) = file.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Ok(b) = serde_json::to_vec(a) {
        let _ = std::fs::write(file, b);
    }
}

/// The sample times of `[a, b)`: about one per second, at most [`MAX_SAMPLES`], on a quarter-second grid so later
/// calls over the same seconds reuse them.
pub(crate) fn sample_times(a: f64, b: f64) -> Vec<f64> {
    let len = (b - a).max(0.0);
    let n = (len.ceil() as usize).clamp(1, MAX_SAMPLES);
    let mut v: Vec<f64> = (0..n).map(|i| ((a + (i as f64 + 0.5) * len / n as f64) * 4.0).round() / 4.0).collect();
    v.dedup();
    v
}

/// The samples of `path` over `[a, b)` (media seconds): cached ones reused, the rest decoded now (and cached).
/// Returns the analysis (frame size + the range's samples) and how many frames were decoded.
fn analyse(s: &Session, path: &str, a: f64, b: f64) -> Result<(FileAnalysis, usize)> {
    let src = s.media.open_file(path, &*s.services).map_err(|e| bad(CMD, format!("cannot open {path}: {e}")))?;
    let info = src.info().clone();
    let v = info.video.as_ref().ok_or_else(|| bad(CMD, format!("{path} has no picture")))?;
    let dur = info.duration.seconds();
    let b = if dur > 0.0 { b.min(dur) } else { b };
    let a = a.clamp(0.0, (b - 0.01).max(0.0));
    let key = file_key(path);
    let file = cache_dir(s).map(|d| cache_file(&d, path));
    let mut all = file.as_ref().and_then(|f| load(f, &key)).unwrap_or(FileAnalysis { version: VERSION, key, ..Default::default() });
    let scale = ((SAMPLE_W * 2) as f32 / v.width.max(1) as f32).min(1.0);
    let mut made = 0;
    let mut out = vec![];
    for t in sample_times(a, b) {
        if let Some(x) = all.samples.iter().find(|x| (x.t - t).abs() < 1e-3) {
            out.push(x.clone());
            continue;
        }
        let Ok(f) = src.video_frame(FrameRequest { time: Tick::from_seconds_f64(t), scale }) else { continue };
        let (w, h) = (f.width as usize, f.height as usize);
        let x = sample_frame(&f.to_rgba8(), w, h, t);
        // the display size (frames may come back reduced): keep the aspect of the first full answer
        if all.w == 0 {
            (all.w, all.h) = (f.width, f.height);
        }
        all.samples.push(x.clone());
        out.push(x);
        made += 1;
    }
    if out.is_empty() {
        return Err(bad(CMD, format!("no frames could be read from {path}")));
    }
    if all.w == 0 {
        (all.w, all.h) = (v.width, v.height);
    }
    if made > 0 {
        all.samples.sort_by(|x, y| x.t.total_cmp(&y.t));
        if let Some(f) = &file {
            save(f, &all);
        }
    }
    Ok((FileAnalysis { samples: out, ..all }, made))
}

// ---------------------------------------------------------------- shots, faces, frame window

/// A shot: its time span (media seconds), the mean of its samples per cell, its faces (source-normalized
/// `[x, y, w, h]`), and the window of the source the viewer sees (`[x0, y0, x1, y1]`, normalized).
#[derive(Clone, Debug)]
pub(crate) struct Shot {
    pub a: f64,
    pub b: f64,
    pub lum: Vec<f64>,
    pub detail: Vec<f32>,
    pub color: Vec<[f32; 3]>,
    pub faces: Vec<[f64; 4]>,
    pub window: [f64; 4],
}

/// Group neighbouring samples into shots (a big luminance change starts a new one).
pub(crate) fn shots(samples: &[Sample], a: f64, b: f64) -> Vec<Shot> {
    let mut groups: Vec<Vec<&Sample>> = vec![];
    for x in samples {
        let cut = groups.last().and_then(|g| g.last()).is_none_or(|p| {
            let d: f32 = p.l.iter().zip(&x.l).map(|(u, v)| (f32::from(*u) - f32::from(*v)).abs()).sum::<f32>() / p.l.len().max(1) as f32;
            d > SHOT_CUT
        });
        if cut {
            groups.push(vec![x]);
        } else if let Some(g) = groups.last_mut() {
            g.push(x);
        }
    }
    let n = groups.len();
    groups
        .iter()
        .enumerate()
        .map(|(i, g)| {
            let k = g.len() as f32;
            let cells = GRID * GRID;
            let mut lum = vec![0f64; cells];
            let mut detail = vec![0f32; cells];
            let mut color = vec![[0f32; 3]; cells];
            for x in g {
                for c in 0..cells {
                    lum[c] += f64::from(assembly_color::srgb_to_linear(f32::from(x.l[c]) / 255.0)) / f64::from(k);
                    detail[c] += f32::from(x.e[c]) / 1000.0 / k;
                    for j in 0..3 {
                        color[c][j] += f32::from(x.c[c * 3 + j]) / k;
                    }
                }
            }
            // shot edges halfway between samples of neighbouring shots
            let start = if i == 0 { a } else { (groups[i - 1].last().map_or(a, |p| p.t) + g[0].t) / 2.0 };
            let end = if i + 1 == n { b } else { (g.last().map_or(b, |p| p.t) + groups[i + 1][0].t) / 2.0 };
            Shot { a: start, b: end.max(start), lum, detail, color, faces: vec![], window: [0.0, 0.0, 1.0, 1.0] }
        })
        .collect()
}

/// Face tags of one file (`{kind:"face", start, end, confidence?, label?, box:[x,y,w,h]}` per line, the footage
/// analysis contract): `(start, end, label, box)`.
pub(crate) fn face_tags(text: &str) -> Vec<(f64, f64, String, [f64; 4])> {
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|t| t["kind"] == "face" && t["confidence"].as_f64().unwrap_or(1.0) >= 0.5)
        .filter_map(|t| {
            let b: Vec<f64> = t["box"].as_array()?.iter().filter_map(Value::as_f64).collect();
            let bx = [*b.first()?, *b.get(1)?, *b.get(2)?, *b.get(3)?];
            (bx[2] > 0.0 && bx[3] > 0.0)
                .then(|| (t["start"].as_f64().unwrap_or(0.0), t["end"].as_f64().unwrap_or(f64::MAX), t["label"].as_str().unwrap_or("").to_owned(), bx))
        })
        .collect()
}

/// Each shot's faces: per face track, the median box of its tags on screen in the shot.
pub(crate) fn attach_faces(shots: &mut [Shot], tags: &[(f64, f64, String, [f64; 4])]) {
    for sh in shots {
        let mut labels: Vec<&str> = tags.iter().filter(|t| t.1 > sh.a && t.0 < sh.b).map(|t| t.2.as_str()).collect();
        labels.sort_unstable();
        labels.dedup();
        sh.faces = labels
            .iter()
            .map(|l| {
                let hit: Vec<[f64; 4]> = tags.iter().filter(|t| t.2 == *l && t.1 > sh.a && t.0 < sh.b).map(|t| t.3).collect();
                std::array::from_fn(|i| {
                    let mut v: Vec<f64> = hit.iter().map(|b| b[i]).collect();
                    v.sort_by(f64::total_cmp);
                    v[v.len() / 2]
                })
            })
            .collect();
    }
}

/// The detail centroid of a shot (mildly centre-biased), normalized: where the subject probably is.
fn subject(sh: &Shot) -> (f64, f64) {
    if !sh.faces.is_empty() {
        let (x0, y0) = sh.faces.iter().fold((1f64, 1f64), |m, f| (m.0.min(f[0]), m.1.min(f[1])));
        let (x1, y1) = sh.faces.iter().fold((0f64, 0f64), |m, f| (m.0.max(f[0] + f[2]), m.1.max(f[1] + f[3])));
        return ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    }
    let (mut sx, mut sy, mut sw) = (0f64, 0f64, 0f64);
    for (k, d) in sh.detail.iter().enumerate() {
        let (u, v) = (((k % GRID) as f64 + 0.5) / GRID as f64, ((k / GRID) as f64 + 0.5) / GRID as f64);
        let wgt = f64::from(*d) * (1.0 - ((u - 0.5).powi(2) + (v - 0.5).powi(2)) * 0.8).max(0.1);
        (sx, sy, sw) = (sx + wgt * u, sy + wgt * v, sw + wgt);
    }
    if sw <= 1e-9 { (0.5, 0.5) } else { (sx / sw, sy / sw) }
}

/// The source window a `target` aspect (w/h) frame shows of a `src` aspect picture, centred on the subject.
pub(crate) fn window(src: f64, target: f64, subj: (f64, f64)) -> [f64; 4] {
    if (src - target).abs() < 0.02 {
        return [0.0, 0.0, 1.0, 1.0];
    }
    if target < src {
        let w = target / src;
        let x0 = (subj.0 - w / 2.0).clamp(0.0, 1.0 - w);
        [x0, 0.0, x0 + w, 1.0]
    } else {
        let h = src / target;
        // a face sits in the upper part of a wide crop
        let y0 = (subj.1 - h * 0.4).clamp(0.0, 1.0 - h);
        [0.0, y0, 1.0, y0 + h]
    }
}

// ---------------------------------------------------------------- scoring

fn area(b: [f64; 4]) -> f64 {
    (b[2] - b[0]).max(0.0) * (b[3] - b[1]).max(0.0)
}
fn inter(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

/// A box in target-frame coordinates (normalized) to source coordinates through `win`.
fn to_source(b: [f64; 4], win: [f64; 4]) -> [f64; 4] {
    let (ww, wh) = (win[2] - win[0], win[3] - win[1]);
    [win[0] + b[0] * ww, win[1] + b[1] * wh, win[0] + b[2] * ww, win[1] + b[3] * wh]
}
fn to_target(b: [f64; 4], win: [f64; 4]) -> [f64; 4] {
    let (ww, wh) = ((win[2] - win[0]).max(1e-9), (win[3] - win[1]).max(1e-9));
    [(b[0] - win[0]) / ww, (b[1] - win[1]) / wh, (b[2] - win[0]) / ww, (b[3] - win[1]) / wh]
}

/// The cells under a source-normalized box (each covered at least a third, else the cell at its centre).
fn cells_under(b: [f64; 4]) -> Vec<usize> {
    let g = GRID as f64;
    let mut v = vec![];
    for cy in 0..GRID {
        for cx in 0..GRID {
            let c = [cx as f64 / g, cy as f64 / g, (cx + 1) as f64 / g, (cy + 1) as f64 / g];
            if area(inter(c, b)) >= area(c) / 3.0 {
                v.push(cy * GRID + cx);
            }
        }
    }
    if v.is_empty() {
        let (x, y) = (((b[0] + b[2]) / 2.0 * g).clamp(0.0, g - 1.0) as usize, ((b[1] + b[3]) / 2.0 * g).clamp(0.0, g - 1.0) as usize);
        v.push(y * GRID + x);
    }
    v
}

/// How a look draws its edge: own box, outline, or plain text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Box,
    Outline,
    Plain,
}
fn kind(st: &CaptionStyle) -> Kind {
    if st.background && st.background_color[3] >= 160 {
        Kind::Box
    } else if outlined(st) {
        Kind::Outline
    } else {
        Kind::Plain
    }
}

/// [`SAMPLE_TEXT`] as one page of this look: its words per line, lines and words per page (default 42 characters,
/// 2 lines, like `transcript.createCaptions`).
pub(crate) fn sample_page(st: &CaptionStyle) -> String {
    let (max_chars, lines, words) =
        (st.group.max_chars.unwrap_or(42) as usize, st.group.lines.unwrap_or(2) as usize, st.group.max_words.unwrap_or(99) as usize);
    let mut out: Vec<String> = vec![];
    for w in SAMPLE_TEXT.split_whitespace().take(words.max(1)) {
        let full = out.len() >= lines.max(1);
        match out.last_mut() {
            Some(line) if line.len() + 1 + w.len() <= max_chars => {
                line.push(' ');
                line.push_str(w);
            }
            _ if !full => out.push(w.to_owned()),
            _ => break,
        }
    }
    out.join("\n")
}

/// The laid-out sample caption's box (normalized to the frame) when its block is centred at height 0.5.
fn layout_box(st: &CaptionStyle, tw: u32, th: u32) -> Option<[f64; 4]> {
    let mut st = st.clone();
    st.y = Some(0.5);
    let c: Caption = serde_json::from_value(json!({"id": 1, "start": 0, "duration": Tick::from_seconds_f64(2.0).0, "text": sample_page(&st)})).ok()?;
    let b = crate::qc_captions::caption_box(&c, &st, tw, th)?;
    Some([f64::from(b[0]) / f64::from(tw), f64::from(b[1]) / f64::from(th), f64::from(b[2]) / f64::from(tw), f64::from(b[3]) / f64::from(th)])
}

/// One scored look at one height.
#[derive(Clone, Debug)]
pub(crate) struct Scored {
    pub preset: String,
    pub y: f64,
    pub score: f64,
    pub contrast: f64,
    pub face: f64,
    pub busy: f64,
    pub unsafe_: f64,
    pub kind_: u8,
    pub font: String,
    pub text: [u8; 3],
    pub bg: [u8; 3],
    pub tweak: Option<(Value, String)>,
}

/// The picture's main colours over the shots' windows: up to 3 `(colour, share)`, largest first.
pub(crate) fn main_colors(shots: &[Shot]) -> Vec<([u8; 3], f64)> {
    let mut buckets: std::collections::BTreeMap<u16, ([f64; 3], f64)> = Default::default();
    let mut total = 0.0;
    for sh in shots {
        let wgt = (sh.b - sh.a).max(0.01);
        for k in cells_under(sh.window) {
            let c = sh.color[k];
            let q = |v: f32| (v as u16 / 43).min(5);
            let e = buckets.entry(q(c[0]) * 36 + q(c[1]) * 6 + q(c[2])).or_default();
            for i in 0..3 {
                e.0[i] += f64::from(c[i]) * wgt;
            }
            e.1 += wgt;
            total += wgt;
        }
    }
    let mut v: Vec<([u8; 3], f64)> = buckets.values().map(|(s, n)| (s.map(|x| (x / n).round().clamp(0.0, 255.0) as u8), n / total.max(1e-9))).collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1));
    v.truncate(3);
    v
}

fn dist(a: [u8; 3], b: [u8; 3]) -> f32 {
    (0..3).map(|i| (f32::from(a[i]) - f32::from(b[i])).powi(2)).sum::<f32>().sqrt()
}
fn rgb(c: [u8; 4]) -> [u8; 3] {
    [c[0], c[1], c[2]]
}

/// A key colour that blends into the picture's main colours (or is hard to read on it): the accent that stands
/// off them most, as a look patch, with a reason. None when the key colour already pops.
fn palette_tweak(st: &CaptionStyle, colors: &[([u8; 3], f64)], bg_lum: f64) -> Option<(Value, [u8; 4], String)> {
    // a key word on its own box (or a boxed look) reads on the box, not on the picture
    if kind(st) == Kind::Box || st.active_look().bg.is_some() || st.key.bg.is_some() {
        return None;
    }
    let key = st.active_look().color.or(st.key.color)?;
    let main: Vec<[u8; 3]> = colors.iter().filter(|(_, s)| *s >= 0.08).map(|(c, _)| *c).collect();
    let near = |c: [u8; 3]| main.iter().map(|m| dist(c, *m)).fold(f32::MAX, f32::min);
    let reads = |c: [u8; 3]| outlined(st) || kind(st) == Kind::Box || ratio(lum([c[0], c[1], c[2], 255]), bg_lum) >= 3.0;
    let now = near(rgb(key));
    if now >= CLASH && reads(rgb(key)) {
        return None;
    }
    let best = ACCENTS.iter().copied().filter(|c| *c != rgb(key) && reads(*c)).max_by(|a, b| near(*a).total_cmp(&near(*b)))?;
    if near(best) < now + 40.0 && reads(rgb(key)) {
        return None;
    }
    let hex = crate::captions::hex([best[0], best[1], best[2], 255])[..7].to_owned();
    let patch = if st.active.color.is_some() {
        json!({"active": {"color": hex}})
    } else if st.highlight.is_some() {
        json!({"highlight": hex})
    } else {
        json!({"key": {"color": hex}})
    };
    let why = match main.iter().min_by(|a, b| dist(rgb(key), **a).total_cmp(&dist(rgb(key), **b))) {
        Some(m) if now < CLASH => format!("key colour {} instead of {} (blends into the {})", color_name(best), color_name(rgb(key)), color_name(*m)),
        _ => format!("key colour {} instead of {} (reads on this picture)", color_name(best), color_name(rgb(key))),
    };
    Some((patch, [best[0], best[1], best[2], 255], why))
}

/// Score one look at every height over the shots; the best height.
#[allow(clippy::too_many_arguments)]
fn score_look(id: &str, st: &CaptionStyle, shots: &[Shot], tw: u32, th: u32, safe: [f64; 4], colors: &[([u8; 3], f64)], tags: &[String]) -> Option<Scored> {
    let tall = th > tw;
    let base = layout_box(st, tw, th)?;
    let half_h = (base[3] - base[1]) / 2.0;
    let total: f64 = shots.iter().map(|s| (s.b - s.a).max(0.01)).sum();
    let mut best: Option<Scored> = None;
    for y in HEIGHTS {
        let bx = [base[0], y - half_h, base[2], y + half_h];
        if bx[1] < 0.0 || bx[3] > 1.0 {
            continue;
        }
        // the median picture luminance under the box (for the palette tweak), over all shots
        let mut under_all: Vec<f64> = shots.iter().flat_map(|sh| cells_under(to_source(bx, sh.window)).into_iter().map(|k| sh.lum[k])).collect();
        under_all.sort_by(f64::total_cmp);
        let bg_lum = under_all.get(under_all.len() / 2).copied().unwrap_or(0.0);
        let mut st2 = st.clone();
        let tweak = palette_tweak(st, colors, bg_lum).map(|(patch, c, why)| {
            if st2.active.color.is_some() {
                st2.active.color = Some(c);
            } else if st2.highlight.is_some() {
                st2.highlight = Some(c);
            } else {
                st2.key.color = Some(c);
            }
            (patch, why)
        });
        let k = kind(&st2);
        let (mut read, mut busy, mut face, mut unsafe_, mut worst) = (0.0, 0.0, 0.0, 0.0, f64::MAX);
        let mut bg_col = [0f64; 3];
        for sh in shots {
            let wgt = (sh.b - sh.a).max(0.01) / total;
            let cells = cells_under(to_source(bx, sh.window));
            let mut under: Vec<f64> = cells.iter().map(|c| sh.lum[*c]).collect();
            let r = contrast(&st2, &mut under).unwrap_or(1.0);
            worst = worst.min(r);
            let plain = (r.min(7.0) / 7.0).clamp(0.0, 1.0);
            read += wgt * if k == Kind::Plain { plain } else { plain.max(0.75) };
            let d = cells.iter().map(|c| f64::from(sh.detail[*c])).sum::<f64>() / cells.len().max(1) as f64;
            let soften = match k {
                Kind::Box => 0.25,
                Kind::Outline => 0.6,
                Kind::Plain => 1.0,
            };
            busy += wgt * (d / f64::from(BUSY)).min(1.0) * soften;
            let faces: f64 = sh
                .faces
                .iter()
                .map(|f| {
                    let t = to_target([f[0] - f[2] * 0.1, f[1] - f[3] * 0.1, f[0] + f[2] * 1.1, f[1] + f[3] * 1.15], sh.window);
                    area(inter(t, bx))
                })
                .sum();
            face += wgt * (faces / area(bx).max(1e-9)).min(1.0);
            unsafe_ += wgt * (1.0 - area(inter(bx, safe)) / area(bx).max(1e-9));
            for c in &cells {
                for i in 0..3 {
                    bg_col[i] += wgt * f64::from(sh.color[*c][i]) / cells.len() as f64;
                }
            }
        }
        let pref = if tall { 0.62 } else { 0.84 };
        let fits = tags.iter().any(|t| t == if tall { "vertical" } else { "landscape" });
        // covering a face, or any part in the platform's interface, is a fault of its own (a clear look wins), more the further in
        let outside = if unsafe_ > 0.005 { 0.5 + 2.0 * unsafe_ } else { 0.0 };
        let on_face = if face > 0.02 { 0.5 + 2.0 * face } else { 2.0 * face };
        let score = read - 0.4 * busy - on_face - outside - 0.15 * (y - pref).abs() + if fits { 0.05 } else { 0.0 };
        if best.as_ref().is_none_or(|b| score > b.score) {
            best = Some(Scored {
                preset: id.to_owned(),
                y,
                score,
                contrast: worst,
                face,
                busy,
                unsafe_,
                kind_: k as u8,
                font: st2.font.clone(),
                text: rgb(st2.color),
                bg: bg_col.map(|v| v.round().clamp(0.0, 255.0) as u8),
                tweak,
            });
        }
    }
    best
}

/// The shortlist: the best `n` distinct presets (a look with the same font, edge kind and text colour as one already
/// picked is a near copy and waits), a different edge kind (box / outline / plain) preferred while it scores within
/// 0.08 of the next best and covers no more of a face or the platform interface.
pub(crate) fn shortlist(mut all: Vec<Scored>, n: usize) -> Vec<Scored> {
    all.sort_by(|a, b| b.score.total_cmp(&a.score));
    let base = |p: &str| p.split(':').next().unwrap_or(p).to_owned();
    let twin = |a: &Scored, b: &Scored| a.font == b.font && a.kind_ == b.kind_ && a.text == b.text;
    let mut out: Vec<Scored> = vec![];
    while out.len() < n {
        let fresh: Vec<&Scored> = all.iter().filter(|x| !out.iter().any(|o| base(&o.preset) == base(&x.preset))).collect();
        let distinct: Vec<&Scored> = fresh.iter().copied().filter(|x| !out.iter().any(|o| twin(o, x))).collect();
        let left = if distinct.is_empty() { fresh } else { distinct };
        let Some(top) = left.first() else { break };
        // variety never costs a face or the safe zone
        let pick = left
            .iter()
            .find(|x| x.score >= top.score - 0.08 && x.face <= top.face + 0.01 && x.unsafe_ <= top.unsafe_ + 0.005 && !out.iter().any(|o| o.kind_ == x.kind_))
            .unwrap_or(top);
        out.push((*pick).clone());
    }
    out
}

// ---------------------------------------------------------------- words

/// A plain colour name ("dark green", "white").
pub(crate) fn color_name(c: [u8; 3]) -> String {
    let [r, g, b] = c.map(|v| f64::from(v) / 255.0);
    let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
    let l = (mx + mn) / 2.0;
    let s = if mx == mn { 0.0 } else { (mx - mn) / (1.0 - (2.0 * l - 1.0).abs()).max(1e-9) };
    if s < 0.2 || mx - mn < 0.08 {
        return match l {
            l if l < 0.15 => "black",
            l if l < 0.4 => "dark grey",
            l if l < 0.7 => "grey",
            l if l < 0.9 => "light grey",
            _ => "white",
        }
        .into();
    }
    let h = if mx == r {
        60.0 * ((g - b) / (mx - mn)).rem_euclid(6.0)
    } else if mx == g {
        60.0 * ((b - r) / (mx - mn) + 2.0)
    } else {
        60.0 * ((r - g) / (mx - mn) + 4.0)
    };
    let hue = match h {
        h if h < 15.0 => "red",
        h if h < 40.0 => "orange",
        h if h < 70.0 => "yellow",
        h if h < 160.0 => "green",
        h if h < 195.0 => "teal",
        h if h < 255.0 => "blue",
        h if h < 290.0 => "purple",
        h if h < 340.0 => "pink",
        _ => "red",
    };
    let hue = if hue == "orange" && l < 0.4 { "brown" } else { hue };
    match l {
        l if l < 0.3 => format!("dark {hue}"),
        l if l > 0.75 => format!("light {hue}"),
        _ => hue.into(),
    }
}

fn band(y: f64) -> &'static str {
    match y {
        y if y < 0.36 => "top",
        y if y < 0.6 => "middle",
        _ => "lower third",
    }
}

fn why(x: &Scored, faces: bool, platform: &str) -> String {
    let edge = match x.kind_ {
        0 => "on its own box".to_owned(),
        1 => format!("outlined, {:.1}:1 on {}", x.contrast, color_name(x.bg)),
        _ => format!("{:.1}:1 on {}", x.contrast, color_name(x.bg)),
    };
    let mut s = format!("{} text {edge}, {} (y {:.2})", color_name(x.text), band(x.y), x.y);
    if faces {
        s += if x.face < 0.02 { ", clear of faces" } else { ", touches a face" };
    }
    s += if x.busy < 0.35 { ", calm area" } else { ", busy area" };
    if x.unsafe_ < 0.01 {
        s += &format!(", inside {platform} safe zone");
    } else {
        s += &format!(", {:.0}% outside {platform} safe zone", x.unsafe_ * 100.0);
    }
    if let Some((_, w)) = &x.tweak {
        s += "; ";
        s += w;
    }
    s
}

// ---------------------------------------------------------------- the command

/// What to look at: a file, a media range (seconds) and the frame aspect the captions go on.
struct Target {
    path: String,
    a: f64,
    b: f64,
    aspect: Option<f64>,
}

/// The footage behind a sequence clip at sequence-relative range: files directly, subclips through their parent,
/// nested sequences through their clip at the range's middle (up to 4 levels).
fn clip_target(s: &Session, it: &TrackItem, depth: u8) -> Result<Target> {
    let (a, b) = (it.source_in.seconds(), it.source_in.seconds() + it.duration.seconds());
    let mut id = it.item;
    loop {
        match s.project.item(id).map(|p| &p.kind) {
            Some(ItemKind::Media(m)) => {
                return match &m.media {
                    MediaRef::File { path } => Ok(Target { path: path.clone(), a, b, aspect: None }),
                    MediaRef::Generator(_) => Err(bad(CMD, "the clip is a generator, not footage")),
                };
            }
            Some(ItemKind::Subclip { parent, .. }) => id = *parent,
            Some(ItemKind::Sequence(inner)) if depth < 4 => {
                let inner_it =
                    top_clip(inner, Tick::from_seconds_f64((a + b) / 2.0)).ok_or_else(|| bad(CMD, "no video clip inside the nested sequence there"))?;
                let t = clip_target(s, inner_it, depth + 1)?;
                // nested sequence time -> the inner clip's media time, kept inside that clip
                let shift = inner_it.source_in.seconds() - inner_it.start.seconds();
                let (lo, hi) = (t.a, t.b);
                return Ok(Target { a: (a + shift).clamp(lo, hi), b: (b + shift).clamp(lo, hi), ..t });
            }
            _ => return Err(bad(CMD, format!("clip {} has no footage file", it.id.0))),
        }
    }
}

/// The topmost enabled video clip at `t`.
fn top_clip(seq: &Sequence, t: Tick) -> Option<&TrackItem> {
    seq.video_tracks.iter().rev().filter(|tr| tr.enabled).flat_map(|tr| tr.items.iter()).find(|i| i.enabled && i.start <= t && t < i.start + i.duration)
}

fn target(s: &Session, p: &Value) -> Result<Target> {
    let secs = |k: &str| p.get(k).and_then(Value::as_f64).filter(|v| v.is_finite() && *v >= 0.0);
    if let Some(path) = str_p(p, "path") {
        return Ok(Target { path: path.to_owned(), a: secs("start").unwrap_or(0.0), b: secs("end").unwrap_or(f64::MAX), aspect: None });
    }
    let seq = s.active_sequence().ok_or_else(|| bad(CMD, "need `path`, or an open sequence with a video clip"))?;
    let it = match p.get("clip").and_then(Value::as_u64) {
        Some(id) => seq.video_tracks.iter().flat_map(|t| t.items.iter()).find(|i| i.id.0 == id).ok_or_else(|| bad(CMD, format!("no video clip {id}")))?,
        None => top_clip(seq, s.playhead())
            .or_else(|| seq.video_tracks.iter().flat_map(|t| t.items.iter()).find(|i| i.enabled))
            .ok_or_else(|| bad(CMD, "the sequence has no video clip"))?,
    };
    let mut t = clip_target(s, it, 0)?;
    t.aspect = Some(f64::from(seq.settings.width.max(1)) / f64::from(seq.settings.height.max(1)));
    Ok(t)
}

fn aspect_p(p: &Value) -> Result<Option<f64>> {
    let Some(v) = p.get("aspect").filter(|v| !v.is_null()) else { return Ok(None) };
    let s = v.as_str().ok_or_else(|| bad(CMD, "aspect: \"9:16\", \"16:9\", \"1:1\" or \"4:5\""))?;
    let (w, h) = s.split_once(':').ok_or_else(|| bad(CMD, "aspect: \"9:16\", \"16:9\", \"1:1\" or \"4:5\""))?;
    match (w.trim().parse::<f64>(), h.trim().parse::<f64>()) {
        (Ok(w), Ok(h)) if w > 0.0 && h > 0.0 => Ok(Some(w / h)),
        _ => Err(bad(CMD, "aspect: \"9:16\", \"16:9\", \"1:1\" or \"4:5\"")),
    }
}

fn aspect_name(r: f64) -> String {
    for (n, v) in [("9:16", 9.0 / 16.0), ("16:9", 16.0 / 9.0), ("1:1", 1.0), ("4:5", 0.8), ("4:3", 4.0 / 3.0), ("3:4", 0.75)] {
        if (r - v).abs() < 0.02 {
            return n.into();
        }
    }
    format!("{r:.2}:1")
}

/// The whole pipeline over analysed samples (the command and the tests share it).
pub(crate) fn suggest_from(
    an: &FileAnalysis,
    a: f64,
    b: f64,
    tags: Option<&[(f64, f64, String, [f64; 4])]>,
    aspect: Option<f64>,
    platform: SafePlatform,
    tag: Option<&str>,
    n: usize,
) -> Value {
    let src = f64::from(an.w.max(1)) / f64::from(an.h.max(1));
    let ar = aspect.unwrap_or(src);
    let (tw, th) = if ar < 1.0 { (540, (540.0 / ar).round() as u32) } else { ((540.0 * ar).round() as u32, 540) };
    let mut shots = shots(&an.samples, a, b);
    if let Some(t) = tags {
        attach_faces(&mut shots, t);
    }
    for sh in &mut shots {
        sh.window = window(src, ar, subject(sh));
    }
    let ins = platform.insets(tw, th);
    let safe = [f64::from(ins.left), f64::from(ins.top), 1.0 - f64::from(ins.right), 1.0 - f64::from(ins.bottom)];
    let colors = main_colors(&shots);
    let mut scored = vec![];
    for p in presets::presets().iter().filter(|p| tag.is_none_or(|t| p.tags.iter().any(|g| g == t))) {
        for v in std::iter::once(None).chain(p.variants.iter().map(|(n, _)| Some(n.as_str()))) {
            let Ok(st) = p.style(v) else { continue };
            let id = v.map_or_else(|| p.id.to_owned(), |v| format!("{}:{v}", p.id));
            if let Some(x) = score_look(&id, &st, &shots, tw, th, safe, &colors, &p.tags) {
                scored.push(x);
            }
        }
    }
    let faces_known = tags.is_some();
    let any_face = shots.iter().any(|s| !s.faces.is_empty());
    let list: Vec<Value> = shortlist(scored, n)
        .iter()
        .map(|x| {
            let mut v = json!({"preset": x.preset, "y": x.y, "score": (x.score * 100.0).round() / 100.0, "why": why(x, any_face, platform.id())});
            if let Some((patch, _)) = &x.tweak {
                v["tweak"] = patch.clone();
            }
            v
        })
        .collect();
    // scene summary: faces, the calmest band, main colours (in the frame the viewer sees)
    let total: f64 = shots.iter().map(|s| (s.b - s.a).max(0.01)).sum();
    let calm = [("top", 0.0, 1.0 / 3.0), ("middle", 1.0 / 3.0, 2.0 / 3.0), ("lower third", 2.0 / 3.0, 1.0)]
        .iter()
        .map(|(n, y0, y1)| {
            let d: f64 = shots
                .iter()
                .map(|sh| {
                    let c = cells_under(to_source([0.0, *y0, 1.0, *y1], sh.window));
                    (sh.b - sh.a).max(0.01) / total * c.iter().map(|k| f64::from(sh.detail[*k])).sum::<f64>() / c.len().max(1) as f64
                })
                .sum();
            (*n, d)
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map_or("lower third", |x| x.0);
    let faces = if !faces_known {
        "not analysed (pass `analysis`: a footage analysis folder with face tags)".to_owned()
    } else if !any_face {
        "none".to_owned()
    } else {
        let most = shots.iter().max_by_key(|s| s.faces.len()).map_or(0, |s| s.faces.len());
        let sh = shots.iter().find(|s| s.faces.len() == most).unwrap_or(&shots[0]);
        let (u, v) = subject(sh);
        let t = to_target([u, v, u, v], sh.window);
        let side = match t[0] {
            x if x < 0.38 => "left",
            x if x > 0.62 => "right",
            _ => "centre",
        };
        format!("{most} ({}, {side})", if t[1] < 0.45 { "upper" } else { "lower" })
    };
    json!({
        "aspect": aspect_name(ar),
        "platform": platform.id(),
        "scene": {
            "shots": shots.len(),
            "faces": faces,
            "calm": calm,
            "colors": colors.iter().map(|(c, _)| crate::captions::hex([c[0], c[1], c[2], 255])[..7].to_owned()).collect::<Vec<_>>(),
        },
        "suggestions": list,
        "apply": "captions.applyPreset {preset}, then captions.setLook {y, ...tweak}",
    })
}

fn suggest(s: &mut Session, p: &Value) -> Result<Value> {
    let t = target(s, p)?;
    let aspect = aspect_p(p)?.or(t.aspect);
    let platform = match str_p(p, "platform") {
        None => SafePlatform::All,
        Some(id) => SafePlatform::from_id(id).ok_or_else(|| bad(CMD, "platform: tiktok|reels|shorts|all"))?,
    };
    let n = p.get("count").and_then(Value::as_u64).unwrap_or(3).clamp(1, 6) as usize;
    if t.b <= t.a {
        return Err(bad(CMD, "the range is empty: start must be before end"));
    }
    let tags = match str_p(p, "analysis") {
        None => None,
        Some(dir) => {
            let stem = Path::new(&t.path).file_stem().map_or_else(String::new, |s| s.to_string_lossy().into_owned());
            let f = Path::new(dir).join("tags").join("faces").join(format!("{stem}.jsonl"));
            Some(face_tags(&std::fs::read_to_string(&f).map_err(|e| bad(CMD, format!("no face tags at {}: {e}", f.display())))?))
        }
    };
    let (an, made) = analyse(s, &t.path, t.a, t.b)?;
    let b = t.b.min(an.samples.last().map_or(t.b, |x| x.t + 0.5));
    let mut out = suggest_from(&an, t.a, b, tags.as_deref(), aspect, platform, str_p(p, "tag"), n);
    out["analysed"] = json!({"frames": an.samples.len(), "new": made});
    Ok(out)
}

pub fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "Suggest Caption Looks",
        menu: &[],
        shortcut: None,
        params: r#"{clip?: id (default: the video clip at the playhead) | path?: file + start?/end? seconds, aspect?: "9:16"|"16:9"|"1:1"|"4:5" (default: the sequence's, else the file's), platform?: tiktok|reels|shorts|all, analysis?: footage analysis folder (face tags), tag?: preset tag ("bold", "podcast"...), count?: 1-6 (3)} -> {scene: {shots, faces, calm, colors}, suggestions: [{preset, y, tweak?, score, why}]}: local picture analysis (cached per file), every preset scored for contrast, faces, busy areas and the safe zone; apply a pick with captions.applyPreset then captions.setLook {y, ...tweak}"#,
        enabled: |_| Ok(()),
        run: suggest,
        journal: false,
    }]
}

#[cfg(test)]
#[path = "caption_match_tests.rs"]
mod tests;

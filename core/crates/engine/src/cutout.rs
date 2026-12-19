//! Subject cut-out (`media.cutout`, 2026-12-03): a frame's subject as a PNG with alpha (a thumbnail's cut-out person),
//! or a short clip's person as a PNG sequence, from the system's mask maker (`assembly_media::cutout`: Apple Vision on
//! macOS, built in, nothing downloaded, no model in the engine). Other systems answer "not available on this machine".
//!
//! - `subject: "person"` keeps people only (the desk, mic and laptop stay out); `"foreground"` keeps every separate
//!   foreground thing (numbered `things` in the reply; `keep` picks some). Default: person when one is in the frame.
//! - A still's PNG is cropped to the subject (`pad` px around it) and the reply says where it sat in the frame (`at`,
//!   `box`), so a page can place it in one go; `crop=false` keeps the frame size. A clip's PNGs keep the frame size.
//! - It is written to `out`, else to `cutouts/` next to the saved project (never next to the footage), and imported.
use std::path::{Path, PathBuf};

use assembly_media::cutout::{self, Kind};
use assembly_media::{FrameRequest, SharedSource};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, bool_p, clip_p, f64_p, str_p, u64_p};
use crate::{Result, Session};

const CMD: &str = "media.cutout";
/// Longest clip cut out frame by frame (seconds).
const MAX_CLIP_SECONDS: f64 = 20.0;
/// Clip frames are read at most this wide or high (the person mask is coarser than that anyway).
const CLIP_SIDE: f64 = 1920.0;
/// A person mask covering less than this share of the frame means no person is there.
const MIN_COVER: f64 = 0.002;

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// The source, the media time of `seconds`, a name for the output and, for a timeline clip, the clip's media time map.
struct Source {
    src: SharedSource,
    name: String,
    /// media seconds of the frame (still) or of the first frame (clip)
    at: f64,
    /// media seconds per output second (a clip's speed; 1 for a file or item)
    speed: f64,
}

fn source(s: &Session, p: &Value) -> Result<Source> {
    let seconds = f64_p(p, "seconds").or_else(|| f64_p(p, "time"));
    let stem = |path: &str| Path::new(path).file_stem().map_or_else(|| "cutout".to_string(), |n| n.to_string_lossy().into_owned());
    if let Some(path) = str_p(p, "path").map(str::trim).filter(|x| !x.is_empty()) {
        let src = s.media.open_file(path, &*s.services).map_err(|e| bad(CMD, format!("can't open {path}: {e}")))?;
        return Ok(Source { src, name: stem(path), at: seconds.unwrap_or(0.0).max(0.0), speed: 1.0 });
    }
    if let Some(i) = u64_p(p, "item").map(assembly_project::ItemId) {
        let (root, _, _) = crate::clip_ops::media_root(&s.project, i).ok_or_else(|| bad(CMD, format!("item {} is not footage", i.0)))?;
        let src = s.source(root).ok_or_else(|| bad(CMD, format!("item {} has no media to read", i.0)))?;
        let name = s.project.item(root).map(|it| stem(&it.name)).unwrap_or_default();
        return Ok(Source { src, name, at: seconds.unwrap_or(0.0).max(0.0), speed: 1.0 });
    }
    let seq = s.active_sequence().ok_or_else(|| bad(CMD, "give `path`, `item` or `clip`"))?;
    let c = match clip_p(p, "clip") {
        Some(c) => c,
        None => crate::subjects::video_clip(s, p, "clip", CMD)?,
    };
    let (_, it) = seq.find_item(c).ok_or_else(|| bad(CMD, format!("no clip {}", c.0)))?;
    let t = seconds.map_or_else(|| s.playhead(), Tick::from_seconds_f64).clamp(it.start, it.end());
    let (root, _, _) = crate::clip_ops::media_root(&s.project, it.item).ok_or_else(|| bad(CMD, "that clip is not footage"))?;
    let src = s.source(root).ok_or_else(|| bad(CMD, "the clip has no media to read"))?;
    let speed = if it.speed.abs() > 1e-9 { it.speed.abs() } else { 1.0 };
    Ok(Source { src, name: stem(&it.name), at: it.source_time_at(t).seconds(), speed })
}

/// RGBA8 of the source at media seconds `at`, read at `scale`.
fn frame(src: &SharedSource, at: f64, scale: f32) -> Result<(Vec<u8>, u32, u32)> {
    let f = src
        .video_frame(FrameRequest { time: Tick::from_seconds_f64(at.max(0.0)), scale })
        .map_err(|e| bad(CMD, format!("can't read the frame at {at:.2} s: {e}")))?;
    if f.width == 0 || f.height == 0 {
        return Err(bad(CMD, "the frame is empty"));
    }
    Ok((f.to_rgba8(), f.width, f.height))
}

/// The mask's coverage (share of the frame at least half kept) and the bounds of that part (`[x, y, w, h]` shares).
fn bounds(alpha: &[u8], w: u32, h: u32) -> (f64, Option<[f64; 4]>) {
    let (w, h) = (w as usize, h as usize);
    let (mut n, mut x0, mut y0, mut x1, mut y1) = (0usize, usize::MAX, usize::MAX, 0usize, 0usize);
    for (i, _) in alpha.iter().enumerate().filter(|(_, a)| **a >= 128) {
        let (x, y) = (i % w.max(1), i / w.max(1));
        n += 1;
        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
    }
    let cover = n as f64 / (w * h).max(1) as f64;
    let b = (n > 0).then(|| [x0 as f64 / w as f64, y0 as f64 / h as f64, (x1 - x0) as f64 / w as f64, (y1 - y0) as f64 / h as f64].map(r3));
    (cover, b)
}

/// Pieces of a person mask smaller than this share of the biggest piece are dropped (bench episode: the TV picture behind
/// the host), unless the foreground thing holding the person covers them (see `MIN_LIMB`).
const MIN_PIECE: f64 = 0.15;
/// Smaller pieces down to this share of the biggest are kept when the foreground thing holding the person covers at
/// least half of them: an arm or hand on the desk, cut off from the body by a mic or bottle (bench episode 12.5 s). A bottle
/// cap the person mask half-picks up stays under it.
const MIN_LIMB: f64 = 0.01;
/// Grid the pieces are found on (cells per row at most).
const PIECE_GRID: usize = 480;

/// The pieces of a mask (at least half kept, 4-connected) on a coarse grid of `cell`-pixel cells.
struct Pieces {
    cell: usize,
    gw: usize,
    gh: usize,
    /// piece of each cell (0 = none)
    label: Vec<usize>,
    /// cells per piece (index 0 unused)
    sizes: Vec<usize>,
}

impl Pieces {
    fn find(alpha: &[u8], w: usize, h: usize) -> Self {
        let cell = w.div_ceil(PIECE_GRID).max(1);
        let (gw, gh) = (w.div_ceil(cell), h.div_ceil(cell));
        let on: Vec<bool> = (0..gw * gh).map(|g| alpha.get(Self::pixel(g, gw, cell, w, h)).is_some_and(|a| *a >= 128)).collect();
        let mut label = vec![0usize; gw * gh];
        let mut sizes = vec![0usize];
        for start in 0..gw * gh {
            if !on[start] || label[start] != 0 {
                continue;
            }
            let id = sizes.len();
            let (mut n, mut stack) = (0usize, vec![start]);
            label[start] = id;
            while let Some(g) = stack.pop() {
                n += 1;
                let (x, y) = (g % gw, g / gw);
                let near = [(x > 0).then(|| g - 1), (x + 1 < gw).then(|| g + 1), (y > 0).then(|| g - gw), (y + 1 < gh).then(|| g + gw)];
                for q in near.into_iter().flatten() {
                    if on[q] && label[q] == 0 {
                        label[q] = id;
                        stack.push(q);
                    }
                }
            }
            sizes.push(n);
        }
        Self { cell, gw, gh, label, sizes }
    }

    /// The pixel a grid cell is sampled at.
    fn pixel(g: usize, gw: usize, cell: usize, w: usize, h: usize) -> usize {
        ((g / gw) * cell).min(h - 1) * w + ((g % gw) * cell).min(w - 1)
    }

    fn biggest(&self) -> f64 {
        self.sizes.iter().copied().max().unwrap_or(0) as f64
    }

    /// Big pieces (at least `MIN_PIECE` of the biggest): always kept.
    fn big(&self) -> Vec<bool> {
        let big = self.biggest();
        self.sizes.iter().enumerate().map(|(i, n)| i > 0 && *n as f64 >= big * MIN_PIECE).collect()
    }

    /// Whether some piece is small but could be a limb (between `MIN_LIMB` and `MIN_PIECE` of the biggest).
    fn has_limb_sized(&self) -> bool {
        let big = self.biggest();
        self.sizes.iter().skip(1).any(|n| (*n as f64) >= big * MIN_LIMB && (*n as f64) < big * MIN_PIECE)
    }
}

/// Clears the pieces of `alpha` that are not kept, and faint mask away from the kept ones. Kept: big pieces, and
/// limb-sized ones at least half covered by `holder` (the foreground thing holding the person, frame-size alpha) when
/// every such piece looks like a limb (see `walled_in`); otherwise none of them (the plain person mask).
/// Returns how many pieces were dropped.
fn drop_small_pieces(alpha: &mut [u8], w: usize, h: usize, holder: Option<&[u8]>) -> usize {
    if w == 0 || h == 0 || alpha.len() < w * h {
        return 0;
    }
    let p = Pieces::find(alpha, w, h);
    let (cell, gw, gh) = (p.cell, p.gw, p.gh);
    let biggest = p.biggest();
    let mut keep = p.big();
    if let Some(hold) = holder.filter(|x| x.len() >= w * h) {
        let held: Vec<bool> = (0..gw * gh).map(|g| hold[Pieces::pixel(g, gw, cell, w, h)] >= 128).collect();
        let mut covered = vec![0usize; p.sizes.len()];
        for (g, l) in p.label.iter().enumerate().filter(|(_, l)| **l != 0) {
            if held[g] {
                covered[*l] += 1;
            }
        }
        let limbs: Vec<usize> =
            (1..p.sizes.len()).filter(|i| !keep[*i] && p.sizes[*i] as f64 >= biggest * MIN_LIMB && covered[*i] * 2 >= p.sizes[*i]).collect();
        // V5 (bench episode r1-r4 thumbnails): an arm sliced between a mic and a laptop came back as ragged slivers; a piece
        // walled in by the desk things is a fragment, not a limb, and then the whole rescue is skipped
        if !limbs.iter().any(|i| walled_in(&p, &held, *i)) {
            limbs.iter().for_each(|i| keep[*i] = true);
        }
    }
    let dropped = keep.iter().skip(1).filter(|k| !**k).count();
    // a pixel stays only next to a kept piece (its cell or one around it): dropped pieces go, and so does faint haze
    // away from the subject (soft mask values around a mic stand), while soft edges along the subject stay. The cell
    // rule is blended between cells, so a clearing line runs smooth instead of in cell-sized steps.
    let kept = |gx: i64, gy: i64| gx >= 0 && gy >= 0 && (gx as usize) < gw && (gy as usize) < gh && keep[p.label[gy as usize * gw + gx as usize]];
    let near: Vec<f32> =
        (0..gw * gh).map(|g| f32::from(u8::from((-1..=1).any(|dy| (-1..=1).any(|dx| kept((g % gw) as i64 + dx, (g / gw) as i64 + dy)))))).collect();
    let at = |gx: usize, gy: usize| near[gy.min(gh - 1) * gw + gx.min(gw - 1)];
    for y in 0..h {
        let (gy, ty) = (y / cell, (y % cell) as f32 / cell as f32);
        for x in 0..w {
            let (gx, tx) = (x / cell, (x % cell) as f32 / cell as f32);
            let k = (at(gx, gy) * (1.0 - tx) + at(gx + 1, gy) * tx) * (1.0 - ty) + (at(gx, gy + 1) * (1.0 - tx) + at(gx + 1, gy + 1) * tx) * ty;
            if k < 1.0
                && let Some(a) = alpha.get_mut(y * w + x)
            {
                *a = (f32::from(*a) * k).round() as u8;
            }
        }
    }
    dropped
}

/// Whether piece `i` is walled in by the holding thing: at least half its outline runs along held cells outside the
/// person (a mic, bottle or laptop on both sides), so it would show as a ragged sliver rather than an arm or hand.
fn walled_in(p: &Pieces, held: &[bool], i: usize) -> bool {
    let (gw, gh) = (p.gw, p.gh);
    let (mut edges, mut walls) = (0usize, 0usize);
    for (g, _) in p.label.iter().enumerate().filter(|(_, l)| **l == i) {
        let (x, y) = (g % gw, g / gw);
        let near = [(x > 0).then(|| g - 1), (x + 1 < gw).then(|| g + 1), (y > 0).then(|| g - gw), (y + 1 < gh).then(|| g + gw)];
        for q in near {
            match q {
                Some(q) if p.label[q] == i => {}
                Some(q) => {
                    edges += 1;
                    walls += usize::from(p.label[q] == 0 && held[q]);
                }
                None => edges += 1,
            }
        }
    }
    walls * 2 >= edges.max(1)
}

/// Firms up a soft mask: values Vision was unsure of (a ghost of a mic, haze around a stand) go to kept or gone, while
/// the edge keeps a short ramp (smoothstep from 25% to 75%).
fn firm(alpha: &mut [u8]) {
    let lut: Vec<u8> = (0..=255u8)
        .map(|a| {
            let t = ((f32::from(a) / 255.0 - 0.25) / 0.5).clamp(0.0, 1.0);
            (t * t * (3.0 - 2.0 * t) * 255.0).round() as u8
        })
        .collect();
    alpha.iter_mut().for_each(|a| *a = lut[*a as usize]);
}

/// Feathers the mask edge a little (two box blurs, about 1 px per 1600 px of picture): no stair steps from the coarse
/// mask, no visible halo.
fn feather(alpha: &mut [u8], w: usize, h: usize) {
    if w == 0 || h == 0 || alpha.len() < w * h {
        return;
    }
    let r = (w.max(h) / 1600).max(1);
    let mut tmp = vec![0u8; w * h];
    for _ in 0..2 {
        blur_line(alpha, &mut tmp, w, h, r, true);
        blur_line(&tmp, alpha, w, h, r, false);
    }
}

/// One box blur pass of radius `r` from `src` into `dst`, along rows (`rows`) or columns; edges repeat.
fn blur_line(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize, rows: bool) {
    let (n, lines) = if rows { (w, h) } else { (h, w) };
    let idx = |line: usize, i: usize| if rows { line * w + i } else { i * w + line };
    let span = (2 * r + 1) as u32;
    for line in 0..lines {
        let get = |i: i64| u32::from(src[idx(line, i.clamp(0, n as i64 - 1) as usize)]);
        let mut sum: u32 = (-(r as i64)..=r as i64).map(get).sum();
        for i in 0..n {
            dst[idx(line, i)] = ((sum + span / 2) / span) as u8;
            sum = sum + get(i as i64 + r as i64 + 1) - get(i as i64 - r as i64);
        }
    }
}

/// The foreground thing(s) holding the person's big pieces (Apple's "lift subject": the person with whatever they
/// touch, so it includes arms the person mask cut off, and the desk things), as a frame-size alpha.
fn holder(rgba: &[u8], w: u32, h: u32, person: &[u8]) -> Option<Vec<u8>> {
    let all = cutout::mask(rgba, w, h, Kind::Foreground, &[])?;
    if all.things.len() <= 1 {
        return Some(all.alpha);
    }
    // several things: only those overlapping the person's big pieces (not another guest)
    let (uw, uh) = (w as usize, h as usize);
    let p = Pieces::find(person, uw, uh);
    let big = p.big();
    let in_person: Vec<usize> = p.label.iter().enumerate().filter(|(_, l)| big[**l]).map(|(g, _)| Pieces::pixel(g, p.gw, p.cell, uw, uh)).collect();
    let mut out = vec![0u8; uw * uh];
    for n in 1..=all.things.len() {
        let Some(m) = cutout::mask(rgba, w, h, Kind::Foreground, &[n]) else { continue };
        let overlap = in_person.iter().filter(|i| m.alpha[**i] >= 128).count();
        if overlap * 20 >= in_person.len() {
            out.iter_mut().zip(&m.alpha).for_each(|(o, a)| *o = (*o).max(*a));
        }
    }
    Some(out)
}

/// Mask `rgba` in place with the subject: returns the subject kind used, coverage, bounds and the foreground things.
fn cut(rgba: &mut [u8], w: u32, h: u32, subject: Option<&str>, keep: &[usize]) -> Result<(&'static str, f64, [f64; 4], Vec<[f32; 4]>)> {
    let tries: &[(Kind, &'static str)] = match subject {
        Some("person") => &[(Kind::Person, "person")],
        Some("foreground") => &[(Kind::Foreground, "foreground")],
        Some("personFast") => &[(Kind::PersonFast, "person")],
        None => &[(Kind::Person, "person"), (Kind::Foreground, "foreground")],
        Some(o) => return Err(bad(CMD, format!("subject `{o}`: \"person\" or \"foreground\""))),
    };
    for (kind, label) in tries {
        let Some(mut m) = cutout::mask(rgba, w, h, *kind, keep) else { continue };
        firm(&mut m.alpha);
        if *kind != Kind::Foreground {
            // stills only (a clip's frames stay quick): bring back arms cut off by a mic or bottle
            let hold =
                (*kind == Kind::Person && Pieces::find(&m.alpha, w as usize, h as usize).has_limb_sized()).then(|| holder(rgba, w, h, &m.alpha)).flatten();
            drop_small_pieces(&mut m.alpha, w as usize, h as usize, hold.as_deref());
        }
        feather(&mut m.alpha, w as usize, h as usize);
        let (cover, b) = bounds(&m.alpha, w, h);
        let Some(b) = b.filter(|_| cover >= MIN_COVER) else { continue };
        for (px, a) in rgba.chunks_exact_mut(4).zip(&m.alpha) {
            px[3] = ((u16::from(px[3]) * u16::from(*a) + 127) / 255) as u8;
        }
        return Ok((label, cover, b, m.things));
    }
    Err(bad(
        CMD,
        match subject {
            Some("foreground") => "nothing stands out in that frame: try another frame",
            Some(_) => "no person in that frame: try subject=\"foreground\" or another frame",
            None => "no person and nothing standing out in that frame: try another frame",
        },
    ))
}

/// The box `[x, y, w, h]` (px) around everything visible in `rgba` (alpha 16 and up), grown by `pad` and kept in the
/// frame; the whole frame when nothing is visible.
fn crop_box(rgba: &[u8], w: u32, h: u32, pad: u32) -> [u32; 4] {
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0u32, 0u32);
    for (i, _) in rgba.chunks_exact(4).enumerate().filter(|(_, px)| px[3] >= 16) {
        let (x, y) = ((i % w.max(1) as usize) as u32, (i / w.max(1) as usize) as u32);
        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
    }
    if x0 == u32::MAX {
        return [0, 0, w, h];
    }
    let (x0, y0, x1, y1) = (x0.saturating_sub(pad), y0.saturating_sub(pad), (x1 + pad).min(w), (y1 + pad).min(h));
    [x0, y0, x1 - x0, y1 - y0]
}

/// The `[x, y, w, h]` part of a `width`-wide RGBA picture.
fn crop(rgba: &[u8], width: u32, [x, y, w, h]: [u32; 4]) -> Vec<u8> {
    let (width, x, y, w, h) = (width as usize, x as usize, y as usize, w as usize, h as usize);
    (y..y + h).flat_map(|r| &rgba[(r * width + x) * 4..(r * width + x + w) * 4]).copied().collect()
}

/// Where the output goes: `out`, else `cutouts/<file>` next to the saved project (a fresh name).
fn out_path(s: &Session, p: &Value, file: &str) -> Result<PathBuf> {
    if let Some(o) = str_p(p, "out").map(str::trim).filter(|x| !x.is_empty()) {
        return Ok(PathBuf::from(o));
    }
    let project = s.path.as_deref().ok_or_else(|| bad(CMD, "save the project first, or give `out` (a .png path; a folder for a clip)"))?;
    let dir = Path::new(project).parent().unwrap_or(Path::new(".")).join("cutouts");
    let (stem, ext) = file.rsplit_once('.').map_or((file, ""), |(a, b)| (a, b));
    let mut k = 1;
    loop {
        let name = if k == 1 {
            file.to_string()
        } else if ext.is_empty() {
            format!("{stem} {k}")
        } else {
            format!("{stem} {k}.{ext}")
        };
        let pth = dir.join(name);
        if !pth.exists() || k > 999 {
            return Ok(pth);
        }
        k += 1;
    }
}

fn write_png(path: &Path, rgba: Vec<u8>, w: u32, h: u32) -> Result<()> {
    let png = assembly_export::encode_png(rgba, w, h).map_err(|e| bad(CMD, format!("can't encode the PNG: {e}")))?;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| bad(CMD, format!("{}: {e}", d.display())))?;
    }
    std::fs::write(path, png).map_err(|e| bad(CMD, format!("{}: {e}", path.display())))
}

fn run(s: &mut Session, p: &Value) -> Result<Value> {
    if !cutout::available() {
        return Err(bad(CMD, "cut-outs need Apple Vision, not available on this machine"));
    }
    let src = source(s, p)?;
    if !src.src.info().has_video() {
        return Err(bad(CMD, format!("{} has no picture", src.name)));
    }
    let keep: Vec<usize> =
        p.get("keep").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(|n| n as usize).collect()).unwrap_or_default();
    let subject = str_p(p, "subject");
    let import = bool_p(p, "import").unwrap_or(true);
    let stamp = |x: f64| format!("{x:.2}").replace('.', "_");
    let Some(end) = f64_p(p, "end") else {
        // a still: cropped to the subject (plus `pad` px), or frame size with crop=false
        let (mut rgba, w, h) = frame(&src.src, src.at, 1.0)?;
        let (kind, cover, b, things) = cut(&mut rgba, w, h, subject, &keep)?;
        let path = out_path(s, p, &format!("{}-{}.png", src.name, stamp(src.at)))?;
        let mut v = if bool_p(p, "crop").unwrap_or(true) {
            let pad = f64_p(p, "pad").unwrap_or(0.0).max(0.0) as u32;
            let [x, y, cw, ch] = crop_box(&rgba, w, h, pad);
            write_png(&path, crop(&rgba, w, [x, y, cw, ch]), cw, ch)?;
            let share = [f64::from(x) / f64::from(w), f64::from(y) / f64::from(h), f64::from(cw) / f64::from(w), f64::from(ch) / f64::from(h)].map(r3);
            json!({"path": path.to_string_lossy(), "size": [cw, ch], "frame": [w, h], "at": [x, y], "box": share,
                "subject": kind, "coverage": r3(cover),
                "note": "PNG with alpha cropped to the subject: `at` is its top-left in the `frame` it came from (px)"})
        } else {
            write_png(&path, rgba, w, h)?;
            json!({"path": path.to_string_lossy(), "size": [w, h], "subject": kind, "box": b, "coverage": r3(cover),
                "note": "frame-size PNG with alpha: place it over the frame it came from, or scale it from `box`"})
        };
        if kind == "foreground" && !things.is_empty() {
            v["things"] = json!(things.iter().enumerate().map(|(i, t)| json!({"n": i + 1, "box": t.map(|x| r3(f64::from(x)))})).collect::<Vec<_>>());
        }
        if import {
            let r = s.execute("file.import", json!({"paths": [path.to_string_lossy()]}))?;
            v["item"] = r["items"].get(0).cloned().unwrap_or(Value::Null);
        }
        return Ok(v);
    };
    // a short clip: people only, every frame at the import rate of an image sequence (so it plays in step)
    if subject.is_some_and(|x| x != "person") {
        return Err(bad(CMD, "a clip cut-out keeps people only (subject=\"person\"); cut out one frame for other subjects"));
    }
    let length = (end - f64_p(p, "seconds").or_else(|| f64_p(p, "time")).unwrap_or(0.0)).min(MAX_CLIP_SECONDS);
    if length.is_nan() || length <= 0.0 {
        return Err(bad(CMD, format!("`end` must be after `seconds` (at most {MAX_CLIP_SECONDS} s of clip)")));
    }
    let rate = crate::settings::timebase_rate(&s.prefs.media.indeterminate_timebase);
    let fps = rate.num as f64 / rate.den.max(1) as f64;
    let n = ((length * fps).round() as usize).clamp(1, 1200);
    let info = src.src.info();
    let side = info.video.as_ref().map_or(1.0, |v| f64::from(v.width.max(v.height)).max(1.0));
    let scale = (CLIP_SIDE / side).min(1.0) as f32;
    let dir = out_path(s, p, &format!("{}-{}-{}", src.name, stamp(src.at), stamp(src.at + length * src.speed)))?;
    let mut first = None;
    let (mut kept, mut size, mut union): (usize, (u32, u32), Option<[f64; 4]>) = (0, (0, 0), None);
    for i in 0..n {
        let at = src.at + i as f64 / fps * src.speed;
        let (mut rgba, w, h) = frame(&src.src, at, scale)?;
        size = (w, h);
        match cut(&mut rgba, w, h, Some("personFast"), &[]) {
            Ok((_, _, b, _)) => {
                kept += 1;
                union = Some(union.map_or(b, |u| {
                    let (x0, y0) = (u[0].min(b[0]), u[1].min(b[1]));
                    [x0, y0, ((u[0] + u[2]).max(b[0] + b[2]) - x0).min(1.0 - x0), ((u[1] + u[3]).max(b[1] + b[3]) - y0).min(1.0 - y0)].map(r3)
                }));
            }
            // no person in this frame: it stays fully clear
            Err(_) => rgba.chunks_exact_mut(4).for_each(|px| px[3] = 0),
        }
        let path = dir.join(format!("cutout_{i:05}.png"));
        write_png(&path, rgba, w, h)?;
        first.get_or_insert(path);
    }
    if kept == 0 {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(bad(CMD, "no person in that span: try another span, or cut out one frame with subject=\"foreground\""));
    }
    let mut v = json!({"path": dir.to_string_lossy(), "frames": n, "fps": r3(fps), "size": [size.0, size.1], "subject": "person",
        "box": union, "framesWithPerson": kept, "note": "PNG sequence with alpha, frame size; frames with no person are clear"});
    if import && let Some(first) = first {
        let r = s.execute("file.import", json!({"paths": [first.to_string_lossy()], "imageSequence": true}))?;
        v["item"] = r["items"].get(0).cloned().unwrap_or(Value::Null);
    }
    Ok(v)
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "Cut Out Subject",
        menu: &[],
        shortcut: None,
        params: r#"{"path":str?|"item":id?|"clip":id? (one source; default the selected footage clip, else the one under the playhead),"seconds":s? (the frame: media seconds for path/item, timeline seconds for clip; default 0 / the playhead),"end":s? (a short clip from seconds to end, at most 20 s: people only, a PNG sequence),"subject":"person"|"foreground"? (person: people only, leaves desks/mics/laptops out; foreground: every separate thing, numbered in `things`; default person when one is in the frame),"keep":[n]? (foreground: these things only),"out":path? (.png, or a folder for a clip; default cutouts/ next to the saved project),"crop":bool?=true (a still: cropped to the subject; false = frame size),"pad":px?=0 (room around the crop),"import":bool?=true} -> {path, item?, size, frame?, at?:[x,y] px of the crop in the frame, subject, box:[x,y,w,h] shares, coverage, things?, frames?}. Apple Vision on this Mac (built in, nothing downloaded); other systems: not available"#,
        enabled: always,
        run,
        journal: true,
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_of_a_mask() {
        let (w, h) = (10u32, 4u32);
        let mut a = vec![0u8; 40];
        for y in 1..3 {
            for x in 2..6 {
                a[y * 10 + x] = 255;
            }
        }
        let (cover, b) = bounds(&a, w, h);
        assert!((cover - 0.2).abs() < 1e-9);
        assert_eq!(b, Some([0.2, 0.25, 0.4, 0.5]));
        assert_eq!(bounds(&[0u8; 40], w, h), (0.0, None));
    }

    /// bench episode 12.4 s: the host's mask also held another guest's hand at the frame edge; small separate pieces go.
    #[test]
    fn small_separate_pieces_are_dropped() {
        let (w, h) = (100usize, 50usize);
        let mut a = vec![0u8; w * h];
        let mut fill = |x0: usize, x1: usize, y0: usize, y1: usize, v: u8| {
            for y in y0..y1 {
                for x in x0..x1 {
                    a[y * w + x] = v;
                }
            }
        };
        fill(10, 50, 5, 50, 255); // the host
        fill(90, 98, 30, 36, 255); // a hand, 48 px vs 1800
        fill(60, 80, 10, 50, 255); // a second person, 800 px: kept
        assert_eq!(drop_small_pieces(&mut a, w, h, None), 1);
        assert_eq!(a[33 * w + 94], 0, "the hand is gone");
        assert_eq!(a[20 * w + 30], 255);
        assert_eq!(a[20 * w + 70], 255, "a big second piece stays");
        assert_eq!(drop_small_pieces(&mut [0u8; 10], 5, 2, None), 0);
    }

    /// bench episode 12.5 s: the host's forearm on the desk is cut off from his body by the mic and bottle; the foreground
    /// thing holding him covers it, so it stays, while a piece outside that thing (the TV picture) goes.
    #[test]
    fn an_arm_the_holder_covers_stays() {
        let (w, h) = (100usize, 50usize);
        let mut a = vec![0u8; w * h];
        let mut hold = vec![0u8; w * h];
        let fill = |m: &mut Vec<u8>, x0: usize, x1: usize, y0: usize, y1: usize| {
            for y in y0..y1 {
                for x in x0..x1 {
                    m[y * w + x] = 255;
                }
            }
        };
        fill(&mut a, 10, 50, 5, 50); // the host, 1800 px
        fill(&mut a, 60, 70, 40, 45); // his forearm past the mic, 50 px (under 15%)
        fill(&mut a, 80, 95, 0, 4); // the TV picture, 60 px
        fill(&mut hold, 10, 50, 5, 50); // the host,
        fill(&mut hold, 50, 60, 40, 45); // the mic between,
        fill(&mut hold, 60, 70, 40, 45); // and his forearm (Apple's lift follows the arm's own outline)
        let mut b = a.clone();
        assert_eq!(drop_small_pieces(&mut b, w, h, Some(&hold)), 1);
        assert_eq!(b[42 * w + 65], 255, "the forearm stays");
        assert_eq!(b[2 * w + 85], 0, "the TV picture goes");
        assert_eq!(drop_small_pieces(&mut a, w, h, None), 2, "without a holder both go");
    }

    /// V5 (bench episode 24.0 s): an arm sliced between the mic above and the laptop below comes back as a ragged sliver; a
    /// piece walled in by the desk things is not rescued, and the cut-out falls back to the plain person mask.
    #[test]
    fn a_sliver_walled_in_by_desk_things_is_not_rescued() {
        let (w, h) = (100usize, 50usize);
        let mut a = vec![0u8; w * h];
        let mut hold = vec![0u8; w * h];
        let fill = |m: &mut Vec<u8>, x0: usize, x1: usize, y0: usize, y1: usize| {
            for y in y0..y1 {
                for x in x0..x1 {
                    m[y * w + x] = 255;
                }
            }
        };
        fill(&mut a, 10, 50, 5, 50); // the host
        fill(&mut a, 60, 70, 40, 44); // a sliver of arm, 40 px
        fill(&mut a, 75, 85, 30, 35); // a hand past it, 50 px, natural edges
        fill(&mut hold, 10, 90, 5, 50); // mic above, laptop below: the holder walls the sliver in
        assert_eq!(drop_small_pieces(&mut a, w, h, Some(&hold)), 2, "no rescue at all: the plain person mask");
        assert_eq!(a[42 * w + 65], 0);
        assert_eq!(a[32 * w + 80], 0);
        assert_eq!(a[20 * w + 30], 255);
    }

    #[test]
    fn a_soft_mask_is_firmed_and_feathered() {
        let mut a = vec![0u8, 40, 64, 100, 128, 160, 192, 230, 255];
        firm(&mut a);
        assert_eq!(a[0], 0);
        assert_eq!(a[2], 0, "a ghost under a quarter goes");
        assert!(a[3] < 100 && a[5] > 160, "unsure values move away from the middle: {a:?}");
        assert!((126..=130).contains(&a[4]));
        assert_eq!(a[6], 255);
        assert_eq!(a[8], 255);
        // a hard vertical edge becomes a short ramp; far from it nothing changes
        let (w, h) = (40usize, 4usize);
        let mut m: Vec<u8> = (0..w * h).map(|i| if i % w < 20 { 255 } else { 0 }).collect();
        feather(&mut m, w, h);
        let row: Vec<u8> = m[w..2 * w].to_vec();
        assert_eq!(row[10], 255);
        assert_eq!(row[30], 0);
        assert!(row[19] > 128 && row[19] < 255 && row[20] > 0 && row[20] < 128, "a ramp across the edge: {row:?}");
    }

    #[test]
    fn a_still_is_cropped_to_what_shows() {
        let (w, h) = (8u32, 6u32);
        let mut rgba = vec![0u8; 8 * 6 * 4];
        for (x, y) in [(2usize, 1usize), (5, 3)] {
            rgba[(y * 8 + x) * 4..(y * 8 + x) * 4 + 4].copy_from_slice(&[9, 9, 9, 255]);
        }
        assert_eq!(crop_box(&rgba, w, h, 0), [2, 1, 4, 3]);
        assert_eq!(crop_box(&rgba, w, h, 1), [1, 0, 6, 5]);
        assert_eq!(crop_box(&rgba, w, h, 9), [0, 0, 8, 6]);
        assert_eq!(crop_box(&[0u8; 8 * 6 * 4], w, h, 0), [0, 0, 8, 6]);
        let c = crop(&rgba, w, [2, 1, 4, 3]);
        assert_eq!(c.len(), 4 * 3 * 4);
        assert_eq!(&c[0..4], &[9, 9, 9, 255]);
        assert_eq!(&c[(2 * 4 + 3) * 4..(2 * 4 + 3) * 4 + 4], &[9, 9, 9, 255]);
    }
}

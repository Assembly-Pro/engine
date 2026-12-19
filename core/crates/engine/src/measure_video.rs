//! Plain-math picture measures on small grey frames (no models), for `media.motion` and
//! `media.quality` ([`crate::measure`]):
//!
//! - [`motion`]: how two frames a moment apart differ. Block matching (coarse to fine) gives each
//!   textured block's shift; the median shift is the camera's move, the share of blocks that agree
//!   says whether it really is the camera. After taking the camera's move out, the pixels that still
//!   changed are the subject's motion, also counted per cell of a 16x16 grid (where on screen).
//! - [`sharpness`]: detail at full size against detail at half size (mean |Laplacian| ratio): a
//!   soft frame (out of focus, motion blur) has little more detail at full size than at half size.
//! - [`exposure`]: mean level and the share of crushed (near black) and blown (near white) pixels.

/// A grey (luma) picture, full range 0-255.
#[derive(Clone, Debug, Default)]
pub struct Luma {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

/// Grid cells per side for "where on screen".
pub const GRID: usize = 16;
/// A pixel changed when it differs by more than this from every pixel within 1 px of where the
/// camera's move puts it.
const CHANGED: u8 = 14;

impl Luma {
    /// Area-average `src` (`sw` x `sh` grey, limited range when `limited`) down to `tw` wide.
    pub fn from_plane(src: &[u8], sw: usize, sh: usize, tw: usize, limited: bool) -> Option<Luma> {
        if sw == 0 || sh == 0 || src.len() < sw * sh {
            return None;
        }
        let tw = tw.clamp(8, sw.max(8));
        let th = ((sh as f64 * tw as f64 / sw as f64).round() as usize).max(8);
        let mut acc = vec![0u32; tw * th];
        let mut cnt = vec![0u32; tw * th];
        // sample every source row/column at most 4x the target density (fast on 4K planes)
        let ystep = (sh / (th * 4)).max(1);
        let xstep = (sw / (tw * 4)).max(1);
        for y in (0..sh).step_by(ystep) {
            let ty = (y * th / sh).min(th - 1);
            let row = &src[y * sw..(y + 1) * sw];
            for x in (0..sw).step_by(xstep) {
                let tx = (x * tw / sw).min(tw - 1);
                acc[ty * tw + tx] += u32::from(row[x]);
                cnt[ty * tw + tx] += 1;
            }
        }
        let px = acc
            .iter()
            .zip(&cnt)
            .map(|(a, c)| {
                let v = if *c == 0 { 0 } else { a / c };
                if limited { ((v.saturating_sub(16)) * 255 / 219).min(255) as u8 } else { v.min(255) as u8 }
            })
            .collect();
        Some(Luma { w: tw, h: th, px })
    }

    /// Half size (2x2 average).
    pub fn half(&self) -> Luma {
        let (w, h) = ((self.w / 2).max(1), (self.h / 2).max(1));
        let mut px = vec![0u8; w * h];
        for y in 0..h {
            for x in 0..w {
                let g = |dx: usize, dy: usize| u32::from(self.get((2 * x + dx).min(self.w.saturating_sub(1)), (2 * y + dy).min(self.h.saturating_sub(1))));
                px[y * w + x] = ((g(0, 0) + g(1, 0) + g(0, 1) + g(1, 1) + 2) / 4) as u8;
            }
        }
        Luma { w, h, px }
    }

    pub fn get(&self, x: usize, y: usize) -> u8 {
        self.px.get(y * self.w + x).copied().unwrap_or(0)
    }

    /// Same size as `tw` wide (area average); used to make the small motion frame from the quality frame.
    pub fn resized(&self, tw: usize) -> Luma {
        Luma::from_plane(&self.px, self.w, self.h, tw, false).unwrap_or_default()
    }
}

/// How the picture moved between two frames.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Motion {
    /// The camera's move (median block shift), in pixels of the frame given.
    pub dx: f32,
    pub dy: f32,
    /// Share of textured blocks moving with that shift (0-1); low = no one camera move.
    pub agree: f32,
    /// Share of pixels that changed after the camera's move is taken out (0-1): the subject's motion.
    pub changed: f32,
    /// Share of changed pixels per grid cell, row-major ([`GRID`] x [`GRID`]).
    pub cells: Vec<f32>,
}

fn sad(a: &Luma, b: &Luma, ax: usize, ay: usize, bx: i64, by: i64, bs: usize) -> Option<u32> {
    if bx < 0 || by < 0 || bx as usize + bs > b.w || by as usize + bs > b.h || ax + bs > a.w || ay + bs > a.h {
        return None;
    }
    let (bx, by) = (bx as usize, by as usize);
    let mut s = 0u32;
    for y in 0..bs {
        let ra = &a.px[(ay + y) * a.w + ax..(ay + y) * a.w + ax + bs];
        let rb = &b.px[(by + y) * b.w + bx..(by + y) * b.w + bx + bs];
        for (p, q) in ra.iter().zip(rb) {
            s += u32::from(p.abs_diff(*q));
        }
    }
    Some(s)
}

/// Best shift of `cur`'s block at (x, y) found in `prev`, within `r` of (cx, cy).
fn best_shift(prev: &Luma, cur: &Luma, x: usize, y: usize, bs: usize, cx: i64, cy: i64, r: i64) -> Option<(i64, i64)> {
    let mut best: Option<(u32, i64, i64)> = None;
    for dy in cy - r..=cy + r {
        for dx in cx - r..=cx + r {
            if let Some(v) = sad(cur, prev, x, y, x as i64 - dx, y as i64 - dy, bs) {
                // ties prefer the smaller move (flat areas do not invent motion)
                let better = best.is_none_or(|(b, bx, by)| v < b || (v == b && dx.abs() + dy.abs() < bx.abs() + by.abs()));
                if better {
                    best = Some((v, dx, dy));
                }
            }
        }
    }
    best.map(|(_, dx, dy)| (dx, dy))
}

fn variance(l: &Luma, x: usize, y: usize, bs: usize) -> f32 {
    let mut s = 0f32;
    let mut s2 = 0f32;
    for yy in y..y + bs {
        for xx in x..x + bs {
            let v = f32::from(l.get(xx, yy));
            s += v;
            s2 += v * v;
        }
    }
    let n = (bs * bs) as f32;
    (s2 / n - (s / n).powi(2)).max(0.0)
}

fn median(v: &mut [f32]) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f32::total_cmp);
    v[v.len() / 2]
}

/// The motion from `prev` to `cur` (same size, about 160 px wide).
pub fn motion(prev: &Luma, cur: &Luma) -> Motion {
    if prev.w != cur.w || prev.h != cur.h || cur.w < 32 || cur.h < 32 {
        return Motion::default();
    }
    let (ph, ch) = (prev.half(), cur.half());
    let bs = 16usize;
    let (mut vx, mut vy) = (Vec::new(), Vec::new());
    let mut y = bs / 2;
    while y + bs + bs / 2 <= cur.h {
        let mut x = bs / 2;
        while x + bs + bs / 2 <= cur.w {
            if variance(cur, x, y, bs) > 25.0 {
                // coarse: half size, ±6 px (= ±12 here); fine: ±1 px around it
                let coarse = best_shift(&ph, &ch, x / 2, y / 2, bs / 2, 0, 0, 6).unwrap_or((0, 0));
                if let Some((dx, dy)) = best_shift(prev, cur, x, y, bs, coarse.0 * 2, coarse.1 * 2, 1) {
                    vx.push(dx as f32);
                    vy.push(dy as f32);
                }
            }
            x += bs;
        }
        y += bs;
    }
    let n = vx.len();
    let (dx, dy) = if n >= 4 { (median(&mut vx.clone()), median(&mut vy.clone())) } else { (0.0, 0.0) };
    let agree = if n == 0 { 0.0 } else { vx.iter().zip(&vy).filter(|(a, b)| (**a - dx).abs() <= 1.5 && (**b - dy).abs() <= 1.5).count() as f32 / n as f32 };
    // what still changed once the camera's move is taken out (a 4% border is left out)
    let (sx, sy) = (dx.round() as i64, dy.round() as i64);
    let bx = (cur.w / 25).max(1) as i64;
    let by = (cur.h / 25).max(1) as i64;
    let mut cells = vec![0f32; GRID * GRID];
    let mut area = vec![0f32; GRID * GRID];
    let (mut changed, mut total) = (0u32, 0u32);
    for y in by..cur.h as i64 - by {
        let py = y - sy;
        if py < 0 || py >= prev.h as i64 {
            continue;
        }
        let gy = (y as usize * GRID / cur.h).min(GRID - 1);
        for x in bx..cur.w as i64 - bx {
            let px = x - sx;
            if px < 0 || px >= prev.w as i64 {
                continue;
            }
            let gx = (x as usize * GRID / cur.w).min(GRID - 1);
            total += 1;
            area[gy * GRID + gx] += 1.0;
            // changed only when no pixel within 1 px of the matched spot is close: a hand-held camera's
            // sub-pixel shake, roll and rolling shutter are not the subject moving
            let c = cur.get(x as usize, y as usize);
            let near = (-1..=1).any(|oy| {
                (-1..=1).any(|ox| {
                    let (qx, qy) = (px + ox, py + oy);
                    qx >= 0 && qy >= 0 && (qx as usize) < prev.w && (qy as usize) < prev.h && c.abs_diff(prev.get(qx as usize, qy as usize)) <= CHANGED
                })
            });
            if !near {
                changed += 1;
                cells[gy * GRID + gx] += 1.0;
            }
        }
    }
    for (c, a) in cells.iter_mut().zip(&area) {
        *c = if *a > 0.0 { *c / a } else { 0.0 };
    }
    Motion { dx, dy, agree, changed: if total == 0 { 0.0 } else { changed as f32 / total as f32 }, cells }
}

fn laplacian(l: &Luma) -> f32 {
    if l.w < 3 || l.h < 3 {
        return 0.0;
    }
    let mut s = 0u64;
    for y in 1..l.h - 1 {
        for x in 1..l.w - 1 {
            let c = 4 * i32::from(l.get(x, y));
            let v = c - i32::from(l.get(x - 1, y)) - i32::from(l.get(x + 1, y)) - i32::from(l.get(x, y - 1)) - i32::from(l.get(x, y + 1));
            s += v.unsigned_abs() as u64;
        }
    }
    s as f32 / ((l.w - 2) * (l.h - 2)) as f32
}

/// (detail, detail ratio) at half and quarter size of a ~480 px frame: mean |Laplacian| at 240 px
/// against 120 px. About 0.55-0.65 on sharp footage, under ~0.45 when the frame is soft (the finest
/// scale is left out: sensor noise and compression keep it busy even in a blurred frame). None when
/// the frame is too flat to judge.
pub fn sharpness(l: &Luma) -> Option<(f32, f32)> {
    let h = l.half();
    let fine = laplacian(&h);
    let coarse = laplacian(&h.half());
    (coarse >= 1.5).then(|| (fine, fine / coarse))
}

/// (mean level 0-255, share of crushed pixels, share of blown pixels).
pub fn exposure(l: &Luma) -> (f32, f32, f32) {
    let n = l.px.len().max(1) as f32;
    let (mut sum, mut lo, mut hi) = (0u64, 0u32, 0u32);
    for v in &l.px {
        sum += u64::from(*v);
        lo += u32::from(*v <= 16);
        hi += u32::from(*v >= 250);
    }
    (sum as f32 / n, lo as f32 / n, hi as f32 / n)
}

/// Bounding box [x, y, w, h] (fractions of the frame) of the grid cells whose share of all the
/// change is at least a quarter of the busiest cell's. None when nothing changed.
pub fn activity_box(cells: &[f32]) -> Option<[f32; 4]> {
    let top = cells.iter().copied().fold(0f32, f32::max);
    if top <= 0.0 {
        return None;
    }
    let (mut x0, mut y0, mut x1, mut y1) = (GRID, GRID, 0, 0);
    for (i, c) in cells.iter().enumerate() {
        if *c >= 0.25 * top {
            let (x, y) = (i % GRID, i / GRID);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x + 1);
            y1 = y1.max(y + 1);
        }
    }
    let g = GRID as f32;
    Some([x0 as f32 / g, y0 as f32 / g, (x1 - x0) as f32 / g, (y1 - y0) as f32 / g])
}

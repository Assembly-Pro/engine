//! The look stays consistent (2026-12-07): a measurement after a build, never a look. The grade stays the agent's own
//! code; this only says when two sources the edit cuts between come out clearly different, and how much grain the
//! finished picture carries.
//!
//! ```text
//! warn: 0:05 look: "Lecture_2-cam-a…" 0.8 stop brighter, warmer than "ep 140 wide…" -> match with color.applyMatch
//! look: grain 0.6% coarse (heavy for 1080p)
//! ```
//!
//! A few program frames are rendered small (long side [`VIEW`] px, about what a viewer sees of a 1080p frame on a laptop
//! or phone), the middle of the longest shots of each source. Per frame: exposure (mean linear light, in stops),
//! contrast (5-95 % luma spread), saturation, white balance (red-blue and green-magenta of the midtones) and grain (noise
//! in the flattest blocks, Immerkær's estimator). A source's look is the median of its frames. Grain is what the
//! finished frame carries that the same frame without the agent's layers can't explain ([`grain_added`]): pages and
//! noise effects off, footage keyed, moved and graded the same. Silent when fine.

use assembly_render::RenderOptions;
use assembly_time::Tick;

use crate::Session;

/// Long side of the measured frame, px.
const VIEW: f32 = 480.0;
/// Most frames measured per source, and most sources compared.
const PER_SOURCE: usize = 3;
const SOURCES: usize = 4;
/// Clear differences between two sources (below these a cut between them reads as the same look).
const STOPS: f32 = 0.6;
const WARM: f32 = 0.05;
const TINT: f32 = 0.04;
/// The same over the whole frame (a background that stayed green, a cast over everything): larger, since the frame
/// holds more than the person.
const WARM_FRAME: f32 = 0.08;
const TINT_FRAME: f32 = 0.06;
const SAT_RATIO: f32 = 1.4;
const CONTRAST: f32 = 0.15;
/// Grain scale (% of full range at the viewing size), calibrated on the 12-07 intro benchmark (see the lane's
/// RESULTS.md): below `LIGHT` nothing is said. Coarse grain (clumps of several pixels, e.g. a small noise picture
/// stretched over the frame) reads much heavier than fine grain of the same amount: the benchmark's "too grainy"
/// side measured 0.3-0.6 % coarse, Claude alone's fine-looking grain 0.5 % fine.
const LIGHT: f32 = 0.15;
const MEDIUM: f32 = 0.45;
const HEAVY: f32 = 0.9;
const HEAVY_COARSE: f32 = 0.25;
/// Coarse: the grain at the viewing size is this many times what shows at twice that size (fine grain averages away
/// when the frame gets smaller, coarse grain does not).
const COARSE: f32 = 1.4;
/// Effects that add grain: switched off in the reference frame, so their grain counts.
const GRAIN_FX: [&str; 3] = ["noise", "noise_legacy", "vr_fractal_noise"];

/// One frame's look. `warm` / `tint` are fractions of full range (+ = warmer / greener), over the whole frame. With a
/// person in the frame (`skin`), exposure is read on the skin (so framing, a close-up vs a wide, does not count) and
/// the skin's own colour is kept too (`skin_warm`, `skin_tint`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub skin: bool,
    pub stops: f32,
    pub contrast: f32,
    pub sat: f32,
    pub warm: f32,
    pub tint: f32,
    pub skin_warm: f32,
    pub skin_tint: f32,
    /// Grain, % of full range (sigma of the noise in the flattest blocks).
    pub grain: f32,
}

fn luma(p: &[u8; 4]) -> f32 {
    0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32
}

fn lin(c: u8) -> f32 {
    let c = c as f32 / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn median(v: &mut [f32]) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f32::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

fn percentile(v: &mut [f32], p: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f32::total_cmp);
    v.get(((v.len() - 1) as f32 * p).round() as usize).copied().unwrap_or(0.0)
}

/// Noise sigma of an sRGB frame (RGBA8), % of full range: Immerkær's |Laplacian| estimate per 8x8 block, the 25th
/// percentile of the blocks that are neither black (bars, dips) nor clipped, so picture detail does not count.
pub fn grain_of(rgba: &[u8], w: usize, h: usize) -> f32 {
    if w < 3 || h < 3 || rgba.len() < w * h * 4 {
        return 0.0;
    }
    let y: Vec<f32> = rgba.as_chunks::<4>().0.iter().map(luma).collect();
    const BS: usize = 8;
    let (bw, bh) = ((w - 2) / BS, (h - 2) / BS);
    let mut blocks = Vec::with_capacity(bw * bh);
    for by in 0..bh {
        for bx in 0..bw {
            let (mut sum, mut mean) = (0.0f32, 0.0f32);
            for j in 0..BS {
                for i in 0..BS {
                    let (cx, cy) = (1 + bx * BS + i, 1 + by * BS + j);
                    let at = |dx: isize, dy: isize| y.get((cy as isize + dy) as usize * w + (cx as isize + dx) as usize).copied().unwrap_or(0.0);
                    let k =
                        at(-1, -1) - 2.0 * at(0, -1) + at(1, -1) - 2.0 * at(-1, 0) + 4.0 * at(0, 0) - 2.0 * at(1, 0) + at(-1, 1) - 2.0 * at(0, 1) + at(1, 1);
                    sum += k.abs();
                    mean += at(0, 0);
                }
            }
            let n = (BS * BS) as f32;
            mean /= n;
            if mean > 2.0 && mean < 235.0 {
                blocks.push(sum / n);
            }
        }
    }
    if blocks.len() < 8 {
        return 0.0;
    }
    percentile(&mut blocks, 0.25) * (std::f32::consts::PI / 2.0).sqrt() / 6.0 / 255.0 * 100.0
}

/// Grain a finished frame (`fin`) carries over `refr`, the same frame without the agent's layers (RGBA8, same size), %
/// of full range. Per 8x8 block: the |Laplacian| of `fin` that `refr`'s can't explain, fitted with one gain per block
/// (so a grade, a vignette or a fade over the footage is not grain, and picture detail, in both, cancels); then the
/// 25th percentile of the blocks that are neither black nor clipped. `None` when under a tenth of the frame is
/// measurable (a title on black).
pub fn grain_added(fin: &[u8], refr: &[u8], w: usize, h: usize) -> Option<f32> {
    if w < 3 || h < 3 || fin.len() < w * h * 4 || refr.len() < w * h * 4 {
        return None;
    }
    let yf: Vec<f32> = fin.as_chunks::<4>().0.iter().map(luma).collect();
    let yr: Vec<f32> = refr.as_chunks::<4>().0.iter().map(luma).collect();
    let lap = |y: &[f32], cx: usize, cy: usize| {
        let at = |dx: isize, dy: isize| y.get((cy as isize + dy) as usize * w + (cx as isize + dx) as usize).copied().unwrap_or(0.0);
        at(-1, -1) - 2.0 * at(0, -1) + at(1, -1) - 2.0 * at(-1, 0) + 4.0 * at(0, 0) - 2.0 * at(1, 0) + at(-1, 1) - 2.0 * at(0, 1) + at(1, 1)
    };
    const BS: usize = 8;
    let (bw, bh) = ((w - 2) / BS, (h - 2) / BS);
    let mut blocks = Vec::with_capacity(bw * bh);
    let (mut lf, mut lr) = ([0f32; BS * BS], [0f32; BS * BS]);
    for by in 0..bh {
        for bx in 0..bw {
            let (mut fr, mut rr, mut mean) = (0f32, 0f32, 0f32);
            for j in 0..BS {
                for i in 0..BS {
                    let (cx, cy) = (1 + bx * BS + i, 1 + by * BS + j);
                    let (f, r) = (lap(&yf, cx, cy), lap(&yr, cx, cy));
                    lf[j * BS + i] = f;
                    lr[j * BS + i] = r;
                    fr += f * r;
                    rr += r * r;
                    mean += yf.get(cy * w + cx).copied().unwrap_or(0.0);
                }
            }
            mean /= (BS * BS) as f32;
            if mean > 2.0 && mean < 235.0 {
                let gain = if rr > 1e-6 { (fr / rr).max(0.0) } else { 0.0 };
                blocks.push(lf.iter().zip(&lr).map(|(f, r)| (f - gain * r).abs()).sum::<f32>() / (BS * BS) as f32);
            }
        }
    }
    if blocks.len() * 10 < bw * bh || blocks.len() < 8 {
        return None;
    }
    Some(percentile(&mut blocks, 0.25) * (std::f32::consts::PI / 2.0).sqrt() / 6.0 / 255.0 * 100.0)
}

/// The look of an sRGB frame (RGBA8); `None` for a black frame (a dip, an empty gap).
pub fn look_of(rgba: &[u8], w: usize, h: usize) -> Option<Look> {
    let px: Vec<&[u8; 4]> = rgba.as_chunks::<4>().0.iter().take(w * h).collect();
    let mut ys: Vec<f32> = px.iter().map(|p| luma(p)).collect();
    if px.is_empty() || ys.iter().sum::<f32>() / (ys.len() as f32) < 3.0 {
        return None;
    }
    // skin: the classic RGB rule (red over green over blue, some colour), loosened for dark grades
    let is_skin = |p: &[u8; 4]| {
        let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
        r > 60 && g > 30 && b > 15 && r > g && g > b && r - g > 10 && r - b > 15
    };
    let skin = px.iter().filter(|p| is_skin(p)).count() * 50 >= px.len();
    let (mut light, mut nl) = (0.0f32, 0usize);
    let (mut sat, mut ns, mut warm, mut tint, mut nm) = (0.0f32, 0usize, 0.0f32, 0.0f32, 0usize);
    let (mut skin_warm, mut skin_tint, mut nk) = (0.0f32, 0.0f32, 0usize);
    for (p, y) in px.iter().zip(&ys) {
        let (r, g, b) = (p[0] as f32, p[1] as f32, p[2] as f32);
        let on_skin = skin && is_skin(p);
        if on_skin || !skin {
            light += 0.2126 * lin(p[0]) + 0.7152 * lin(p[1]) + 0.0722 * lin(p[2]);
            nl += 1;
        }
        if on_skin {
            skin_warm += r - b;
            skin_tint += g - (r + b) / 2.0;
            nk += 1;
        }
        let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
        if mx > 25.0 {
            sat += (mx - mn) / mx;
            ns += 1;
        }
        if (30.0..230.0).contains(y) {
            warm += r - b;
            tint += g - (r + b) / 2.0;
            nm += 1;
        }
    }
    let contrast = (percentile(&mut ys, 0.95) - percentile(&mut ys, 0.05)) / 255.0;
    Some(Look {
        skin,
        stops: (light / nl.max(1) as f32).max(1e-4).log2(),
        contrast,
        sat: sat / ns.max(1) as f32,
        warm: warm / nm.max(1) as f32 / 255.0,
        tint: tint / nm.max(1) as f32 / 255.0,
        skin_warm: skin_warm / nk.max(1) as f32 / 255.0,
        skin_tint: skin_tint / nk.max(1) as f32 / 255.0,
        grain: grain_of(rgba, w, h),
    })
}

/// How `b` differs from `a`, in plain words; empty when the two read as one look.
pub fn differs(a: &Look, b: &Look) -> Vec<String> {
    let mut out = Vec::new();
    let dc = b.contrast - a.contrast;
    let contrast = (dc.abs() >= CONTRAST).then(|| (if dc > 0.0 { "more contrast" } else { "flatter" }).to_string());
    // a person against no person (an interview and its B-roll): only contrast compares
    if a.skin != b.skin {
        return contrast.into_iter().collect();
    }
    let ds = b.stops - a.stops;
    if ds.abs() >= STOPS {
        out.push(format!("{:.1} stop {}", ds.abs(), if ds > 0.0 { "brighter" } else { "darker" }));
    }
    // colour: the skin's (when there is one) or the whole frame's, whichever moved clearly
    let pick = |skin: f32, frame: f32, ks: f32, kf: f32| {
        if a.skin && skin.abs() >= ks { Some(skin) } else { (frame.abs() >= kf).then_some(frame) }
    };
    if let Some(dw) = pick(b.skin_warm - a.skin_warm, b.warm - a.warm, WARM, WARM_FRAME) {
        out.push((if dw > 0.0 { "warmer" } else { "cooler" }).into());
    }
    if let Some(dt) = pick(b.skin_tint - a.skin_tint, b.tint - a.tint, TINT, TINT_FRAME) {
        out.push((if dt > 0.0 { "greener" } else { "more magenta" }).into());
    }
    let (hi, lo) = (a.sat.max(b.sat), a.sat.min(b.sat));
    if hi - lo >= 0.05 && hi >= lo * SAT_RATIO {
        out.push((if b.sat > a.sat { "more saturated" } else { "less saturated" }).into());
    }
    out.extend(contrast);
    out
}

/// Half size (2x2 box average) of an RGBA8 frame.
pub fn half(rgba: &[u8], w: usize, h: usize) -> (Vec<u8>, usize, usize) {
    let (hw, hh) = (w / 2, h / 2);
    let mut out = Vec::with_capacity(hw * hh * 4);
    let at = |x: usize, y: usize, c: usize| rgba.get((y * w + x) * 4 + c).copied().unwrap_or(0) as u32;
    for y in 0..hh {
        for x in 0..hw {
            for c in 0..4 {
                out.push(((at(2 * x, 2 * y, c) + at(2 * x + 1, 2 * y, c) + at(2 * x, 2 * y + 1, c) + at(2 * x + 1, 2 * y + 1, c) + 2) / 4) as u8);
            }
        }
    }
    (out, hw, hh)
}

/// The grain fact on the plain scale from the grain at the viewing size (`pct`) and at twice that size (`fine`);
/// `None` below light.
pub fn grain_words(pct: f32, fine: f32, height: u32) -> Option<String> {
    let coarse = pct >= fine * COARSE;
    let scale = if pct >= HEAVY || (coarse && pct >= HEAVY_COARSE) {
        "heavy"
    } else if pct >= MEDIUM {
        "medium"
    } else if pct >= LIGHT {
        "light"
    } else {
        return None;
    };
    Some(format!("grain {pct:.1}% {} ({scale} for {height}p)", if coarse { "coarse" } else { "fine" }))
}

/// What the look check found on the open sequence: `warn` items (`(at, "<m:ss> look: ... -> ...")`, for the warn line)
/// and the grain fact.
#[derive(Debug, Default)]
pub struct Report {
    pub warn: Vec<(f64, String)>,
    pub grain: Option<String>,
}

struct Run {
    a: f64,
    b: f64,
    item: assembly_project::ItemId,
    name: String,
}

/// The shots of the open sequence: each span with the top footage clip showing (pages over it don't count), the same
/// source's neighbouring spans joined.
fn runs(s: &Session, q: &assembly_project::Sequence) -> Vec<Run> {
    let mut cuts: Vec<f64> = vec![0.0];
    for c in q.video_tracks.iter().filter(|t| t.enabled).flat_map(|t| t.items.iter()).filter(|c| c.enabled) {
        cuts.push(c.start.seconds());
        cuts.push(c.end().seconds());
    }
    let end = q.duration().seconds();
    cuts.retain(|t| *t >= 0.0 && *t < end);
    cuts.sort_by(f64::total_cmp);
    cuts.dedup_by(|a, b| (*a - *b).abs() < 0.05);
    let mut out: Vec<Run> = Vec::new();
    for (i, a) in cuts.iter().enumerate() {
        let b = cuts.get(i + 1).copied().unwrap_or(end);
        let mid = a + (b - a) / 2.0;
        let top = q.video_tracks.iter().rev().filter(|t| t.enabled).find_map(|t| {
            let c = t.items.iter().find(|c| c.enabled && c.start.seconds() <= mid && mid < c.end().seconds())?;
            crate::readout::footage_name(s, c).map(|n| (c, n))
        });
        let Some((c, name)) = top else { continue };
        match out.last_mut() {
            Some(r) if r.item == c.item && (r.b - a).abs() < 0.05 => r.b = b,
            _ => out.push(Run { a: *a, b, item: c.item, name }),
        }
    }
    out
}

fn short(n: &str) -> String {
    if n.chars().count() > 16 { format!("{}…", n.chars().take(15).collect::<String>()) } else { n.to_string() }
}

/// Measure the open sequence (a few small renders; nothing when there is no footage).
pub fn report(s: &Session) -> Report {
    let mut rep = Report::default();
    let Some(seq) = s.state.active_sequence else { return rep };
    let Some(q) = s.project.sequence(seq) else { return rep };
    let runs = runs(s, q);
    if runs.is_empty() {
        return rep;
    }
    // the sources the edit cuts between, in order of their first cut
    let mut pairs: Vec<(f64, assembly_project::ItemId, assembly_project::ItemId)> = Vec::new();
    for w in runs.windows(2) {
        let [r0, r1] = w else { continue };
        let (x, y) = (r0.item, r1.item);
        // only where the edit cuts from one to the other (black between them is no cut)
        if x != y && (r1.a - r0.b).abs() < 0.05 && !pairs.iter().any(|p| (p.1 == x && p.2 == y) || (p.1 == y && p.2 == x)) {
            pairs.push((r1.a, x, y));
        }
    }
    let mut sources: Vec<assembly_project::ItemId> = Vec::new();
    for p in &pairs {
        for i in [p.1, p.2] {
            if !sources.contains(&i) && sources.len() < SOURCES {
                sources.push(i);
            }
        }
    }
    if sources.is_empty() {
        // one source: grain only
        sources.extend(runs.first().map(|r| r.item));
    }
    // rendered at twice the viewing size: the grain there tells fine from coarse; the look is read at the viewing size
    let scale = (2.0 * VIEW / q.settings.width.max(q.settings.height).max(1) as f32).min(1.0);
    let t0 = std::time::Instant::now();
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let opts = RenderOptions { scale, ..Default::default() };
    // the look is read on the graded footage alone: pages, titles and graphics over it switched off (a global overlay
    // such as a vignette falls on every source alike; a title would skew the one it sits on); grain effects off too,
    // so this frame is also the reference the grain is measured against
    let mut probe = (*s.project).clone();
    if let Some(pq) = probe.sequence_mut(seq) {
        for c in pq.video_tracks.iter_mut().flat_map(|t| t.items.iter_mut()) {
            if crate::readout::footage_name(s, c).is_none() {
                c.enabled = false;
            } else {
                c.effects.retain(|e| !GRAIN_FX.contains(&e.effect.as_str()));
            }
        }
    }
    let mut looks: Vec<(assembly_project::ItemId, Vec<Look>)> = Vec::new();
    let (mut grain, mut fine): (Vec<f32>, Vec<f32>) = (Vec::new(), Vec::new());
    for src in &sources {
        let mut shots: Vec<&Run> = runs.iter().filter(|r| r.item == *src && r.b - r.a >= 0.4).collect();
        shots.sort_by(|x, y| (y.b - y.a).total_cmp(&(x.b - x.a)));
        let mut got = Vec::new();
        for r in shots.into_iter().take(PER_SOURCE) {
            let t = q.settings.frame_rate.snap(Tick::from_seconds_f64(r.a + (r.b - r.a) / 2.0));
            let foot = assembly_render::render_sequence(&probe, seq, t, opts, &provider);
            let refr = foot.over_black_rgba8();
            let (small, sw, sh) = half(&refr, foot.w, foot.h);
            let Some(l) = look_of(&small, sw, sh) else { continue };
            // grain: the finished frame (pages included) against that footage-only frame, at the viewing size and
            // twice it; the first shot of each of the first two sources
            if grain.len() < 2 && (got.is_empty() || sources.len() == 1) {
                let img = assembly_render::render_sequence(&s.project, seq, t, opts, &provider);
                let big = img.over_black_rgba8();
                if (img.w, img.h) == (foot.w, foot.h) {
                    let (sm, w2, h2) = half(&big, img.w, img.h);
                    if let (Some(g), Some(f)) = (grain_added(&sm, &small, w2, h2), grain_added(&big, &refr, img.w, img.h)) {
                        grain.push(g);
                        fine.push(f);
                    }
                }
            }
            got.push(l);
        }
        if !got.is_empty() {
            looks.push((*src, got));
        }
    }
    let typical = |v: &[Look]| {
        let m = |f: fn(&Look) -> f32| median(&mut v.iter().map(f).collect::<Vec<_>>());
        Look {
            skin: v.iter().filter(|l| l.skin).count() * 2 > v.len(),
            skin_warm: m(|l| l.skin_warm),
            skin_tint: m(|l| l.skin_tint),
            stops: m(|l| l.stops),
            contrast: m(|l| l.contrast),
            sat: m(|l| l.sat),
            warm: m(|l| l.warm),
            tint: m(|l| l.tint),
            grain: m(|l| l.grain),
        }
    };
    let name = |i: assembly_project::ItemId| runs.iter().find(|r| r.item == i).map(|r| short(&r.name)).unwrap_or_default();
    // said of the source with less screen time, against the one the edit mostly shows
    let screen = |i: assembly_project::ItemId| runs.iter().filter(|r| r.item == i).map(|r| r.b - r.a).sum::<f64>();
    for (at, x, y) in &pairs {
        let (x, y) = if screen(*y) > screen(*x) { (y, x) } else { (x, y) };
        let (Some(a), Some(b)) = (looks.iter().find(|l| l.0 == *x), looks.iter().find(|l| l.0 == *y)) else { continue };
        let d = differs(&typical(&a.1), &typical(&b.1));
        if !d.is_empty() {
            crate::warn::push_warn(
                &mut rep.warn,
                *at,
                &format!("look: \"{}\" {} than \"{}\"", name(*y), d.join(", "), name(*x)),
                "match with color.applyMatch",
            );
        }
    }
    if std::env::var_os("ASSEMBLY_LOOK_DEBUG").is_some() {
        for (i, l) in &looks {
            eprintln!("look-debug {} {:?} grain-added {grain:?} fine {fine:?} in {:.2}s", name(*i), typical(l), t0.elapsed().as_secs_f64());
        }
    }
    rep.grain = grain_words(median(&mut grain), median(&mut fine), q.settings.height);
    rep
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A flat grey frame with uniform noise of +-`amp` code values (a small LCG, so the test is repeatable).
    fn frame(w: usize, h: usize, rgb: [f32; 3], amp: f32) -> Vec<u8> {
        let mut seed = 12345u32;
        let mut out = Vec::with_capacity(w * h * 4);
        for _ in 0..w * h {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let n = ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 2.0 * amp;
            for c in rgb {
                out.push((c + n).clamp(0.0, 255.0) as u8);
            }
            out.push(255);
        }
        out
    }

    #[test]
    fn grain_reads_the_noise_not_the_picture() {
        let clean = grain_of(&frame(480, 270, [60.0, 60.0, 60.0], 0.0), 480, 270);
        // uniform +-6 has sigma 3.46 code values = 1.36 % of full range
        let noisy = grain_of(&frame(480, 270, [60.0, 60.0, 60.0], 6.0), 480, 270);
        assert!(clean < 0.05, "clean {clean}");
        assert!((noisy - 1.36).abs() < 0.3, "noisy {noisy}");
        assert_eq!(grain_words(noisy, noisy, 1080).as_deref(), Some(&*format!("grain {noisy:.1}% fine (heavy for 1080p)")));
        // the same amount, coarse, reads heavier; fine, it is medium
        assert_eq!(grain_words(0.3, 0.1, 1080).as_deref(), Some("grain 0.3% coarse (heavy for 1080p)"));
        assert_eq!(grain_words(0.5, 0.55, 1080).as_deref(), Some("grain 0.5% fine (medium for 1080p)"));
        assert_eq!(grain_words(0.1, 0.1, 1080), None);
        // per-pixel noise averages away at half size; noise in 2x2 clumps does not
        let (h, _, _) = half(&frame(480, 270, [60.0, 60.0, 60.0], 6.0), 480, 270);
        assert!(grain_of(&h, 240, 135) < noisy * 0.7);
        // black (bars, a dip) is not measured
        assert_eq!(grain_of(&frame(480, 270, [0.0, 0.0, 0.0], 0.0), 480, 270), 0.0);
    }

    #[test]
    fn grain_added_is_what_the_footage_alone_cannot_explain() {
        // a detailed picture (a fine checker of skin tones), the same picture with grain over it, and darkened by a
        // vignette-like overlay
        let pic: Vec<u8> = (0..240 * 135).flat_map(|i| if (i % 240 + i / 240) % 3 == 0 { [170u8, 120, 95, 255] } else { [120, 80, 60, 255] }).collect();
        let noise = frame(240, 135, [0.0, 0.0, 0.0], 6.0);
        let grainy: Vec<u8> = pic.iter().zip(&noise).enumerate().map(|(i, (p, n))| if i % 4 == 3 { 255 } else { p.saturating_add(*n) }).collect();
        let darker: Vec<u8> = pic.iter().enumerate().map(|(i, p)| if i % 4 == 3 { 255 } else { p / 2 }).collect();
        // detail alone reads as heavy grain on the old measure; against the footage-only frame it is nothing
        assert!(grain_of(&pic, 240, 135) > 1.0);
        assert!(grain_added(&pic, &pic, 240, 135).unwrap() < 0.05);
        assert!(grain_added(&darker, &pic, 240, 135).unwrap() < 0.1, "{:?}", grain_added(&darker, &pic, 240, 135));
        let g = grain_added(&grainy, &pic, 240, 135).unwrap();
        assert!(g > 0.4, "{g}");
        // a title on black is not a frame to measure
        let title: Vec<u8> = (0..240 * 135).flat_map(|i| if i % 240 < 12 { [200u8, 200, 200, 255] } else { [0, 0, 0, 255] }).collect();
        assert_eq!(grain_added(&title, &title, 240, 135), None);
    }

    #[test]
    fn a_brighter_warmer_source_differs_and_the_same_look_does_not() {
        let a = look_of(&frame(160, 90, [90.0, 90.0, 90.0], 2.0), 160, 90).unwrap();
        let same = look_of(&frame(160, 90, [92.0, 90.0, 89.0], 2.0), 160, 90).unwrap();
        assert!(differs(&a, &same).is_empty(), "{:?}", differs(&a, &same));
        let b = look_of(&frame(160, 90, [160.0, 150.0, 135.0], 2.0), 160, 90).unwrap();
        let d = differs(&a, &b);
        assert!(d.first().is_some_and(|x| x.ends_with("stop brighter")), "{d:?}");
        assert!(d.contains(&"warmer".to_string()), "{d:?}");
        assert!(look_of(&frame(160, 90, [0.0, 0.0, 0.0], 0.0), 160, 90).is_none());
    }

    #[test]
    fn a_closer_shot_of_the_same_skin_is_the_same_look() {
        // a person filling 10 % of a dark frame, then 40 %: the whole frame is two stops brighter, the skin is not
        let shot =
            |share: usize| -> Vec<u8> { (0..100 * 100).flat_map(|i| if i % 100 < share { [180u8, 130, 100, 255] } else { [10, 10, 10, 255] }).collect() };
        let (wide, close) = (look_of(&shot(10), 100, 100).unwrap(), look_of(&shot(40), 100, 100).unwrap());
        assert!(wide.skin && close.skin);
        assert!(differs(&wide, &close).is_empty(), "{:?}", differs(&wide, &close));
        // the same person, the green screen left in behind them: greener
        let green: Vec<u8> = (0..100 * 100).flat_map(|i| if i % 100 < 30 { [180u8, 130, 100, 255] } else { [40, 140, 50, 255] }).collect();
        let green = look_of(&green, 100, 100).unwrap();
        assert!(differs(&wide, &green).contains(&"greener".to_string()), "{:?}", differs(&wide, &green));
    }
}

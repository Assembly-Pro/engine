//! Green / blue screen facts and a clean key in one call.
//!
//! * **Facts** ([`measure`], [`green_screen_token`]): a few downscaled frames of a footage file say whether its
//!   background is a green (or blue) screen, its colour, whether it is evenly lit and how much of the room shows past
//!   the screen's edges. `add` and `probe` print it in the file's `source:` line, so an agent knows without looking.
//! * **Guarantee** ([`auto_key`]): `effects.apply effect=chroma_key` on such footage measures the screen colour and
//!   sets the Chroma Key's matte, cleanup and spill numbers for a clean edge (no green haze over the backdrop, no
//!   fringe or spill on hair, skin or clothes, a soft 1 px edge) and crops the room that shows past the screen. The
//!   result is transparent: the backdrop stays the agent's choice. Plain Chroma Key numbers, so the GPU and CPU
//!   renderers draw the same and every value stays editable.
//!
//! Classic colour maths only (no models). Measured once per file per process.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use assembly_media::{FrameRequest, MediaSource};
use assembly_project::{EffectInstance, ItemId, MediaRef, ParamValue};
use assembly_time::Tick;

/// What a footage file's background screen measured.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    /// A blue screen (else green).
    pub blue: bool,
    /// The screen colour (sRGB, the median of its pixels).
    pub key: [u8; 3],
    /// Evenly lit (luma spread across the screen small).
    pub even: bool,
    /// Room showing past the screen's edges, as frame shares to crop: left, top, right (0 = the screen reaches it).
    /// The bottom is never cropped: a desk or the person stands there.
    pub room: [f32; 3],
}

/// Frames read per file, spread over its length.
const FRAMES: usize = 5;
/// Analysis width (pixels): enough for a 0.3 % edge, cheap to decode and scan.
const WIDTH: usize = 320;
/// A pixel is screen when its key channel beats both others by this much (0..1) ...
const EXCESS: f32 = 0.10;
/// ... and a file has a screen when at least this share of its pixels is screen ...
const MIN_SHARE: f32 = 0.20;
/// ... and the screen colour is a saturated key colour (HSV saturation of the median). Real screens measured 0.76-0.86;
/// navy upholstery, denim and a blue sky (bench: 18/33 promo clips, a launch sky) 0.26-0.47.
const MIN_SATURATION: f32 = 0.55;

/// The `source:` token for a screen: `green screen (#2f8a33, even, room left 12% right 3%)`.
pub fn green_screen_token(s: Option<&Screen>) -> Option<String> {
    let s = s?;
    let mut parts = vec![format!("#{:02x}{:02x}{:02x}", s.key[0], s.key[1], s.key[2]), if s.even { "even" } else { "uneven" }.to_string()];
    let room: Vec<String> =
        ["left", "top", "right"].iter().zip(s.room).filter(|(_, v)| *v > 0.0).map(|(side, v)| format!("{side} {}%", (v * 100.0).round().max(1.0))).collect();
    if !room.is_empty() {
        parts.push(format!("room {}", room.join(" ")));
    }
    Some(format!("{} screen ({})", if s.blue { "blue" } else { "green" }, parts.join(", ")))
}

/// Measure `src` (a few frames, downscaled). `None`: no green or blue screen behind the picture.
pub fn measure(src: &dyn MediaSource) -> Option<Screen> {
    let info = src.info();
    let v = info.video.as_ref()?;
    let dur = info.duration.seconds();
    let scale = (WIDTH as f32 / v.width.max(1) as f32).min(1.0);
    let times: Vec<f64> = if dur > 0.5 { (0..FRAMES).map(|k| dur * (k as f64 + 0.5) / FRAMES as f64).collect() } else { vec![0.0] };
    let mut frames = Vec::new();
    for t in times {
        let Ok(f) = src.video_frame(FrameRequest { time: Tick::from_seconds_f64(t), scale }) else { continue };
        let (w, h) = (f.width as usize, f.height as usize);
        if w == 0 || h == 0 {
            continue;
        }
        // sources may return a larger frame than asked: sample it down to about WIDTH
        let step = (w / WIDTH).max(1);
        let px = f.to_rgba8();
        let (sw, sh) = (w / step, h / step);
        let mut rgb = Vec::with_capacity(sw * sh);
        for y in 0..sh {
            for x in 0..sw {
                let i = ((y * step) * w + x * step) * 4;
                let Some(p) = px.get(i..i + 3) else { continue };
                rgb.push([p[0], p[1], p[2]]);
            }
        }
        if rgb.len() == sw * sh {
            frames.push((sw, sh, rgb));
        }
    }
    measure_frames(&frames)
}

/// [`measure`] on decoded frames (`(width, height, sRGB pixels)`, all one size).
pub fn measure_frames(frames: &[(usize, usize, Vec<[u8; 3]>)]) -> Option<Screen> {
    let total: usize = frames.iter().map(|f| f.2.len()).sum();
    if total == 0 {
        return None;
    }
    let excess = |p: [u8; 3], ch: usize| {
        let c = p.map(|v| v as f32 / 255.0);
        c[ch] - c[(ch + 1) % 3].max(c[(ch + 2) % 3])
    };
    let count = |ch: usize| frames.iter().flat_map(|f| f.2.iter()).filter(|p| excess(**p, ch) > EXCESS).count();
    let (g, b) = (count(1), count(2));
    let ch = if b > g { 2 } else { 1 };
    if (g.max(b) as f32) < MIN_SHARE * total as f32 {
        return None;
    }
    let is_screen = |p: [u8; 3]| excess(p, ch) > EXCESS;
    // the colour: per-channel median of the screen pixels; evenness: their luma spread
    let mut hist = [[0usize; 256]; 3];
    let (mut n, mut sum, mut sum2) = (0f64, 0f64, 0f64);
    for p in frames.iter().flat_map(|f| f.2.iter()).filter(|p| is_screen(**p)) {
        for c in 0..3 {
            hist[c][p[c] as usize] += 1;
        }
        let l = (0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64) / 255.0;
        n += 1.0;
        sum += l;
        sum2 += l * l;
    }
    let median = |h: &[usize; 256]| {
        let half = h.iter().sum::<usize>() / 2;
        let mut acc = 0;
        h.iter()
            .position(|c| {
                acc += c;
                acc > half
            })
            .unwrap_or(0) as u8
    };
    let key = [median(&hist[0]), median(&hist[1]), median(&hist[2])];
    let (hi, lo) = (key.iter().copied().max().unwrap_or(0), key.iter().copied().min().unwrap_or(0));
    if f32::from(hi - lo) < MIN_SATURATION * f32::from(hi.max(1)) {
        return None;
    }
    let mean = sum / n;
    let spread = ((sum2 / n - mean * mean).max(0.0)).sqrt() / mean.max(1e-6);
    let room = room(frames, &is_screen);
    Some(Screen { blue: ch == 2, key, even: spread < 0.3, room })
}

/// Room past the screen's left, top and right edges (frame shares to crop).
///
/// Per row (column for the top), where the screen starts (a run of screen pixels, so specks don't count), the median
/// over the frames (the camera is still; a person moving changes single frames). A screen edge is straight: the side
/// is cropped only when those starts lie on one line for most rows, and then to the line's furthest point plus a
/// margin. A person's outline is not a straight line down the frame, so a person at the edge is never cropped.
fn room(frames: &[(usize, usize, Vec<[u8; 3]>)], is_screen: &dyn Fn([u8; 3]) -> bool) -> [f32; 3] {
    let Some((w, h)) = frames.first().map(|f| (f.0, f.1)) else { return [0.0; 3] };
    let frames: Vec<&Vec<[u8; 3]>> = frames.iter().filter(|f| f.0 == w && f.1 == h).map(|f| &f.2).collect();
    const RUN: usize = 3;
    // first screen run along a line of `len` pixels (`at(i)` = pixel index), from the start or the end
    let first_run = |px: &Vec<[u8; 3]>, len: usize, at: &dyn Fn(usize) -> usize, rev: bool| -> Option<usize> {
        let mut run = 0;
        for k in 0..len {
            let i = if rev { len - 1 - k } else { k };
            if px.get(at(i)).is_some_and(|p| is_screen(*p)) {
                run += 1;
                if run >= RUN {
                    return Some(k + 1 - RUN);
                }
            } else {
                run = 0;
            }
        }
        None
    };
    let side = |lines: usize, len: usize, at: &dyn Fn(usize, usize) -> usize, rev: bool| -> f32 {
        let starts: Vec<Option<f32>> = (0..lines)
            .map(|l| {
                let mut v: Vec<usize> = frames.iter().filter_map(|px| first_run(px, len, &|i| at(l, i), rev)).collect();
                if v.len() * 2 <= frames.len() {
                    return None;
                }
                v.sort_unstable();
                Some(v[v.len() / 2] as f32 / len as f32)
            })
            .collect();
        edge_line(&starts)
    };
    let left = side(h, w, &|y, x| y * w + x, false);
    let right = side(h, w, &|y, x| y * w + x, true);
    let top = side(w, h, &|x, y| y * w + x, false);
    [left, top, right]
}

/// The crop for one side from the screen's start per line (`None`: no screen on that line): a straight line through
/// the medians of the two halves (robust to a few lines crossed by a mic arm or a hand), refitted by least squares on
/// the lines within 1.5 % of it; kept when at least 80 % of the lines with a screen lie within 1.5 % of the refit, and
/// cropped to its furthest point (or the furthest start within 2 % of it) plus 0.5 %. Under 1 %: the screen reaches the frame edge (0).
fn edge_line(starts: &[Option<f32>]) -> f32 {
    let pts: Vec<(f32, f32)> = starts.iter().enumerate().filter_map(|(i, s)| s.map(|v| (i as f32 / starts.len().max(1) as f32, v))).collect();
    if pts.len() < 4 || pts.len() * 2 < starts.len() {
        return 0.0;
    }
    let median = |v: &[(f32, f32)]| {
        let mut x: Vec<f32> = v.iter().map(|p| p.0).collect();
        let mut y: Vec<f32> = v.iter().map(|p| p.1).collect();
        x.sort_by(f32::total_cmp);
        y.sort_by(f32::total_cmp);
        (x[x.len() / 2], y[y.len() / 2])
    };
    let (a, b) = (median(&pts[..pts.len() / 2]), median(&pts[pts.len() / 2..]));
    let slope0 = if (b.0 - a.0).abs() > 1e-6 { (b.1 - a.1) / (b.0 - a.0) } else { 0.0 };
    let near0: Vec<(f32, f32)> = pts.iter().copied().filter(|p| (p.1 - (a.1 + slope0 * (p.0 - a.0))).abs() <= 0.015).collect();
    if near0.len() < 2 {
        return 0.0;
    }
    let n = near0.len() as f32;
    let (mx, my) = (near0.iter().map(|p| p.0).sum::<f32>() / n, near0.iter().map(|p| p.1).sum::<f32>() / n);
    let sxx: f32 = near0.iter().map(|p| (p.0 - mx).powi(2)).sum();
    let slope = if sxx > 1e-9 { near0.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum::<f32>() / sxx } else { 0.0 };
    let at = |x: f32| my + slope * (x - mx);
    let near = pts.iter().filter(|p| (p.1 - at(p.0)).abs() <= 0.015).count() as f32;
    if near < 0.8 * pts.len() as f32 {
        return 0.0;
    }
    let (x0, x1) = (pts[0].0, pts[pts.len() - 1].0);
    // a bent edge (a curtain hanging in) runs past the line at its ends: the furthest start close to the line counts too
    let far = pts.iter().filter(|p| (p.1 - at(p.0)).abs() <= 0.02).map(|p| p.1).fold(at(x0).max(at(x1)), f32::max);
    if far < 0.01 { 0.0 } else { (far + 0.005).min(0.4) }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn cache() -> &'static Mutex<HashMap<String, Option<Screen>>> {
    static C: OnceLock<Mutex<HashMap<String, Option<Screen>>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// The screen behind project item `item`'s footage (a subclip reads its parent), measured once per file.
pub(crate) fn for_item(s: &crate::Session, item: ItemId) -> Option<Screen> {
    let (root, m, _) = crate::clip_ops::media_root(&s.project, item)?;
    m.info.video.as_ref()?;
    let key = match &m.media {
        MediaRef::File { path } => path.clone(),
        _ => return None,
    };
    if let Some(v) = lock(cache()).get(&key) {
        return *v;
    }
    let v = s.source(root).and_then(|src| measure(&*src));
    lock(cache()).insert(key, v);
    v
}

/// The `source:` token for project item `item` (see [`green_screen_token`]).
pub(crate) fn item_token(s: &crate::Session, item: ItemId) -> Option<String> {
    green_screen_token(for_item(s, item).as_ref())
}

/// A clean key for `screen` on a fresh Chroma Key instance: the measured colour; the screen fully clear (no shadow /
/// highlight hold-back, pedestal and matte contrast clip the noise floor and fill the subject); a 1 px soft edge; full
/// spill suppression to the average of the other two channels (no fringe on hair, skin, shirt) and the leftover
/// edge desaturated.
pub(crate) fn clean_key(inst: &mut EffectInstance, screen: &Screen) {
    let k = screen.key.map(|v| v as f32 / 255.0);
    let mut set = |id: &str, v: ParamValue| {
        if let Some(p) = inst.param_mut(id) {
            p.value = v;
        }
    };
    set("key_color", ParamValue::Color([k[0], k[1], k[2], 1.0]));
    for (id, v) in [
        ("shadow", 0.0),
        ("highlight", 0.0),
        ("pedestal", 50.0),
        ("soften", 25.0),
        ("contrast", 20.0),
        ("mid_point", 50.0),
        ("spill", 100.0),
        ("range", 100.0),
        ("desaturate", 50.0),
    ] {
        set(id, ParamValue::Float(v));
    }
}

/// The Crop that removes the room past the screen's edges, if any shows.
pub(crate) fn room_crop(screen: &Screen) -> Option<EffectInstance> {
    if screen.room.iter().all(|v| *v <= 0.0) {
        return None;
    }
    let mut c = assembly_project::find_effect("crop")?.instance();
    for (id, v) in [("left", screen.room[0]), ("top", screen.room[1]), ("right", screen.room[2])] {
        if let Some(p) = c.param_mut(id) {
            p.value = ParamValue::Float((v as f64 * 1000.0).round() / 10.0);
        }
    }
    Some(c)
}

/// The one reply line of an auto key: `key: green screen #2f8a33 keyed clean (transparent); room cropped left 12%`.
pub(crate) fn key_line(screen: &Screen) -> String {
    let mut line = format!(
        "key: {} screen #{:02x}{:02x}{:02x} keyed clean (transparent: put your backdrop under it)",
        if screen.blue { "blue" } else { "green" },
        screen.key[0],
        screen.key[1],
        screen.key[2]
    );
    let room: Vec<String> =
        ["left", "top", "right"].iter().zip(screen.room).filter(|(_, v)| *v > 0.0).map(|(s, v)| format!("{s} {}%", (v * 100.0).round().max(1.0))).collect();
    if !room.is_empty() {
        line.push_str(&format!("; room past the screen cropped {}", room.join(" ")));
    }
    line
}

/// `effects.apply effect=chroma_key` on footage with a measured screen: [`clean_key`] on `inst`, and the room crop
/// to insert after it. `None`: no screen measured (the effect keeps its defaults).
pub(crate) fn auto_key(s: &crate::Session, item: ItemId, inst: &mut EffectInstance) -> Option<(Screen, Option<EffectInstance>)> {
    if inst.effect != "chroma_key" {
        return None;
    }
    let screen = for_item(s, item)?;
    clean_key(inst, &screen);
    Some((screen, room_crop(&screen)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 320×180 frame: a green screen with a white wall strip on the left (`wall` px at the top, `wall + slant` at
    /// the bottom), a skin-coloured "person" block in the middle.
    fn frame(wall: usize, slant: usize, green: [u8; 3]) -> (usize, usize, Vec<[u8; 3]>) {
        let (w, h) = (320, 180);
        let mut px = vec![green; w * h];
        for y in 0..h {
            let edge = wall + slant * y / h;
            for x in 0..w {
                if x < edge {
                    px[y * w + x] = [230, 228, 220];
                } else if (120..200).contains(&x) && y > 40 {
                    px[y * w + x] = [200, 150, 130];
                }
            }
        }
        (w, h, px)
    }

    #[test]
    fn green_screen_colour_evenness_and_room() {
        let f = frame(16, 20, [47, 138, 51]);
        let s = measure_frames(&[f.clone(), f.clone(), f]).expect("a green screen");
        assert!(!s.blue);
        assert_eq!(s.key, [47, 138, 51]);
        assert!(s.even);
        // the wall reaches 36 px of 320 at the bottom: cropped to the line's far end plus a margin
        assert!((s.room[0] - (36.0 / 320.0 + 0.005)).abs() < 0.01, "{:?}", s.room);
        assert_eq!((s.room[1], s.room[2]), (0.0, 0.0));
        let t = green_screen_token(Some(&s)).unwrap();
        assert_eq!(t, "green screen (#2f8a33, even, room left 12%)");
        assert!(t.len() < 80);
    }

    #[test]
    fn blue_screen_and_no_screen() {
        let f = frame(0, 0, [30, 60, 200]);
        let s = measure_frames(&[f]).expect("a blue screen");
        assert!(s.blue);
        assert_eq!(s.room, [0.0; 3]);
        assert!(green_screen_token(Some(&s)).unwrap().starts_with("blue screen (#1e3cc8, even"));
        // an ordinary room: grey wall, a person
        let (w, h) = (320, 180);
        let room: Vec<[u8; 3]> = (0..w * h).map(|i| if i % w > 140 { [128, 120, 110] } else { [90, 110, 80] }).collect();
        assert_eq!(measure_frames(&[(w, h, room)]), None);
        assert_eq!(green_screen_token(None), None);
        // bluish but not a key colour (bench: navy car seats #474b6b, a launch sky #707e98): no screen
        for c in [[71, 75, 107], [112, 126, 152], [51, 61, 96]] {
            assert_eq!(measure_frames(&[frame(0, 0, c)]), None, "{c:?}");
        }
    }

    #[test]
    fn a_mic_arm_does_not_hide_the_room_on_the_right() {
        // room on the right from 9 px (top) to 19 px (bottom); a dark mic arm crosses to the right edge on 12 rows
        let (w, h) = (320, 180);
        let mut px = vec![[47u8, 138, 51]; w * h];
        for y in 0..h {
            let edge = w - 9 - 10 * y / h;
            for x in edge..w {
                px[y * w + x] = [200, 190, 170];
            }
            if (140..152).contains(&y) {
                for x in 80..w {
                    px[y * w + x] = [20, 20, 22];
                }
            }
        }
        let s = measure_frames(&[(w, h, px)]).unwrap();
        assert!((s.room[2] - (19.0 / 320.0 + 0.005)).abs() < 0.01, "{:?}", s.room);
        assert_eq!(s.room[0], 0.0);
    }

    #[test]
    fn a_bent_screen_edge_is_cropped_to_its_furthest_point() {
        // the screen reaches the left edge on the top half, then its edge bends in to 20 px at the bottom
        let (w, h) = (320, 180);
        let mut px = vec![[47u8, 138, 51]; w * h];
        for y in 90..h {
            for x in 0..(20 * (y - 90) / 90) {
                px[y * w + x] = [230, 228, 220];
            }
        }
        let s = measure_frames(&[(w, h, px)]).unwrap();
        assert!(s.room[0] >= 19.0 / 320.0, "{:?}", s.room);
        assert!(s.room[0] < 0.08, "{:?}", s.room);
    }

    #[test]
    fn a_person_at_the_edge_is_not_cropped() {
        // the "person" fills the left edge from row 40 down (a curved outline), the screen shows above: no straight edge
        let (w, h) = (320, 180);
        let mut px = vec![[47u8, 138, 51]; w * h];
        for y in 40..h {
            let edge = (60.0 * ((y - 40) as f32 / 140.0).sqrt()) as usize + 20;
            for x in 0..edge {
                px[y * w + x] = [200, 150, 130];
            }
        }
        let s = measure_frames(&[(w, h, px)]).unwrap();
        assert_eq!(s.room[0], 0.0, "{:?}", s.room);
    }

    #[test]
    fn clean_key_and_crop_numbers() {
        let s = Screen { blue: false, key: [47, 138, 51], even: true, room: [0.12, 0.0, 0.025] };
        let mut k = assembly_project::find_effect("chroma_key").unwrap().instance();
        clean_key(&mut k, &s);
        assert_eq!(k.f64_at("spill", Tick::ZERO), 100.0);
        assert_eq!(k.f64_at("shadow", Tick::ZERO), 0.0);
        match k.param("key_color").unwrap().value {
            ParamValue::Color(c) => assert!((c[1] - 138.0 / 255.0).abs() < 1e-6),
            _ => panic!("colour"),
        }
        let c = room_crop(&s).unwrap();
        assert_eq!((c.f64_at("left", Tick::ZERO), c.f64_at("right", Tick::ZERO), c.f64_at("bottom", Tick::ZERO)), (12.0, 2.5, 0.0));
        assert!(room_crop(&Screen { room: [0.0; 3], ..s }).is_none());
        assert_eq!(
            key_line(&s),
            "key: green screen #2f8a33 keyed clean (transparent: put your backdrop under it); room past the screen cropped left 12% right 3%"
        );
    }
}

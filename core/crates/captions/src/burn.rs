//! Caption layout and burn-in.
//!
//! [`overlay`] lays out the caption showing on a track at a time with the track's
//! [`CaptionStyle`] (size relative to a 1080-line frame, colour, background box, outline,
//! alignment, anchor and margin inside the visible area the `reserve` edges leave; WebVTT `line:N%`
//! and `align:` cue settings override the style)
//! and rasterises it into a small premultiplied linear-light RGBA [`Overlay`] positioned in the
//! frame. Renderers composite overlays over the finished picture.

use assembly_color::srgb_to_linear;

use assembly_project::{Caption, CaptionAlign, CaptionStyle, CaptionTrack, Sequence};
use assembly_time::Tick;

/// A rendered caption: premultiplied linear-light RGBA f32 pixels at `(x, y)` in the frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Overlay {
    pub x: i32,
    pub y: i32,
    pub w: usize,
    pub h: usize,
    pub px: Vec<f32>,
}

impl Overlay {
    /// Composite over a premultiplied RGBA f32 canvas of `cw`×`ch` pixels.
    pub fn composite_onto(&self, canvas: &mut [f32], cw: usize, ch: usize) {
        for y in 0..self.h {
            let cy = self.y + y as i32;
            if cy < 0 || cy >= ch as i32 {
                continue;
            }
            for x in 0..self.w {
                let cx = self.x + x as i32;
                if cx < 0 || cx >= cw as i32 {
                    continue;
                }
                let s = &self.px[(y * self.w + x) * 4..(y * self.w + x) * 4 + 4];
                if s[3] <= 0.0 {
                    continue;
                }
                let i = (cy as usize * cw + cx as usize) * 4;
                let k = 1.0 - s[3];
                for c in 0..4 {
                    canvas[i + c] = s[c] + canvas[i + c] * k;
                }
            }
        }
    }
}

pub(crate) fn lin(c: [u8; 4]) -> [f32; 4] {
    let a = c[3] as f32 / 255.0;
    [srgb_to_linear(c[0] as f32 / 255.0) * a, srgb_to_linear(c[1] as f32 / 255.0) * a, srgb_to_linear(c[2] as f32 / 255.0) * a, a]
}

/// Placement overrides from WebVTT cue settings.
pub(crate) fn vtt_overrides(settings: &str) -> (Option<f32>, Option<CaptionAlign>) {
    let mut line = None;
    let mut align = None;
    for kv in settings.split_whitespace() {
        let Some((k, v)) = kv.split_once(':') else { continue };
        match k {
            "line" => {
                let v = v.split(',').next().unwrap_or("");
                if let Some(p) = v.strip_suffix('%').and_then(|p| p.parse::<f32>().ok()) {
                    line = Some((p / 100.0).clamp(0.0, 1.0));
                }
            }
            "align" => {
                align = match v {
                    "start" | "left" => Some(CaptionAlign::Left),
                    "end" | "right" => Some(CaptionAlign::Right),
                    "center" | "middle" => Some(CaptionAlign::Center),
                    _ => None,
                }
            }
            _ => {}
        }
    }
    (line, align)
}

/// Lay out and rasterise one caption for a `w`×`h` frame, as it shows before any word is spoken
/// (no active word). See [`render_caption_at`].
pub fn render_caption(c: &Caption, style: &CaptionStyle, w: usize, h: usize) -> Option<Overlay> {
    render_caption_at(c, style, None, w, h)
}

/// Lay out and rasterise one caption for a `w`×`h` frame at caption-relative time `t` with the
/// track's look: each word drawn in its state (upcoming / active / spoken), key-word and own look
/// ([`crate::draw`]). A pure function of (caption, look, t), so scrubbing draws the same as playing.
pub fn render_caption_at(c: &Caption, style: &CaptionStyle, t: Option<Tick>, w: usize, h: usize) -> Option<Overlay> {
    crate::draw::render(c, style, t, w, h)
}

/// Max-filter a coverage mask with a disc of radius `r`: each output pixel is the largest
/// `m[p] * weight` over the disc's offsets, weight 1 inside and a soft (0..1) rim one pixel wide.
///
/// The same values as testing every offset at every pixel (`dilate_naive`), much faster: the
/// full-weight core is a run of whole columns per row offset, so it is a row-wise sliding max
/// (one pass per run width) then a max over the rows; the rim is spread from the inked pixels only
/// (captions are mostly empty bitmap). Coverage is never negative, so out-of-frame offsets (skipped)
/// and empty pixels (0) give the same result.
pub(crate) fn dilate(m: &[f32], w: usize, h: usize, r: f32) -> Vec<f32> {
    let ri = r.ceil() as i32;
    let n = w.saturating_mul(h);
    if m.len() < n || ri < 0 {
        return vec![0.0; n];
    }
    // per row offset dy: the half width of its full-weight run, and the rim offsets (weight < 1)
    let mut core: Vec<(i32, i32)> = Vec::new();
    let mut rim: Vec<(i32, i32, f32)> = Vec::new();
    for dy in -ri..=ri {
        let mut half = -1;
        for dx in -ri..=ri {
            let d = ((dx * dx + dy * dy) as f32).sqrt();
            if d <= r + 0.5 {
                let wgt = (r + 0.5 - d).clamp(0.0, 1.0);
                if wgt >= 1.0 {
                    half = half.max(dx.abs());
                } else if wgt > 0.0 {
                    rim.push((dx, dy, wgt));
                }
            }
        }
        if half >= 0 {
            core.push((dy, half));
        }
    }
    // row-wise sliding maxima, one per run half width (`rows[k][i]`: max of the row around i, k each side)
    let widest = core.iter().map(|c| c.1).max().unwrap_or(-1);
    let mut rows: Vec<Vec<f32>> = Vec::new();
    if widest >= 0 {
        rows.push(m[..n].to_vec());
        for k in 1..=widest as usize {
            let prev = &rows[k - 1];
            let mut next = prev.clone();
            for y in 0..h {
                let row = &m[y * w..(y + 1) * w];
                let out = &mut next[y * w..(y + 1) * w];
                for (x, v) in out.iter_mut().enumerate() {
                    if let Some(l) = x.checked_sub(k) {
                        *v = v.max(row[l]);
                    }
                    if let Some(rv) = row.get(x + k) {
                        *v = v.max(*rv);
                    }
                }
            }
            rows.push(next);
        }
    }
    let mut out = vec![0.0f32; n];
    for (dy, half) in &core {
        let src = &rows[*half as usize];
        for y in 0..h as i32 {
            let sy = y + dy;
            if sy < 0 || sy >= h as i32 {
                continue;
            }
            let (o, s) = (y as usize * w, sy as usize * w);
            for x in 0..w {
                out[o + x] = out[o + x].max(src[s + x]);
            }
        }
    }
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            let v = m[y as usize * w + x as usize];
            if v <= 0.0 {
                continue;
            }
            // pixel (x, y) reaches output (x - dx, y - dy) through offset (dx, dy)
            for &(dx, dy, wgt) in &rim {
                let (ox, oy) = (x - dx, y - dy);
                if ox >= 0 && oy >= 0 && ox < w as i32 && oy < h as i32 {
                    let o = &mut out[oy as usize * w + ox as usize];
                    *o = o.max(v * wgt);
                }
            }
        }
    }
    out
}

/// The plain disc max-filter `dilate` must match: every offset tested at every pixel.
#[cfg(test)]
pub(crate) fn dilate_naive(m: &[f32], w: usize, h: usize, r: f32) -> Vec<f32> {
    let ri = r.ceil() as i32;
    let mut offs = Vec::new();
    for dy in -ri..=ri {
        for dx in -ri..=ri {
            let d = ((dx * dx + dy * dy) as f32).sqrt();
            if d <= r + 0.5 {
                offs.push((dx, dy, (r + 0.5 - d).clamp(0.0, 1.0)));
            }
        }
    }
    let mut out = vec![0.0f32; w * h];
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            let mut v = 0.0f32;
            for &(dx, dy, wgt) in &offs {
                let (sx, sy) = (x + dx, y + dy);
                if sx >= 0 && sy >= 0 && sx < w as i32 && sy < h as i32 {
                    v = v.max(m[sy as usize * w + sx as usize] * wgt);
                }
            }
            out[y as usize * w + x as usize] = v;
        }
    }
    out
}

/// Whether caption `c`'s picture changes while it is on screen (lit words or an animation in its
/// look); a caption that does not move draws the same at every moment, so callers may reuse it.
pub fn moves(c: &Caption, track: &CaptionStyle) -> bool {
    let style = c.style.apply(track);
    style.lights_words() || !style.animation.is_none()
}

/// The overlay for a caption track at timeline time `t` (None when nothing shows).
pub fn track_overlay(track: &CaptionTrack, t: Tick, w: usize, h: usize) -> Option<Overlay> {
    if !track.enabled {
        return None;
    }
    let c = track.caption_at(t)?;
    if !c.media.is_empty() {
        return None;
    }
    render_caption_at(c, &track.style, Some(t - c.start), w, h)
}

/// Overlays of every visible caption track of a sequence at `t`, bottom track first.
pub fn sequence_overlays(seq: &Sequence, t: Tick, w: usize, h: usize) -> Vec<Overlay> {
    seq.caption_tracks.iter().rev().filter_map(|tr| track_overlay(tr, t, w, h)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use assembly_project::{CaptionAnchor, CaptionFormat, CaptionReserve, ClipId, TrackId};

    fn cap(text: &str) -> Caption {
        Caption {
            id: ClipId(1),
            start: Tick(0),
            duration: Tick(100),
            text: text.into(),
            speaker: None,
            cue_id: None,
            settings: String::new(),
            media: Vec::new(),
            style: Default::default(),
            words: Vec::new(),
            untimed: false,
        }
    }

    /// Text pixels (no box): count and bottom row.
    fn text_ink(o: &Overlay) -> (usize, usize, [f32; 4]) {
        let (mut n, mut bottom, mut sum) = (0, 0, [0.0f32; 4]);
        for (j, p) in o.px.chunks(4).enumerate() {
            if p[3] > 0.5 {
                n += 1;
                bottom = bottom.max(j / o.w);
                (0..4).for_each(|k| sum[k] += p[k]);
            }
        }
        (n, bottom, sum)
    }

    #[test]
    fn fast_dilate_matches_the_plain_disc_filter_bit_for_bit() {
        // sparse ink, soft edges, full ink, frame edges, odd sizes and fractional radii
        let mut seed = 7u32;
        let mut rnd = || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 8) as f32 / (1u32 << 24) as f32
        };
        for (w, h) in [(1, 1), (1, 9), (9, 1), (17, 11), (40, 23), (64, 64)] {
            for fill in [0.0, 0.05, 0.4, 1.0] {
                let m: Vec<f32> = (0..w * h).map(|_| if rnd() < fill { if rnd() < 0.5 { 1.0 } else { rnd() } } else { 0.0 }).collect();
                for r in [0.0, 0.3, 0.5, 1.0, 1.7, 2.5, 4.0, 6.25, 9.9, 13.0] {
                    let (a, b) = (dilate(&m, w, h, r), dilate_naive(&m, w, h, r));
                    assert_eq!(a.len(), b.len());
                    for (i, (x, y)) in a.iter().zip(&b).enumerate() {
                        assert_eq!(x.to_bits(), y.to_bits(), "{w}x{h} fill {fill} r {r} at {i}: {x} vs {y}");
                    }
                }
            }
        }
    }

    #[test]
    fn markup_is_drawn_bold_italic_underlined() {
        let st = CaptionStyle { background: false, ..Default::default() };
        let draw = |t: &str| render_caption(&cap(t), &st, 1920, 1080).unwrap();
        let (plain, b, i, u) = (draw("Hamburg"), draw("<b>Hamburg</b>"), draw("<i>Hamburg</i>"), draw("<u>Hamburg</u>"));
        assert!(text_ink(&b).0 > text_ink(&plain).0 + 100, "bold is heavier: {} vs {}", text_ink(&b).0, text_ink(&plain).0);
        assert!(u.h > plain.h || text_ink(&u).1 > text_ink(&plain).1, "underline below the text");
        assert!(text_ink(&u).0 > text_ink(&plain).0 + 50);
        assert_ne!(i.px, plain.px, "italic slants the glyphs");
        assert!(i.w > plain.w - 2, "{} {}", i.w, plain.w);
        // markup inside one word of a longer line only changes that word
        let mixed = draw("plain <b>bold</b> plain");
        assert!(text_ink(&mixed).0 > text_ink(&draw("plain bold plain")).0);
    }

    #[test]
    fn spoken_word_is_drawn_like_the_old_bold_cue() {
        let st = CaptionStyle { background: false, highlight: Some([255, 0, 0, 255]), uppercase: true, ..Default::default() };
        let mut c = cap("one <i>two</i>\nthree");
        c.ensure_words();
        // word k lit at time t: the same picture the old one-cue-per-word captions drew with `<b>`
        for (k, old) in ["<b>one</b> <i>two</i>\nthree", "one <b><i>two</i></b>\nthree", "one <i>two</i>\n<b>three</b>"].iter().enumerate() {
            let t = c.words[k].start;
            assert_eq!(render_caption_at(&c, &st, Some(t), 1920, 1080), render_caption(&cap(old), &st, 1920, 1080), "word {k}");
        }
        // no highlight colour, or no time: nothing lit
        let none = render_caption(&c, &st, 1920, 1080);
        assert_eq!(none, render_caption(&cap("one <i>two</i>\nthree"), &st, 1920, 1080));
        let plain_style = CaptionStyle { highlight: None, ..st.clone() };
        assert_eq!(render_caption_at(&c, &plain_style, Some(Tick(0)), 1920, 1080), render_caption(&c, &plain_style, 1920, 1080));
        // text that no longer matches its words is drawn without a lit word
        c.text = "edited".into();
        assert_eq!(render_caption_at(&c, &st, Some(Tick(0)), 1920, 1080), render_caption(&cap("edited"), &st, 1920, 1080));
    }

    #[test]
    fn highlight_colours_only_the_bold_word() {
        let red = |o: &Overlay| o.px.chunks(4).filter(|p| p[3] > 0.5 && p[0] > 0.5 && p[1] < 0.1).count();
        let st = CaptionStyle { background: false, highlight: Some([255, 0, 0, 255]), ..Default::default() };
        let one = render_caption(&cap("one <b>two</b> three"), &st, 1920, 1080).unwrap();
        let none = render_caption(&cap("one two three"), &st, 1920, 1080).unwrap();
        let all = render_caption(&cap("<b>one two three</b>"), &st, 1920, 1080).unwrap();
        assert!(red(&one) > 100 && red(&none) == 0, "the bold word is red: {} vs {}", red(&one), red(&none));
        assert!(red(&all) > 2 * red(&one), "more bold words, more red");
        // white text stays white next to it, and no highlight colour keeps bold in the text colour
        assert!(one.px.chunks(4).any(|p| p[3] > 0.9 && p[1] > 0.9));
        let plain = CaptionStyle { highlight: None, ..st };
        assert_eq!(red(&render_caption(&cap("one <b>two</b> three"), &plain, 1920, 1080).unwrap()), 0);
    }

    #[test]
    fn caption_override_beats_the_track_style() {
        let st = CaptionStyle { background: false, ..Default::default() };
        let mut c = cap("Over");
        c.style.color = Some([255, 0, 0, 255]);
        c.style.anchor = Some(CaptionAnchor::Top);
        let o = render_caption(&c, &st, 1920, 1080).unwrap();
        assert!(o.y < 200, "top: {}", o.y);
        let (_, _, sum) = text_ink(&o);
        assert!(sum[0] > 10.0 * sum[1].max(1.0), "red text: {sum:?}");
        let plain = render_caption(&cap("Over"), &st, 1920, 1080).unwrap();
        assert!(plain.y > 800, "other captions keep the track style");
    }

    #[test]
    fn bottom_centre_with_box() {
        let st = CaptionStyle::default();
        let o = render_caption(&cap("Hello world"), &st, 1920, 1080).unwrap();
        // centred horizontally, in the lower part of the frame
        let cx = o.x as f32 + o.w as f32 / 2.0;
        assert!((cx - 960.0).abs() < 4.0, "centre {cx}");
        assert!(o.y > 800 && (o.y as usize + o.h) < 1080, "y {} h {}", o.y, o.h);
        // white text pixels exist and the box is dark translucent
        let mut white = 0;
        let mut boxy = 0;
        for p in o.px.chunks(4) {
            if p[3] > 0.99 && p[0] > 0.9 {
                white += 1;
            } else if p[3] > 0.7 && p[0] < 0.01 {
                boxy += 1;
            }
        }
        assert!(white > 500, "{white}");
        assert!(boxy > 1000, "{boxy}");
    }

    #[test]
    fn reserved_edges_move_the_caption_into_the_visible_area() {
        // a 480 px sidebar on the right of 1920x1080: centred on x = 720, the middle of the 1440 px left
        let mut st = CaptionStyle { reserve: CaptionReserve { right_px: 480.0, ..Default::default() }, ..Default::default() };
        let o = render_caption(&cap("Hello world"), &st, 1920, 1080).unwrap();
        let cx = o.x as f32 + o.w as f32 / 2.0;
        assert!((cx - 720.0).abs() <= 1.0, "centre {cx}");
        assert!(o.x as usize + o.w <= 1440, "clear of the sidebar: {} + {}", o.x, o.w);
        // same at 4K (scaled with the frame height): centre 1440 of 3840
        let o = render_caption(&cap("Hello world"), &st, 3840, 2160).unwrap();
        assert!((o.x as f32 + o.w as f32 / 2.0 - 1440.0).abs() <= 2.0);
        // a long line wraps inside the visible width
        let long = "word ".repeat(60);
        let o = render_caption(&cap(long.trim()), &st, 1920, 1080).unwrap();
        assert!(o.x >= 0 && o.x as usize + o.w <= 1440, "{} + {}", o.x, o.w);
        // the bottom reserve lifts it: margin 0.08 * 1080 above y = 1080 - 200
        let plain = render_caption(&cap("Hi"), &st, 1920, 1080).unwrap();
        st.reserve.bottom_px = 200.0;
        let lifted = render_caption(&cap("Hi"), &st, 1920, 1080).unwrap();
        assert_eq!(plain.y - lifted.y, 200);
        assert!((lifted.y as usize + lifted.h) as f32 <= 1080.0 - 200.0 - 0.08 * 1080.0 + 2.0);
        // absurd reserves never crash and still draw inside the frame
        st.reserve = CaptionReserve { left_px: 5000.0, right_px: 5000.0, top_px: 5000.0, bottom_px: 5000.0 };
        let o = render_caption(&cap("Hi"), &st, 1920, 1080).unwrap();
        assert!(o.x >= 0 && o.y >= 0 && o.x as usize + o.w <= 1920);
    }

    #[test]
    fn graphics_on_screen_move_the_caption_clear() {
        // the show's track: clear of a 480 px sidebar, 8 % bottom margin, 54 px, no outline (grow = 1 px)
        let st = CaptionStyle { reserve: CaptionReserve { right_px: 480.0, ..Default::default() }, ..Default::default() };
        let two = "So maybe just could you\nbriefly give a summary";
        // Full-screen graphic: the bottom band, centred on the whole frame. Two lines (135 px) end 16.2 px above the
        // bottom: top = round(1080 - 16.2 - 135) = 929, the overlay starts 1 px higher.
        let mut c = cap(two);
        c.style.reserve = Some(CaptionReserve::default());
        c.style.margin = Some(0.015);
        let o = render_caption(&c, &st, 1920, 1080).unwrap();
        assert_eq!(o.y, 928);
        assert!((o.x as f32 + o.w as f32 / 2.0 - 960.0).abs() <= 1.0, "{} {}", o.x, o.w);
        // Corner card (x 76.8..883.2, y 486..842.4). Three short lines (top = round(1080 - 86.4 - 202.5) = 791) cover
        // it, and fit to its right: the block's left edge moves to 883.2 + 16 = 899.2, the overlay 1 px left of that.
        let card = [76.8, 486.0, 806.4, 356.4];
        let mut c = cap("one two\nthree four\nfive six");
        let free = render_caption(&c, &st, 1920, 1080).unwrap();
        assert_eq!(free.y, 790);
        assert!((free.x as f32) < 883.2, "covers the card without avoid");
        c.style.avoid = vec![card];
        let o = render_caption(&c, &st, 1920, 1080).unwrap();
        assert_eq!((o.x, o.y), (898, 790));
        assert!(o.x as usize + o.w <= 1440);
        // Three long lines do not fit right of it: below it instead, top = ceil(842.4 + 16) = 859.
        let mut c = cap("Intermediate traded at a premium to Brent\nfor most of the years before the shale\nboom changed the whole picture");
        c.style.avoid = vec![card];
        let o = render_caption(&c, &st, 1920, 1080).unwrap();
        assert_eq!(o.y, 858);
        assert!(o.y as f32 + 1.0 >= 842.4 + 16.0 && o.y as usize + o.h <= 1080);
        // Two lines already clear the card (top 859 > 842.4): unchanged.
        let mut c = cap(two);
        let free = render_caption(&c, &st, 1920, 1080).unwrap();
        c.style.avoid = vec![card];
        let o = render_caption(&c, &st, 1920, 1080).unwrap();
        assert_eq!((o.x, o.y, o.w, o.h), (free.x, free.y, free.w, free.h));
    }

    #[test]
    fn top_anchor_and_vtt_line() {
        let st = CaptionStyle { anchor: CaptionAnchor::Top, ..Default::default() };
        let o = render_caption(&cap("Top"), &st, 1280, 720).unwrap();
        assert!(o.y < 100);
        let mut c = cap("Line");
        c.settings = "line:50% align:start".into();
        let o = render_caption(&c, &CaptionStyle::default(), 1280, 720).unwrap();
        assert!((o.y - 360).abs() < 4, "{}", o.y);
        assert!(o.x < 120, "{}", o.x);
    }

    #[test]
    fn wraps_and_composites() {
        let long = "word ".repeat(60);
        let o = render_caption(&cap(&long), &CaptionStyle::default(), 640, 360).unwrap();
        assert!(o.w <= 640 && o.h > 40, "{}x{}", o.w, o.h);
        let mut canvas = vec![0.0f32; 640 * 360 * 4];
        o.composite_onto(&mut canvas, 640, 360);
        assert!(canvas.chunks(4).any(|p| p[0] > 0.9));
    }

    #[test]
    fn outline_draws_around_text() {
        let st = CaptionStyle { background: false, outline: 4.0, outline_color: [255, 0, 0, 255], ..Default::default() };
        let o = render_caption(&cap("O"), &st, 1920, 1080).unwrap();
        assert!(o.px.chunks(4).any(|p| p[0] > 0.9 && p[1] < 0.05 && p[3] > 0.9), "red outline pixels");
    }

    #[test]
    fn shadow_falls_down_right_of_the_text() {
        let plain = CaptionStyle { background: false, color: [255, 255, 255, 255], ..Default::default() };
        let a = render_caption(&cap("I"), &plain, 1920, 1080).unwrap();
        assert!(!a.px.chunks(4).any(|p| p[3] > 0.5 && p[0] < 0.05), "no dark pixels without a shadow");
        let st = CaptionStyle { shadow: 6.0, shadow_color: [0, 0, 255, 255], ..plain };
        let b = render_caption(&cap("I"), &st, 1920, 1080).unwrap();
        assert_eq!((a.x, a.y), (b.x, b.y), "shadow grows the overlay only down/right");
        assert!(b.w > a.w && b.h > a.h);
        assert!(b.px.chunks(4).any(|p| p[2] > 0.9 && p[0] < 0.05 && p[3] > 0.9), "blue shadow pixels");
    }

    fn coverage(o: &Overlay) -> Vec<u8> {
        o.px.chunks(4).map(|p| (p[3] * 255.0) as u8).collect()
    }

    #[test]
    fn burn_in_uses_the_track_font() {
        // no box so the overlay is just the glyphs
        let inter = CaptionStyle { background: false, ..Default::default() };
        let serif = CaptionStyle { font: "Noto Serif".into(), ..inter.clone() };
        let mono = CaptionStyle { font: "JetBrains Mono".into(), ..inter.clone() };
        let (a, b, c) = (
            render_caption(&cap("Hamburgefonts"), &inter, 1920, 1080).unwrap(),
            render_caption(&cap("Hamburgefonts"), &serif, 1920, 1080).unwrap(),
            render_caption(&cap("Hamburgefonts"), &mono, 1920, 1080).unwrap(),
        );
        assert!((a.w, coverage(&a)) != (b.w, coverage(&b)), "Noto Serif renders differently from Inter");
        assert!((a.w, coverage(&a)) != (c.w, coverage(&c)), "JetBrains Mono renders differently from Inter");
        // monospace: every glyph has the same advance, so "iiii" is as wide as "MMMM"
        let ii = render_caption(&cap("iiii"), &mono, 1920, 1080).unwrap();
        let mm = render_caption(&cap("MMMM"), &mono, 1920, 1080).unwrap();
        assert!((ii.w as i32 - mm.w as i32).abs() <= 2, "mono {} vs {}", ii.w, mm.w);
    }

    /// Round 6 (caption playbook, Case): all caps is a look; the caption text itself stays as written.
    #[test]
    fn uppercase_draws_capitals_and_keeps_markup_in_place() {
        let plain = CaptionStyle { background: false, ..Default::default() };
        let caps = CaptionStyle { uppercase: true, ..plain.clone() };
        let up = render_caption(&cap("REAL SIMPLE"), &plain, 1920, 1080).unwrap();
        let drawn = render_caption(&cap("real simple"), &caps, 1920, 1080).unwrap();
        assert_eq!((drawn.w, coverage(&drawn)), (up.w, coverage(&up)), "drawn as the capitals");
        // a letter with a longer capital (sharp s -> SS) is kept, never a panic or a shifted bold run
        assert!(render_caption(&cap("Stra\u{df}e <b>gro\u{df}</b> \u{e9}t\u{e9}"), &caps, 1920, 1080).is_some());
    }

    #[test]
    fn missing_or_empty_font_falls_back_to_inter() {
        let inter = CaptionStyle { background: false, ..Default::default() };
        let a = render_caption(&cap("Fallback"), &inter, 1280, 720).unwrap();
        for font in ["No Such Font 12345", "", "   "] {
            let st = CaptionStyle { font: font.into(), ..inter.clone() };
            let b = render_caption(&cap("Fallback"), &st, 1280, 720).unwrap();
            assert_eq!((a.x, a.y, a.w, a.h), (b.x, b.y, b.w, b.h), "{font:?}");
            assert_eq!(coverage(&a), coverage(&b), "{font:?}");
        }
    }

    /// Spec 097 item 15: colour emoji (single, ZWJ family, skin tone, flag) draw in colour, not
    /// as tofu or in the text colour; the outline rings them instead of covering them.
    /// `ASSEMBLY_EMOJI_STILL=<file.png>` also saves the caption over grey as a still.
    #[test]
    fn colour_emoji_draw_in_colour() {
        if assembly_text::fonts::emoji_face().is_none() {
            return;
        }
        let saturated = |o: &Overlay| o.px.chunks(4).filter(|p| p[3] > 0.9 && p[0].max(p[1]).max(p[2]) - p[0].min(p[1]).min(p[2]) > 0.2).count();
        let st = CaptionStyle { background: false, outline: 6.0, outline_color: [0, 0, 0, 255], ..Default::default() };
        let plain = render_caption(&cap("so good"), &st, 1920, 1080).unwrap();
        assert_eq!(saturated(&plain), 0, "white text with a black outline has no colour");
        for e in ["\u{1F600}", "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}", "\u{1F44D}\u{1F3FD}", "\u{1F1EF}\u{1F1F5}", "\u{1F525}"] {
            let o = render_caption(&cap(&format!("so good {e}")), &st, 1920, 1080).unwrap();
            assert!(o.w > plain.w + 40, "{e:?} takes room: {} vs {}", o.w, plain.w);
            // the emoji's own pixels: right of the words, not white text, not the black outline
            let right = |o: &Overlay| {
                let x0 = plain.w - 8;
                o.px.chunks(4).enumerate().filter(|(j, p)| j % o.w >= x0 && p[3] > 0.9).map(|(_, p)| p.to_vec()).collect::<Vec<_>>()
            };
            let px = right(&o);
            let mid = px.iter().filter(|p| p[0].max(p[1]).max(p[2]) > 0.02 && p[0].min(p[1]).min(p[2]) < 0.9).count();
            assert!(mid > 1000, "{e:?}: {mid} emoji pixels that are neither white text nor black outline");
            if e != "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}" {
                // (Noto's family emoji are grey silhouettes)
                assert!(saturated(&o) > 300, "{e:?}: {} coloured pixels", saturated(&o));
            }
        }
        // a background box and a shadow composite under the emoji, highlight colour never tints it
        let boxed = CaptionStyle { background: true, shadow: 4.0, highlight: Some([255, 255, 0, 255]), ..Default::default() };
        let text = "Big news \u{1F525} <b>today</b> \u{1F44D}\u{1F3FD} \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} \u{1F1EF}\u{1F1F5}";
        let o = render_caption(&cap(text), &boxed, 1920, 1080).unwrap();
        assert!(saturated(&o) > 1000);
        if let Some(path) = std::env::var_os("ASSEMBLY_EMOJI_STILL").or_else(|| std::env::var_os("FILMCRAFT_EMOJI_STILL")) {
            let (w, h) = (1280usize, 260usize);
            let mut canvas: Vec<f32> = [0.18f32, 0.2, 0.24, 1.0].repeat(w * h);
            let mut a = render_caption(&cap(text), &boxed, 1920, 1080).unwrap();
            a.x -= 320;
            a.y -= 840;
            a.composite_onto(&mut canvas, w, h);
            let mut b = render_caption(&cap("so good \u{1F600} \u{1F44D}\u{1F3FD} \u{1F1EF}\u{1F1F5} \u{2764}\u{FE0F}"), &st, 1920, 1080).unwrap();
            b.x -= 320;
            b.y -= 760;
            b.composite_onto(&mut canvas, w, h);
            let bytes: Vec<u8> =
                canvas.chunks(4).flat_map(|p| p[..3].iter().map(|v| (assembly_color::linear_to_srgb(v.clamp(0.0, 1.0)) * 255.0).round() as u8)).collect();
            let f = std::fs::File::create(path).unwrap();
            let mut enc = png::Encoder::new(std::io::BufWriter::new(f), w as u32, h as u32);
            enc.set_color(png::ColorType::Rgb);
            enc.write_header().unwrap().write_image_data(&bytes).unwrap();
        }
    }

    /// Words + emoji: the live active-word highlight lights an emoji word without tinting it,
    /// and lights a text word in the highlight colour while the emoji keeps its colours.
    #[test]
    fn active_word_highlight_never_tints_emoji() {
        if assembly_text::fonts::emoji_face().is_none() {
            return;
        }
        let green = |o: &Overlay| o.px.chunks(4).filter(|p| p[3] > 0.9 && p[1] > 0.5 && p[0] < 0.1 && p[2] < 0.1).count();
        let st = CaptionStyle { background: false, highlight: Some([0, 255, 0, 255]), ..Default::default() };
        let mut c = cap("so good \u{1F525}");
        c.ensure_words();
        let lit = |k: usize| render_caption_at(&c, &st, Some(c.words[k].start), 1920, 1080).unwrap();
        let emoji_lit = lit(2);
        assert_eq!(green(&emoji_lit), 0, "the lit emoji is not drawn in the highlight colour");
        assert_eq!(emoji_lit, render_caption(&cap("so good <b>\u{1F525}</b>"), &st, 1920, 1080).unwrap());
        assert!(green(&lit(1)) > 100, "a lit text word is");
    }

    #[test]
    fn hidden_track_draws_nothing() {
        let mut t = CaptionTrack::new(TrackId(1), "S".into(), CaptionFormat::Subtitle);
        t.captions.push(cap("x"));
        assert!(track_overlay(&t, Tick(5), 100, 100).is_some());
        t.enabled = false;
        assert!(track_overlay(&t, Tick(5), 100, 100).is_none());
    }
}

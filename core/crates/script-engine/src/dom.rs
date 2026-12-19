//! DOM labels: draws the boxes and text that `js/dom.js` laid out for CSS2DRenderer /
//! CSS3DRenderer overlays over the frame. JS does the CSS (styles, box layout, transforms); this
//! file only measures text and rasterises items, each through its own 3x3 projective matrix
//! (element pixels -> frame pixels), so CSS3D quads under perspective draw correctly.
//!
//! Fonts are the bundled faces of `assembly-text` only (never system fonts, so frames are the
//! same on every machine): sans-serif -> Inter, monospace -> JetBrains Mono, serif -> Noto Serif.
//!
//! ponytail: its own tiny raster path (filled contours on tiny-skia); the canvas2d lane's 2D
//! context can take this over (same pixmap, same paths). No shadows, gradients or images.

use assembly_text::raster::Path as Contours;
use assembly_text::{ParagraphStyle, TextStyle};
use deno_core::{OpState, op2};
use deno_error::JsErrorBox;
use serde::Deserialize;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use tiny_skia::{Color, ColorU8, FillRule, Paint, PathBuilder, Pixmap, Transform};

use crate::{Frame, FrameOut, put_frame};

/// One draw item. `m` maps element-local pixels to frame pixels (column-major 3x3:
/// X = m0 x + m3 y + m6, Y = m1 x + m4 y + m7, W = m2 x + m5 y + m8).
#[derive(Deserialize)]
struct Item {
    m: [f32; 9],
    #[serde(default = "one")]
    alpha: f32,
    #[serde(rename = "box")]
    rect: Option<BoxItem>,
    text: Option<TextItem>,
}

/// A border box at (0, 0): background fill, then a uniform border ring.
#[derive(Deserialize)]
struct BoxItem {
    w: f32,
    h: f32,
    #[serde(default)]
    radius: f32,
    fill: Option<String>,
    #[serde(default)]
    border: f32,
    border_color: Option<String>,
}

#[derive(Deserialize)]
struct TextItem {
    s: String,
    #[serde(flatten)]
    font: Font,
    /// Left edge and baseline.
    x: f32,
    y: f32,
    color: String,
}

#[derive(Deserialize)]
struct Font {
    family: String,
    weight: u16,
    italic: bool,
    size: f32,
    /// letter-spacing in px.
    #[serde(default)]
    spacing: f32,
}

fn one() -> f32 {
    1.0
}

impl Font {
    fn style(&self) -> TextStyle {
        let f = self.family.to_ascii_lowercase();
        let family = if ["mono", "courier", "consolas", "menlo", "monaco"].iter().any(|k| f.contains(k)) {
            "JetBrains Mono"
        } else if ["sans", "inter", "arial", "helvetica", "system-ui", "verdana"].iter().any(|k| f.contains(k))
            || !f.contains("serif") && !f.contains("times") && !f.contains("georgia")
        {
            "Inter"
        } else {
            "Noto Serif"
        };
        let weight = match self.weight {
            0..=449 => "Regular",
            450..=549 => "Medium",
            550..=649 => "SemiBold",
            _ => "Bold",
        };
        let style = match (weight, self.italic) {
            ("Regular", true) => "Italic".to_string(),
            (w, true) => format!("{w} Italic"),
            (w, false) => w.to_string(),
        };
        let size = self.size.max(0.0);
        let tracking = if size > 0.0 { self.spacing / size * 1000.0 } else { 0.0 };
        TextStyle { family: family.into(), style, size, tracking, ..Default::default() }
    }
}

/// `{width, ascent, descent, gap}` of one line of text (width includes trailing spaces).
#[op2]
#[string]
pub fn op_dom_measure(#[string] json: &str) -> Result<String, JsErrorBox> {
    let (text, font): (String, Font) = serde_json::from_str(json).map_err(|e| JsErrorBox::type_error(format!("dom measure: {e}")))?;
    let st = font.style();
    let l = assembly_text::layout(&text, &st, &ParagraphStyle::default());
    let width = l.lines.iter().flat_map(|l| l.carets.iter().map(|c| c.1)).fold(0.0f32, f32::max);
    let r = assembly_text::resolve(&st.family, &st.style);
    let m = assembly_text::fonts::face(r.face).metrics(st.size);
    Ok(serde_json::json!({ "width": width, "ascent": m.ascent, "descent": m.descent, "gap": m.line_gap }).to_string())
}

/// Draw `json` (a list of [`Item`]) over this frame's image. With no image yet (a page that
/// only has CSS3DRenderer), the overlay draws on a transparent `w` x `h` frame.
#[op2(fast)]
pub fn op_dom_draw(state: &mut OpState, #[string] json: &str, w: u32, h: u32) -> Result<(), JsErrorBox> {
    let items: Vec<Item> = serde_json::from_str(json).map_err(|e| JsErrorBox::type_error(format!("dom draw: {e}")))?;
    let frame = state.try_take::<FrameOut>().and_then(|f| f.0).unwrap_or(Frame { width: w, height: h, rgba: vec![0; w as usize * h as usize * 4] });
    let mut pix = Pixmap::new(frame.width, frame.height).ok_or_else(|| JsErrorBox::range_error("bad frame size"))?;
    for (px, s) in pix.pixels_mut().iter_mut().zip(frame.rgba.chunks_exact(4)) {
        *px = ColorU8::from_rgba(s[0], s[1], s[2], s[3]).premultiply();
    }
    for it in &items {
        draw(&mut pix, it);
    }
    let mut rgba = Vec::with_capacity(frame.rgba.len());
    for px in pix.pixels() {
        let s = px.demultiply();
        rgba.extend_from_slice(&[s.red(), s.green(), s.blue(), s.alpha()]);
    }
    put_frame(state, Frame { width: frame.width, height: frame.height, rgba });
    Ok(())
}

fn draw(pix: &mut Pixmap, it: &Item) {
    if let Some(b) = &it.rect {
        let outer = Contours::round_rect(0.0, 0.0, b.w, b.h, b.radius);
        fill(pix, it, &[&outer], b.fill.as_deref(), FillRule::Winding);
        if b.border > 0.0 {
            let bw = b.border.min(b.w / 2.0).min(b.h / 2.0);
            let inner = Contours::round_rect(bw, bw, b.w - bw, b.h - bw, (b.radius - bw).max(0.0));
            fill(pix, it, &[&outer, &inner], b.border_color.as_deref(), FillRule::EvenOdd);
        }
    }
    if let Some(t) = &it.text {
        fill_at(pix, it, &[&glyphs(t)], Some(&t.color), FillRule::Winding, (t.x, t.y));
    }
}

thread_local! {
    // ponytail: glyph outlines per (text, font), cleared past 10k entries; an LRU if text churns.
    static GLYPHS: RefCell<HashMap<String, Rc<Contours>>> = RefCell::default();
}

/// The outlines of `t` at the origin (shaping is the costly part of drawing many labels).
fn glyphs(t: &TextItem) -> Rc<Contours> {
    let st = t.font.style();
    let key = format!("{}\0{}\0{}\0{}\0{}", t.s, st.family, st.style, st.size, st.tracking);
    GLYPHS.with_borrow_mut(|g| {
        if g.len() > 10_000 {
            g.clear();
        }
        g.entry(key)
            .or_insert_with(|| {
                let l = assembly_text::layout(&t.s, &st, &ParagraphStyle::default());
                Rc::new(assembly_text::render::layout_path(&l, &assembly_text::render::at(0.0, 0.0)))
            })
            .clone()
    })
}

fn fill(pix: &mut Pixmap, it: &Item, paths: &[&Contours], color: Option<&str>, rule: FillRule) {
    fill_at(pix, it, paths, color, rule, (0.0, 0.0));
}

/// `fill` with the paths moved by `(dx, dy)` in element-local pixels.
fn fill_at(pix: &mut Pixmap, it: &Item, paths: &[&Contours], color: Option<&str>, rule: FillRule, (dx, dy): (f32, f32)) {
    let Some(mut col) = color.and_then(css_color) else { return };
    col.apply_opacity(it.alpha.clamp(0.0, 1.0));
    if col.alpha() <= 0.0 {
        return;
    }
    let m = &it.m;
    let mut pb = PathBuilder::new();
    for c in paths.iter().flat_map(|p| p.contours.iter()) {
        for (i, &(x, y)) in c.iter().enumerate() {
            let (x, y) = (x + dx, y + dy);
            let w = m[2] * x + m[5] * y + m[8];
            // ponytail: a box crossing behind the camera is skipped by JS; this only guards odd input.
            if w <= 1e-6 {
                return;
            }
            let (px, py) = ((m[0] * x + m[3] * y + m[6]) / w, (m[1] * x + m[4] * y + m[7]) / w);
            if i == 0 { pb.move_to(px, py) } else { pb.line_to(px, py) }
        }
        pb.close();
    }
    if let Some(path) = pb.finish() {
        let mut p = Paint::default();
        p.set_color(col);
        p.anti_alias = true;
        pix.fill_path(&path, &p, rule, Transform::identity(), None);
    }
}

/// CSS color (the motion engine's parser: names in any case, #rgb[a], #rrggbb[aa], rgb()/hsl() with
/// commas or spaces and `/ alpha`). `currentColor` is resolved by js/dom.js.
fn css_color(s: &str) -> Option<Color> {
    let [r, g, b, a] = assembly_motion_svg::parse_color(s)?;
    Color::from_rgba(r as f32, g as f32, b as f32, a as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fonts_map_to_bundled_faces() {
        let f = |family: &str, weight, italic| Font { family: family.into(), weight, italic, size: 16.0, spacing: 0.0 }.style();
        assert_eq!((f("sans-serif", 400, false).family.as_str(), f("sans-serif", 400, false).style.as_str()), ("Inter", "Regular"));
        assert_eq!(f("'Helvetica Neue', Arial", 700, false).style, "Bold");
        assert_eq!(f("monospace", 400, true).family, "JetBrains Mono");
        assert_eq!(f("Georgia, serif", 400, true).family, "Noto Serif");
        assert_eq!(f("Unknown Display", 600, true).style, "SemiBold Italic");
    }

    #[test]
    fn named_colors() {
        let rgba = |s: &str| css_color(s).map(|c| c.to_color_u8()).map(|c| [c.red(), c.green(), c.blue(), c.alpha()]);
        for s in ["Orange", "#fff", "White", "hsl(0, 100%, 50%)", "rgb(255 0 0)", "rgb(255 0 0 / 50%)", "#f00f", "rebeccapurple", "hsla(200,50%,50%,.3)"] {
            assert!(rgba(s).is_some(), "{s}");
        }
        assert_eq!(rgba("hsl(0, 100%, 50%)"), Some([255, 0, 0, 255]));
        assert_eq!(rgba("rgb(255 0 0 / 50%)").map(|c| c[3]), Some(128));
        assert!(rgba("nope").is_none());
    }
}

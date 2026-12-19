//! Lesson 4, The prompt: the preview card needs a title, in the user's own words.
//! Solved when, at `at`, some visible text layer (not a `Hint ...` layer, not empty, not the
//! `placeholder`) has its on-screen box (text bounds, stroke included, through its transform)
//! centred within `maxOffset` px of `frame`, at least `minWidth` of `frameWidth` wide and inside
//! the card; and its fill has at least `minContrast` contrast with the card's colour, or its
//! stroke is on, at least `minStroke` wide and has that contrast. Any words count.

use assembly_motion_engine as ec;
use serde::Deserialize;

use super::{Lesson, Scene, Verdict, spec};
use crate::Session;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Spec {
    card: String,
    at: f64,
    frame: [f64; 2],
    frame_width: f64,
    max_offset: f64,
    min_width: f64,
    min_opacity: f64,
    placeholder: String,
    min_contrast: f64,
    min_stroke: f64,
}

/// WCAG relative luminance of an sRGB colour (0-1 channels).
fn luminance(c: [f32; 3]) -> f64 {
    let lin = |v: f32| {
        let v = f64::from(v).clamp(0.0, 1.0);
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
}

/// WCAG contrast ratio, 1-21.
fn contrast(a: [f32; 3], b: [f32; 3]) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// A layer-space box [x0, y0, x1, y1] on screen: the box around its four transformed corners.
fn on_screen(ctx: &ec::render::EvalCtx, l: &ec::project::Layer, b: [f64; 4]) -> [f64; 4] {
    let m = ctx.world_matrix(l);
    let mut r = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for (x, y) in [(b[0], b[1]), (b[2], b[1]), (b[0], b[3]), (b[2], b[3])] {
        let p = m.apply(ec::geom::vec3(x, y, 0.0));
        r = [r[0].min(p.x), r[1].min(p.y), r[2].max(p.x), r[3].max(p.y)];
    }
    r
}

/// The first `n` characters, with "..." when cut.
fn short(text: &str, n: usize) -> String {
    let t: String = text.chars().take(n).collect();
    if text.chars().count() > n { format!("{t}...") } else { t }
}

pub fn check(s: &Session, lesson: &Lesson) -> Result<Verdict, String> {
    let c: Spec = spec(lesson)?;
    let scene = Scene::of(s, lesson)?;
    let ctx = scene.ctx(c.at)?;
    let card = scene.layer(&c.card)?;
    let card_box = ec::render::content_bounds(&ctx, card).map(|b| on_screen(&ctx, card, b)).ok_or_else(|| format!("\"{}\" has nothing to measure.", c.card))?;
    let card_rgb = card
        .props
        .group("contents/group/contents/fill")
        .map(|g| ctx.color(card, g, "color"))
        .map(|c| [c[0], c[1], c[2]])
        .ok_or_else(|| format!("\"{}\" has no fill colour.", c.card))?;
    // Visible text layers, nearest the frame first: (distance, text, box, doc).
    let mut found = vec![];
    for l in &scene.comp()?.layers {
        if l.name.starts_with("Hint ") || !l.is_active_at(ctx.time) || ctx.opacity(l) * 100.0 < c.min_opacity {
            continue;
        }
        let (Some(doc), Some(r)) = (ec::render::text::source_text(&ctx, l), ec::render::text::source_rect(&ctx, l)) else { continue };
        if doc.text.trim().is_empty() {
            continue;
        }
        let b = on_screen(&ctx, l, [r[0], r[1], r[0] + r[2], r[1] + r[3]]);
        let d = ((b[0] + b[2]) / 2.0 - c.frame[0]).hypot((b[1] + b[3]) / 2.0 - c.frame[1]);
        found.push((d, doc, b));
    }
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    let Some((d, doc, b)) = found.into_iter().next().filter(|f| f.0 <= c.max_offset) else {
        return Ok(Verdict {
            solved: false,
            found: format!("No title on the card yet: no text sits in the dashed frame at x {:.0}, y {:.0}.", c.frame[0], c.frame[1]),
        });
    };
    let words = short(doc.text.trim(), 40);
    if doc.text.trim().eq_ignore_ascii_case(c.placeholder.trim()) {
        return Ok(Verdict { solved: false, found: format!("The title still says \"{words}\"; type your own words.") });
    }
    let rgb = |c: [f32; 4]| [c[0], c[1], c[2]];
    let fill = if doc.apply_fill { contrast(rgb(doc.fill), card_rgb) } else { 1.0 };
    let stroke = if doc.apply_stroke && doc.stroke_width >= c.min_stroke { contrast(rgb(doc.stroke), card_rgb) } else { 1.0 };
    let width = b[2] - b[0];
    let wide = width >= c.min_width * c.frame_width;
    let inside = b[0] >= card_box[0] && b[1] >= card_box[1] && b[2] <= card_box[2] && b[3] <= card_box[3];
    let readable = fill.max(stroke) >= c.min_contrast;
    let mut needs = vec![];
    if !wide {
        needs.push(format!("make it at least {:.0} px wide", c.min_width * c.frame_width));
    }
    if !inside {
        needs.push("keep it inside the card".to_string());
    }
    if !readable {
        needs.push(format!("give it {:.0}:1 contrast with the card", c.min_contrast));
    }
    let stroke_text = if doc.apply_stroke { format!("a {:.0} px stroke at {stroke:.1}:1", doc.stroke_width) } else { "no stroke".into() };
    let measured = format!(
        "\"{words}\" sits {d:.0} px from the frame's centre, {width:.0} px wide, {}; its fill has {fill:.1}:1 contrast with the card, {stroke_text}",
        if inside { "inside the card" } else { "spilling off the card" }
    );
    let found = if needs.is_empty() { format!("{measured}.") } else { format!("{measured}. Next: {}.", needs.join(", ")) };
    Ok(Verdict { solved: needs.is_empty(), found })
}

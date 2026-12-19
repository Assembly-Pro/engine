//! Lesson 3, Workflow line: the line has to draw on to the end and the EDIT box has to exist.
//! Solved when the line's Trim Paths shows at most `maxStart` % of it at `startAt` and at least
//! `minEnd` % at `endAt` (End or Start keyed); and at `boxAt` some visible shape layer (not the
//! line, not a hint) has its painted box centred within `maxOffset` px of `slot`, its width and
//! height `sizeRange` times the slot's.

use assembly_motion_engine as ec;
use serde::Deserialize;

use super::{Lesson, Scene, Verdict, spec};
use crate::Session;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Spec {
    line: String,
    start_at: f64,
    max_start: f64,
    end_at: f64,
    min_end: f64,
    slot: [f64; 2],
    slot_size: [f64; 2],
    max_offset: f64,
    size_range: [f64; 2],
    box_at: f64,
    ignore_prefix: String,
}

/// A layer's painted box on screen: centre and size.
fn screen_box(ctx: &ec::render::EvalCtx, l: &ec::project::Layer) -> Option<([f64; 2], [f64; 2])> {
    let b = ec::render::content_bounds(ctx, l)?;
    let m = ctx.world_matrix(l);
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for (x, y) in [(b[0], b[1]), (b[2], b[1]), (b[0], b[3]), (b[2], b[3])] {
        let p = m.apply(ec::geom::vec3(x, y, 0.0));
        lo = [lo[0].min(p.x), lo[1].min(p.y)];
        hi = [hi[0].max(p.x), hi[1].max(p.y)];
    }
    Some(([(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0], [hi[0] - lo[0], hi[1] - lo[1]]))
}

pub fn check(s: &Session, lesson: &Lesson) -> Result<Verdict, String> {
    let c: Spec = spec(lesson)?;
    let scene = Scene::of(s, lesson)?;
    let line = scene.layer(&c.line)?;
    let trim = line.props.group("contents/trim").ok_or_else(|| format!("{} has no Trim Paths.", c.line))?;
    let drawn = |t: f64| -> Result<f64, String> {
        let ctx = scene.ctx(t)?;
        Ok((ctx.f(line, trim, "end", 100.0) - ctx.f(line, trim, "start", 0.0)).abs().min(100.0))
    };
    let (lo, hi) = (drawn(c.start_at)?, drawn(c.end_at)?);
    let draws = lo <= c.max_start && hi >= c.min_end;

    let ctx = scene.ctx(c.box_at)?;
    let tick = ec::time::Tick(assembly_time::Tick::from_seconds_f64(c.box_at).0);
    let fits = |size: [f64; 2]| (0..2).all(|i| (c.size_range[0]..=c.size_range[1]).contains(&(size[i] / c.slot_size[i])));
    let mut best: Option<(String, f64, [f64; 2])> = None;
    for l in &scene.comp()?.layers {
        let shown = matches!(l.source, ec::project::LayerSource::Shape) && l.switches.video && l.is_active_at(tick) && ctx.opacity(l) > 0.01;
        if !shown || l.name == c.line || l.name.starts_with(&c.ignore_prefix) {
            continue;
        }
        let Some((centre, size)) = screen_box(&ctx, l) else { continue };
        let off = (centre[0] - c.slot[0]).hypot(centre[1] - c.slot[1]);
        // The closest box; one that also fits wins over one that does not.
        let better = match &best {
            None => true,
            Some((_, o, s)) => (fits(size), -off) > (fits(*s), -*o),
        };
        if better {
            best = Some((l.name.clone(), off, size));
        }
    }
    let boxed = best.as_ref().is_some_and(|(_, off, size)| *off <= c.max_offset && fits(*size));
    let line_text = format!("The line is {lo:.0} % drawn at {:.0} s and {hi:.0} % at {:.0} s", c.start_at, c.end_at);
    let line_text = if draws { line_text } else { format!("{line_text} (it should reach at least {:.0} %)", c.min_end) };
    let box_text = match &best {
        Some((name, off, size)) if *off <= 2.0 * c.max_offset => format!(
            "{name} sits {off:.0} px from the EDIT slot, {:.0} x {:.0} px{}",
            size[0],
            size[1],
            if boxed {
                ".".to_string()
            } else {
                format!("; it should be about {:.0} x {:.0} and within {:.0} px.", c.slot_size[0], c.slot_size[1], c.max_offset)
            }
        ),
        _ => format!("Nothing fills the EDIT slot at x {:.0}, y {:.0} yet.", c.slot[0], c.slot[1]),
    };
    Ok(Verdict { solved: draws && boxed, found: format!("{line_text}. {box_text}") })
}

//! Lesson 9, Three screens (pre-compose / nesting): the three screens show one composition,
//! `comp`, whose `badge` is switched off. Solved when, inside `comp`, the badge (or any shape
//! layer the scene did not author, see `cardLayers`) is switched on, at least `minOpacity` at
//! `at` s, centred within `slotTolerance` px of `slot` and `minSize`..`maxSize` px wide; and every
//! layer in `screens` still shows `comp` (a patch painted over one screen does not count).

use assembly_motion_engine as ec;
use serde::Deserialize;

use super::{Lesson, Scene, Verdict, spec};
use crate::Session;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Spec {
    comp: String,
    screens: Vec<String>,
    badge: String,
    card_layers: Vec<String>,
    slot: [f64; 2],
    slot_tolerance: f64,
    at: f64,
    min_opacity: f64,
    min_size: f64,
    max_size: f64,
}

/// One candidate badge inside the shared composition, as seen at the check time.
struct Seen {
    name: String,
    on: bool,
    opacity: f64,
    centre: [f64; 2],
    width: f64,
}

pub fn check(s: &Session, lesson: &Lesson) -> Result<Verdict, String> {
    let c: Spec = spec(lesson)?;
    let scene = Scene::of(s, lesson)?;
    let project = &scene.work.project;
    let (id, comp) = project
        .items
        .values()
        .find_map(|i| i.as_comp().filter(|_| i.name == c.comp).map(|comp| (i.id, comp)))
        .ok_or_else(|| format!("There is no composition named \"{}\".", c.comp))?;
    for name in &c.screens {
        let shows = matches!(scene.layer(name)?.source, ec::project::LayerSource::Comp { item } if item == id);
        if !shows {
            return Ok(Verdict { solved: false, found: format!("{name} no longer shows {}, so it would not change with the others.", c.comp) });
        }
    }
    let time = ec::time::Tick(assembly_time::Tick::from_seconds_f64(c.at).0);
    let ctx = ec::render::EvalCtx { expr: Some(crate::podcast_graphics::EXPR), ..ec::render::EvalCtx::new(project, id, comp, time) };
    let seen: Vec<Seen> = comp
        .layers
        .iter()
        .filter(|l| {
            l.name == c.badge || (matches!(l.source, ec::project::LayerSource::Shape) && !c.card_layers.contains(&l.name) && !l.name.starts_with("Hint "))
        })
        .map(|l| {
            let m = ctx.world_matrix(l);
            let b = ec::render::content_bounds(&ctx, l).unwrap_or([0.0; 4]);
            let mid = m.apply(ec::geom::vec3((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0, 0.0));
            let sx = m.0[0][0].hypot(m.0[1][0]);
            Seen { name: l.name.clone(), on: l.switches.video, opacity: ctx.opacity(l) * 100.0, centre: [mid.x, mid.y], width: (b[2] - b[0]).abs() * sx }
        })
        .collect();
    let fits = |b: &Seen| {
        b.on && b.opacity >= c.min_opacity
            && (b.centre[0] - c.slot[0]).hypot(b.centre[1] - c.slot[1]) <= c.slot_tolerance
            && (c.min_size..=c.max_size).contains(&b.width)
    };
    if let Some(b) = seen.iter().find(|b| fits(b)) {
        let found = format!("{} is on inside {} at x {:.0}, y {:.0}, so all {} screens show it.", b.name, c.comp, b.centre[0], b.centre[1], c.screens.len());
        return Ok(Verdict { solved: true, found });
    }
    let found = match seen.iter().find(|b| b.name == c.badge).or(seen.first()) {
        None => format!("There is no {} inside {}.", c.badge, c.comp),
        Some(b) if !b.on => format!("{} is switched off inside {}, the composition all {} screens share.", b.name, c.comp, c.screens.len()),
        Some(b) if b.opacity < c.min_opacity => {
            format!("{} is at {:.0} % opacity at {:.0} s; it needs at least {:.0} %.", b.name, b.opacity, c.at, c.min_opacity)
        }
        Some(b) => format!(
            "{} sits at x {:.0}, y {:.0}, {:.0} px wide, inside {}; its slot is x {:.0}, y {:.0}.",
            b.name, b.centre[0], b.centre[1], b.width, c.comp, c.slot[0], c.slot[1]
        ),
    };
    Ok(Verdict { solved: false, found })
}

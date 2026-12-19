//! Lesson 2, Review arm: the forearm has to hang from the upper arm, turning round its end.
//! Solved when Forearm's parent is Upper arm (directly or through other layers); at every one of
//! `anchorAt` its anchor point sits within `maxAnchorGap` px of the elbow (`elbow`, in Upper
//! arm's layer space); and between `reviewBetween` the loupe's centre comes within `maxReviewGap`
//! px of each of `frames`.

use assembly_motion_engine as ec;
use serde::Deserialize;

use super::{Lesson, Scene, Verdict, samples, spec};
use crate::Session;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Spec {
    forearm: String,
    upper_arm: String,
    elbow: [f64; 2],
    anchor_at: Vec<f64>,
    max_anchor_gap: f64,
    loupe: String,
    frames: Vec<[f64; 2]>,
    review_between: [f64; 2],
    step: f64,
    max_review_gap: f64,
}

fn dist(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

pub fn check(s: &Session, lesson: &Lesson) -> Result<Verdict, String> {
    let c: Spec = spec(lesson)?;
    let scene = Scene::of(s, lesson)?;
    let comp = scene.comp()?;
    let upper = scene.layer(&c.upper_arm)?.id;
    let elbow = |t: f64| -> Result<[f64; 2], String> {
        let ctx = scene.ctx(t)?;
        let p = ctx.world_matrix(scene.layer(&c.upper_arm)?).apply(ec::geom::vec3(c.elbow[0], c.elbow[1], 0.0));
        Ok([p.x, p.y])
    };
    // Largest distance between the forearm's anchor and the elbow at the sample times.
    let mut gap: f64 = 0.0;
    for t in &c.anchor_at {
        gap = gap.max(dist(scene.pose(&c.forearm, *t)?.anchor, elbow(*t)?));
    }
    let Some(&first) = c.anchor_at.first() else { return Err("Lesson 2's check spec has no sample times.".into()) };
    // Parent chain (bounded: a cycle cannot loop forever).
    let mut parent = scene.layer(&c.forearm)?.parent;
    let mut attached = false;
    for _ in 0..comp.layers.len() {
        let Some(id) = parent else { break };
        if id == upper {
            attached = true;
            break;
        }
        parent = comp.layer(id).and_then(|l| l.parent);
    }
    if !attached {
        let who = match scene.layer(&c.forearm)?.parent.and_then(|id| comp.layer(id)) {
            Some(p) => format!("{}'s parent is {}, not {}", c.forearm, p.name, c.upper_arm),
            None => format!("{} has no parent", c.forearm),
        };
        let at = dist(scene.pose(&c.forearm, first)?.anchor, elbow(first)?);
        return Ok(Verdict {
            solved: false,
            found: format!("{who}: at {first:.0} s its anchor is {at:.0} px from the elbow while {} swings on.", c.upper_arm),
        });
    }
    let times = samples(c.review_between[0], c.review_between[1], c.step);
    let loupe = times.iter().map(|t| scene.pose(&c.loupe, *t).map(|p| p.anchor)).collect::<Result<Vec<_>, _>>()?;
    let closest: Vec<f64> = c.frames.iter().map(|f| loupe.iter().map(|p| dist(*p, *f)).fold(f64::INFINITY, f64::min)).collect();
    let reviews = !closest.is_empty() && closest.iter().all(|d| *d <= c.max_review_gap);
    let solved = gap <= c.max_anchor_gap && reviews;
    let near = closest.iter().map(|d| format!("{d:.0}")).collect::<Vec<_>>().join(", ");
    let measured = format!(
        "{} hangs from {}; its anchor is at most {gap:.0} px from the elbow, and the loupe comes within {near} px of the frames still to review",
        c.forearm, c.upper_arm
    );
    let found = if solved {
        format!("{measured}.")
    } else {
        format!(
            "{measured}. The anchor has to sit within {:.0} px of the elbow and the loupe within {:.0} px of each frame.",
            c.max_anchor_gap, c.max_review_gap
        )
    };
    Ok(Verdict { solved, found })
}

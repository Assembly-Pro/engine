//! Lesson 8, Dot ring (expressions): six dots have no Position code, so they fall out of the
//! ring. Solved when every dot in `dots` is within `tolerance` px of its place in the ring
//! (measured on the solved build, one point per entry of `times`). Expressions or keys both count.

use std::collections::BTreeMap;

use serde::Deserialize;

use super::{Lesson, Scene, Verdict, spec};
use crate::Session;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Spec {
    times: Vec<f64>,
    /// Dot name -> its place at each of `times`.
    dots: BTreeMap<String, Vec<[f64; 2]>>,
    tolerance: f64,
}

pub fn check(s: &Session, lesson: &Lesson) -> Result<Verdict, String> {
    let c: Spec = spec(lesson)?;
    let scene = Scene::of(s, lesson)?;
    let mut placed = 0;
    let mut first_off = None;
    for (dot, places) in &c.dots {
        let mut off = None;
        for (t, want) in c.times.iter().zip(places) {
            let at = scene.pose(dot, *t)?.anchor;
            if (at[0] - want[0]).hypot(at[1] - want[1]) > c.tolerance {
                off = Some((*t, at, *want));
                break;
            }
        }
        match off {
            None => placed += 1,
            Some(o) => {
                first_off.get_or_insert((dot.as_str(), o));
            }
        }
    }
    let total = c.dots.len();
    let found = match first_off {
        None => format!("All {total} dots are back in the ring and turn with it."),
        Some((dot, (t, at, want))) => format!(
            "{placed} of {total} dots are back in the ring. At {t:.0} s {dot} is at x {:.0}, y {:.0}; its place is x {:.0}, y {:.0}.",
            at[0], at[1], want[0], want[1]
        ),
    };
    Ok(Verdict { solved: first_off.is_none(), found })
}

//! Lesson 1, Bounce (keyframes + easing): the ball must finish its trip across the words.
//! Sampled every `step` from `from` to `to`, the ball's centre comes within `tolX` / `tolY` px of
//! each spot in order (LAUGHS, ENERGY, STYLE), and from `restAfter` on it stays within
//! `restWithin` px of the last one. Refused: moving the words (each within `wordTolerance` px of
//! where it was authored).

use serde::Deserialize;

use super::{Lesson, Scene, Verdict, samples, spec};
use crate::Session;

#[derive(Deserialize)]
struct Spot {
    word: String,
    at: [f64; 2],
}

#[derive(Deserialize)]
struct Word {
    layer: String,
    at: [f64; 2],
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Spec {
    ball: String,
    from: f64,
    to: f64,
    step: f64,
    spots: Vec<Spot>,
    tol_x: f64,
    tol_y: f64,
    rest_after: f64,
    rest_within: f64,
    words: Vec<Word>,
    word_tolerance: f64,
}

/// "A", "A and B", "A, B and C".
fn list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

pub fn check(s: &Session, lesson: &Lesson) -> Result<Verdict, String> {
    let c: Spec = spec(lesson)?;
    let scene = Scene::of(s, lesson)?;
    for w in &c.words {
        let at = scene.pose(&w.layer, c.from)?.anchor;
        if (at[0] - w.at[0]).abs() > c.word_tolerance || (at[1] - w.at[1]).abs() > c.word_tolerance {
            return Ok(Verdict {
                solved: false,
                found: format!("{} moved to x {:.0}, y {:.0}. Leave the words where they are and move the ball.", w.layer, at[0], at[1]),
            });
        }
    }
    let Some(last) = c.spots.last() else { return Err("Lesson 1's check spec has no spots.".into()) };
    let times = samples(c.from, c.to, c.step);
    let Some(end_t) = times.last().copied() else { return Err("Lesson 1's check spec has no sample times.".into()) };
    // Landings in order: the first sample near spot 1, then the first later one near spot 2...
    let mut landed: Vec<String> = vec![];
    let mut away_after_rest: Option<(f64, [f64; 2])> = None;
    for t in &times {
        let p = scene.pose(&c.ball, *t)?.anchor;
        if let Some(spot) = c.spots.get(landed.len())
            && (p[0] - spot.at[0]).abs() <= c.tol_x
            && (p[1] - spot.at[1]).abs() <= c.tol_y
        {
            landed.push(format!("{} at {t:.1} s", spot.word));
        }
        if *t >= c.rest_after - 1e-9 && away_after_rest.is_none() && (p[0] - last.at[0]).hypot(p[1] - last.at[1]) > c.rest_within {
            away_after_rest = Some((*t, p));
        }
    }
    let end = scene.pose(&c.ball, end_t)?.anchor;
    let missed: Vec<String> = c.spots.iter().skip(landed.len()).map(|s| s.word.clone()).collect();
    let found = match (missed.is_empty(), away_after_rest) {
        (true, None) => format!("The ball lands on {}, and rests on {}.", list(&landed), last.word),
        (true, Some((t, p))) => {
            format!("The ball lands on {}, but at {t:.1} s it is at x {:.0}, y {:.0} instead of resting on {}.", list(&landed), p[0], p[1], last.word)
        }
        (false, _) if landed.is_empty() => {
            format!(
                "The ball ends at x {:.0}, y {:.0} and lands on none of {}. The dashed circles show where it should come down.",
                end[0],
                end[1],
                list(&missed)
            )
        }
        (false, _) => format!("The ball lands on {}, then misses {}; it ends at x {:.0}, y {:.0}.", list(&landed), list(&missed), end[0], end[1]),
    };
    Ok(Verdict { solved: missed.is_empty() && away_after_rest.is_none(), found })
}

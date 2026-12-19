//! Lesson 10, Assembled (the finale). Solved when the gap before the End card is closed (the
//! clip before it on its track ends within `maxGap` seconds of its start) and the End card clip's
//! `nameLayer` text, at the middle of the clip, is neither empty nor `placeholder`. It also reports
//! how many squares are lit in the `squares` clip (lessons 1-9), which does not decide the verdict.

use assembly_motion_engine as ec;
use assembly_time::Tick;
use serde::Deserialize;

use super::{Lesson, Scene, Verdict, spec};
use crate::Session;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Spec {
    end_card: String,
    name_layer: String,
    placeholder: String,
    squares: String,
    max_gap: f64,
}

pub fn check(s: &Session, lesson: &Lesson) -> Result<Verdict, String> {
    let c: Spec = spec(lesson)?;
    let q = s.active_sequence().ok_or("No sequence is open.")?;
    let clip_named = |name: &str| q.video_tracks.iter().flat_map(|t| &t.items).find(|it| it.name == name && s.project.podcast_graphics.contains_key(&it.item));
    let squares = clip_named(&c.squares).and_then(|it| Scene::item(s, it.item).ok()).map(|sc| lit(&sc)).unwrap_or_default();
    let it = clip_named(&c.end_card).ok_or_else(|| format!("The clip \"{}\" is not in the open sequence.", c.end_card))?;
    // The gap: from the end of the last clip before the End card on its track to its start.
    let before = q
        .video_tracks
        .iter()
        .find(|t| t.items.iter().any(|o| o.id == it.id))
        .and_then(|t| t.items.iter().map(|o| o.start + o.duration).filter(|e| *e <= it.start).max());
    let gap = (it.start - before.unwrap_or(Tick::ZERO)).seconds();
    let closed = gap <= c.max_gap;
    let scene = Scene::item(s, it.item)?;
    let mid = it.source_time_at(it.start + Tick(it.duration.0 / 2)).seconds();
    let layer = scene.layer(&c.name_layer)?;
    let name = scene.ctx(mid).ok().and_then(|ctx| ec::render::text::source_text(&ctx, layer)).map(|d| d.text.trim().to_string()).unwrap_or_default();
    let signed = !name.is_empty() && !name.eq_ignore_ascii_case(&c.placeholder);
    let cut = if closed { "The cut into the end card is closed.".to_string() } else { format!("There is a {gap:.1} s gap before the end card.") };
    let credit = if signed { format!("The end card is signed \"{name}\".") } else { format!("The end card still says \"{name}\".") };
    let solved = closed && signed;
    let found = format!("{cut} {credit} {squares}");
    Ok(Verdict { solved, found: found.trim_end().to_string() })
}

/// "Squares lit: 7 of 9 (lessons 6 and 8 left)." from `Light 1..9`.
fn lit(scene: &Scene) -> String {
    let dark: Vec<usize> = (1..=9)
        .filter(|n| {
            let o = scene.ctx(0.0).ok().zip(scene.layer(&format!("Light {n}")).ok()).and_then(|(ctx, l)| l.transform().map(|tr| ctx.f(l, tr, "opacity", 0.0)));
            o.is_none_or(|o| o <= 50.0)
        })
        .collect();
    let on = 9 - dark.len();
    match dark.as_slice() {
        [] => "Squares lit: 9 of 9.".to_string(),
        _ if on == 0 => "Squares lit: 0 of 9.".to_string(),
        [n] => format!("Squares lit: {on} of 9 (lesson {n} left)."),
        [rest @ .., last] => {
            format!("Squares lit: {on} of 9 (lessons {} and {last} left).", rest.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "))
        }
    }
}

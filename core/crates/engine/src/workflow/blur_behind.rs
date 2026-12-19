//! `blur_behind` on `graphic.create` / `graphic.place` (center_modal and full_screen layouts): the video under each
//! placed graphic is blurred for exactly the graphic's time by one adjustment layer named "Blur behind" with a
//! Gaussian Blur, on a "Blur behind" track right under the graphic. Editable like any adjustment layer (change the
//! blurriness, trim it, disable it). A rerun first clears the blur layers overlapping the new graphic's time, so the
//! blur is replaced instead of stacked.
use crate::Session;
use assembly_project::{ClipId, Sequence};
use assembly_time::Tick;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// The blur layer's name and its track's name.
pub const NAME: &str = "Blur behind";
/// Layouts that may blur what is behind them (a corner card leaves the speaker in view).
pub const LAYOUTS: [&str; 2] = ["center_modal", "full_screen"];

/// The `blur_behind` setting (Gaussian blurriness; 0 or missing = off) for this layout.
pub fn setting(settings: &Value, layout: Option<&str>) -> Result<Option<f64>, (&'static str, String)> {
    let Some(amount) = settings["blur_behind"].as_f64().filter(|n| n.is_finite() && *n > 0.0) else { return Ok(None) };
    if !layout.is_some_and(|l| LAYOUTS.contains(&l)) {
        return Err(("invalid_settings", "Blur behind needs the center_modal or full_screen layout".into()));
    }
    Ok(Some(amount.min(500.0)))
}

/// Graphic clips on the open sequence: (id, track index from 0, start, end).
fn graphics(s: &Session) -> Vec<(ClipId, usize, Tick, Tick)> {
    let Some(q) = s.active_sequence() else { return vec![] };
    q.video_tracks
        .iter()
        .enumerate()
        .flat_map(|(k, t)| t.items.iter().map(move |it| (k, it)))
        .filter(|(_, it)| s.project.podcast_graphics.contains_key(&it.item))
        .map(|(k, it)| (it.id, k, it.start, it.end()))
        .collect()
}

/// Run `place` (the graphic commands), then blur under every graphic it placed when `amount` is set.
pub fn around(work: &mut Session, amount: Option<f64>, place: impl FnOnce(&mut Session) -> crate::Result<()>) -> crate::Result<()> {
    let Some(amount) = amount else { return place(work) };
    let before: BTreeSet<ClipId> = graphics(work).into_iter().map(|g| g.0).collect();
    place(work)?;
    let placed: Vec<ClipId> = graphics(work).into_iter().map(|g| g.0).filter(|c| !before.contains(c)).collect();
    for clip in placed {
        under(work, clip, amount)?;
    }
    Ok(())
}

fn run(work: &mut Session, id: &str, params: Value) -> crate::Result<Value> {
    if !super::graphic_steps::EMITS.contains(&id) || !crate::podcast_assistant::project_edit(id) {
        return Err(crate::commands::bad("blur_behind", format!("`{id}` is not an allowed editor action")));
    }
    crate::assistant_parameters::validate_proposal(id, &params)?;
    work.execute(id, params)
}

fn find(work: &Session, clip: ClipId) -> crate::Result<(usize, Tick, Tick)> {
    graphics(work)
        .into_iter()
        .find(|g| g.0 == clip)
        .map(|g| (g.1, g.2, g.3))
        .ok_or_else(|| crate::commands::bad("blur_behind", "the placed graphic is missing"))
}

fn free(q: &Sequence, k: usize, a: Tick, b: Tick) -> bool {
    q.video_tracks.get(k).is_some_and(|t| t.name == NAME && !t.items.iter().any(|it| it.start < b && a < it.end()))
}

fn under(work: &mut Session, clip: ClipId, amount: f64) -> crate::Result<()> {
    let (_, a, b) = find(work, clip)?;
    let q = work.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    let old: Vec<u64> =
        q.video_tracks.iter().filter(|t| t.name == NAME).flat_map(|t| &t.items).filter(|it| it.start < b && a < it.end()).map(|it| it.id.0).collect();
    if !old.is_empty() {
        run(work, "timeline.select", json!({"clips":old,"linked":false}))?;
        run(work, "edit.clear", json!({}))?;
    }
    let (k, a, b) = find(work, clip)?;
    if k == 0 {
        // ponytail: a graphic on V1 has no video under it to blur.
        return Ok(());
    }
    let q = work.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    // Tracks are named from 1 (V1 = index 0); the blur goes on the track right under the graphic.
    let track = if free(q, k - 1, a, b) {
        k
    } else {
        run(work, "sequence.addTracks", json!({"video":1,"audio":0,"videoPlacement":format!("V{k}")}))?;
        run(work, "timeline.setTrack", json!({"track":format!("V{}", k + 1),"name":NAME}))?;
        k + 1
    };
    let duration = b - a;
    let item = run(work, "file.newAdjustmentLayer", json!({"seconds":duration.seconds() + 1.0}))?["item"]
        .as_u64()
        .ok_or_else(|| crate::commands::bad("blur_behind", "no adjustment layer"))?;
    run(work, "clip.rename", json!({"item":item,"name":NAME}))?;
    let placed = run(work, "timeline.place", json!({"item":item,"track":format!("V{track}"),"time":a.0,"sourceIn":0,"duration":duration.0,"audio":false}))?;
    let id = placed["clips"][0].as_u64().ok_or_else(|| crate::commands::bad("blur_behind", "the blur layer was not placed"))?;
    run(work, "effects.apply", json!({"clips":[id],"effect":"gaussian_blur"}))?;
    run(work, "effects.setParam", json!({"clip":id,"effect":"gaussian_blur","param":"blurriness","value":amount}))?;
    run(work, "effects.setParam", json!({"clip":id,"effect":"gaussian_blur","param":"repeat_edge","value":true}))?;
    Ok(())
}

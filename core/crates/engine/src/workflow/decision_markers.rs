//! Decision markers (editability rule 4): every timeline decision a step makes that a reviewer would want to find
//! gets a sequence marker. The text is built from step data and transcript words in one fixed pattern per kind,
//! never written by AI (decision 3, 2026-11-04).
//!
//! Colour key, one colour per kind:
//! - Magenta `Removed (<step>): "first words..." to "...last words"`: a passage a step cut out; at the cut point.
//! - Mango: kept for compatibility; cleanup cuts (pause, filler, repeat, restart) are no longer marked on the
//!   timeline (too many and too small to review there; the step's review lists them).
//! - Cerulean `Camera exception: <camera> <start>-<end> s`: a camera forced for a range; spans the range.
//! - Forest `Marked (<step>): "<words>"`: a moment a judgment step marks.
//!
//! (Rose and Teal stay the episode import's own colours for saved, not applied, sheet decisions.)
//!
//! The comment is `Step: <node id>`: it says which step made the marker, and a rerun of that step replaces exactly
//! its own markers instead of stacking duplicates.
use crate::Session;
use assembly_project::{Label, Marker, MarkerId, MarkerKind};
use assembly_time::Tick;

pub const REMOVED: Label = Label::Magenta;
pub const CLEANUP: Label = Label::Mango;
pub const CAMERA: Label = Label::Cerulean;
pub const MARKED: Label = Label::Forest;
/// Words shown from each end of a quoted range.
const EDGE_WORDS: usize = 3;

/// The marker comment that identifies the step that made it.
pub fn owner(step: &str) -> String {
    format!("Step: {step}")
}

/// A node id as a readable label: `interruptions` -> `Interruptions`, `cut_tangents` -> `Cut tangents`.
pub fn step_label(id: &str) -> String {
    let words = id.replace(['_', '-'], " ");
    let mut chars = words.trim().chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// Quoted transcript words: whole when few, else `"a b c..." to "...x y z"`. Empty when nothing was said.
pub fn quote<'a>(words: impl IntoIterator<Item = &'a str>) -> String {
    let words: Vec<&str> = words.into_iter().map(str::trim).filter(|w| !w.is_empty()).collect();
    match words.len() {
        0 => String::new(),
        n if n <= 2 * EDGE_WORDS => format!("\"{}\"", words.join(" ")),
        n => format!("\"{}...\" to \"...{}\"", words[..EDGE_WORDS].join(" "), words[n - EDGE_WORDS..].join(" ")),
    }
}

/// `Removed (<step>): <quote>`, or `Removed (<step>): 2.5 s` when the range has no transcript words.
pub fn removed<'a>(step: &str, words: impl IntoIterator<Item = &'a str>, duration: Tick) -> String {
    let said = quote(words);
    format!("Removed ({}): {}", step_label(step), if said.is_empty() { format!("{:.1} s", duration.seconds()) } else { said })
}

/// Replace the markers `owner` made on the active sequence with `new` (start, duration, name, colour).
pub fn replace(s: &mut Session, owner: &str, new: Vec<(Tick, Tick, String, Label)>) -> crate::Result<()> {
    if new.is_empty() && !s.active_sequence().is_some_and(|q| q.markers.iter().any(|m| m.comment == owner)) {
        return Ok(());
    }
    s.edit_sequence("Decision markers", |q, ctx, _| {
        q.markers.retain(|m| m.comment != owner);
        for (start, duration, name, color) in new {
            q.markers.push(Marker { id: MarkerId(ctx.alloc()), start, duration, name, comment: owner.to_owned(), kind: MarkerKind::Comment, color });
        }
        q.markers.sort_by_key(|m| m.start);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_follows_the_fixed_pattern() {
        assert_eq!(step_label("cut_tangents"), "Cut tangents");
        assert_eq!(quote(["um"]), "\"um\"");
        let long = "okay buddy so anyway uh where were we".split(' ');
        assert_eq!(removed("interruptions", long, Tick::ZERO), "Removed (Interruptions): \"okay buddy so...\" to \"...where were we\"");
        assert_eq!(removed("x", [], Tick::from_seconds_f64(2.5)), "Removed (X): 2.5 s");
    }
}

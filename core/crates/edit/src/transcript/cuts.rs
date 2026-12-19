//! Caption pages never cross a cut: the edit points of the picture that carries the speaker, and
//! the helpers [`super::caption_blocks`] uses to break and clamp pages there.
//!
//! The speaker's picture tracks are the enabled video tracks holding an item linked to (or showing
//! the same media as) an audio item the words are heard through; when there is none (separate
//! camera files without links), every enabled video track counts. A cut is the start or end of an
//! enabled item on those tracks, except where two items of the same shot touch: same source media
//! and same multi-camera angle. That covers through edits and the jump cuts filler/pause removal
//! leaves inside one shot (the source skips ahead); a cut to other media or another camera angle
//! (a real shot change) still breaks pages, and so does a jump to another moment of the same
//! source ([`JUMP`] seconds or more skipped, or a skip right after a sentence end).

use std::collections::BTreeSet;

use assembly_project::{ClipId, ItemId, Sequence, TrackItem};
use assembly_time::{FrameRate, Tick};

use super::SeqWord;

/// Sorted, distinct edit points (sequence time) of the picture that carries the speaker of
/// `words`.
pub fn speaker_cuts(seq: &Sequence, words: &[SeqWord]) -> Vec<Tick> {
    let clips: BTreeSet<ClipId> = words.iter().map(|w| w.clip).collect();
    let mut links: BTreeSet<u64> = BTreeSet::new();
    let mut media: BTreeSet<ItemId> = BTreeSet::new();
    for it in seq.audio_tracks.iter().flat_map(|t| &t.items).filter(|it| clips.contains(&it.id)) {
        links.extend(it.link);
        media.insert(it.item);
    }
    let tracks: Vec<_> = seq.video_tracks.iter().filter(|t| t.enabled).collect();
    let speaker: Vec<_> = tracks
        .iter()
        .copied()
        .filter(|t| t.items.iter().any(|it| it.enabled && (it.link.is_some_and(|l| links.contains(&l)) || media.contains(&it.item))))
        .collect();
    let chosen = if speaker.is_empty() { tracks } else { speaker };
    let mut cuts = BTreeSet::new();
    for t in chosen {
        let mut items: Vec<_> = t.items.iter().filter(|it| it.enabled).collect();
        items.sort_by_key(|it| it.start);
        for (k, it) in items.iter().enumerate() {
            let joined_left = k > 0 && items.get(k - 1).is_some_and(|p| same_shot(p, it) && !new_moment(p, it, words));
            let joined_right = items.get(k + 1).is_some_and(|n| same_shot(it, n) && !new_moment(it, n, words));
            if !joined_left {
                cuts.insert(it.start);
            }
            if !joined_right {
                cuts.insert(it.end());
            }
        }
    }
    cuts.into_iter().collect()
}

/// Whether adjacent items `a` (left) and `b` (right) touch and show the same shot: same source
/// media and multi-camera angle, wherever `b` picks up in the source (through edit or jump cut).
fn same_shot(a: &TrackItem, b: &TrackItem) -> bool {
    a.end() == b.start && a.item == b.item && a.multicam == b.multicam
}

/// Source seconds skipped at a join of one shot that make it another moment (a jump between answers), whatever
/// is said there.
const JUMP: f64 = 10.0;

/// Whether touching items `a` and `b` of one shot jump to another moment of the source: the source skips
/// [`JUMP`] seconds or more, or skips at all right after a sentence end (the last word heard before the join).
fn new_moment(a: &TrackItem, b: &TrackItem, words: &[SeqWord]) -> bool {
    let skip = (b.source_in.seconds() - (a.source_in.seconds() + a.duration.seconds() * a.speed)).abs();
    if skip < 0.05 {
        return false;
    }
    let ended =
        words.iter().filter(|w| mid(w) < a.end()).max_by_key(|w| w.end).is_some_and(|w| w.text.trim_end_matches(['"', '\'', ')']).ends_with(['.', '?', '!']));
    skip >= JUMP || ended
}

/// Which stretch between cuts `t` falls in (0 = before the first cut).
pub(super) fn segment(cuts: &[Tick], t: Tick) -> usize {
    cuts.partition_point(|c| *c <= t)
}

/// Middle of a word (what decides its side of a cut).
pub(super) fn mid(w: &SeqWord) -> Tick {
    Tick(w.start.0 + (w.end.0 - w.start.0).max(0) / 2)
}

/// Pull `start`/`end` (frame-snapped) inside the stretch between cuts that holds `at`, keeping at
/// least one frame.
pub(super) fn clamp_to_cuts(cuts: &[Tick], at: Tick, start: &mut Tick, end: &mut Tick, rate: FrameRate) {
    let s = segment(cuts, at);
    let fd = rate.frame_duration();
    if let Some(lo) = s.checked_sub(1).and_then(|i| cuts.get(i)) {
        let mut lo_f = rate.snap(*lo);
        if lo_f < *lo {
            lo_f += fd;
        }
        if *start < lo_f {
            *start = lo_f;
        }
    }
    if let Some(hi) = cuts.get(s) {
        let hi_f = rate.snap(*hi);
        if *end > hi_f {
            *end = hi_f;
        }
    }
    if *end < *start + fd {
        *end = *start + fd;
    }
}

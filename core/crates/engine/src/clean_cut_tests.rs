//! The clean-cut rules: pause classes and targets, the join geometry, "most, not all" um's, frame rounding.
use super::*;
use crate::audio_analysis::{Analysis, FillerCut, InWord};

fn w(start: f64, end: f64, text: &str, speaker: u32) -> InWord {
    InWord { start, end, text: text.into(), speaker }
}

#[test]
fn a_pause_is_a_beat_after_punctuation_or_a_new_speaker_and_dead_air_mid_sentence() {
    let words =
        [w(0.0, 0.5, "Why", 0), w(0.5, 1.0, "now?", 0), w(2.0, 2.4, "Because", 0), w(2.4, 2.8, "it", 0), w(3.5, 3.9, "works.", 0), w(5.0, 5.4, "Yes", 1)];
    assert_eq!(classify(&words, 1.5, false), QUESTION);
    assert_eq!(classify(&words, 3.1, false), MID);
    assert_eq!(classify(&words, 4.5, false), SPEAKER_CHANGE);
    let words = [w(0.0, 0.5, "Done.", 0), w(1.0, 1.2, "um", 0), w(2.0, 2.4, "Next", 0)];
    assert_eq!(classify(&words, 1.5, false), MID, "the um is the word before");
    assert_eq!(classify(&words, 1.5, true), SENTENCE_END, "fillers ignored: the full stop counts");
}

#[test]
fn each_class_keeps_its_own_air_and_short_pauses_stay_whole() {
    let r = Rules { pauses: Some(None), ..Default::default() };
    assert!((r.kept(MID, 1.2) - 0.25).abs() < 1e-9);
    assert!((r.kept(MID, 0.45) - 0.45).abs() < 1e-9, "under 0.5 s mid-sentence stays");
    assert!((r.kept(SENTENCE_END, 2.0) - 0.5).abs() < 1e-9);
    assert!((r.kept(QUESTION, 0.7) - 0.7).abs() < 1e-9, "a beat under 0.8 s stays");
    assert!((r.kept(SPEAKER_CHANGE, 1.5) - 0.65).abs() < 1e-9);
    // seconds given: pauses over that go (any class), never keeping more than that
    let r = Rules { pauses: Some(Some(0.4)), ..Default::default() };
    assert!((r.kept(SENTENCE_END, 0.6) - 0.4).abs() < 1e-9);
    assert!((r.kept(MID, 0.6) - 0.25).abs() < 1e-9);
    // keepSeconds given: that air everywhere (never under the two guards)
    let r = Rules { pauses: Some(None), keep: Some(0.05), ..Default::default() };
    assert!((r.kept(SENTENCE_END, 2.0) - 0.14).abs() < 1e-9);
}

fn analysis(pauses: Vec<(f64, f64, &str)>, fillers: Vec<FillerCut>) -> Analysis {
    Analysis { duration: 60.0, pauses: pauses.into_iter().map(|(a, b, c)| (a, b, c.to_string())).collect(), filler_cuts: fillers, ..Default::default() }
}

#[test]
fn a_long_pause_loses_its_middle_with_both_edges_well_inside_the_quiet() {
    let an = analysis(vec![(2.0, 4.0, SENTENCE_END), (6.0, 6.3, MID)], vec![]);
    let p = plan(&an, 0.0, 10.0, &Rules { pauses: Some(None), ..Default::default() }, 30.0);
    assert_eq!(p.pauses_cut, 1, "{p:?}");
    let [(a0, n0), (a1, n1)] = p.pieces[..] else { panic!("{p:?}") };
    let out = a0 + n0 as f64 / 30.0;
    assert!(a0 == 0.0 && (out - 2.275).abs() <= 1.0 / 60.0 + 1e-9, "55% of the 0.5 s kept after the last sound: {out}");
    assert!((a1 - 3.775).abs() < 1e-9, "45% before the next: {a1}");
    assert!(out - 2.0 >= GUARD - 1.0 / 60.0 && 4.0 - a1 >= GUARD);
    assert!((a1 + n1 as f64 / 30.0 - 10.0).abs() <= 1.0 / 60.0);
    // the 0.3 s mid-sentence pause stays whole; pauses off: nothing is cut
    assert!(plan(&an, 0.0, 10.0, &Rules::default(), 30.0).pieces.len() == 1);
}

fn filler(start: f64, end: f64, l: Option<[f64; 2]>, r: Option<[f64; 2]>, lo: f64, ro: f64, keep: &str) -> FillerCut {
    FillerCut { text: "um".into(), start, end, keep: keep.into(), lo, ro, quiet_l: l, quiet_r: r, class: SENTENCE_END.into() }
}

#[test]
fn an_um_glued_to_the_next_word_is_cut_at_its_onset_exactly_and_others_are_reported() {
    // "...done. [1 s quiet] um-if ...": quiet before, glued after (the onset of "if" is at 3.137)
    let glued = filler(3.0, 3.13, Some([2.0, 3.0]), None, 3.0, 3.137, "");
    let kept = filler(7.0, 7.3, None, None, 7.0, 7.3, "opens an answer after a question");
    let an = analysis(vec![(2.0, 3.0, SENTENCE_END)], vec![glued, kept]);
    let rules = Rules { pauses: Some(None), fillers: vec!["um".into()], ..Default::default() };
    let p = plan(&an, 0.0, 10.0, &rules, 30.0);
    assert_eq!((p.fillers_cut, p.pauses_cut), (1, 0), "the pause under the um's cut is not cut twice: {p:?}");
    let (a1, _) = p.pieces[1];
    assert!((a1 - 3.137).abs() < 1e-9, "the in point is the word's real onset, to the millisecond: {a1}");
    let out = p.pieces[0].0 + p.pieces[0].1 as f64 / 30.0;
    assert!((out - 2.5).abs() <= 1.0 / 60.0 + 1e-9, "0.5 s of the pause stays before the cut (sentence end): {out}");
    assert_eq!(p.left_in.len(), 1);
    assert_eq!(p.left_in[0]["why"], "opens an answer after a question");
    // only the listed fillers
    assert_eq!(plan(&an, 0.0, 10.0, &Rules { fillers: vec!["uh".into()], ..Default::default() }, 30.0).pieces.len(), 1);
    // a 0.6 s pause after a full stop is a beat under 0.8 s: all of it stays, only the um goes
    let an = analysis(vec![], vec![filler(3.0, 3.13, Some([2.4, 3.0]), None, 3.0, 3.137, "")]);
    let p = plan(&an, 0.0, 10.0, &rules, 30.0);
    assert!((p.pieces[0].0 + p.pieces[0].1 as f64 / 30.0 - 3.0).abs() <= 1.0 / 60.0 + 1e-9, "{p:?}");
}

#[test]
fn an_exact_out_point_stays_exact_and_the_piece_start_in_quiet_takes_the_rounding() {
    // "... word um[glued before] ... next": out at the word's end (exact), pause after
    let f = filler(5.0, 5.2, None, Some([5.2, 6.0]), 4.987, 5.2, "");
    let an = analysis(vec![(1.0, 2.0, MID), (5.2, 6.0, MID)], vec![f]);
    let rules = Rules { pauses: Some(None), fillers: vec!["um".into()], ..Default::default() };
    let p = plan(&an, 0.0, 10.0, &rules, 30.0);
    assert_eq!(p.pieces.len(), 3, "{p:?}");
    let (a1, n1) = p.pieces[1];
    assert!((a1 + n1 as f64 / 30.0 - 4.987).abs() < 1e-9, "the out point sits at the sound edge: {p:?}");
    // the 1 s mid-sentence pause keeps 0.25 s: in at 1.8875, moved by under half a frame, still in the quiet
    assert!((a1 - 1.8875).abs() <= 1.0 / 60.0 && 2.0 - a1 >= GUARD - 1.0 / 60.0, "{a1}");
}

// ------------------------------------------------------------------ measuring on synthetic sound

/// A deterministic noise source in -1..1.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
    }
}

/// 4 s (mostly speech, like a real take: the quiet threshold is set from the level spread): "Done." (a gliding voice,
/// 1.0-1.6 s), quiet, "um" (one steady pitch, 2.1-2.4 s), quiet, "Next" (2.9-3.5 s).
fn um_take() -> (Features, Vec<InWord>) {
    let sr = crate::audio_analysis::SR as f32;
    let mut rng = Lcg(3);
    let mut x: Vec<f32> = (0..(4.0 * sr) as usize).map(|_| rng.next() * 2e-4).collect();
    let tone = |x: &mut Vec<f32>, a: f32, b: f32, f0: f32, glide: f32| {
        let mut ph = 0.0f32;
        for i in (a * sr) as usize..(b * sr) as usize {
            let t = (i as f32 / sr - a) / (b - a);
            ph += std::f32::consts::TAU * f0 * (1.0 + glide * t) / sr;
            x[i] += 0.3 * (ph.sin() + 0.5 * (2.0 * ph).sin() + 0.25 * (3.0 * ph).sin());
        }
    };
    tone(&mut x, 0.0, 0.85, 160.0, -0.3);
    tone(&mut x, 1.0, 1.6, 140.0, 0.5);
    tone(&mut x, 2.1, 2.4, 120.0, 0.0);
    tone(&mut x, 2.9, 4.0, 150.0, -0.4);
    let mut f = Features::new();
    f.push(&x);
    (f, vec![w(0.0, 0.85, "Well", 0), w(1.0, 1.6, "done.", 0), w(2.1, 2.5, "um", 0), w(2.9, 4.0, "next", 0)])
}

#[test]
fn an_um_that_is_part_of_the_delivery_stays() {
    let q = |a: f64, b: f64| Some([a, b]);
    let words = [w(0.0, 0.5, "Why?", 0), w(1.0, 1.2, "um", 1), w(1.7, 2.0, "Because.", 1), w(2.5, 2.7, "uh", 1), w(3.2, 3.5, "Then", 1)];
    assert_eq!(delivery(&words, 1.0, 1.2, q(0.5, 1.0), q(1.2, 1.7)), Some("opens an answer after a question"));
    assert_eq!(delivery(&words, 2.5, 2.7, q(2.0, 2.5), q(2.7, 3.2)), Some("a thinking beat between two sentences"));
    assert_eq!(delivery(&words, 2.5, 2.7, q(2.3, 2.5), q(2.7, 3.2)), None, "0.2 s before it: not alone");
    let words = [w(0.0, 0.5, "So", 0), w(0.6, 0.8, "um", 1), w(0.9, 1.2, "yes", 1)];
    assert_eq!(delivery(&words, 0.6, 0.8, None, None), Some("opens a new speaker's turn"));
}

#[test]
fn measuring_finds_the_pauses_with_their_class_and_how_to_cut_the_um() {
    let (f, words) = um_take();
    let an = crate::audio_analysis::analyze(&f, &words, "take.wav");
    let around = |a: f64, b: f64| an.pauses.iter().find(|p| p.0 >= a - 0.06 && p.1 <= b + 0.06 && p.1 - p.0 > 0.3);
    let p = around(1.6, 2.1).unwrap_or_else(|| panic!("{:?}", an.pauses));
    assert_eq!(p.2, SENTENCE_END, "after \"done.\": {p:?}");
    let p = around(2.4, 2.9).unwrap_or_else(|| panic!("{:?}", an.pauses));
    assert_eq!(p.2, MID, "after the um (the um is the word before): {p:?}");
    // the um is found by its own sound (not the transcript's 2.5 s end); quiet after it, and a clean point before
    let [fc] = &an.filler_cuts[..] else { panic!("{:?}", an.filler_cuts) };
    assert!(fc.keep.is_empty(), "{fc:?}");
    assert!((fc.start - 2.1).abs() < 0.05 && (fc.end - 2.4).abs() < 0.05, "its sound, not the transcript's 2.5: {fc:?}");
    assert!(fc.quiet_r.is_some() && fc.lo <= 2.12 && fc.lo >= 1.6, "{fc:?}");
    assert_eq!(fc.class, SENTENCE_END, "the pause it leaves follows \"done.\" (the um is ignored)");
    // the version that carries these measures
    assert_eq!(an.version, crate::audio_analysis::CLEAN_CUT_VERSION);
}

// ------------------------------------------------------------------ the commands

/// The demo fixture's footage with a transcript and a clean-cut analysis: "Well, done. [2 s quiet] Next um-if it
/// works." ("um" glued to "if": the onset of "if" is at 4.513). Returns the session and the item.
fn session(an: Analysis) -> (crate::Session, u64) {
    use serde_json::json;
    let mut s = crate::Session::default();
    s.open_test_fixture().unwrap();
    let item = s.active_sequence().unwrap().video_tracks[0].items[0].item.0;
    let tps = assembly_time::TICKS_PER_SECOND as f64;
    let words: Vec<serde_json::Value> = an.words.iter().map(|w| json!({"text": w.2, "start": (w.0 * tps) as i64, "end": (w.1 * tps) as i64})).collect();
    s.execute("transcript.set", json!({"item": item, "transcript": {"words": words}})).unwrap();
    let media = crate::transcript::media_item(&s, assembly_project::ItemId(item)).unwrap();
    crate::audio_analysis::TEST_ANALYSIS.with(|m| m.borrow_mut().insert(media, std::sync::Arc::new(an)));
    (s, item)
}

fn talk() -> Analysis {
    let aw = |a: f64, b: f64, t: &str| (a, b, t.to_string(), 0u32, a, b, false);
    Analysis {
        version: crate::audio_analysis::CLEAN_CUT_VERSION,
        duration: 10.0,
        words: vec![
            aw(0.2, 0.5, "Well,"),
            aw(0.5, 1.0, "done."),
            aw(3.0, 3.4, "Next"),
            aw(4.2, 4.5, "um"),
            aw(4.5, 4.7, "if"),
            aw(4.7, 5.0, "it"),
            aw(5.0, 5.5, "works."),
        ],
        quiet: vec![[1.0, 3.0], [3.4, 4.2]],
        pauses: vec![(1.0, 3.0, SENTENCE_END.into()), (3.4, 4.2, MID.into())],
        filler_cuts: vec![FillerCut {
            text: "um".into(),
            start: 4.2,
            end: 4.5,
            lo: 4.2,
            ro: 4.513,
            quiet_l: Some([3.4, 4.2]),
            quiet_r: None,
            class: MID.into(),
            ..Default::default()
        }],
        ..Default::default()
    }
}

#[test]
fn from_transcript_cuts_by_the_rules_reports_honestly_and_crossfades_every_join() {
    use serde_json::json;
    let (mut s, item) = session(talk());
    let r = s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[0.0, 6.0]], "removePauses": true, "removeFillers": true})).unwrap();
    assert_eq!(r["cuts"], 2, "the 2 s beat after \"done.\" (to 0.5 s) and the um with the quiet before it: {r}");
    assert_eq!(r["pauses"]["cut"], 1, "{r}");
    assert_eq!((r["fillers"]["removed"].as_u64(), r["fillers"]["left"].as_u64()), (Some(1), Some(0)), "{r}");
    let l = s.execute("sequence.editList", json!({})).unwrap();
    let rows: Vec<Vec<f64>> = l["tracks"]["V1"].as_array().unwrap().iter().map(|r| (0..4).map(|i| r[i].as_f64().unwrap_or(0.0)).collect()).collect();
    assert_eq!(rows.len(), 3, "{l}");
    let src_out = |r: &Vec<f64>| r[3] + r[1] - r[0];
    // the beat: 55% of 0.5 s after "done.", 45% before "Next" (each edge within half a frame, in the quiet)
    assert!((src_out(&rows[0]) - 1.275).abs() <= 0.022 && (rows[1][3] - 2.775).abs() <= 0.022, "{rows:?}");
    // the um: in exactly at the onset of "if"; 0.25 s of the mid-sentence pause before it stays
    assert!((rows[2][3] - 4.513).abs() < 0.002, "{rows:?}");
    assert!((src_out(&rows[1]) - 3.65).abs() <= 0.022, "{rows:?}");
    // the snap leaves those joins as placed
    assert_eq!(r["snap"]["moved"].as_u64().unwrap_or(0), 0, "{r}");
    if l["tracks"]["V1"][0].get(5).is_some() {
        assert_eq!(r["crossfades"], 2, "one short crossfade per join: {r}");
        // a builder reports its joins, measured in the sound (lane A 12-03: never "clean" unmeasured)
        assert_eq!(r["joins"]["n"], 2, "{r}");
        let q = s.active_sequence().unwrap();
        let t = q.audio_tracks.iter().find(|t| !t.transitions.is_empty()).unwrap();
        assert!(t.transitions.iter().all(|x| x.effect.effect == "constant_power" && x.duration == s.sequence_rate().tick_of(FADE_FRAMES)));
    }
    let removed = r["removedSeconds"].as_f64().unwrap();
    let heard: f64 = rows.iter().map(|r| r[1] - r[0]).sum();
    assert!((6.0 - heard - removed).abs() < 0.04, "removedSeconds is what the timeline lost: {removed} vs {heard}");
    // pauses only: the um stays, its quiet is not cut twice
    let r = s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[0.0, 6.0]], "removePauses": true})).unwrap();
    assert!(r.get("fillers").is_none() && r["pauses"]["cut"] == 2, "{r}");
}

#[test]
fn remove_pauses_on_a_sequence_uses_the_pauses_heard_in_the_sound() {
    use serde_json::json;
    let (mut s, item) = session(talk());
    s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[0.0, 6.0]], "snap": false})).unwrap();
    let r = s.execute("transcript.removePauses", json!({"dryRun": true})).unwrap();
    assert_eq!(r["removed"], 2, "the 2 s beat (to 0.5 s) and the 0.8 s mid-sentence pause (to 0.25 s): {r}");
    assert!((r["seconds"].as_f64().unwrap() - (1.5 + 0.55)).abs() < 0.07, "{r}");
    // seconds given: only pauses over that go
    let r = s.execute("transcript.removePauses", json!({"minSeconds": 1.0, "dryRun": true})).unwrap();
    assert_eq!(r["removed"], 1, "{r}");
    // an analysis made before these rules: the transcript's gaps, as before
    let mut old = talk();
    old.version = 2;
    let (mut s, item) = session(old);
    s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[0.0, 6.0]], "snap": false})).unwrap();
    let r = s.execute("transcript.removePauses", json!({"dryRun": true})).unwrap();
    assert_eq!(r["removed"], 1, "transcript gaps over 1 s: {r}");
}

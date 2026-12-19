//! Audio analysis on synthetic sound, join planning, rippling, and the command hook.
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use assembly_project::ItemId;
use serde_json::{Value, json};

use super::{NO_AIR, Seg, plan_join, snap_list};
use crate::Session;
use crate::audio_analysis::{Analysis, Features, InWord, SR, SpeakerPause, TEST_ANALYSIS, analyze};

// ------------------------------------------------------------------ analysis on synthetic sound

/// A deterministic noise source in -1..1.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
    }
}

/// 6 s: a quiet room, a voiced word 1.00-1.62 s (its transcript says it ends at 1.50: the tail is
/// longer), a breath 2.55-2.85 s, a voiced word 2.95-3.60 s (transcript: from 3.05).
fn synthetic() -> (Vec<f32>, Vec<InWord>) {
    let n = 6 * SR as usize;
    let mut rng = Lcg(7);
    let mut x: Vec<f32> = (0..n).map(|_| rng.next() * 1.7e-4).collect();
    let sr = SR as f32;
    let voice = |x: &mut Vec<f32>, a: f32, b: f32| {
        for i in (a * sr) as usize..(b * sr) as usize {
            let t = i as f32 / sr;
            x[i] += 0.3
                * ((std::f32::consts::TAU * 150.0 * t).sin()
                    + 0.5 * (std::f32::consts::TAU * 300.0 * t).sin()
                    + 0.25 * (std::f32::consts::TAU * 450.0 * t).sin());
        }
    };
    voice(&mut x, 1.0, 1.62);
    voice(&mut x, 2.95, 3.6);
    for i in (2.55 * sr) as usize..(2.85 * sr) as usize {
        x[i] += rng.next() * 5e-4;
    }
    let words = vec![InWord { start: 1.0, end: 1.5, text: "Hello".into(), speaker: 0 }, InWord { start: 3.05, end: 3.6, text: "world.".into(), speaker: 0 }];
    (x, words)
}

#[test]
fn analysis_finds_tails_onsets_breaths_quiet_and_pauses() {
    let (x, words) = synthetic();
    let mut f = Features::new();
    for chunk in x.chunks(16_000 * 7 / 3) {
        f.push(chunk); // chunked like a decode
    }
    let a = analyze(&f, &words, "take.wav");
    assert_eq!(a.tier, "basic");
    assert!((a.duration - 6.0).abs() < 0.02, "{}", a.duration);
    assert!(a.levels.floor_db < -75.0 && a.levels.floor_db > -90.0, "{:?}", a.levels);
    // the tail past the transcript's end is kept
    let w0 = &a.words[0];
    assert!(w0.5 >= 1.62 && w0.5 <= 1.72, "safe out after the sound ends: {w0:?}");
    // the breath before the second word is found and kept with it
    let breath = a.events.iter().find(|e| e.0 == "breath").unwrap_or_else(|| panic!("no breath: {:?}", a.events));
    assert!((breath.1 - 2.55).abs() < 0.04 && (breath.2 - 2.85).abs() < 0.04, "{breath:?}");
    let w1 = &a.words[1];
    assert!((w1.4 - 2.53).abs() < 0.04, "safe in before the breath: {w1:?}");
    // quiet between the tail and the breath; none inside the words
    assert!(a.quiet.iter().any(|q| q[0] <= 1.7 && q[1] >= 2.5), "{:?}", a.quiet);
    assert!(!a.quiet.iter().any(|q| q[1] > 1.05 && q[0] < 1.58), "no quiet inside a word: {:?}", a.quiet);
    assert!(!a.quiet.iter().any(|q| q[1] > 2.6 && q[0] < 2.8), "a breath is not quiet: {:?}", a.quiet);
    // the speaker's one pause
    assert!((a.speakers["0"].pause_med - 1.55).abs() < 1e-6, "{:?}", a.speakers);
    // the file format: words are [start, end, text, speaker, safe_in, safe_out, joined_next]
    let v = serde_json::to_value(&a).unwrap();
    assert_eq!(v["words"][0].as_array().map(Vec::len), Some(7), "{}", v["words"][0]);
    assert!(v["quiet"][0].is_array() && v["events"][0].is_array() && v["speakers"]["0"]["pause_p90"].is_number());
    let back: Analysis = serde_json::from_value(v).unwrap();
    assert_eq!(back, a);
}

#[test]
fn analysis_of_silence_or_no_words_never_fails() {
    let a = analyze(&Features::new(), &[], "empty.wav");
    assert!(a.words.is_empty() && a.quiet.is_empty() && a.duration == 0.0);
    let mut f = Features::new();
    f.push(&vec![0.0; 3 * SR as usize]);
    f.push(&[f32::NAN, f32::INFINITY]);
    let a = analyze(
        &f,
        &[InWord { start: 5.0, end: 4.0, text: "bad".into(), speaker: 0 }, InWord { start: 9.0, end: 9.5, text: "late".into(), speaker: 2 }],
        "silent.wav",
    );
    assert_eq!(a.words.len(), 1, "a word ending before it starts is dropped");
    assert!(!a.quiet.is_empty());
}

// ------------------------------------------------------------------ joins

/// One source: "We went" | "um" | "home." | "Then ..."; quiet between the words, natural pause 0.4 s.
fn source(quiet: Vec<[f64; 2]>) -> Analysis {
    let w = |a: f64, b: f64, t: &str| (a, b, t.to_string(), 0u32, a, b, false);
    let mut speakers = BTreeMap::new();
    speakers.insert("0".into(), SpeakerPause { pause_med: 0.4, pause_p90: 1.0 });
    Analysis {
        version: 1,
        tier: "basic".into(),
        source: "talk.mov".into(),
        duration: 10.0,
        speakers,
        words: vec![w(0.0, 0.3, "We"), w(0.35, 0.7, "went"), w(1.0, 1.2, "um"), w(1.6, 2.0, "home."), w(3.0, 3.3, "Then"), w(3.35, 3.8, "later.")],
        quiet: quiet.clone(),
        ..Default::default()
    }
}

fn clean() -> Analysis {
    source(vec![[0.72, 0.98], [1.22, 1.58], [2.05, 2.95]])
}

fn seg(start: f64, end: f64, src_in: f64) -> Seg {
    Seg { start, end, item: 1, src_in, speed: 1.0 }
}

#[test]
fn a_mid_word_cut_moves_into_the_quiet_with_a_natural_pause() {
    let a = clean();
    // cut out after "we" mid "went" (0.65) and back in mid-onset of "home." (1.62)
    let (dl, dr, why) = plan_join(&seg(0.0, 0.65, 0.0), &seg(0.65, 1.03, 1.62), &a, &a);
    let (out, inp) = (0.65 + dl, 1.62 - dr);
    assert!((0.72..=0.98).contains(&out), "out lands in the quiet after \"went\": {out} {why:?}");
    assert!((1.22..=1.58).contains(&inp), "in lands in the quiet before \"home.\": {inp} {why:?}");
    let heard = (out - 0.72) + (1.58 - inp);
    assert!((heard - 0.4).abs() < 0.011, "the pause is the speaker's natural pause: {heard} {why:?}");
    assert!(why.contains(&"tail") && why.contains(&"pause+"), "{why:?}");
    // a join already at clean points with a natural pause stays
    let (dl, dr, _) = plan_join(&seg(0.0, 0.92, 0.0), &seg(0.92, 1.3, 1.4), &a, &a);
    assert!(dl.abs() + dr.abs() < 0.01, "{dl} {dr}");
}

#[test]
fn a_long_pause_is_trimmed_to_the_natural_pause() {
    let a = clean();
    // "home." then "Then" with 0.85 s of air kept on each side of the cut
    let (dl, dr, why) = plan_join(&seg(0.0, 2.9, 0.0), &seg(2.9, 4.0, 2.1), &a, &a);
    let heard = (2.9 + dl - 2.05) + (2.95 - (2.1 - dr));
    assert!(why.contains(&"pause-") && (heard - 0.4).abs() < 0.011, "{heard} {why:?}");
}

#[test]
fn a_filler_fused_to_speech_is_put_back_never_cut_mid_sound() {
    // no quiet anywhere near "um": it runs into "went" and "home."
    let a = source(vec![[2.05, 2.95]]);
    let (dl, dr, why) = plan_join(&seg(0.0, 1.0, 0.0), &seg(1.0, 1.8, 1.2), &a, &a);
    assert!((dl - 0.2).abs() < 1e-9 && dr == 0.0, "{dl} {dr} {why:?}");
    assert_eq!(why, ["fused filler/noise put back"]);
}

#[test]
fn a_cut_in_running_speech_moves_to_the_nearer_word_edge() {
    // no quiet near "went" or "home.": the edges still leave the words whole
    let a = source(vec![[2.05, 2.95]]);
    let (dl, dr, why) = plan_join(&seg(0.0, 0.62, 0.0), &seg(0.62, 1.0, 1.7), &a, &a);
    assert!((0.62 + dl - 0.7).abs() < 1e-9, "out at the end of \"went\": {dl} {why:?}");
    assert!((1.7 - dr - 1.6).abs() < 1e-9, "in at the start of \"home.\": {dr} {why:?}");
    assert!(why.contains(&"to word edge"), "{why:?}");
}

/// 18 s of fast run-on speech, measured on a real source at 10 ms (seconds shifted): the transcript's word
/// edges run 90-150 ms late and the real gaps are 20-80 ms dips just before them.
fn run_on() -> Analysis {
    #[rustfmt::skip]
    let words: [(f64, f64, bool); 77] = [
        (4.18, 4.98, true), (5.06, 5.14, true), (5.14, 5.38, true), (5.38, 5.86, true), (5.86, 6.1, true), (6.1, 6.26, true), (6.26, 6.66, true),
        (6.66, 6.9, true), (6.9, 7.14, true), (7.14, 7.62, true), (7.62, 7.86, true), (7.86, 8.34, false), (8.42, 8.66, true), (8.66, 8.74, true),
        (8.74, 9.06, true), (9.06, 9.22, true), (9.22, 9.38, true), (9.38, 9.46, true), (9.46, 9.62, true), (9.62, 10.18, true),
        (10.18, 10.82, true), (10.82, 11.06, true), (11.06, 11.3, true), (11.3, 11.46, true), (11.46, 11.62, true), (11.62, 11.7, true),
        (11.7, 11.94, true), (11.94, 12.02, true), (12.02, 12.1, true), (12.1, 12.18, true), (12.18, 12.34, true), (12.34, 12.42, true),
        (12.42, 12.66, true), (12.66, 13.22, false), (13.54, 13.7, true), (13.7, 14.02, true), (14.02, 14.18, true), (14.18, 14.74, false),
        (14.98, 15.22, true), (15.22, 15.38, true), (15.38, 15.62, true), (15.62, 15.78, true), (15.78, 16.375, true), (16.375, 16.615, true),
        (16.615, 16.775, true), (16.775, 16.935, true), (16.935, 17.255, true), (17.255, 17.495, true), (17.495, 17.815, true),
        (17.815, 17.975, true), (17.975, 18.135, true), (18.135, 18.455, true), (18.455, 18.535, true), (18.535, 18.695, true),
        (18.695, 18.855, true), (18.855, 19.015, true), (19.015, 19.175, true), (19.175, 19.335, true), (19.335, 19.495, true),
        (19.495, 19.655, true), (19.655, 19.815, true), (19.815, 19.895, true), (19.895, 20.215, true), (20.215, 20.295, true),
        (20.295, 20.455, true), (20.455, 20.615, true), (20.615, 20.855, true), (20.855, 20.935, true), (20.935, 21.095, true),
        (21.095, 21.255, true), (21.255, 21.495, true), (21.495, 21.575, true), (21.575, 21.655, true), (21.655, 22.055, true),
        (22.055, 22.215, true), (22.215, 22.535, true), (22.535, 22.855, true),
    ];
    #[rustfmt::skip]
    let quiet: [[f64; 2]; 38] = [
        [4.57, 4.6], [4.62, 4.71], [4.88, 4.9], [7.45, 7.53], [7.92, 7.95], [7.97, 7.99], [8.04, 8.09], [8.7, 8.74], [8.91, 8.95], [9.54, 9.59],
        [9.89, 10.12], [10.49, 10.62], [11.16, 11.19], [12.63, 12.65], [12.96, 13.42], [14.39, 14.9], [14.92, 14.95], [15.42, 15.45], [15.67, 15.7],
        [15.74, 15.76], [16.03, 16.05], [16.13, 16.37], [17.27, 17.29], [17.62, 17.67], [17.72, 17.82], [18.47, 18.56], [19.0, 19.06],
        [19.43, 19.46], [20.05, 20.07], [20.09, 20.16], [20.27, 20.29], [20.54, 20.58], [20.79, 20.85], [21.0, 21.06], [21.22, 21.24],
        [21.72, 21.78], [21.92, 22.01], [22.59, 22.62],
    ];
    let mut speakers = BTreeMap::new();
    speakers.insert("0".into(), SpeakerPause { pause_med: 0.245, pause_p90: 0.595 });
    Analysis {
        version: 1,
        tier: "basic".into(),
        source: "talk.mov".into(),
        duration: 30.0,
        speakers,
        words: words.iter().map(|&(a, b, j)| (a, b, "word".to_string(), 0u32, a, b, j)).collect(),
        quiet: quiet.to_vec(),
        ..Default::default()
    }
}

#[test]
fn fast_run_on_joins_cut_in_the_real_dip_before_late_word_edges() {
    let a = run_on();
    // (out, in) as cut on the transcript's edges, then where the real gaps are (measured): out range, in range
    let joins = [
        // out keeps ~0.15 s of the next word (real onset 4.91); in clips the kept word's onset (real 7.53)
        ((5.07, 7.62), (4.88, 4.91), (7.45, 7.53)),
        // out keeps ~0.1 s of the next word (real onset 7.53); in clips ~0.09 s (real onset 8.97)
        ((7.62, 9.06), (7.45, 7.53), (8.91, 8.97)),
        // out runs into the next word (gap 20.09-20.16); in on the transcript's onset
        ((20.25, 22.055), (20.09, 20.16), (21.92, 22.01)),
    ];
    for ((o, i), out_ok, in_ok) in joins {
        let (dl, dr, why) = plan_join(&seg(0.0, 1.0, o - 1.0), &seg(1.0, 2.0, i), &a, &a);
        let (out, inp) = (o + dl, i - dr);
        assert!(out >= out_ok.0 - 1e-9 && out <= out_ok.1 + 1e-9, "join {o}|{i}: out {out} not in the real gap {out_ok:?} {why:?}");
        assert!(inp >= in_ok.0 - 1e-9 && inp <= in_ok.1 + 1e-9, "join {o}|{i}: in {inp} not in the real gap {in_ok:?} {why:?}");
        assert!(why.contains(&"late word edge"), "{why:?}");
    }
    // a real pause between the edges: found there as before, no dip search
    let (dl, _, why) = plan_join(&seg(0.0, 1.0, 12.25), &seg(1.0, 2.0, 15.0), &a, &a);
    assert!((12.96..=13.42).contains(&(13.25 + dl)) && !why.contains(&"late word edge"), "{dl} {why:?}");
}

// ------------------------------------------------------------------ the whole timeline

fn list() -> Value {
    json!({"duration": 5.5, "tracks": {
        "V1": [[0.0, 0.65, 1, 0.0, 10, "A1"], [0.65, 1.03, 1, 1.62, 11, "A1"], [5.0, 5.5, 1, 3.0, 12, "A1"]],
        "V2": [[0.0, 0.65, 2, 0.0, 20], [0.65, 1.03, 2, 1.62, 21]],
        "A2": [[0.0, 5.5, 3, 0.0, 30]]
    }})
}

/// The run edges (first in / last out) of `l` as already there: these tests are about joins.
fn edges(l: &Value) -> HashSet<super::Key> {
    super::join_keys(l).into_iter().filter(|k| k.0 == 0 || k.2 == 0).collect()
}

fn row(t: &serde_json::Map<String, Value>, track: &str, i: usize) -> Vec<f64> {
    t[track][i].as_array().unwrap().iter().take(4).map(|v| v.as_f64().unwrap()).collect()
}

#[test]
fn every_track_ripples_together_and_what_follows_a_gap_stays() {
    let a = Arc::new(clean());
    let an = |item: u64| (item == 1).then(|| a.clone());
    let (tracks, report) = snap_list(&list(), &an, &edges(&list()));
    let t = tracks.expect("the join moved");
    assert_eq!((report.cuts, report.moved), (1, 1), "{report:?}");
    let (l, r) = (row(&t, "V1", 0), row(&t, "V1", 1));
    assert!((l[1] - 0.97).abs() < 0.002 && (r[0] - 0.97).abs() < 0.002, "{l:?} {r:?}");
    assert!((r[3] - 1.43).abs() < 0.002, "the right clip starts earlier in its source: {r:?}");
    assert!((r[1] - 1.54).abs() < 0.002, "{r:?}");
    // the second camera keeps the same timing (sync)
    assert_eq!(row(&t, "V2", 1), vec![r[0], r[1], 2.0, r[3]]);
    assert_eq!(row(&t, "V2", 0)[1], l[1]);
    // after the gap nothing moved; a music bed under everything keeps its start
    assert_eq!(row(&t, "V1", 2), vec![5.0, 5.5, 1.0, 3.0]);
    assert_eq!(row(&t, "A2", 0)[0], 0.0);
    // clip ids and the linked-sound marker survive
    assert_eq!(t["V1"][1][4], 11);
    assert_eq!(t["V1"][1][5], "A1");
}

#[test]
fn joins_that_were_already_there_and_unanalysed_sources_stay() {
    let a = Arc::new(clean());
    let an = |item: u64| (item == 1).then(|| a.clone());
    let keys = super::join_keys(&list());
    let (tracks, report) = snap_list(&list(), &an, &keys);
    assert!(tracks.is_none() && report.cuts == 0, "{report:?}");
    let none = |_: u64| None;
    assert!(snap_list(&list(), &none, &HashSet::new()).0.is_none());
    // a disabled clip is not heard
    let mut l = list();
    l["tracks"]["V1"][1] = json!([0.65, 1.03, 1, 1.62, 11, "A1", {"off": true}]);
    assert!(snap_list(&l, &an, &edges(&l)).0.is_none());
}

#[test]
fn a_runs_first_in_and_last_out_land_on_clean_points_and_what_follows_moves_with_them() {
    let a = Arc::new(clean());
    let an = |item: u64| (item == 1).then(|| a.clone());
    // a single-clip short: in at 1.70 (inside "home.", after the quiet), out at 2.02 (just past its end,
    // before the quiet); an end card right after it on V2
    let l = json!({"duration": 3.32, "tracks": {"V1": [[0.0, 0.32, 1, 1.7, 10, "A1"]], "V2": [[0.32, 3.32, 9, 0.0, 90]]}});
    let (tracks, report) = snap_list(&l, &an, &HashSet::new());
    let t = tracks.expect("the edges moved");
    assert_eq!((report.cuts, report.edges), (0, 2), "{report:?}");
    assert!(report.why.contains_key("first in") && report.why.contains_key("last out"), "{report:?}");
    let c = row(&t, "V1", 0);
    let (src_in, src_out) = (c[3], c[3] + c[1] - c[0]);
    assert_eq!(c[0], 0.0, "the short still starts at 0");
    assert!((1.22..=1.58).contains(&src_in), "opens in the quiet before \"home.\": {c:?}");
    assert!((2.05..=2.95).contains(&src_out), "ends in the quiet after \"home.\": {c:?}");
    let card = row(&t, "V2", 0);
    assert!((card[0] - c[1]).abs() < 0.002 && (card[1] - card[0] - 3.0).abs() < 0.002, "the card follows the out: {card:?} {c:?}");
    // once there, the same edges are left alone (a later command does not move them again)
    let again = json!({"tracks": t});
    assert!(snap_list(&again, &an, &super::join_keys(&again)).0.is_none());
    // a run that already opens and ends in quiet stays
    let quiet = json!({"tracks": {"V1": [[0.0, 0.9, 1, 1.4, 10, "A1"]]}});
    assert!(snap_list(&quiet, &an, &HashSet::new()).0.is_none());
}

#[test]
fn a_join_on_a_sped_clip_is_snapped_in_source_time() {
    let a = Arc::new(clean());
    let an = |item: u64| (item == 1).then(|| a.clone());
    // the left clip plays 0-0.65 s of the source at twice the speed (0.325 s on the timeline): out mid "went"
    let l = json!({"tracks": {"V1": [[0.0, 0.325, 1, 0.0, 10, "A1", {"speed": 2.0}], [0.325, 0.705, 1, 1.62, 11, "A1"]]}});
    let (tracks, report) = snap_list(&l, &an, &edges(&l));
    let t = tracks.expect("the sped join moved");
    assert_eq!((report.cuts, report.moved), (1, 1), "{report:?}");
    let (left, right) = (row(&t, "V1", 0), row(&t, "V1", 1));
    let out = left[3] + (left[1] - left[0]) * 2.0;
    assert!((0.72..=0.98).contains(&out), "out in the quiet after \"went\" (source): {left:?}");
    assert!((1.22..=1.58).contains(&right[3]), "in before \"home.\": {right:?}");
    assert!((right[0] - left[1]).abs() < 0.002, "still joined: {left:?} {right:?}");
}

// ------------------------------------------------------------------ the command hook

const TPS: f64 = 254016000000.0;

/// The demo fixture with its footage item as a file with a transcript ("We went um home. Then
/// later.") and the analysis above. Returns the session and the item.
fn session() -> (Session, u64) {
    session_with(clean())
}

/// [`session`] with another analysis (and transcript) of the footage.
fn session_with(a: Analysis) -> (Session, u64) {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let item = s.active_sequence().unwrap().video_tracks[0].items[0].item.0;
    let words: Vec<Value> = a.words.iter().map(|w| json!({"text": w.2, "start": (w.0 * TPS) as i64, "end": (w.1 * TPS) as i64})).collect();
    s.execute("transcript.set", json!({"item": item, "transcript": {"words": words}})).unwrap();
    let media = crate::transcript::media_item(&s, ItemId(item)).unwrap();
    TEST_ANALYSIS.with(|m| m.borrow_mut().insert(media, Arc::new(a)));
    (s, item)
}

/// The spoken join of the active sequence: (left source out, right source in).
fn join(s: &mut Session) -> (f64, f64) {
    let l = s.execute("sequence.editList", json!({})).unwrap();
    let v1 = l["tracks"]["V1"].as_array().unwrap();
    let (a, b) = (v1[0].as_array().unwrap(), v1[1].as_array().unwrap());
    let f = |r: &Vec<Value>, i: usize| r[i].as_f64().unwrap();
    (f(a, 3) + f(a, 1) - f(a, 0), f(b, 3))
}

#[test]
fn cut_commands_snap_by_default_in_one_undo_and_snap_false_turns_it_off() {
    let (mut s, item) = session();
    // a list with a mid-word cut, as an agent might write it
    let base = s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[0.0, 0.7], [1.6, 2.0]], "pad": 0, "snap": false})).unwrap();
    assert!(base.get("snap").is_none(), "{base}");
    let has_sound = s.execute("sequence.editList", json!({})).unwrap()["tracks"]["V1"][0].get(5).is_some();
    let list = json!({"tracks": {"V1": [[0.0, 0.65, item, 0.0, null, "A1"], [0.65, 1.05, item, 1.62, null, "A1"]]}});
    let undo = s.history.undo.len();
    let r = s.execute("sequence.applyEditList", json!({"list": list.clone(), "snap": false})).unwrap();
    assert!(r.get("snap").is_none() && r.get("paramWarnings").is_none(), "{r}");
    let (o, i) = join(&mut s);
    assert!((o - 0.65).abs() < 0.05 && (i - 1.62).abs() < 0.001, "unchanged with snap off: {o} {i}");
    assert_eq!(s.journal.last().map(|j| j.1["snap"].clone()), Some(json!(false)), "the journal keeps the flag");
    s.undo();
    assert_eq!(s.history.undo.len(), undo);
    let r = s.execute("sequence.applyEditList", json!({"list": list})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "one Undo with the command: {r}");
    if !has_sound {
        return; // the fixture footage has no sound track here: nothing is spoken
    }
    assert_eq!((r["snap"]["cuts"].as_u64(), r["snap"]["moved"].as_u64()), (Some(1), Some(1)), "{r}");
    let (o, i) = join(&mut s);
    assert!((0.7..=0.98).contains(&o), "out after the word's end: {o}");
    assert!((1.22..=1.6).contains(&i), "in before the next word: {i}");
    // a second command leaves that (now existing) join alone
    let same = s.execute("sequence.editList", json!({})).unwrap();
    let r = s.execute("sequence.applyEditList", json!({"list": same})).unwrap();
    assert!(r.get("snap").is_none(), "nothing new to snap: {r}");
    assert_eq!(join(&mut s), (o, i));
    // the second command changed nothing (no step); Undo goes back to before the snapped command in one step
    s.undo();
    assert_eq!(s.history.undo.len(), undo);
}

/// A dry run changes nothing, so nothing is snapped: snapping the old cuts of the timeline then
/// changed it outside any undo step (found by `tests/undo_fuzz.rs`).
#[test]
fn a_dry_run_snaps_nothing() {
    let (mut s, item) = session();
    s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[0.0, 0.7], [1.6, 2.0]], "pad": 0, "snap": false})).unwrap();
    let (project, undo) = (s.project.clone(), s.history.undo.len());
    for cmd in ["transcript.removeFillers", "transcript.removePauses"] {
        let r = s.execute(cmd, json!({"dryRun": true})).unwrap();
        assert!(r.get("snap").is_none(), "{cmd}: {r}");
        assert_eq!(*s.project, *project, "{cmd} changed the timeline");
        assert_eq!(s.history.undo.len(), undo);
    }
}

#[test]
fn a_single_clip_short_opens_and_ends_on_clean_points() {
    let (mut s, item) = session();
    // out at 2.0: the end of "home.", before the quiet after it
    let r = s.execute("sequence.makeShort", json!({"item": item, "start": 1.6, "end": 2.0, "captions": false, "sentenceStart": false})).unwrap();
    if s.active_sequence().unwrap().audio_tracks.iter().all(|t| t.items.is_empty()) {
        return; // the fixture footage has no sound track here: nothing is spoken
    }
    let c = s.active_sequence().unwrap().video_tracks[0].items[0].clone();
    let (a, b) = (c.source_in.seconds(), (c.source_in + c.duration).seconds());
    assert!((1.22..=1.601).contains(&a) && (2.05..=2.95).contains(&b), "edges on clean points: {a} {b} {r}");
    assert!((r["source"][1].as_f64().unwrap() - b).abs() < 0.001, "source says what was cut: {r}");
    let r = s.execute("sequence.makeShort", json!({"item": item, "start": 1.6, "end": 2.0, "captions": false, "sentenceStart": false, "snap": false})).unwrap();
    assert!((r["source"][1].as_f64().unwrap() - 2.0).abs() < 0.001, "snap: false keeps the asked edges: {r}");
}

#[test]
fn a_tightened_pause_keeps_its_cut_points_in_the_quiet_without_regrowing() {
    let a = clean();
    NO_AIR.with(|c| c.set(true));
    let (dl, dr, why) = plan_join(&seg(0.0, 0.65, 0.0), &seg(0.65, 1.03, 1.62), &a, &a);
    NO_AIR.with(|c| c.set(false));
    let (out, inp) = (0.65 + dl, 1.62 - dr);
    assert!((0.72..=0.98).contains(&out) && (1.22..=1.58).contains(&inp), "still clean points: {out} {inp} {why:?}");
    assert!(!why.contains(&"pause+"), "no air added back: {why:?}");
}

#[test]
fn a_cut_in_the_dip_before_a_late_word_edge_is_known_as_a_clean_gap() {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let item = s.active_sequence().unwrap().video_tracks[0].items[0].item.0;
    let a = run_on();
    let words: Vec<Value> = a.words.iter().map(|w| json!({"text": w.2, "start": (w.0 * TPS) as i64, "end": (w.1 * TPS) as i64})).collect();
    s.execute("transcript.set", json!({"item": item, "transcript": {"words": words}})).unwrap();
    let media = crate::transcript::media_item(&s, ItemId(item)).unwrap();
    TEST_ANALYSIS.with(|m| m.borrow_mut().insert(media, Arc::new(a)));
    // the dip 4.88-4.90, 0.09 s before the transcript's end of a joined word
    assert!(super::in_late_gap(&s, ItemId(item), 4.89));
    // a dip far from the word's end (inside the word), or no dip: a word cut
    assert!(!super::in_late_gap(&s, ItemId(item), 4.6));
    assert!(!super::in_late_gap(&s, ItemId(item), 4.8));
    // qc.sequence: a clip ending in that dip is not "cut mid-word"
    s.execute("file.newSequence", json!({"name": "Join"})).unwrap();
    s.execute("timeline.place", json!({"item": item, "track": "V1", "audioTrack": "A1", "seconds": 0, "sourceInSeconds": 4.1, "durationSeconds": 0.79}))
        .unwrap();
    let qc = s.execute("qc.sequence", json!({})).unwrap();
    assert!(!qc.to_string().contains("mid-word"), "{qc}");
    s.execute("timeline.place", json!({"item": item, "track": "V1", "audioTrack": "A1", "seconds": 2, "sourceInSeconds": 4.1, "durationSeconds": 0.65}))
        .unwrap();
    let qc = s.execute("qc.sequence", json!({})).unwrap();
    assert!(qc.to_string().contains("mid-word"), "a cut inside the word still is: {qc}");
}

/// A builder cut the sound measured clean, inside a padded transcript word: in a pause, or on a removed filler's
/// own cut point. qc.review used to call these mid-word and qc.fix "fixed" them into chopped words (p1 gym, 2026-12-02).
#[test]
fn a_cut_in_a_measured_pause_or_on_a_filler_cut_point_is_not_mid_word() {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let item = s.active_sequence().unwrap().video_tracks[0].items[0].item.0;
    // "solid." stretched over the 0.5 s pause after it; a filler cut whose measured in point (1.8) is inside "know"
    let mut a = stretched([0.31, 0.81]);
    a.filler_cuts = vec![crate::audio_analysis::FillerCut { text: "Uh,".into(), start: 0.97, end: 1.45, lo: 0.81, ro: 1.8, ..Default::default() }];
    let words: Vec<Value> = a.words.iter().map(|w| json!({"text": w.2, "start": (w.0 * TPS) as i64, "end": (w.1 * TPS) as i64})).collect();
    s.execute("transcript.set", json!({"item": item, "transcript": {"words": words}})).unwrap();
    let media = crate::transcript::media_item(&s, ItemId(item)).unwrap();
    TEST_ANALYSIS.with(|m| m.borrow_mut().insert(media, Arc::new(a)));
    s.execute("file.newSequence", json!({"name": "Join"})).unwrap();
    let place = |s: &mut Session, at: f64, src: f64, dur: f64| {
        s.execute("timeline.place", json!({"item": item, "track": "V1", "audioTrack": "A1", "seconds": at, "sourceInSeconds": src, "durationSeconds": dur}))
            .unwrap();
    };
    // ends in the pause inside "solid."'s span; starts on the filler's in point inside "know"
    place(&mut s, 0.0, 0.0, 0.5);
    place(&mut s, 0.5, 1.8, 0.25);
    let qc = s.execute("qc.sequence", json!({})).unwrap();
    assert!(!qc.to_string().contains("mid-word"), "{qc}");
    // a cut in the sounding part of "solid." still is
    place(&mut s, 2.0, 0.0, 0.2);
    let qc = s.execute("qc.sequence", json!({})).unwrap();
    assert!(qc.to_string().contains("mid-word \\\"solid.\\\""), "{qc}");
}

// ------------------------------------------------------------------ cut lab bugs (2026-12-01)

/// "solid." | "Uh," | "you know": measured on a real source (seconds shifted) whose transcript stretches each
/// word over the silence after it: the quiet after "solid." (0.31-0.81) lies inside its transcript span, the
/// quiet after "Uh" (1.31-1.72) inside the filler's and the next word's.
fn stretched(quiet_after_word: [f64; 2]) -> Analysis {
    let w = |a: f64, b: f64, t: &str, j: bool| (a, b, t.to_string(), 0u32, a, b, j);
    let mut speakers = BTreeMap::new();
    speakers.insert("0".into(), SpeakerPause { pause_med: 0.16, pause_p90: 0.34 });
    Analysis {
        version: 2,
        duration: 10.0,
        speakers,
        words: vec![w(0.09, 0.97, "solid.", true), w(0.97, 1.45, "Uh,", true), w(1.45, 1.61, "you", true), w(1.61, 2.0, "know", false)],
        quiet: vec![quiet_after_word, [1.31, 1.72], [2.1, 2.9]],
        ..Default::default()
    }
}

#[test]
fn a_filler_whose_pauses_hide_inside_stretched_words_is_cut_in_those_pauses() {
    // the removed range is the filler's transcript span: the old snap found no quiet after "solid." and put it back
    let a = stretched([0.31, 0.81]);
    let (dl, dr, why) = plan_join(&seg(0.0, 0.967, 0.0), &seg(0.967, 1.5, 1.45), &a, &a);
    let (out, inp) = (0.967 + dl, 1.45 - dr);
    assert!(why.contains(&"filler cut in its pauses") && !why.contains(&"fused filler/noise put back"), "{why:?}");
    assert!((0.31..=0.81).contains(&out), "out in the pause after \"solid.\": {out} {why:?}");
    assert!((1.31..=1.72).contains(&inp) && inp <= 1.45 + 1e-9, "in in the pause before \"you\": {inp} {why:?}");
    // a short dip (a stop consonant inside the word) is no pause: the filler stays, reported as put back
    let a = stretched([0.55, 0.61]);
    let (dl, dr, why) = plan_join(&seg(0.0, 0.967, 0.0), &seg(0.967, 1.5, 1.45), &a, &a);
    assert_eq!(why, ["fused filler/noise put back"], "{dl} {dr}");
    // a pause early in the word, with more sound after it than the filler is long: the end of "solid." would go too
    let a = stretched([0.2, 0.32]);
    let (_, _, why) = plan_join(&seg(0.0, 0.967, 0.0), &seg(0.967, 1.5, 1.45), &a, &a);
    assert_eq!(why, ["fused filler/noise put back"]);
}

/// "We went" | (quiet) | "home." | "uh" fused to "Then later.": one join that snaps by part of a frame, then a
/// filler that is put back.
fn sliver_source() -> Analysis {
    let w = |a: f64, b: f64, t: &str| (a, b, t.to_string(), 0u32, a, b, false);
    let mut speakers = BTreeMap::new();
    speakers.insert("0".into(), SpeakerPause { pause_med: 0.4, pause_p90: 1.0 });
    Analysis {
        version: 2,
        duration: 10.0,
        speakers,
        words: vec![w(0.0, 0.3, "We"), w(0.35, 0.7, "went"), w(1.6, 2.0, "home."), w(2.0, 2.3, "uh"), w(2.3, 2.6, "Then"), w(2.65, 3.0, "later.")],
        quiet: vec![[0.72, 0.98], [1.22, 1.58]],
        ..Default::default()
    }
}

#[test]
fn snapped_edges_land_on_whole_frames_so_a_put_back_filler_plays_straight_through() {
    let a = Arc::new(sliver_source());
    let an = |item: u64| (item == 1).then(|| a.clone());
    // 30 fps: out inside "went" (snaps 0.103 s later: part of a frame), then "uh" dropped (put back)
    let l = json!({"fps": 30.0, "tracks": {"V1": [
        [0.0, 0.667, 1, 0.0, 10, "A1"], [0.667, 1.433, 1, 1.233, 11, "A1"], [1.433, 2.133, 1, 2.3, 12, "A1"]]}});
    let (tracks, report) = snap_list(&l, &an, &edges(&l));
    let t = tracks.expect("the joins moved");
    let rows: Vec<Vec<f64>> = (0..3).map(|i| row(&t, "V1", i)).collect();
    for r in &rows {
        for x in [r[0], r[1]] {
            assert!(((x * 30.0).round() - x * 30.0).abs() < 0.05, "edge {x} is not on a frame: {rows:?}");
        }
    }
    let (b, c) = (&rows[1], &rows[2]);
    let b_out = b[3] + b[1] - b[0];
    assert!((b_out - c[3]).abs() < 0.002, "the put-back filler plays straight through: {b_out} vs {} ({rows:?})", c[3]);
    assert!((0.72..=0.98).contains(&(rows[0][3] + rows[0][1] - rows[0][0])), "the first out is in the quiet: {rows:?}");
    assert_eq!(report.left_in.len(), 1, "{report:?}");
    assert_eq!(report.left_in[0]["text"], "uh");
    // what the joins gave back: one frame-rounded move + the whole filler
    assert!((report.joins_added - (0.1 + 0.3)).abs() < 0.002, "{report:?}");
}

#[test]
fn a_put_back_filler_is_not_counted_as_cut_or_removed() {
    let (mut s, item) = session_with(source(vec![[2.05, 2.95]]));
    let has_sound = {
        s.execute("sequence.fromTranscript", json!({"item": item, "snap": false})).unwrap();
        s.execute("sequence.editList", json!({})).unwrap()["tracks"]["V1"][0].get(5).is_some()
    };
    if !has_sound {
        return; // the fixture footage has no sound track here: nothing is spoken
    }
    // "um" runs into "went" and "home." (no quiet): the cut list cuts it, the snap puts it back
    let r = s.execute("sequence.fromTranscript", json!({"item": item, "removeFillers": true})).unwrap();
    assert_eq!(r["cuts"], 0, "{r}");
    assert_eq!(r["removedSeconds"].as_f64(), Some(0.0), "{r}");
    assert_eq!(r["snap"]["leftIn"][0]["text"], "um", "{r}");
    let d = s.execute("sequence.editList", json!({})).unwrap()["duration"].as_f64().unwrap();
    assert!((r["duration"].as_f64().unwrap() - d).abs() < 0.002, "the reply's duration is the timeline's: {r} {d}");
    // the same through the cut list
    s.execute("sequence.fromTranscript", json!({"item": item, "snap": false})).unwrap();
    let r = s.execute("sequence.cutList", json!({"fillers": true})).unwrap();
    assert_eq!((r["count"].as_u64(), r["removedSeconds"].as_f64()), (Some(0), Some(0.0)), "{r}");
}

#[test]
fn a_pause_as_loud_as_the_voice_is_not_cut_and_is_reported() {
    // "home." ends 2.0, "Then" starts 3.0: a 1 s gap with no words. Quiet: it goes.
    let (mut s, item) = session_with(clean());
    s.execute("sequence.fromTranscript", json!({"item": item, "snap": false})).unwrap();
    let r = s.execute("transcript.removePauses", json!({"minSeconds": 0.5, "dryRun": true})).unwrap();
    assert_eq!(r["removed"], 1, "{r}");
    assert!(r.get("pausesKept").is_none(), "{r}");
    // the other person talks in it (sound as loud as the voice, no words in the transcript): it stays
    let mut a = clean();
    a.untranscribed = vec![[2.2, 2.8]];
    let (mut s, item) = session_with(a);
    s.execute("sequence.fromTranscript", json!({"item": item, "snap": false})).unwrap();
    let r = s.execute("transcript.removePauses", json!({"minSeconds": 0.5, "dryRun": true})).unwrap();
    assert_eq!(r["removed"], 0, "{r}");
    assert_eq!(r["pausesKept"].as_array().map(Vec::len), Some(1), "{r}");
    let r = s.execute("sequence.cutList", json!({"pauses": {"minSeconds": 0.5}, "dryRun": true})).unwrap();
    assert_eq!((r["count"].as_u64(), r["pausesKept"].as_array().map(Vec::len)), (Some(0), Some(1)), "{r}");
    let r = s.execute("sequence.fromTranscript", json!({"item": item, "removePauses": 0.5})).unwrap();
    assert_eq!(r["pausesKept"].as_array().map(Vec::len), Some(1), "{r}");
    // a short bang in a long pause does not keep it
    let mut a = clean();
    a.untranscribed = vec![[2.4, 2.5]];
    let (mut s, item) = session_with(a);
    s.execute("sequence.fromTranscript", json!({"item": item, "snap": false})).unwrap();
    let r = s.execute("transcript.removePauses", json!({"minSeconds": 0.5, "dryRun": true})).unwrap();
    assert_eq!(r["removed"], 1, "{r}");
}

#[test]
fn analysis_finds_sound_as_loud_as_the_voice_where_the_transcript_has_no_words() {
    let (mut x, words) = synthetic();
    // a second voice at 4.5-5.0 s that the transcript never heard
    for i in (4.5 * SR as f32) as usize..(5.0 * SR as f32) as usize {
        let t = i as f32 / SR as f32;
        x[i] += 0.3 * (std::f32::consts::TAU * 210.0 * t).sin();
    }
    let mut f = Features::new();
    f.push(&x);
    let a = analyze(&f, &words, "take.wav");
    assert!(a.levels.voice_db > a.levels.speech_db, "{:?}", a.levels);
    let loud: f64 = a.untranscribed.iter().map(|q| (q[1].min(5.0) - q[0].max(4.5)).max(0.0)).sum();
    assert!(loud > 0.4, "{:?}", a.untranscribed);
    // the breath (2.55-2.85) is not
    assert!(a.untranscribed.iter().all(|q| q[1] <= 2.55 || q[0] >= 2.85), "{:?}", a.untranscribed);
}

#[test]
fn a_snap_move_never_takes_untranscribed_speech_with_it() {
    // the in sits inside "um" (1.15): the snap moves it to the end of the quiet before "home." (1.53)
    let a = clean();
    let (_, dr, why) = plan_join(&seg(0.0, 1.0, 0.0), &seg(1.0, 1.8, 1.15), &a, &a);
    assert!((1.4..=1.58).contains(&(1.15 - dr)), "{dr} {why:?}");
    // the other person talks there (no words in the transcript): the cut is put back, not widened over them
    let mut a = clean();
    a.untranscribed = vec![[1.2, 1.5]];
    let (dl, dr, why) = plan_join(&seg(0.0, 1.0, 0.0), &seg(1.0, 1.8, 1.15), &a, &a);
    assert!((dl - 0.15).abs() < 1e-9 && dr == 0.0, "{dl} {dr} {why:?}");
    assert_eq!(why, [super::KEPT_SOUND]);
}

#[test]
fn a_runs_first_in_never_reaches_back_more_than_a_second() {
    // the first word of the transcript at 36 s in a noisy room: the last quiet before it is 31 s back
    let w = |a: f64, b: f64, t: &str| (a, b, t.to_string(), 0u32, a, b, false);
    let mut a =
        Analysis { version: 2, duration: 60.0, words: vec![w(36.0, 36.4, "Hello"), w(36.5, 37.0, "there.")], quiet: vec![[4.0, 5.0]], ..Default::default() };
    let (dr, why) = super::plan_head(&seg(0.0, 2.0, 35.8), &a);
    assert!(dr.abs() <= 1.0, "moved {dr} s: {why:?}");
    // quiet within the second before the word: the in opens there
    a.quiet = vec![[4.0, 5.0], [35.3, 35.7]];
    let (dr, _) = super::plan_head(&seg(0.0, 2.0, 35.8), &a);
    let i = 35.8 - dr;
    assert!((35.3..=35.7).contains(&i), "{i}");
}

#[test]
fn a_cut_after_a_word_lands_after_its_measured_tail_not_in_a_dip_inside_it() {
    // "That" ends 0.87 in the transcript but sounds until 1.17 (its tail); a 50 ms dip at 0.82-0.87 sits inside it
    let w = |a: f64, b: f64, so: f64, t: &str| (a, b, t.to_string(), 0u32, a, so, false);
    let mut speakers = BTreeMap::new();
    speakers.insert("0".into(), SpeakerPause { pause_med: 0.4, pause_p90: 1.0 });
    let a = Analysis {
        version: 2,
        duration: 10.0,
        speakers,
        words: vec![w(0.55, 0.87, 1.17, "That"), w(1.27, 1.59, 1.79, "uh"), w(2.8, 3.2, 3.2, "is")],
        quiet: vec![[0.82, 0.87], [1.18, 1.29], [1.76, 2.75]],
        ..Default::default()
    };
    let (dl, _, why) = plan_join(&seg(0.0, 1.267, 0.0), &seg(1.267, 2.0, 2.6), &a, &a);
    let out = 1.267 + dl;
    assert!(out >= 1.17, "out {out} cuts the tail of \"That\": {why:?}");
}

#[test]
fn a_wordless_sliver_between_two_cuts_is_cut_with_them() {
    let (mut s, item) = session_with(clean());
    s.execute("sequence.fromTranscript", json!({"item": item, "snap": false})).unwrap();
    // pauses over 0.3 s keep 0.1 s of air: "went" | pause | "um" | pause | "home." | pause | "Then"; with "um" cut,
    // the air on both sides of it (no word) goes with it: one cut from "went" to "home.", one before "Then"
    let p = json!({"fillers": true, "pauses": {"minSeconds": 0.3, "keepSeconds": 0.1}, "dryRun": true});
    let r = s.execute("sequence.cutList", p).unwrap();
    assert_eq!(r["count"], 2, "{r}");
    // ranges it was given keep the stretch between them
    let r = s.execute("sequence.cutList", json!({"remove": [{"start": 1.0, "end": 1.2}, {"start": 1.35, "end": 1.55}], "dryRun": true})).unwrap();
    assert_eq!(r["count"], 2, "{r}");
}

// ------------------------------------------------------------------ kept ranges given in seconds (round 2, 2026-12-02)

/// The source ranges of the active sequence's spoken clips, in timeline order: (source in, source out).
fn heard(s: &mut Session) -> Vec<(f64, f64)> {
    let l = s.execute("sequence.editList", json!({})).unwrap();
    let f = |r: &Value, i: usize| r[i].as_f64().unwrap();
    l["tracks"]["V1"].as_array().unwrap().iter().map(|r| (f(r, 3), f(r, 3) + f(r, 1) - f(r, 0))).collect()
}

#[test]
fn ranges_given_in_seconds_are_hard_limits_where_one_meets_the_next() {
    // two excerpts of one take, back to back: "We went" (0-0.72) and "Then later." (3.0-3.8). Planned as a cut inside
    // the take, the join pushed the first out to 0.97 for air and pulled the second in back to 2.80 (gym p1: +0.34 s
    // past a range end; p1h: 2 s before a range start, into speech the transcript did not have)
    let (mut s, item) = session();
    let r = s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[0.0, 0.72], [3.0, 3.8]], "pad": 0})).unwrap();
    if s.active_sequence().unwrap().audio_tracks.iter().all(|t| t.items.is_empty()) {
        return; // the fixture footage has no sound track here: nothing is spoken
    }
    let h = heard(&mut s);
    assert_eq!(h.len(), 2, "{h:?} {r}");
    assert!(h[0].0 >= -0.001 && h[0].1 <= 0.721, "first excerpt stays inside 0-0.72: {h:?} {r}");
    assert!(h[1].0 >= 2.999 && h[1].1 <= 3.801, "second excerpt stays inside 3.0-3.8: {h:?} {r}");
    assert!(r["snap"].get("rangeEdges").is_none(), "nothing had to land outside: {r}");
}

#[test]
fn a_range_edge_inside_a_sounding_word_keeps_the_word_whole_and_says_so() {
    // "went" ends at 0.70 in the transcript but sounds until 0.80: a range ending at 0.70 would chop its tail.
    // The out goes only as far as the word's measured end, and the reply lists that edge.
    let mut a = source(vec![[0.82, 0.98], [1.22, 1.58], [2.05, 2.95]]);
    a.words[1].5 = 0.80;
    let (mut s, item) = session_with(a);
    let r = s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[0.0, 0.7], [3.0, 3.8]], "pad": 0})).unwrap();
    if s.active_sequence().unwrap().audio_tracks.iter().all(|t| t.items.is_empty()) {
        return;
    }
    let h = heard(&mut s);
    assert!(h[0].1 >= 0.79 && h[0].1 <= 0.84, "the word's tail is kept, no further: {h:?} {r}");
    let edges = r["snap"]["rangeEdges"].as_array().unwrap_or_else(|| panic!("no rangeEdges: {r}"));
    assert_eq!(edges.len(), 1, "{r}");
    assert_eq!(edges[0]["edge"], "end", "{r}");
    assert!(edges[0]["why"].as_str().unwrap().contains("kept whole"), "{r}");
    // the reply's length is the timeline's, after the word was kept whole (a page sized by it must fit)
    let len = s.active_sequence().unwrap().duration().seconds();
    assert!((r["duration"].as_f64().unwrap() - len).abs() < 0.002, "duration {} vs timeline {len}: {r}", r["duration"]);
}

#[test]
fn a_short_ends_on_a_camera_change_in_the_pause_instead_of_flashing_the_next_shot() {
    // gym f2/f2h (round 2): the last out's air after the last word reached the next camera shot, so every short
    // ended on a 5-frame flash of the other camera that agents then cut by hand. "home." sounds until 2.15 here.
    let mut a = clean();
    a.words[3].5 = 2.15;
    a.quiet[2] = [2.15, 2.95];
    let short = |shot_at: f64| {
        let (mut s, item) = session_with(a.clone());
        // shots relative to the short's start (1.60 opens in quiet, it stays): a camera change at source `shot_at`
        crate::make_short::TEST_SHOTS.with(|t| *t.borrow_mut() = Some(vec![(0.0, 0.5), (shot_at - 1.6, 0.5)]));
        let r = s.execute("sequence.makeShort", json!({"item": item, "start": 1.6, "end": 2.0, "captions": false, "sentenceStart": false, "focus": "speaker"}));
        crate::make_short::TEST_SHOTS.with(|t| *t.borrow_mut() = None);
        let r = r.unwrap();
        let has_sound = !s.active_sequence().unwrap().audio_tracks.iter().all(|t| t.items.is_empty());
        (r, has_sound, s.active_sequence().unwrap().video_tracks[0].items.len())
    };
    // the change sits in the pause (out was 2.30): the short ends there, one shot, no flash
    let (r, has_sound, pieces) = short(2.2);
    if !has_sound {
        return; // the fixture footage has no sound track here: nothing is spoken
    }
    assert_eq!(pieces, 1, "{r}");
    assert!(r["source"][1].as_f64().is_some_and(|e| (e - 2.2).abs() < 0.02), "{r}");
    assert!(r["findings"].to_string().contains("camera change"), "{r}");
    // a change while "home." still sounds stays (cutting there chops the word); qc still reports the flash
    let (r, _, pieces) = short(2.12);
    assert_eq!(pieces, 2, "{r}");
    assert!(r["findings"].to_string().contains("flash"), "{r}");
}

#[test]
fn a_range_edge_inside_a_stretched_word_goes_to_its_nearer_edge() {
    // gym p1 run 4: a range starting at 366.40, inside a transcript word stretched over the pause before it
    // (365.25-366.47), began 1.15 s early. "home." here: 1.6-2.0
    let (mut s, item) = session();
    let r = s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[1.95, 3.8]], "pad": 0, "snap": false})).unwrap();
    assert_eq!(r["ranges"][0][1], 2.0, "starts after \"home.\" (its end is nearer): {r}");
    // nearer its start: the word is kept whole, as before
    let r = s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[1.65, 3.8]], "pad": 0, "snap": false})).unwrap();
    assert_eq!(r["ranges"][0][1], 1.6, "{r}");
    // a range inside one word keeps that word; an end inside a word keeps it whole, as before
    let r = s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[1.9, 1.95]], "pad": 0, "snap": false})).unwrap();
    assert_eq!((r["ranges"][0][1].as_f64(), r["ranges"][0][2].as_f64()), (Some(1.6), Some(2.0)), "{r}");
    let r = s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[0.0, 1.65]], "pad": 0, "snap": false})).unwrap();
    assert_eq!(r["ranges"][0][2], 2.0, "{r}");
}

// ------------------------------------------------------------------ the quick test's hand cuts (2026-12-03)

// The round-2 quick test (engine-gym runs/quick-20261203, `new` arm): a 70 s excerpt of a two-person interview episode,
// no transcript (built-in transcription), a `shorts.make` short, then `sequence.rippleDelete` with four seconds
// ranges. The built-in transcript's edges ran late ("and" at 19.04, heard from 18.85) or early (the second "to" at
// 35.36, heard from 35.52), the snap found no quiet within 30 ms of them, called the joins "fused" and left the cuts
// inside the sound: 3 chopped words. The numbers below are that excerpt's own analysis and measured levels.
// words [start, end, text, safe_in, safe_out, joined_next] and quiet runs of the built-in (Parakeet) transcript's analysis
const Q306_WORDS: &[(f64, f64, &str, f64, f64, bool)] = &[
    (3.36, 3.92, "complex", 3.36, 3.92, true),
    (3.92, 4.56, "refineries,", 3.92, 4.67, false),
    (4.72, 5.04, "they've", 4.65, 5.04, true),
    (5.04, 5.28, "got", 5.04, 5.28, true),
    (5.28, 5.6, "more", 5.28, 5.66, false),
    (5.68, 6.16, "different", 5.62, 6.16, true),
    (6.16, 6.56, "types", 6.16, 6.56, true),
    (6.56, 6.72, "of", 6.56, 6.72, true),
    (6.72, 7.28, "processing", 6.72, 7.28, true),
    (7.28, 7.76, "equipment", 7.28, 7.76, true),
    (7.76, 7.92, "to", 7.76, 7.92, true),
    (7.92, 8.08, "be", 7.92, 8.08, true),
    (8.08, 8.24, "able", 8.08, 8.24, true),
    (8.24, 8.4, "to", 8.24, 8.4, true),
    (8.4, 8.72, "break", 8.4, 8.72, true),
    (8.72, 8.88, "those", 8.72, 8.99, false),
    (9.04, 9.28, "those", 9.0, 9.28, true),
    (9.28, 9.52, "uh", 9.28, 9.52, true),
    (9.52, 9.84, "heavy", 9.52, 9.9, false),
    (9.92, 10.4, "sour", 9.86, 10.4, true),
    (10.4, 11.04, "crudes", 10.4, 11.04, true),
    (12.88, 13.52, "products.", 12.88, 13.55, false),
    (14.0, 14.32, "And", 13.97, 14.54, false),
    (18.0, 18.32, "Billings,", 18.0, 18.46, false),
    (18.48, 18.88, "Montana,", 18.34, 19.02, false),
    (19.04, 19.28, "and", 18.9, 19.28, true),
    (19.28, 19.6, "we", 19.28, 19.6, true),
    (19.6, 19.92, "had", 19.6, 19.92, true),
    (33.68, 34.16, "barrel", 33.68, 34.16, true),
    (34.16, 34.88, "discount", 34.16, 34.88, true),
    (34.88, 35.12, "to", 34.88, 35.12, true),
    (35.12, 35.36, "the", 35.12, 35.36, true),
    (35.36, 35.52, "to", 35.36, 35.52, true),
    (35.52, 35.6, "the", 35.52, 35.6, true),
    (35.6, 35.92, "Bach", 35.6, 36.06, false),
    (36.08, 36.16, "and", 35.94, 36.22, false),
    (36.24, 36.64, "crude.", 36.18, 36.67, false),
];
const Q306_QUIET: &[[f64; 2]] = &[
    [4.44, 4.5],
    [4.64, 4.68],
    [5.73, 5.75],
    [5.84, 5.86],
    [6.17, 6.32],
    [6.73, 6.83],
    [7.44, 7.46],
    [8.57, 8.61],
    [8.96, 9.06],
    [13.02, 13.06],
    [13.21, 13.31],
    [13.33, 13.37],
    [13.39, 13.44],
    [13.45, 13.54],
    [13.67, 14.0],
    [18.8, 18.82],
    [34.59, 34.73],
    [34.75, 34.77],
    [34.79, 35.12],
];
// 10 ms levels (dBFS) of the excerpt's sound: (first frame's time, levels)
const Q306_LEVELS: &[(f64, &[f32])] = &[
    (
        3.5,
        &[
            -8.9, -8.7, -9.5, -11.7, -14.6, -18.1, -19.9, -24.3, -27.8, -30.7, -31.7, -34.9, -38.9, -41.4, -46.6, -47.2, -46.0, -42.7, -40.6, -41.2, -44.4,
            -38.4, -22.5, -18.5, -17.4, -19.5, -17.6, -19.5, -19.8, -21.4, -23.3, -30.0, -31.4, -35.5, -36.9, -38.8, -42.6, -48.6, -38.4, -28.7, -27.7, -33.0,
            -31.8, -32.1, -36.4, -41.2, -38.6, -27.1, -25.7, -27.1, -34.9, -35.2, -38.0, -40.3, -44.0, -46.9, -52.5, -54.2, -46.9, -48.9, -32.0, -24.5, -18.9,
            -20.3, -22.4, -24.3, -25.3, -22.9, -21.5, -22.1, -23.2, -25.1, -27.5, -27.6, -31.3, -28.5, -29.3, -32.0, -37.3, -36.5, -40.6, -42.2, -45.8, -41.1,
            -41.2, -41.5, -41.9, -43.5, -45.3, -44.5, -47.6, -53.9, -50.6, -52.2, -55.2, -56.2, -59.8, -67.2, -66.2, -58.4, -48.9, -45.1, -37.1, -36.5, -36.9,
            -35.7, -37.6, -39.3, -39.4, -41.9, -45.1, -46.9, -49.3, -54.0, -58.6, -61.2, -65.6, -63.0, -50.9, -45.2, -43.0, -33.5, -28.6, -24.3, -22.0, -20.2,
            -21.8, -21.3, -23.5, -21.3, -21.5, -25.4, -27.7, -29.2, -29.4, -32.4, -33.3, -33.5, -31.3, -24.3, -21.6, -20.3, -18.4, -17.7, -18.6, -16.3, -15.9,
            -21.2, -23.5, -23.7, -24.7, -28.0, -25.2, -29.6, -36.2, -37.4, -41.7, -41.6, -44.8, -47.0, -45.1, -45.2, -39.9, -33.5, -32.1, -31.8, -31.7, -29.8,
            -30.1, -31.6, -29.8, -30.1, -30.6, -28.2, -28.7, -28.5, -26.5, -25.5, -24.8, -25.8, -25.0, -23.2, -24.6, -22.5, -21.0, -20.4, -18.9, -18.5, -18.3,
            -17.9, -17.0, -16.7, -16.5, -18.1, -18.6, -17.9, -18.4, -19.6, -19.2, -20.3, -21.6, -22.9, -22.3, -22.2, -21.9, -22.4, -23.8, -22.2, -21.7, -21.8,
            -23.6, -23.3, -23.0, -23.7, -27.3, -31.2, -32.7, -33.9, -39.6, -41.3, -46.3, -48.4, -53.9, -59.0, -61.4, -54.3, -42.1, -36.7, -35.3, -37.0, -37.4,
            -39.4, -47.6, -49.3, -55.9, -56.1, -47.6, -35.6, -31.0, -24.9, -22.2, -20.5, -19.8, -21.2, -22.9, -27.4, -29.7, -35.1, -38.3, -40.8, -46.1, -48.6,
            -46.5, -45.1, -46.3, -47.7, -33.9, -29.5, -29.2, -29.1, -29.7, -31.5, -33.5, -35.5, -39.1, -42.2, -47.0, -55.4, -62.7, -64.6, -73.1, -79.1, -76.6,
            -77.1, -77.9, -77.4, -75.0, -75.0, -78.9, -78.1, -78.3, -54.7, -38.0, -37.4, -40.3, -38.1, -32.7, -25.4, -21.0, -20.5, -17.3, -17.6, -14.7, -15.9,
            -18.1, -17.7, -19.6, -17.9, -20.2, -20.7, -26.5, -33.7, -36.3, -39.3, -40.1, -41.5, -44.7, -43.9, -37.0, -34.5, -30.3, -31.7, -35.1, -37.4, -40.2,
            -32.2, -29.3, -29.5, -32.8, -36.8, -42.4, -48.4, -54.3, -58.0, -63.5, -68.4, -75.0, -77.6, -76.7, -80.6, -79.7, -69.7, -61.5, -36.4, -29.9, -19.5,
            -16.1, -14.8, -13.5, -16.6, -20.6, -18.9, -19.7, -20.3, -18.1, -18.0, -16.4, -21.2, -24.0, -29.0, -32.2, -32.7, -27.7, -26.8, -26.1, -28.2, -29.0,
            -33.0, -36.8, -31.5, -25.0, -25.7, -23.9, -25.9, -26.4, -31.1, -28.7, -28.1, -27.3, -29.0, -29.6, -29.5, -30.2, -33.7, -35.1, -32.9, -28.7, -29.4,
            -29.1, -29.4, -28.7, -30.6, -28.3, -29.9, -27.0, -27.3, -27.1, -29.1, -35.0, -38.3, -45.5, -48.4, -51.8, -52.3, -58.5, -56.8, -53.3, -36.6, -30.6,
            -26.5, -25.5, -26.0, -26.3, -25.6, -25.8, -28.0, -29.7, -31.7, -34.7, -38.4, -39.7, -39.1, -39.0, -39.2, -34.9, -31.4, -30.0, -30.3, -29.1, -30.1,
            -27.2, -26.9, -28.7, -31.5, -29.5, -32.1, -36.0, -44.8, -48.0, -55.9, -40.4, -30.5, -36.6, -41.1, -33.8, -27.6, -25.2, -29.9, -32.3, -31.1, -31.8,
            -31.9, -29.5, -27.0, -25.9, -23.1, -21.8, -21.4, -17.8, -18.3, -16.4, -16.1, -17.7, -18.0, -25.3, -27.1, -27.3, -28.3, -28.5, -28.3, -29.9, -30.5,
            -35.2, -43.2, -47.5, -49.2, -43.8, -40.0, -30.4, -23.7, -25.4, -28.5, -29.3, -31.7, -35.6, -38.0, -41.2, -42.6, -45.1, -42.5, -39.5, -37.7, -40.3,
            -35.7, -25.6, -23.1, -21.1, -18.6, -18.3, -16.3, -16.4, -17.0, -16.3, -17.5, -17.9, -17.3, -19.2, -18.2, -22.0, -28.8, -30.6, -33.9, -40.0, -46.0,
            -49.4, -50.7, -52.0, -54.7, -57.7, -61.6, -66.3, -48.8, -39.1, -28.0, -25.7, -20.8, -22.0, -20.2, -18.9, -21.3, -24.0, -23.0, -24.0, -23.4, -23.3,
            -27.7, -30.4, -30.5, -32.4, -29.6, -32.2, -27.3, -24.4, -28.8, -26.8, -26.6, -29.6, -29.0, -32.0, -33.9, -35.7, -39.8, -41.7, -42.1, -49.3, -51.9,
            -56.1, -60.4, -63.7, -68.8, -68.7, -73.8, -76.8, -78.0, -79.3, -60.3, -43.0, -34.3, -25.4, -27.6, -28.1, -25.6, -25.2, -26.1, -25.3, -24.4, -24.5,
            -24.2, -24.4, -27.8, -28.4, -29.8, -32.8, -36.3, -33.9, -29.3, -28.6, -29.8, -30.6, -30.0, -31.4, -31.4, -33.8, -33.5, -36.3, -35.9, -39.0, -40.2,
            -36.5, -32.1, -28.5, -23.8, -23.2, -21.9, -23.4, -22.0, -22.6, -24.5, -23.5, -24.1, -23.8, -22.8, -22.9, -23.0, -26.8, -27.9, -27.7, -28.0, -28.3,
            -30.9, -32.5, -36.4, -38.5, -35.8, -35.0, -29.9, -33.3, -33.2, -32.0, -27.2, -23.4, -22.5, -21.1, -20.6, -20.7, -20.0, -22.1, -23.3, -25.3, -30.4,
            -31.2, -29.2, -28.2, -23.8, -19.6, -19.2, -18.6, -19.2, -19.4, -21.2, -22.1, -25.1, -28.3, -28.5, -34.4, -35.9, -32.9, -32.8, -33.0, -32.4, -32.2,
            -31.8, -28.2, -27.0, -27.5, -30.5, -30.7, -28.1, -35.1, -29.9, -24.1, -19.3, -18.1, -16.5, -14.9, -17.4, -20.0, -19.6, -19.6, -17.6, -15.8, -16.1,
            -15.0, -14.9, -14.0, -16.3, -20.1, -18.5, -20.6, -18.0, -18.9, -22.1, -25.1, -24.1, -27.4, -29.1, -31.6, -37.5, -48.8, -51.2, -51.8, -56.3, -48.9,
            -49.8, -47.2, -43.3, -43.6, -39.2, -44.5, -33.2, -25.6, -24.6, -24.5, -23.8, -23.8, -22.8, -22.9, -22.6, -21.5, -21.6,
        ],
    ),
    (
        13.0,
        &[
            -53.5, -54.2, -62.7, -66.1, -63.4, -62.7, -50.7, -32.5, -31.2, -31.4, -32.0, -32.7, -32.8, -33.4, -35.8, -36.4, -40.9, -46.9, -48.9, -49.7, -53.9,
            -55.5, -58.7, -61.6, -63.6, -66.2, -61.3, -67.0, -65.0, -61.5, -57.8, -53.9, -50.4, -55.2, -56.0, -59.0, -59.6, -52.4, -53.8, -58.1, -57.9, -59.0,
            -58.4, -58.6, -54.0, -55.1, -57.8, -62.2, -61.7, -62.2, -62.8, -57.9, -56.4, -55.0, -50.6, -53.9, -58.3, -52.9, -50.5, -49.9, -51.7, -55.8, -53.9,
            -52.2, -52.4, -50.2, -53.2, -57.3, -61.0, -62.1, -62.5, -62.1, -57.5, -58.3, -63.0, -70.0, -68.6, -71.9, -76.2, -75.3, -74.3, -78.3, -77.2, -78.4,
            -79.5, -78.1, -77.3, -77.9, -80.0, -77.8, -78.9, -77.8, -72.8, -76.6, -74.5, -70.6, -78.0, -74.3, -74.9, -58.5, -49.9, -37.3, -27.4, -25.3, -24.0,
            -19.7, -18.1, -15.2, -16.7, -18.0, -17.6, -19.2, -19.4, -20.2, -18.8, -19.7, -20.6, -18.2, -17.2, -17.5, -15.0, -15.4, -14.2, -13.3, -15.4, -16.5,
            -19.5, -19.6, -21.3, -20.2,
        ],
    ),
    (
        18.2,
        &[
            -30.7, -34.4, -39.9, -43.1, -42.3, -31.7, -27.3, -27.2, -25.1, -17.0, -15.2, -13.8, -14.2, -15.3, -16.1, -17.7, -19.5, -19.5, -24.7, -26.5, -26.2,
            -27.7, -33.5, -38.2, -44.4, -36.6, -31.6, -33.9, -36.1, -38.2, -37.2, -28.2, -25.0, -24.1, -22.8, -22.9, -20.3, -22.2, -21.4, -23.4, -24.7, -25.4,
            -23.2, -24.3, -24.3, -28.0, -28.5, -28.1, -28.0, -26.8, -26.9, -28.7, -30.2, -34.3, -33.3, -36.1, -42.2, -45.1, -52.1, -54.5, -57.1, -58.8, -56.1,
            -57.7, -48.6, -42.4, -30.7, -28.1, -27.4, -25.1, -25.4, -24.3, -24.4, -22.7, -22.1, -21.8, -22.1, -22.7, -21.7, -22.7, -21.1, -21.7, -20.2, -20.3,
            -21.0, -21.0, -22.9, -21.6, -25.5, -26.3, -26.7, -25.3, -26.3, -26.8, -26.0, -27.5, -28.2, -28.1, -29.2, -31.0, -31.8, -30.3, -30.9, -32.1, -32.2,
            -30.9, -28.3, -27.8, -26.2, -22.8, -21.0, -22.2, -20.7, -19.5, -21.0, -21.4, -23.5, -23.4, -22.1, -21.4, -20.9, -20.8, -21.1, -22.0, -23.9, -25.8,
            -27.1, -30.7, -31.7, -35.1, -35.2, -36.4, -41.3, -41.6, -39.4, -36.7, -37.1, -36.7, -34.7, -27.7, -24.6, -24.7, -24.2, -23.1, -21.8, -20.9, -19.1,
            -17.5, -15.4, -13.9, -13.1, -13.3, -13.9, -14.1, -13.4, -13.0, -12.9, -13.3, -14.6, -16.9,
        ],
    ),
    (
        33.9,
        &[
            -21.5, -25.0, -22.0, -21.5, -24.4, -27.2, -25.2, -26.7, -29.4, -33.5, -38.1, -36.9, -38.7, -38.4, -47.6, -50.4, -44.5, -35.9, -22.8, -18.4, -17.9,
            -15.3, -12.5, -13.0, -14.0, -14.6, -17.9, -20.4, -22.9, -22.6, -27.5, -27.9, -25.2, -27.7, -26.7, -26.4, -27.1, -34.5, -40.6, -42.1, -46.7, -46.0,
            -46.2, -43.7, -38.1, -36.5, -41.9, -26.5, -21.8, -22.3, -23.1, -22.3, -24.6, -25.0, -25.1, -23.2, -26.1, -26.6, -28.2, -29.6, -33.0, -32.4, -34.9,
            -35.2, -38.7, -37.3, -37.2, -40.4, -54.3, -59.6, -63.6, -67.7, -72.2, -73.9, -74.5, -78.6, -72.8, -76.7, -78.3, -73.5, -67.7, -61.4, -57.5, -55.4,
            -55.3, -58.5, -55.1, -54.0, -52.6, -54.9, -62.3, -59.5, -55.4, -58.0, -58.4, -59.0, -58.8, -60.4, -58.5, -56.6, -59.4, -61.3, -62.3, -60.1, -59.1,
            -60.3, -66.7, -70.4, -72.7, -74.0, -74.3, -75.1, -75.4, -75.2, -77.5, -77.9, -80.6, -79.8, -77.8, -80.2, -81.6, -77.0, -41.4, -29.1, -27.6, -30.4,
            -30.4, -19.3, -16.4, -16.4, -16.8, -15.4, -16.5, -21.8, -20.5, -22.9, -29.4, -27.7, -28.9, -29.2, -21.8, -22.2, -21.6, -23.1, -20.0, -19.3, -21.0,
            -20.5, -23.7, -22.0, -21.0, -24.8, -28.4, -31.2, -37.3, -42.7, -45.6, -43.8, -43.5, -44.9, -49.7, -48.4, -33.9, -32.5, -34.0, -39.6, -27.2, -26.4,
            -22.2, -22.9, -23.0, -22.9, -24.8, -25.2, -24.0, -25.0, -24.4, -21.5, -21.2, -19.6, -20.8, -18.8, -18.2, -20.3, -25.4, -26.8, -28.8, -30.9, -34.1,
            -35.1, -34.0, -33.6, -22.7, -14.5, -13.4, -12.6, -9.4, -10.4, -11.4, -10.4, -10.7, -12.3, -10.1, -12.8, -17.2, -17.3, -22.2, -26.7, -29.0, -33.5,
            -36.4, -35.2, -38.3, -37.8, -40.5, -38.2, -30.8, -25.2, -26.7, -30.0, -28.0, -30.2, -29.7, -29.5, -29.2, -32.5, -37.4, -45.9, -51.6, -51.1, -51.5,
            -48.7, -38.9, -37.3, -35.2, -36.1, -39.1, -40.6, -44.5, -33.0,
        ],
    ),
];

fn q306() -> Analysis {
    let mut speakers = BTreeMap::new();
    speakers.insert("0".into(), SpeakerPause { pause_med: 0.16, pause_p90: 0.48 });
    Analysis {
        version: 3,
        tier: "basic".into(),
        source: "interview-excerpt.mp4".into(),
        duration: 70.0,
        levels: crate::audio_analysis::Levels { floor_db: -62.6, speech_db: -47.6, voice_db: -27.8, pause_db: -49.4 },
        speakers,
        words: Q306_WORDS.iter().map(|w| (w.0, w.1, w.2.to_string(), 0u32, w.3, w.4, w.5)).collect(),
        quiet: Q306_QUIET.to_vec(),
        ..Default::default()
    }
}

/// The excerpt's levels over `[t0, t1]` (only the stretches above are known).
fn q306_levels(_: u64, t0: f64, t1: f64) -> Option<(f64, Vec<f32>)> {
    let (s, e) = Q306_LEVELS.iter().find(|(s, e)| *s <= t0 + 1e-9 && t1 <= s + e.len() as f64 * 0.01 + 1e-9)?;
    let k0 = ((t0 - s) / 0.01).floor().max(0.0) as usize;
    let k1 = (((t1 - s) / 0.01).ceil() as usize).min(e.len());
    Some((s + k0 as f64 * 0.01, e.get(k0..k1)?.to_vec()))
}

#[test]
fn hand_cuts_on_a_built_in_transcript_land_in_the_measured_dip_not_inside_the_next_word() {
    let a = q306();
    // (left source out, right source in) of each rippleDelete join, before the snap
    let join = |o: f64, i: f64| super::plan_join_lv(&seg(0.0, 1.0, o - 1.0), &seg(1.0, 2.0, i), &a, &a, &q306_levels);
    // "complex refineries, | to be able": "equipment" runs into "to"; the deepest gap is the dip at 7.77-7.80, the in
    // opens at its end (the old plan moved it to the transcript's edge, 7.76, on the end of "equipment")
    let (_, dr, why) = join(4.6, 7.8);
    assert!((7.78..=7.81).contains(&(7.8 - dr)) && why.contains(&"measured dip"), "in at the dip before \"to\": {} {why:?}", 7.8 - dr);
    // "...products. | and we had": the transcript's "and" starts 0.19 s after its sound (the in was left at 19.034)
    let (_, dr, why) = join(14.0, 19.037);
    assert!((18.80..=18.85).contains(&(19.037 - dr)), "in at the dip before \"and\": {} {why:?}", 19.037 - dr);
    assert!(why.contains(&"measured dip"), "{why:?}");
    // "discount | to the Bakken" (a "to the" stutter cut): the transcript's second "to" starts 0.16 s early, so the
    // in (35.367) kept the end of the first "the"; it goes to the gap after it
    let (_, dr, why) = join(34.867, 35.357);
    assert!((35.48..=35.52).contains(&(35.357 - dr)), "in at the gap before the kept \"to\": {} {why:?}", 35.357 - dr);
    // "break those | (those uh) heavy": "uh" runs into "heavy" with no dip: the join stays rough (reported), but it
    // gets its air from the quiet after "those" instead of running word into word (0.01 s)
    let (dl, dr, why) = join(8.967, 9.5);
    assert!(why.contains(&"fused") && why.contains(&"pause+") && dr == 0.0, "{why:?}");
    assert!((8.98..=8.995).contains(&(8.967 + dl)), "air from the quiet after \"those\": {} {why:?}", 8.967 + dl);
    // without the sound read, the old plan: "and" kept its late edge (chopped)
    let (_, dr, why) = super::plan_join(&seg(0.0, 1.0, 13.0), &seg(1.0, 2.0, 19.037), &a, &a);
    assert!(dr.abs() < 1e-9 && why.contains(&"fused"), "{dr} {why:?}");
}

#[test]
fn a_measured_dip_cut_keeps_the_kept_words_transcript_middle_when_the_dip_reaches_it() {
    // "...funny enough | do you know" (podcast 12-10, a move's first in): the transcript's "do" (1.00-1.08) runs early,
    // the dip in the sound is 0.95-1.12 and the onset at 1.12. The in used to open at the dip's end (1.11), past
    // "do"'s transcript middle, so the timeline transcript lost "do" though it is still heard; it now opens in the
    // same dip before that middle
    let mut speakers = BTreeMap::new();
    speakers.insert("0".into(), SpeakerPause { pause_med: 0.16, pause_p90: 0.48 });
    let w = |a: f64, b: f64, t: &str| (a, b, t.to_string(), 0u32, a, b, true);
    let a = Analysis {
        version: 3,
        tier: "basic".into(),
        duration: 3.0,
        levels: crate::audio_analysis::Levels { floor_db: -62.6, speech_db: -47.6, voice_db: -27.8, pause_db: -49.4 },
        speakers,
        words: vec![w(0.6, 0.84, "enough"), w(1.0, 1.08, "do"), w(1.4, 1.48, "you")],
        ..Default::default()
    };
    let lv = |_: u64, t0: f64, t1: f64| -> Option<(f64, Vec<f32>)> {
        let k0 = (t0 / 0.01).floor() as usize;
        let k1 = (t1 / 0.01).ceil() as usize;
        Some((
            k0 as f64 * 0.01,
            (k0..k1)
                .map(|k| {
                    if (95..112).contains(&k) {
                        -45.0
                    } else if (86..95).contains(&k) {
                        -30.0
                    } else {
                        -20.0
                    }
                })
                .collect(),
        ))
    };
    let (dr, why) = super::plan_head_lv(&seg(0.0, 2.0, 1.0), &a, &lv);
    let i = 1.0 - dr;
    assert!(why.contains(&"measured dip") && (0.95..1.04 - 0.019).contains(&i), "in {i} {why:?}");
    // a dip that starts after the word's middle: the cut stays at the dip's end, as before
    let lv2 = |_: u64, t0: f64, t1: f64| -> Option<(f64, Vec<f32>)> {
        let k0 = (t0 / 0.01).floor() as usize;
        let k1 = (t1 / 0.01).ceil() as usize;
        Some((k0 as f64 * 0.01, (k0..k1).map(|k| if (103..112).contains(&k) { -45.0 } else { -20.0 }).collect()))
    };
    let (dr, _) = super::plan_head_lv(&seg(0.0, 2.0, 1.0), &a, &lv2);
    assert!(((1.0 - dr) - 1.11).abs() < 0.005, "{}", 1.0 - dr);
}

#[test]
fn a_join_left_rough_is_reported_where_it_lands_and_ripple_delete_joins_are_crossfaded() {
    // the four joins above as one edit list (30 fps): three land in a dip, "uh|heavy" stays rough
    let a = Arc::new(q306());
    let an = |_: u64| Some(a.clone());
    let row = |s: f64, e: f64, i: f64| json!([s, e, 1, i, 0, "A1"]);
    // the short (source 0.467-47.1) after the four ranges came out, before the snap
    let l = json!({"fps": 30.0, "duration": 37.366, "tracks": {"V1": [row(0.0, 4.133, 0.467), row(4.133, 5.3, 7.8), row(5.3, 9.8, 9.5),
        row(9.8, 25.633, 19.034), row(25.633, 37.366, 35.367)]}});
    // only the joins: the run's two ends are not new
    let skip: HashSet<super::Key> = [super::head_key(&seg(0.0, 4.133, 0.467)), super::tail_key(&seg(25.633, 37.366, 35.367))].into_iter().collect();
    let (tracks, report) = super::snap_list_lv(&l, &an, &q306_levels, &skip);
    assert!(tracks.is_some(), "{report:?}");
    // the physics guard (lane A 12-03) finds no clean point either ("uh" runs into "heavy", "those" before it is a
    // word): still exactly one rough join
    assert_eq!(report.rough.len(), 1, "{:?}", report.rough);
    // "those | heavy" lands at 5.3 s plus the air it got (whole frames)
    assert!(report.rough[0].as_f64().is_some_and(|t| (5.3..5.5).contains(&t)), "{:?}", report.rough);
    assert!(super::FADED.contains(&"sequence.rippleDelete"));
}

#[test]
fn a_join_in_a_loud_room_is_not_reported_rough_a_word_run_into_a_word_still_is() {
    // a quiet pre-roll (the file's floor), then a room 30 dB over it (a kitchen, a phone bridge): by the file's floor
    // the room is speech and no cut in it is clean, so a fine join read ROUGH (recipe bench 12-09: 77 of 121 ROUGH
    // joins fine by the sound). Read against the room around it, a cut in the room between words is clean.
    let mut speakers = BTreeMap::new();
    speakers.insert("0".into(), SpeakerPause { pause_med: 0.3, pause_p90: 0.9 });
    let w = |a: f64, b: f64, t: &str| (a, b, t.to_string(), 0u32, a, b, false);
    let a = Arc::new(Analysis {
        version: 3,
        tier: "basic".into(),
        duration: 60.0,
        levels: crate::audio_analysis::Levels { floor_db: -62.0, speech_db: -47.0, voice_db: -14.0, pause_db: -50.0 },
        speakers,
        // "five six" runs word into word (no gap in the sound)
        words: vec![w(40.0, 40.6, "one"), w(42.0, 42.6, "two"), w(44.0, 44.6, "three"), w(50.0, 50.5, "five"), w(50.5, 51.0, "six"), w(53.0, 53.6, "seven")],
        ..Default::default()
    });
    let an = |_: u64| Some(a.clone());
    let words = [(4000, 4060), (4200, 4260), (4400, 4460), (5000, 5100), (5300, 5360)];
    let lv = |_: u64, t0: f64, t1: f64| -> Option<(f64, Vec<f32>)> {
        let (k0, k1) = ((t0.max(0.0) / 0.01).floor() as usize, ((t1.min(60.0) / 0.01).ceil() as usize));
        let db = |k: usize| {
            if k < 1200 {
                -62.0
            } else if words.iter().any(|w| (w.0..w.1).contains(&k)) {
                -12.0
            } else {
                -32.0
            }
        };
        (k1 > k0).then(|| (k0 as f64 * 0.01, (k0..k1).map(db).collect()))
    };
    let row = |s: f64, e: f64, i: f64| json!([s, e, 1, i, 0, "A1"]);
    // "one | three" and "three | five" cut in the room (0.5-0.7 s from each word); "five | seven" drops "six", which
    // "five" runs into: its out is in the middle of the sound
    let l = json!({"fps": 30.0, "duration": 6.0, "tracks": {"V1": [row(0.0, 1.5, 39.8), row(1.5, 3.5, 43.3), row(3.5, 4.5, 49.6),
        row(4.5, 6.0, 52.9)]}});
    let skip: HashSet<super::Key> = [super::head_key(&seg(0.0, 1.5, 39.8)), super::tail_key(&seg(4.5, 6.0, 52.9))].into_iter().collect();
    // placed by the clean-cut rules (no planning): only the physics guard and the verdict read them
    super::PLANNED.with(|m| m.borrow_mut().extend([(1, 41.3, 43.3), (1, 45.3, 49.6), (1, 50.5, 52.9)]));
    // by the file's floor the room cut is in sound with no clean point within reach
    assert_eq!(super::guard_edge(&lv, 1, &a, 41.3, false, 1.0 / 30.0, 40.6, 41.7), super::Guard::Rough);
    let (_, report) = super::snap_list_lv(&l, &an, &lv, &skip);
    super::PLANNED.with(|m| m.borrow_mut().clear());
    // only "five | seven" is rough
    assert_eq!(report.rough.len(), 1, "{report:?}");
    assert!(report.rough[0].as_f64().is_some_and(|t| (4.4..4.6).contains(&t)), "{report:?}");
}

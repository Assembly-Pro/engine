use serde_json::json;

use crate::audio_analysis::Analysis;
use crate::audio_snap::{Guard, guard_edge, sounds_at};
use crate::clean_cut::{MID, SENTENCE_END};

/// The demo fixture's footage with a transcript and an analysis (as clean_cut_tests): "Well, done. [2 s quiet] Next
/// [0.8 s] um if it works. [1 s] And more."
fn session() -> (crate::Session, u64) {
    let aw = |a: f64, b: f64, t: &str| (a, b, t.to_string(), 0u32, a, b, false);
    let an = Analysis {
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
            aw(6.5, 6.8, "And"),
            aw(6.8, 7.2, "more."),
        ],
        quiet: vec![[1.0, 3.0], [3.4, 4.2], [5.5, 6.5]],
        pauses: vec![(1.0, 3.0, SENTENCE_END.into()), (3.4, 4.2, MID.into()), (5.5, 6.5, SENTENCE_END.into())],
        ..Default::default()
    };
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

fn levels(at: f64, db: &[f32]) -> (f64, Vec<f32>) {
    (at, db.to_vec())
}

#[test]
fn sounds_at_is_the_lab_clipped_word_rule() {
    let an = Analysis { levels: crate::audio_analysis::Levels { floor_db: -70.0, speech_db: -20.0, voice_db: -20.0, pause_db: -55.0 }, ..Default::default() };
    // 0.00-0.10 quiet, 0.10-0.30 a word at -20 dB
    let mut e = vec![-70.0f32; 10];
    e.extend(vec![-20.0f32; 20]);
    let w = levels(0.0, &e);
    assert!(!sounds_at(&w, &an, 0.08, true), "an in in the quiet before the word is clean");
    assert!(sounds_at(&w, &an, 0.2, true), "an in in the middle of the word runs into sound");
    assert!(sounds_at(&w, &an, 0.2, false), "so does an out there");
}

#[test]
fn the_guard_moves_an_edge_out_of_sound_but_never_adds_or_drops_a_word() {
    let aw = |a: f64, b: f64, t: &str| (a, b, t.to_string(), 0u32, a, b, false);
    let mut an =
        Analysis { levels: crate::audio_analysis::Levels { floor_db: -70.0, speech_db: -20.0, voice_db: -20.0, pause_db: -55.0 }, ..Default::default() };
    // quiet 0-1.0, "uh" 1.0-1.2 (sound), quiet 1.2-1.3, "after" 1.3-1.8
    let mut e = vec![-70.0f32; 100];
    e.extend(vec![-22.0f32; 20]);
    e.extend(vec![-70.0f32; 10]);
    e.extend(vec![-18.0f32; 50]);
    let w = levels(0.0, &e);
    let lv = move |_: u64, _: f64, _: f64| Some(w.clone());
    // the transcript only knows the "uh" a bit late (built-in transcripts): an in at 1.05 is inside its sound
    an.words = vec![aw(1.02, 1.25, "uh"), aw(1.3, 1.8, "after")];
    match guard_edge(&lv, 1, &an, 1.05, true, 1.0 / 30.0, 0.0, 1.5) {
        Guard::Clean(t) => assert!(t < 1.0 || (1.2..1.3).contains(&t), "to the quiet before or after the uh: {t}"),
        g => panic!("{g:?}"),
    }
    // an in a little into the kept word's onset goes back to the onset (nothing added: the word's middle is later)
    an.words = vec![aw(1.0, 1.2, "and"), aw(1.3, 1.8, "after")];
    match guard_edge(&lv, 1, &an, 1.4, true, 1.0 / 30.0, 0.0, 1.7) {
        Guard::Clean(t) => assert!((1.2..=1.31).contains(&t), "{t}"),
        g => panic!("{g:?}"),
    }
    // past the word's middle: going back would add half a word, going on would drop the rest: rough (a craft call)
    assert_eq!(guard_edge(&lv, 1, &an, 1.6, true, 1.0 / 30.0, 0.0, 1.75), Guard::Rough);
    // already clean: stays
    assert_eq!(guard_edge(&lv, 1, &an, 1.25, true, 1.0 / 30.0, 0.0, 1.7), Guard::Clean(1.25));
    // no sound to read: nothing measured
    let none = |_: u64, _: f64, _: f64| None;
    assert_eq!(guard_edge(&none, 1, &an, 1.4, true, 1.0 / 30.0, 0.0, 1.7), Guard::Unknown);
}

/// Every transition sits on a join (its incoming clip's start inside it).
fn crossfades_on_joins(s: &crate::Session) -> (usize, Vec<String>) {
    let q = s.active_sequence().unwrap();
    let mut bad = vec![];
    let mut n = 0;
    for t in q.audio_tracks.iter().chain(q.video_tracks.iter()) {
        for x in &t.transitions {
            n += 1;
            let Some(anchor) = assembly_edit::transition_anchor(t, x) else { continue };
            if !(x.start <= anchor && anchor <= x.end()) {
                bad.push(format!("transition {:?} at {:.3}-{:.3}, its join at {:.3}", x.id, x.start.seconds(), x.end().seconds(), anchor.seconds()));
            }
        }
    }
    (n, bad)
}

#[test]
fn a_ripple_after_crossfaded_joins_keeps_every_crossfade_on_its_join() {
    let (mut s, item) = session();
    s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[0.0, 7.5]], "removePauses": true})).unwrap();
    let (n0, bad0) = crossfades_on_joins(&s);
    assert!(n0 >= 2, "the build crossfades its joins: {n0}");
    assert!(bad0.is_empty(), "{bad0:?}");
    // a hand cut early on ripples everything after it (and the snap moves joins): the crossfades move with them
    s.execute("sequence.rippleDelete", json!({"ranges": [{"from": 0.2, "to": 0.45}]})).unwrap();
    let (n1, bad1) = crossfades_on_joins(&s);
    assert!(n1 >= 2, "{n1}");
    assert!(bad1.is_empty(), "stranded after the ripple: {bad1:?}");
    // a tighten (another ripple) too
    s.execute("sequence.tighten", json!({"by": 0.3})).ok();
    let (_, bad2) = crossfades_on_joins(&s);
    assert!(bad2.is_empty(), "stranded after tighten: {bad2:?}");
}

#[test]
fn cut_commands_reply_with_the_join_report_and_cut_report_lists_every_join() {
    let (mut s, item) = session();
    let r = s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[0.0, 7.5]], "removePauses": true})).unwrap();
    let j = &r["joins"];
    assert!(j["n"].as_u64().unwrap() >= 2, "{r}");
    assert_eq!(j["n"].as_u64().unwrap(), j["ok"].as_u64().unwrap() + j["rough"].as_u64().unwrap() + j["notMeasured"].as_u64().unwrap_or(0), "{j}");
    let full = s.execute("cut.report", json!({"full": true})).unwrap();
    let lines = full["joins"]["lines"].as_array().unwrap();
    assert_eq!(lines.len() as u64, j["n"].as_u64().unwrap(), "{full}");
    assert!(lines[0].as_str().unwrap().starts_with("join 1 @"), "{full}");
    // why: the same line plus what it measured and tried
    let w = s.execute("cut.why", json!({"join": 1})).unwrap();
    assert_eq!(w["join"], 1);
    assert_eq!(w["line"], lines[0], "{w}");
    assert!(w["tried"].is_array() && w["levels"].is_object(), "{w}");
    // a join number that does not exist says how many there are
    let e = s.execute("cut.why", json!({"join": 99})).unwrap_err().to_string();
    assert!(e.contains("there are"), "{e}");
}

#[test]
fn an_override_is_set_by_you_and_later_passes_never_move_it() {
    let (mut s, item) = session();
    s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[0.0, 7.5]], "removePauses": true})).unwrap();
    let before = crate::cut_framework::joins(&s, s.state.active_sequence.unwrap());
    // the second join ("works." | "And") gets Claude's pause
    let r = s.execute("cut.join", json!({"join": 2, "pause": 0.6})).unwrap();
    assert!(r["line"].as_str().unwrap().contains("set by you"), "{r}");
    let seq = s.state.active_sequence.unwrap();
    let mine = crate::cut_framework::set_by_you(&s, seq);
    assert_eq!(mine.len(), 1, "{mine:?}");
    let j = crate::cut_framework::joins(&s, seq).into_iter().find(|j| mine.contains(&j.key())).unwrap();
    assert!(before.iter().all(|b| b.key() != j.key()), "the join moved");
    // the physics stays: a crossfade on it
    assert!(j.fade, "{j:?}");
    // a snap of every cut leaves it where Claude put it
    s.execute("sequence.snapCuts", json!({})).unwrap();
    let after = crate::cut_framework::joins(&s, seq);
    assert!(after.iter().any(|x| x.key() == j.key()), "snapCuts moved the join Claude set");
    // an override in words: the left side ends on "works."
    let r = s.execute("cut.join", json!({"join": 1, "out": "done."})).unwrap();
    assert_eq!(r["set"]["out"], "done.", "{r}");
    assert_eq!(crate::cut_framework::set_by_you(&s, seq).len(), 2);
    // words that are not said near the join
    let e = s.execute("cut.join", json!({"join": 1, "in": "purple elephant"})).unwrap_err().to_string();
    assert!(e.contains("not said"), "{e}");
}

#[test]
fn shorter_offers_a_measured_menu_and_says_the_floor() {
    let (mut s, item) = session();
    s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[0.0, 7.5]]})).unwrap();
    let len0 = s.active_sequence().unwrap().duration().seconds();
    let m = s.execute("cut.shorter", json!({"by": 1.0})).unwrap();
    let menu = m["menu"].as_array().unwrap();
    assert!(!menu.is_empty(), "{m}");
    assert!(menu.iter().any(|c| c["kind"] == "pause"), "the 2 s beat is a candidate: {m}");
    assert!(m["closest"].as_str().unwrap().contains(" = "), "{m}");
    // the menu changed nothing
    assert_eq!(s.active_sequence().unwrap().duration().seconds(), len0);
    // pick the first: cut for real
    let id = menu[0]["id"].as_str().unwrap();
    let r = s.execute("cut.shorter", json!({"by": 1.0, "pick": [id]})).unwrap();
    assert!(r["removed"].as_f64().unwrap() > 0.05, "{r}");
    assert!(s.active_sequence().unwrap().duration().seconds() < len0);
    // far more than the clean candidates hold: an honest floor
    let f = s.execute("cut.shorter", json!({"by": 4.5})).unwrap();
    assert!(f["floor"].as_str().is_some_and(|x| x.starts_with("floor reached")), "{f}");
}

#[test]
fn a_speed_change_keeps_every_crossfade_on_its_join() {
    // recipe dev (hyp 12-03): `sequence.speed` shortened the timeline and left 45 of 52 crossfades 5.667 s late
    let (mut s, item) = session();
    s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[0.0, 7.5]], "removePauses": true})).unwrap();
    let (n0, _) = crossfades_on_joins(&s);
    assert!(n0 >= 2, "{n0}");
    s.execute("sequence.speed", json!({"from": 0.1, "to": 0.9, "factor": 2})).unwrap();
    let (n1, bad) = crossfades_on_joins(&s);
    assert!(n1 >= 2, "{n1}");
    assert!(bad.is_empty(), "stranded by the speed change: {bad:?}");
    // an insert at the start (a title gap) moves them too
    let clip = s.active_sequence().unwrap().video_tracks[0].items[0].item;
    s.execute("timeline.place", json!({"item": clip.0, "seconds": 0, "track": "V1", "insert": true, "durationSeconds": 1.0, "audio": false})).ok();
    let (_, bad) = crossfades_on_joins(&s);
    assert!(bad.is_empty(), "stranded by an insert: {bad:?}");
}

/// The track's mix over a transition's stretch, with and without it: (difference energy, level).
fn heard(s: &crate::Session, t: &assembly_project::Track, tr: &assembly_project::Transition) -> (f64, f64) {
    let q = s.active_sequence().unwrap();
    let sr = q.settings.sample_rate.max(1) as i64;
    let provider = s.media.full_res_provider(s.project.clone(), s.services.clone());
    let s0 = tr.start.to_units_floor(sr);
    let n = (tr.end().to_units_floor(sr) - s0).max(1) as usize;
    let with = assembly_render::audio::track_input(&s.project, t, s0, n, sr as u32, &provider);
    let mut bare = t.clone();
    bare.transitions.retain(|x| x.id != tr.id);
    let without = assembly_render::audio::track_input(&s.project, &bare, s0, n, sr as u32, &provider);
    let (mut d, mut l) = (0f64, 0f64);
    for (a, b) in with.channels.iter().zip(&without.channels) {
        for (x, y) in a.iter().zip(b) {
            d += f64::from(x - y).powi(2);
            l += f64::from(*y).powi(2);
        }
    }
    (d, l)
}

#[test]
fn every_listed_crossfade_is_heard_and_a_stranded_one_never_punches_a_hole() {
    let (mut s, item) = session();
    s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[0.0, 7.5]], "removePauses": true})).unwrap();
    let q = s.active_sequence().unwrap().clone();
    let t = q.audio_tracks.iter().find(|t| !t.transitions.is_empty()).unwrap().clone();
    for tr in &t.transitions {
        let (d, l) = heard(&s, &t, tr);
        assert!(l > 1e-6, "the fixture sounds here: {l}");
        assert!(d > 1e-6 * l, "listed at {:.3} but the mix is the same without it ({d} vs {l})", tr.start.seconds());
    }
    // the outgoing side really plays through the transition (a crossfade, not two dips): at its middle both sides sound
    let tr = &t.transitions[0];
    let (from, to) = (t.item(tr.from.unwrap()), t.item(tr.to.unwrap()));
    let (f, b) = assembly_render::audio::transition_sides(tr, from, to).unwrap();
    assert!(f.unwrap().end() >= tr.end() && b.unwrap().start <= tr.start, "both sides cover the whole transition");
    // a transition moved off its join: never silences the clip under it, and qc.physics names it
    let seq = s.state.active_sequence.unwrap();
    {
        let p = std::sync::Arc::make_mut(&mut s.project);
        let tq = p.sequence_mut(seq).unwrap().audio_tracks.iter_mut().find(|x| x.id == t.id).unwrap();
        tq.transitions[0].start += assembly_time::Tick::from_seconds_f64(0.4);
    }
    let t2 = s.active_sequence().unwrap().audio_tracks.iter().find(|x| x.id == t.id).unwrap().clone();
    let (d, _) = heard(&s, &t2, &t2.transitions[0]);
    assert!(d < 1e-12, "a stranded transition changes nothing (no 67 ms hole): {d}");
    let r = s.execute("qc.physics", json!({})).unwrap();
    assert!(r["lines"].to_string().contains("1 off their join"), "{r}");
    let r = s.execute("qc.physics", json!({"fix": true})).unwrap();
    assert!(r["fixed"].to_string().contains("removed 1 stranded"), "{r}");
    let (_, bad) = crossfades_on_joins(&s);
    assert!(bad.is_empty(), "{bad:?}");
}

#[test]
fn a_join_fix_from_before_a_re_cut_finds_its_join_by_its_words() {
    // revision bench 12-10 (podcast): a re-cut renumbers the joins; the build's `cut join=18 out="..."` lines then
    // named other joins, so the agent rebuilt twice per note to learn the new numbers
    let (mut s, item) = session();
    s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[2.5, 7.5]], "removePauses": true})).unwrap();
    let and_join =
        |s: &crate::Session| crate::cut_framework::joins(s, s.state.active_sequence.unwrap()).into_iter().find(|j| (j.inn - 6.5).abs() < 0.4).unwrap();
    let n_short = and_join(&s).n;
    // the cut grows at the front: the same join now has another number, and the old number names an earlier join
    s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[0.0, 7.5]], "removePauses": true})).unwrap();
    let now = and_join(&s);
    assert_ne!(now.n, n_short, "the re-cut renumbered the join");
    let r = s.execute("cut.join", json!({"join": n_short, "in": "And more."})).unwrap();
    assert_eq!(r["join"].as_u64().unwrap() as usize, now.n, "{r}");
    assert!(r["found"].as_str().is_some_and(|f| f.contains("by its words")), "{r}");
    // a number that is right stays quiet
    let n = and_join(&s).n;
    let r = s.execute("cut.join", json!({"join": n, "in": "And more."})).unwrap();
    assert!(r.get("found").is_none(), "{r}");
    // a join named by its words alone (a pause has no words of its own)
    let r = s.execute("cut.join", json!({"join": "And more.", "pause": 0.5})).unwrap();
    assert_eq!(r["join"].as_u64().unwrap() as usize, and_join(&s).n, "{r}");
    let e = s.execute("cut.join", json!({"join": "purple elephant", "pause": 0.5})).unwrap_err().to_string();
    assert!(e.contains("not said at any join"), "{e}");
}

#[test]
fn a_side_with_no_words_names_what_sounds_there_and_a_sliver_can_be_removed() {
    // check bench 12-13: `join 3 "" | "What really happened"  ROUGH: "" is cut while it still sounds` (22 of 473 sessions)
    let (s, _) = session();
    let an = crate::audio_analysis::TEST_ANALYSIS.with(|m| m.borrow().values().next().cloned()).unwrap();
    assert_eq!(super::sound_at(&an, 2.95, true), "the start of \"Next\"");
    assert_eq!(super::sound_at(&an, 1.0, false), "the end of \"done.\"");
    assert_eq!(super::sound_at(&an, 2.0, true), "background sound");
    let c = s.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let mut a = c.clone();
    a.duration = assembly_time::Tick::from_seconds_f64(0.23);
    let j = super::Join { n: 3, at: 24.43, a, b: c, out: 2.95, inn: 6.5, fade: false };
    let lk = super::Look {
        left: String::new(),
        right: "And more.".into(),
        out_sound: Some(true),
        in_sound: Some(false),
        pause: Some(0.0),
        own: 0.3,
        out_db: None,
        in_db: None,
        set_by_you: false,
        options: vec![],
        tried: vec![],
        no_words: Some((super::sound_at(&an, 2.95, true), Some((24.2, 24.43)))),
        tight: None,
    };
    let l = super::line(&j, &lk);
    assert!(l.starts_with("join 3 @24.43 (no words) | \"And more.\"  ROUGH: the start of \"Next\" is cut while it still sounds"), "{l}");
    assert!(l.contains("(a) remove the 0.23 s piece with no words: sequence.rippleDelete from=24.2 to=24.43 (b) keep as is (audible)"), "{l}");
    // background sound on a longer piece: nothing to remove, and no word is cut
    let lk = super::Look { no_words: Some(("background sound".into(), None)), ..lk };
    let l = super::line(&j, &lk);
    assert!(l.contains("ROUGH: background sound is cut while it still sounds  options: (a) keep as is (no word is cut)"), "{l}");
}

#[test]
fn the_quiet_beside_a_word_starts_where_its_fading_sound_drops() {
    // hunt 12-17: a word's tail still a little above the pause level right at its transcript edge measured "0.00 s of
    // quiet" before 1.5 s of room noise, and `cut join pause=` then cut into both words
    let an = Analysis { levels: crate::audio_analysis::Levels { floor_db: -62.0, speech_db: -20.0, voice_db: -20.0, pause_db: -50.0 }, ..Default::default() };
    // 0-0.5 the word, 0.5-0.54 its fading tail (-45 dB), then 1.5 s of room tone (-60 dB), then the next word
    let mut e = vec![-20.0f32; 50];
    e.extend(vec![-45.0f32; 4]);
    e.extend(vec![-60.0f32; 150]);
    e.extend(vec![-20.0f32; 50]);
    let w = levels(0.0, &e);
    assert_eq!(super::quiet_run(&w, &an, 0.5, true, 3.0), 0.0, "the old measurement: nothing");
    // the fading tail is skipped, only the quiet after it counts, and never past the next word (2.04 s)
    let (skip, quiet) = super::air_beside(&w, &an, 0.5, true, 2.04 - 0.5);
    assert!((0.03..=0.05).contains(&skip) && (1.48..=1.51).contains(&quiet), "{skip} {quiet}");
    let (_, back) = super::air_beside(&w, &an, 2.04, false, 3.0);
    assert!((1.48..=1.51).contains(&back), "{back}");
    // the next word 0.1 s away: at most the quiet up to it
    let (skip, quiet) = super::air_beside(&w, &an, 0.5, true, 0.1);
    assert!(skip + quiet <= 0.1 + 1e-9, "{skip} {quiet}");
    // words that run straight on: no air
    assert_eq!(super::air_beside(&levels(0.0, &[-20.0f32; 100]), &an, 0.5, true, 3.0), (0.0, 0.0));
}

#[test]
fn a_pause_with_no_air_to_add_leaves_the_join_as_it_was() {
    let (mut s, item) = session();
    s.execute("sequence.fromTranscript", json!({"item": item, "keep": [[0.0, 7.5]], "removePauses": true})).unwrap();
    // the fixture's tone sounds everywhere: no quiet beside any word
    let media = crate::transcript::media_item(&s, assembly_project::ItemId(item)).unwrap();
    crate::audio_analysis::TEST_ANALYSIS.with(|m| {
        let mut m = m.borrow_mut();
        let mut an = (**m.get(&media).unwrap()).clone();
        an.levels = crate::audio_analysis::Levels { floor_db: -120.0, speech_db: -100.0, voice_db: -100.0, pause_db: -110.0 };
        m.insert(media, std::sync::Arc::new(an));
    });
    let seq = s.state.active_sequence.unwrap();
    let before: Vec<_> = crate::cut_framework::joins(&s, seq).iter().map(crate::cut_framework::Join::key).collect();
    let dur = s.active_sequence().unwrap().duration();
    let r = s.execute("cut.join", json!({"join": 2, "pause": 0.5})).unwrap();
    assert!(r["relay"][0].as_str().is_some_and(|x| x.contains("left as it was")), "{r}");
    let after: Vec<_> = crate::cut_framework::joins(&s, seq).iter().map(crate::cut_framework::Join::key).collect();
    assert_eq!(before, after, "{r}");
    assert_eq!(s.active_sequence().unwrap().duration(), dur);
    assert!(crate::cut_framework::set_by_you(&s, seq).is_empty());
}

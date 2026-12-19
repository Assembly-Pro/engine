//! Job commands (shorts.make, episode.make, social.finish) on the synthetic fixture.
use serde_json::{Value, json};

use crate::Session;

const T: f64 = 254016000000.0;

/// The fixture's first footage item (1920x1080, 10+ s) with a two-speaker transcript from 0.5 to 8 s.
fn session() -> (Session, u64) {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let item = s.active_sequence().unwrap().video_tracks[0].items[0].item.0;
    let text = [
        ("welcome", 0),
        ("to", 0),
        ("the", 0),
        ("show.", 0),
        ("thanks", 1),
        ("for", 1),
        ("having", 1),
        ("me.", 1),
        ("so", 0),
        ("tell", 0),
        ("us", 0),
        ("about", 0),
        ("the", 0),
        ("big", 0),
        ("idea.", 0),
        ("it", 1),
        ("started", 1),
        ("small.", 1),
    ];
    let words: Vec<Value> = text
        .iter()
        .enumerate()
        .map(|(i, (t, sp))| {
            let a = 0.5 + i as f64 * 0.4 + if i >= 8 { 0.6 } else { 0.0 };
            json!({"text": t, "start": (a * T) as i64, "end": ((a + 0.3) * T) as i64, "speaker": sp})
        })
        .collect();
    let tr = json!({"language": "en", "speakers": [{"name": "Host"}, {"name": "Guest"}], "words": words});
    s.execute("transcript.set", json!({"item": item, "transcript": tr})).unwrap();
    (s, item)
}

fn video_clips(s: &Session, seq: u64) -> usize {
    s.project.sequence(assembly_project::ItemId(seq)).unwrap().video_tracks.iter().map(|t| t.items.len()).sum()
}

#[test]
fn shorts_make_builds_finished_shorts_in_one_undo() {
    let (mut s, item) = session();
    let undo = s.history.undo.len();
    let r = s
        .execute(
            "shorts.make",
            json!({"item": item, "picks": [
                {"from": "welcome to", "to": "having me", "title": "A big hook"},
                {"from": 4.0, "to": "started small"}
            ], "endCard": {"title": "Follow for more"}, "layout": {"reviewTimeline": {"gap": 1}}}),
        )
        .unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "one Undo: {r}");
    let shorts = r["shorts"].as_array().unwrap();
    assert_eq!(shorts.len(), 2, "{r}");
    assert_eq!(shorts[0]["first"], "welcome to the show. thanks for");
    assert_eq!(shorts[1]["last"].as_str().unwrap().split(' ').next_back(), Some("small."), "{r}");
    assert!(shorts[0]["captions"].as_u64().unwrap() >= 1, "{r}");
    for (i, sh) in shorts.iter().enumerate() {
        let seq = s.project.sequence(assembly_project::ItemId(sh["sequence"].as_u64().unwrap())).unwrap();
        assert_eq!((seq.settings.width, seq.settings.height), (1080, 1920));
        // footage + hook (first only) + end card, all ordinary clips
        assert_eq!(video_clips(&s, sh["sequence"].as_u64().unwrap()), if i == 0 { 3 } else { 2 }, "{sh}");
        // phrase captions: a caption holds more than two words when the line allows
        assert!(seq.caption_tracks[0].captions.iter().any(|c| c.words.len() >= 3), "{sh}");
    }
    assert_eq!(shorts[0]["placed"][0], "hook 0-3.0s");
    let review = r["review"]["sequence"].as_u64().unwrap();
    assert_eq!(video_clips(&s, review), 2, "both shorts on the review timeline");
    assert_eq!(r["review"]["starts"][1].as_f64().unwrap(), shorts[0]["seconds"].as_f64().unwrap() + 1.0);
    // later edits use the usual commands; undo removes everything at once
    assert!(s.undo().is_some());
    assert!(s.project.sequence(assembly_project::ItemId(review)).is_none());
}

#[test]
fn shorts_captions_sit_clear_of_every_apps_buttons_without_a_safe_zone_asked() {
    let (mut s, item) = session();
    let r = s.execute("shorts.make", json!({"item": item, "picks": [{"from": "welcome to", "to": "having me"}]})).unwrap();
    let seq = s.project.sequence(assembly_project::ItemId(r["shorts"][0]["sequence"].as_u64().unwrap())).unwrap();
    assert!(seq.caption_tracks[0].style.y.is_some(), "placed by the engine");
    s.execute("sequence.open", json!({"item": r["shorts"][0]["sequence"]})).unwrap();
    let qc = s.execute("qc.captions", json!({"platform": "all"})).unwrap();
    let bad = qc["findings"].as_array().into_iter().flatten().filter(|f| f["kind"] == "safeZone" || f["kind"] == "offscreen").count();
    assert_eq!(bad, 0, "{qc}");
}

#[test]
fn shorts_make_takes_the_timeline_clip_id_chat_sees() {
    // Chat's "Looking at" line names the clip on the timeline (P8: "video clip ... (id 13)"), not its media item.
    let (mut s, item) = session();
    let clip = s.active_sequence().unwrap().video_tracks[0].items[0].id.0;
    assert_ne!(clip, item);
    let r = s.execute("shorts.make", json!({"item": clip, "picks": [{"from": "welcome to", "to": "having me"}]})).unwrap();
    assert_eq!(r["shorts"][0]["first"], "welcome to the show. thanks for", "{r}");
    // an id that is neither an item nor a clip still fails plainly
    assert!(s.execute("shorts.make", json!({"item": 999_999, "picks": [{"from": 0, "to": 3}]})).is_err());
}

#[test]
fn shorts_make_rejects_bad_picks() {
    let (mut s, item) = session();
    for bad in [
        json!({"item": item}),
        json!({"item": item, "picks": []}),
        json!({"item": item, "picks": [{"from": "not said anywhere", "to": "me"}]}),
        json!({"item": item, "picks": [{"from": 5.0, "to": 2.0}]}),
        json!({"item": item, "picks": [{"from": 0, "to": 3}], "focus": 7}),
    ] {
        let e = s.execute("shorts.make", bad.clone());
        assert!(e.is_err(), "{bad}");
    }
}

#[test]
fn episode_make_places_intro_lower_thirds_chapters_and_end_card() {
    let (mut s, item) = session();
    let undo = s.history.undo.len();
    let r = s
        .execute(
            "episode.make",
            json!({"program": item, "intro": {"title": "Episode 1", "duration": 1}, "lowerThirds": [
                {"speaker": 0, "name": "Ana Ruiz", "title": "Host", "duration": 1.5}, {"speaker": "Guest", "name": "Bo Li", "duration": 1.5}
            ], "chapters": [{"at": "tell us about", "title": "The idea"}], "endCard": {"title": "Thanks for watching"}}),
        )
        .unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "one Undo: {r}");
    let placed: Vec<&str> = r["placed"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert_eq!(placed.len(), 5, "{placed:?}");
    assert!(placed[0].starts_with("intro 0.0s"));
    assert!(placed[1].starts_with("lower third") && placed[1].ends_with("Ana Ruiz"), "{placed:?}");
    assert!(placed[3].starts_with("chapter") && placed[4].starts_with("end card"), "{placed:?}");
    // lower thirds wait for the intro card to end
    let at = |l: &str| l.split(' ').find_map(|w| w.strip_suffix("s:")).and_then(|x| x.parse::<f64>().ok()).unwrap();
    assert!(at(placed[1]) >= 1.5 && at(placed[2]) >= at(placed[1]) + 1.5, "{placed:?}");
    let seq = r["sequence"].as_u64().unwrap();
    assert!(video_clips(&s, seq) >= 6, "footage + 5 graphics");
    assert!(r["notes"].to_string().contains("Look: Clean"), "the default look is named: {r}");
    // each card is named for what it is (only the last one is the end card)
    let q = s.project.sequence(assembly_project::ItemId(seq)).unwrap();
    let names: Vec<String> =
        q.video_tracks.iter().flat_map(|t| &t.items).map(|c| format!("{} | {}", c.name, s.project.item(c.item).map_or("", |i| i.name.as_str()))).collect();
    assert!(names.iter().any(|n| n.contains("Intro: Episode 1")) && names.iter().any(|n| n.contains("Chapter: The idea")), "{names:?}");
    assert_eq!(names.iter().filter(|n| n.contains("End card")).count(), 1, "{names:?}");
    let e = s.execute("episode.make", json!({"program": item, "lowerThirds": [{"speaker": "Nobody", "name": "X"}]})).unwrap_err().to_string();
    assert!(e.contains("Host") && e.contains("Guest"), "{e}");
}

#[test]
fn social_finish_adds_captions_hook_and_end_card_to_a_vertical_cut() {
    let (mut s, item) = session();
    let made = s.execute("sequence.makeShort", json!({"item": item, "start": 0, "end": 8, "captions": false})).unwrap();
    let seq = made["sequence"].as_u64().unwrap();
    let undo = s.history.undo.len();
    let r = s
        .execute("social.finish", json!({"sequence": seq, "hook": "Watch this", "endCard": {"title": "Follow"}, "safeZone": "tiktok", "style": "Boxed"}))
        .unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "{r}");
    let q = s.project.sequence(assembly_project::ItemId(seq)).unwrap();
    assert!(!q.caption_tracks.is_empty() && q.caption_tracks[0].captions.len() >= 2, "{r}");
    let y = q.caption_tracks[0].style.y.unwrap();
    assert!((y - 0.53).abs() < 0.001, "captions above the TikTok buttons: {y}");
    assert_eq!(video_clips(&s, seq), 3, "footage + hook + end card: {r}");
    assert_eq!(r["placed"].as_array().unwrap().len(), 3, "{r}");
    assert!(s.execute("social.finish", json!({"safeZone": "myspace"})).is_err());
}

/// The fixture item with a host/guest transcript where the host steps away mid-interview.
fn session_with_aside() -> (Session, u64) {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let item = s.active_sequence().unwrap().video_tracks[0].items[0].item.0;
    let text = [
        ("so", 0),
        ("what", 0),
        ("happened", 0),
        ("next?", 0),
        ("prices", 1),
        ("rose", 1),
        ("fast", 1),
        ("because", 1),
        ("demand", 1),
        ("kept", 1),
        ("growing.", 1),
        ("sorry,", 0),
        ("one", 0),
        ("second.", 0),
        ("no", 1),
        ("problem.", 1),
        ("hey", 0),
        ("buddy,", 0),
        ("go", 0),
        ("to", 0),
        ("your", 0),
        ("room.", 0),
        ("okay.", 0),
        ("sorry", 0),
        ("about", 0),
        ("that.", 0),
        ("then", 1),
        ("the", 1),
        ("export", 1),
        ("ban", 1),
        ("was", 1),
        ("lifted.", 1),
    ];
    let words: Vec<Value> = text
        .iter()
        .enumerate()
        .map(|(i, (t, sp))| {
            let a = 0.5 + i as f64 * 0.25;
            json!({"text": t, "start": (a * T) as i64, "end": ((a + 0.2) * T) as i64, "speaker": sp})
        })
        .collect();
    let tr = json!({"language": "en", "speakers": [{"name": "Host"}, {"name": "Guest"}], "words": words});
    s.execute("transcript.set", json!({"item": item, "transcript": tr})).unwrap();
    (s, item)
}

fn said(s: &Session) -> String {
    crate::transcript::sequence_words(s).iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
}

#[test]
fn episode_make_drops_an_aside_off_the_call_and_lists_it() {
    let (mut s, item) = session_with_aside();
    let r = s.execute("episode.make", json!({"program": item})).unwrap();
    assert_eq!(said(&s), "so what happened next? prices rose fast because demand kept growing. then the export ban was lifted.", "{r}");
    let d = &r["offAir"][0];
    assert_eq!(d["kind"], "aside", "{r}");
    // source seconds of "sorry," (word 11) to "that." (word 25)
    assert_eq!((d["source"][0].as_f64(), d["source"][1].as_f64()), (Some(3.25), Some(6.95)), "{r}");
    let line = r["report"].as_array().unwrap().iter().filter_map(Value::as_str).find(|l| l.starts_with("dropped aside")).unwrap_or_default().to_string();
    assert!(line.contains("one second") && line.contains("keepOffAir: [3.25]"), "{line}");
    // put back by any second inside it, or turned off
    for p in [json!({"program": item, "keepOffAir": [4.0]}), json!({"program": item, "removeOffAir": false})] {
        assert!(s.undo().is_some());
        let r = s.execute("episode.make", p).unwrap();
        assert!(r["offAir"].is_null() && said(&s).contains("buddy"), "{r}");
    }
    assert!(s.execute("episode.make", json!({"program": item, "keepOffAir": "3"})).is_err());
}

#[test]
fn make_short_opens_on_a_sentence_start_with_its_setup_line() {
    let (mut s, item) = session();
    // 5.0 s is inside "so tell us about the big idea." which leans on the line before ("so")
    let r = s.execute("sequence.makeShort", json!({"item": item, "start": 5.0, "end": 8.0, "captions": false})).unwrap();
    assert_eq!(r["source"][0].as_f64(), Some(2.0), "{r}");
    let f = r["findings"][0].as_str().unwrap();
    assert!(f.starts_with("Opening: 5.00s was mid-sentence") && f.contains("setup line is kept"), "{f}");
    assert!(r["text"].as_str().unwrap().starts_with("thanks for having me. so tell"), "{r}");
    // kept as asked on request, with the warning
    let r = s.execute("sequence.makeShort", json!({"item": item, "start": 5.0, "end": 8.0, "captions": false, "sentenceStart": false})).unwrap();
    assert_eq!(r["source"][0].as_f64(), Some(5.0), "{r}");
    assert!(r["findings"][0].as_str().unwrap().contains("starts mid-sentence"), "{r}");
    // shorts.make reports where each short really starts
    let r = s.execute("shorts.make", json!({"item": item, "picks": [{"from": 5.0, "to": 8.0}], "captions": false})).unwrap();
    assert_eq!(r["shorts"][0]["source"][0].as_f64(), Some(2.0), "{r}");
    let line = r["report"][0].as_str().unwrap();
    // the length change is said in the report, so nobody rebuilds to find out
    assert!(line.contains("Opening:") && line.contains("(asked 3.2s)") && line.contains("Length: 6.2s, 3.0s longer than asked"), "{line}");
}

#[test]
fn a_short_asked_on_the_end_of_a_sentence_opens_on_the_next_one() {
    let (mut s, item) = session();
    // 1.8 s is inside "show." (the end of "welcome to the show."): forward to "thanks for having me.",
    // not back to "welcome"
    let r = s.execute("sequence.makeShort", json!({"item": item, "start": 1.8, "end": 8.0, "captions": false})).unwrap();
    assert_eq!(r["source"][0].as_f64(), Some(2.0), "{r}");
    assert!(r["text"].as_str().unwrap().starts_with("thanks for having me."), "{r}");
    let f = r["findings"][0].as_str().unwrap();
    assert!(f.contains("later at the next sentence, 2.10s"), "{f}");
}

#[test]
fn shorts_make_rebuilds_a_short_of_the_same_moment_in_place() {
    let (mut s, item) = session();
    let r =
        s.execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 6.9, "name": "One"}], "layout": {"reviewTimeline": {"gap": 1}}})).unwrap();
    let (short, review) = (r["shorts"][0]["sequence"].as_u64().unwrap(), r["review"]["sequence"].as_u64().unwrap());
    let count = s.project.sequences().count();
    // the same moment again, shorter: the short is rebuilt in place, and its nest on the review follows
    let r = s.execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 3.6, "name": "One, tighter"}]})).unwrap();
    assert_eq!(r["shorts"][0]["sequence"].as_u64(), Some(short), "{r}");
    assert_eq!(s.project.sequences().count(), count, "no second short: {r}");
    assert_eq!(s.project.item(assembly_project::ItemId(short)).unwrap().name, "One, tighter");
    let line = r["report"][0].as_str().unwrap();
    assert!(line.contains("replaces \"One\"") && line.contains("Shorts review"), "{line}");
    let len = s.project.sequence(assembly_project::ItemId(short)).unwrap().duration();
    let nest = &s.project.sequence(assembly_project::ItemId(review)).unwrap().video_tracks[0].items[0];
    assert_eq!(nest.duration, len, "{r}");
    assert!(len.seconds() < 4.0, "{r}");
    // rebuilt again with no name: it keeps "One, tighter" (it was renamed "Short 1", then renamed back by hand)
    s.execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 3.9}]})).unwrap();
    assert_eq!(s.project.item(assembly_project::ItemId(short)).unwrap().name, "One, tighter");
    // asked to keep both
    let r = s.execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 3.6}], "replace": false})).unwrap();
    assert_ne!(r["shorts"][0]["sequence"].as_u64(), Some(short), "{r}");
    assert_eq!(s.project.sequences().count(), count + 1);
    // a different moment is a new short
    let r = s.execute("shorts.make", json!({"item": item, "picks": [{"from": 6.9, "to": 8.2}]})).unwrap();
    assert!(r["shorts"][0]["replaced"].is_null(), "{r}");
}

#[test]
fn captions_make_captions_a_timeline_of_nested_shorts() {
    let (mut s, item) = session();
    let r = s
        .execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 2.0}, {"from": 2.1, "to": 3.6}], "layout": {"reviewTimeline": {"gap": 1}}}))
        .unwrap();
    let review = r["review"]["sequence"].as_u64().unwrap();
    let second = r["review"]["starts"][1].as_f64().unwrap();
    // shorts.make gives the review its own copy of the shorts' captions; captions.make is for a timeline without them
    std::sync::Arc::make_mut(&mut s.project).sequence_mut(assembly_project::ItemId(review)).unwrap().caption_tracks.clear();
    s.execute("sequence.open", json!({"item": review})).unwrap();
    assert!(crate::transcript::sequence_words(&s).is_empty(), "the review holds nests, no media of its own");
    let out = s.execute("captions.make", json!({})).unwrap();
    assert!(out["captions"].as_u64().unwrap() >= 2, "{out}");
    let caps = &s.active_sequence().unwrap().caption_tracks[0].captions;
    assert!(caps[0].text.to_lowercase().starts_with("welcome"), "{:?}", caps[0].text);
    let later = caps.iter().find(|c| c.text.to_lowercase().starts_with("thanks")).expect("the second short's words");
    assert!(later.start.seconds() >= second - 0.05, "{} vs {second}", later.start.seconds());
}

#[test]
fn create_captions_reads_through_nested_shorts_like_captions_make() {
    let (mut s, item) = session();
    let r = s
        .execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 2.0}, {"from": 2.1, "to": 3.6}], "layout": {"reviewTimeline": {"gap": 1}}}))
        .unwrap();
    s.execute("sequence.open", json!({"item": r["review"]["sequence"]})).unwrap();
    let out = s.execute("transcript.createCaptions", json!({"preset": "vertical", "name": "Nested"})).unwrap();
    assert!(out["captions"].as_u64().unwrap() >= 2, "{out}");
    let caps = &s.active_sequence().unwrap().caption_tracks.iter().find(|t| t.name == "Nested").expect("the new track").captions;
    assert!(caps.iter().any(|c| c.text.to_lowercase().contains("thanks")), "the second short's words");
}

#[test]
fn trimming_a_short_opening_keeps_it_on_a_sentence_start() {
    let (mut s, item) = session();
    s.execute("sequence.makeShort", json!({"item": item, "start": 0.0, "end": 8.0, "captions": false})).unwrap();
    // removing 0-5 s would open on "us about the big idea."
    let r = s.execute("sequence.rippleDelete", json!({"from": 0, "to": 5.0})).unwrap();
    assert!((r["removed_s"].as_f64().unwrap() - 2.0).abs() < 0.05, "{r}");
    assert!(r["opening"][0].as_str().unwrap().contains("was mid-sentence"), "{r}");
    assert!(said(&s).starts_with("thanks for having me. so tell"), "{}", said(&s));
    // asked to keep the cut: removed as asked, with the warning
    assert!(s.undo().is_some());
    let r = s.execute("sequence.rippleDelete", json!({"from": 0, "to": 5.0, "sentenceStart": false})).unwrap();
    assert!((r["removed_s"].as_f64().unwrap() - 5.0).abs() < 0.05 && r["opening"][0].as_str().unwrap().contains("starts mid-sentence"), "{r}");
    // a cut inside the short (not its opening) is left alone
    assert!(s.undo().is_some());
    let r = s.execute("sequence.rippleDelete", json!({"from": 1.0, "to": 5.0})).unwrap();
    assert!((r["removed_s"].as_f64().unwrap() - 4.0).abs() < 0.05 && r["opening"].is_null(), "{r}");
}

/// The graphic clips of the active sequence: (start, end) seconds.
fn graphics_on(s: &Session) -> Vec<(f64, f64)> {
    let q = s.active_sequence().unwrap();
    q.video_tracks
        .iter()
        .flat_map(|t| &t.items)
        .filter(|c| s.project.podcast_graphics.contains_key(&c.item))
        .map(|c| (c.start.seconds(), c.end().seconds()))
        .collect()
}

#[test]
fn an_end_card_starts_after_the_last_word_and_the_last_shot_plays_on_under_it() {
    let (mut s, item) = session();
    // a 9:16 cut ending on "me." (source 3.6 s); the next word ("so") is at 4.3 s
    s.execute("sequence.makeShort", json!({"item": item, "start": 0.4, "end": 3.7, "sentenceStart": false})).unwrap();
    let (said, shot) = {
        let q = s.active_sequence().unwrap();
        (q.caption_tracks[0].end().seconds(), q.video_tracks[0].items[0].end().seconds())
    };
    // no start: an end card used to sit over the last seconds of speech, under the captions
    let r = s.execute("graphics.make.endCard", json!({"title": "Follow for more", "look": "Clean"})).unwrap();
    let card = graphics_on(&s)[0];
    assert!(card.0 >= said - 0.04, "the card starts after the last caption ({said}): {card:?} {r}");
    let q = s.active_sequence().unwrap();
    assert!(q.caption_tracks.iter().flat_map(|t| &t.captions).all(|c| c.end().seconds() <= card.0 + 0.04), "no caption under the card");
    // the footage plays on under the card up to a breath before the next word (not silence)
    let c = &q.video_tracks[0].items[0];
    assert!(c.end().seconds() > shot + 0.2, "runs on: {} vs {shot} {r}", c.end().seconds());
    assert!((c.source_in + c.duration).seconds() <= 4.3 - 0.1, "never into the next word: {r}");
    assert!(r["runOn_s"].as_f64().unwrap() > 0.2 && r["silent_s"].as_f64().is_some(), "{r}");
    assert!(q.audio_tracks.iter().flat_map(|t| &t.items).all(|a| a.end() == c.end()), "picture and sound together");
    assert!(s.undo().is_some());
    assert!((s.active_sequence().unwrap().video_tracks[0].items[0].end().seconds() - shot).abs() < 0.001, "one undo step");
}

#[test]
fn shorts_make_puts_the_end_card_after_the_short_as_cut() {
    let (mut s, item) = session();
    // the end (3.45 s) is inside "me." (3.3-3.6): the cut moves out to the whole word
    let r =
        s.execute("shorts.make", json!({"item": item, "picks": [{"from": 0.4, "to": 3.45}], "endCard": {"title": "Follow"}, "sentenceStart": false})).unwrap();
    let card = graphics_on(&s)[0];
    let q = s.active_sequence().unwrap();
    assert!(q.caption_tracks.iter().flat_map(|t| &t.captions).all(|c| c.end().seconds() <= card.0 + 0.04), "no caption under the card: {card:?} {r}");
    assert!((card.1 - r["shorts"][0]["seconds"].as_f64().unwrap()).abs() < 0.05, "{r}");
}

#[test]
fn shorts_make_review_timeline_has_fixed_starts_a_length_and_the_shorts_captions() {
    let (mut s, item) = session();
    let r = s
        .execute(
            "shorts.make",
            json!({"item": item, "picks": [{"from": 0.5, "to": 2.0}, {"from": 2.1, "to": 3.6}], "layout": {"reviewTimeline": {"starts": [0, 5], "length": 12}}}),
        )
        .unwrap();
    let review = assembly_project::ItemId(r["review"]["sequence"].as_u64().unwrap());
    assert_eq!(r["review"]["starts"], json!([0.0, 5.0]), "{r}");
    let q = s.project.sequence(review).unwrap();
    assert!((q.duration().seconds() - 12.0).abs() < 0.05, "{}", q.duration().seconds());
    // the nests show no captions of their own: the review timeline carries them, at each short's place
    let t = q.caption_tracks.iter().find(|t| t.name == "Shorts captions").expect("a caption track on the review timeline");
    assert_eq!(r["review"]["captions"].as_u64(), Some(t.captions.len() as u64), "{r}");
    assert!(t.captions[0].text.to_lowercase().starts_with("welcome"), "{:?}", t.captions[0].text);
    let second = t.captions.iter().find(|c| c.text.to_lowercase().starts_with("thanks")).expect("the second short's captions");
    assert!(second.start.seconds() >= 5.0 - 0.01, "{}", second.start.seconds());
    // styled like the first short (each short places its own captions, so heights can differ between shorts)
    let short1 = assembly_project::ItemId(r["shorts"][0]["sequence"].as_u64().unwrap());
    assert_eq!(t.style, s.project.sequence(short1).unwrap().caption_tracks[0].style, "styled like the shorts");
    // a short rebuilt in place: its captions on the review follow
    let before = t.captions.len();
    s.execute("shorts.make", json!({"item": item, "picks": [{"from": 2.1, "to": 2.9}]})).unwrap();
    let q = s.project.sequence(review).unwrap();
    let t = q.caption_tracks.iter().find(|t| t.name == "Shorts captions").unwrap();
    assert_eq!(q.caption_tracks.iter().filter(|t| t.name == "Shorts captions").count(), 1);
    assert!(t.captions.len() <= before, "{} vs {before}", t.captions.len());
    assert!(
        t.captions.iter().filter(|c| c.start.seconds() >= 5.0).all(|c| (c.start + c.duration).seconds() <= 5.0 + 0.9),
        "captions end with the shorter short"
    );
}

#[test]
fn a_short_framed_on_the_speaker_sets_each_shot_on_its_own() {
    let (mut s, item) = session();
    let r = s.execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 6.9}]})).unwrap();
    let f = r["shorts"][0]["findings"].to_string();
    assert!(f.contains("Framing:") && f.contains("whoever moves most"), "{r}");
    let seq = s.project.sequence(assembly_project::ItemId(r["shorts"][0]["sequence"].as_u64().unwrap())).unwrap();
    let footage: Vec<_> = seq.video_tracks[0].items.iter().filter(|c| c.item.0 == item).collect();
    assert!(!footage.is_empty());
    for c in footage {
        assert!(c.effect("reframe").is_none(), "framed by Motion, not Reframe");
    }
    // "auto" keeps Reframe
    let r = s.execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 6.9}], "focus": "auto", "replace": false})).unwrap();
    let seq = s.project.sequence(assembly_project::ItemId(r["shorts"][0]["sequence"].as_u64().unwrap())).unwrap();
    assert!(seq.video_tracks[0].items[0].effect("reframe").is_some(), "{r}");
}

#[test]
fn the_busiest_window_is_where_the_picture_moves() {
    // 40 px wide: a still bright block on the left (a monitor), something moving on the right (the talker)
    let w = 40;
    let frame = |k: usize| -> Vec<f32> {
        (0..w * 10)
            .map(|i| {
                let x = i % w;
                if x < 10 {
                    1.0
                } else if (28..36).contains(&x) && (x + k).is_multiple_of(2) {
                    0.8
                } else {
                    0.1
                }
            })
            .collect()
    };
    let frames: Vec<Vec<f32>> = (0..6).map(frame).collect();
    let x = crate::make_short::busiest_window(&frames, w, 0.3);
    assert!((0.7..0.85).contains(&x), "{x}");
    // nothing moves: the middle
    assert_eq!(crate::make_short::busiest_window(&[frame(0), frame(0)], w, 0.3), 0.5);
}

/// Every picture clip of `seq` has its sound clip on A1, linked and cut at the same times.
fn picture_and_sound_linked(s: &Session, seq: u64) -> usize {
    let q = s.project.sequence(assembly_project::ItemId(seq)).unwrap();
    let audio = &q.audio_tracks[0].items;
    for c in &q.video_tracks[0].items {
        let a = audio.iter().find(|a| a.link.is_some() && a.link == c.link);
        assert!(
            a.is_some_and(|a| a.start == c.start && a.duration == c.duration && a.source_in == c.source_in),
            "clip {} has no linked sound: {:?}",
            c.id.0,
            a
        );
    }
    assert_eq!(audio.len(), q.video_tracks[0].items.len(), "one sound clip per picture clip");
    q.video_tracks[0].items.len()
}

#[test]
fn a_short_cut_per_camera_shot_keeps_picture_and_sound_linked_through_a_ripple_delete() {
    let (mut s, item) = session();
    // three camera shots
    crate::make_short::TEST_SHOTS.with(|t| *t.borrow_mut() = Some(vec![(0.0, 0.3), (2.0, 0.7), (4.0, 0.5)]));
    let r = s.execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 6.9}], "captions": false}));
    crate::make_short::TEST_SHOTS.with(|t| *t.borrow_mut() = None);
    let r = r.unwrap();
    let seq = r["shorts"][0]["sequence"].as_u64().unwrap();
    let pieces = picture_and_sound_linked(&s, seq);
    assert_eq!(pieces, 3, "one piece per camera shot: {r}");
    // a range across a shot change
    let cut = s.project.sequence(assembly_project::ItemId(seq)).unwrap().video_tracks[0].items[1].start.seconds();
    s.execute("sequence.open", json!({"item": seq})).unwrap();
    let r = s.execute("sequence.rippleDelete", json!({"from": cut - 0.4, "to": cut + 0.4, "sentenceStart": false})).unwrap();
    assert!(r["removed_s"].as_f64().unwrap() > 0.5, "{r}");
    picture_and_sound_linked(&s, seq);
}

#[test]
fn a_new_short_joins_the_review_timeline_made_earlier_with_its_captions() {
    let (mut s, item) = session();
    let r = s.execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 2.0}], "layout": {"reviewTimeline": {"gap": 1}}})).unwrap();
    let review = assembly_project::ItemId(r["review"]["sequence"].as_u64().unwrap());
    let first_end = s.project.sequence(review).unwrap().duration().seconds();
    let count = s.project.sequences().count();
    for layout in [json!("separate"), Value::Null] {
        let mut p = json!({"item": item, "picks": [{"from": "so tell", "to": "started small"}], "replace": false});
        if !layout.is_null() {
            p["layout"] = layout;
        }
        let r = s.execute("shorts.make", p).unwrap();
        let short = r["shorts"][0]["sequence"].as_u64().unwrap();
        assert_eq!(r["review"]["sequence"].as_u64(), Some(review.0), "{r}");
        assert!(r["report"].to_string().contains("on review timeline"), "{r}");
        let q = s.project.sequence(review).unwrap();
        let nest = q.video_tracks[0].items.iter().find(|c| c.item.0 == short).expect("the new short is on the review timeline");
        assert!(nest.start.seconds() >= first_end + 1.9, "after the last short, with a gap: {}", nest.start.seconds());
        let t = q.caption_tracks.iter().find(|t| t.name == "Shorts captions").unwrap();
        assert!(t.captions.iter().any(|c| c.start >= nest.start && c.text.to_lowercase().contains("tell")), "its captions are on the review's track");
    }
    assert_eq!(s.project.sequences().count(), count + 2, "no second review timeline");
    // the copies follow an edit of the short
    let short = s.project.sequence(review).unwrap().video_tracks[0].items.last().unwrap().item.0;
    s.execute("sequence.open", json!({"item": short})).unwrap();
    s.execute("captions.emphasize", json!({"phrase": "big idea"})).unwrap();
    let q = s.project.sequence(review).unwrap();
    let t = q.caption_tracks.iter().find(|t| t.name == "Shorts captions").unwrap();
    assert!(t.captions.iter().flat_map(|c| c.words.iter()).any(|w| w.key && w.text.to_lowercase() == "big"), "the review's copy follows");
}

/// A short shortened on its own (here: words cut in the short) and nested on the review timeline: the nest follows its
/// new length and the review's caption copy loses the cut words, in the same undo step (bench f2 note 2).
#[test]
fn editing_a_short_keeps_its_review_nest_and_captions_in_step() {
    let (mut s, item) = session();
    let r =
        s.execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 6.9, "name": "One"}], "layout": {"reviewTimeline": {"gap": 1}}})).unwrap();
    let (short, review) =
        (assembly_project::ItemId(r["shorts"][0]["sequence"].as_u64().unwrap()), assembly_project::ItemId(r["review"]["sequence"].as_u64().unwrap()));
    let review_text = |s: &Session| {
        let q = s.project.sequence(review).unwrap();
        let t = q.caption_tracks.iter().find(|t| t.name == crate::caption_edits::NEST_CAPTIONS).expect("review caption copy");
        t.captions.iter().map(|c| c.text.to_lowercase()).collect::<Vec<_>>().join(" ")
    };
    assert!(review_text(&s).contains("having"), "{}", review_text(&s));
    s.execute("sequence.open", json!({"item": short.0})).unwrap();
    let before = s.project.sequence(short).unwrap().duration();
    let words: Vec<String> = crate::transcript::sequence_words(&s).iter().map(|w| w.text.to_lowercase()).collect();
    let from = words.iter().position(|w| w == "thanks").expect("thanks");
    let to = words.iter().position(|w| w == "me.").expect("me.");
    s.execute("transcript.cut", json!({"from": from, "to": to})).unwrap();
    let after = s.project.sequence(short).unwrap().duration();
    assert!(after < before, "the short got shorter");
    let nest = s.project.sequence(review).unwrap().video_tracks[0].items.iter().find(|c| c.item == short).unwrap().duration;
    assert_eq!(nest, after, "the review nest follows the short");
    assert!(!review_text(&s).contains("having"), "stale review captions: {}", review_text(&s));
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project.sequence(review).unwrap().video_tracks[0].items.iter().find(|c| c.item == short).unwrap().duration, before, "one undo step");
}

/// A review timeline placed by hand (file.newSequence + timeline.place of each short, no caption copy): a short edited
/// on its own still has its nest follow its new length, and the short after it keeps its slot (bench 12-09 f2: agents
/// re-placed the shorts with edit.clear + timeline.place after every note).
#[test]
fn a_hand_made_review_timeline_follows_its_shorts() {
    let (mut s, item) = session();
    let r =
        s.execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 6.9, "name": "One"}, {"from": 7.0, "to": 8.5, "name": "Two"}]})).unwrap();
    let (one, two) = (r["shorts"][0]["sequence"].as_u64().unwrap(), r["shorts"][1]["sequence"].as_u64().unwrap());
    let review = s.execute("file.newSequence", json!({"name": "Review", "width": 1080, "height": 1920, "fps": 30})).unwrap()["sequence"].as_u64().unwrap();
    s.execute("timeline.place", json!({"item": one, "track": "V1", "seconds": 0})).unwrap();
    s.execute("timeline.place", json!({"item": two, "track": "V1", "seconds": 10})).unwrap();
    let nest = |s: &Session, id: u64| {
        let q = s.project.sequence(assembly_project::ItemId(review)).unwrap();
        let c = q.video_tracks[0].items.iter().find(|c| c.item.0 == id).unwrap();
        (c.start.seconds(), c.duration.seconds())
    };
    s.execute("sequence.open", json!({"item": one})).unwrap();
    let words: Vec<String> = crate::transcript::sequence_words(&s).iter().map(|w| w.text.to_lowercase()).collect();
    let (from, to) = (words.iter().position(|w| w == "thanks").unwrap(), words.iter().position(|w| w == "me.").unwrap());
    s.execute("transcript.cut", json!({"from": from, "to": to})).unwrap();
    let after = s.project.sequence(assembly_project::ItemId(one)).unwrap().duration().seconds();
    assert!((nest(&s, one).1 - after).abs() < 0.01, "the nest follows: {:?} vs {after}", nest(&s, one));
    assert!((nest(&s, two).0 - 10.0).abs() < 0.01, "the next short keeps its slot");
}

/// `review: {at, length}` (the way agents guess it; = layout.reviewTimeline) and a review timeline that keeps its
/// layout: a short that ran past the next one's asked start pushed it later; once that short is cut shorter, the
/// next one returns to its asked start, the black still ends at `length`, linked sound moves with the picture, and
/// the reply says where the shorts sit now (bench 12-10 f2: the review was rebuilt by hand after every note).
#[test]
fn a_review_timeline_keeps_its_asked_starts_when_a_short_changes_length() {
    let (mut s, item) = session();
    let r = s
        .execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 6.9, "name": "One"}, {"from": 7.0, "to": 8.5, "name": "Two"}], "review": {"at": [0, 3], "length": 12}}))
        .unwrap();
    let (one, two) =
        (assembly_project::ItemId(r["shorts"][0]["sequence"].as_u64().unwrap()), assembly_project::ItemId(r["shorts"][1]["sequence"].as_u64().unwrap()));
    let review = assembly_project::ItemId(r["review"]["sequence"].as_u64().unwrap());
    let at = |s: &Session, id: assembly_project::ItemId| {
        let q = s.project.sequence(review).unwrap();
        let v = q.video_tracks[0].items.iter().find(|c| c.item == id).unwrap();
        let a = q.audio_tracks[0].items.iter().find(|c| c.item == id).unwrap();
        assert_eq!((v.start, v.duration), (a.start, a.duration), "picture and sound together");
        (v.start.seconds(), v.duration.seconds())
    };
    let len1 = s.project.sequence(one).unwrap().duration().seconds();
    let pushed = at(&s, two).0;
    assert!(len1 > 3.0, "the first short runs past 3 s: {len1}");
    assert!((at(&s, two).0 - len1).abs() < 0.01, "pushed after the first short: {:?}", at(&s, two));
    assert!((s.project.sequence(review).unwrap().duration().seconds() - 12.0).abs() < 0.05);
    // cut the first short down to under 3 s: the second goes back to its asked start
    s.execute("sequence.open", json!({"item": one.0})).unwrap();
    let words: Vec<String> = crate::transcript::sequence_words(&s).iter().map(|w| w.text.to_lowercase()).collect();
    let (from, to) = (words.iter().position(|w| w == "thanks").unwrap(), words.len() - 1);
    let v = s.execute("transcript.cut", json!({"from": from, "to": to})).unwrap();
    let len1 = s.project.sequence(one).unwrap().duration().seconds();
    assert!(len1 < 3.0, "{len1}");
    assert!((at(&s, one).1 - len1).abs() < 0.01, "the nest follows the short: {:?}", at(&s, one));
    assert!((at(&s, two).0 - 3.0).abs() < 0.01, "back at its asked start: {:?}", at(&s, two));
    assert!((s.project.sequence(review).unwrap().duration().seconds() - 12.0).abs() < 0.05, "black still ends at 12 s");
    assert!(v["relay"][0].as_str().unwrap_or("").contains("\"Two\" 3.0-"), "{}", v["relay"]);
    // a short added later takes the grid's next slot (starts 0, 3: at 6 s)
    let r = s.execute("shorts.make", json!({"item": item, "picks": [{"from": "so tell", "to": "started small"}], "replace": false})).unwrap();
    let three = assembly_project::ItemId(r["shorts"][0]["sequence"].as_u64().unwrap());
    let start3 = at(&s, three).0;
    let two_end = at(&s, two).0 + at(&s, two).1;
    assert!((start3 - two_end.max(6.0)).abs() < 0.01, "the next slot, or right after Two: {start3}");
    assert!(s.project.item(review).unwrap().metadata["assembly.reviewLayout"].contains("[0.0,3.0,6.0]"), "the layout keeps its slot");
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert!((at(&s, two).0 - pushed).abs() < 0.01, "undo puts the layout back: {:?}", at(&s, two));
}

/// One more short for an existing set (bench 12-10 f2 next day): `cut shorts=[one] replace=false review={at, length}`
/// adds it to the review timeline made earlier at its asked start, the black moves to the new length, the other
/// shorts stay as they were (even when the new one is the same moment as one of them), and no second review timeline
/// is made, not even when the whole set is asked again with `review`.
#[test]
fn one_more_short_joins_the_existing_review_at_its_asked_start() {
    use assembly_project::ItemId;
    let (mut s, item) = session();
    let r = s
        .execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 2.0}, {"from": 2.1, "to": 3.6}], "review": {"at": [0, 5], "length": 10}}))
        .unwrap();
    let review = ItemId(r["review"]["sequence"].as_u64().unwrap());
    let one = ItemId(r["shorts"][0]["sequence"].as_u64().unwrap());
    let one_len = s.project.sequence(one).unwrap().duration();
    let count = s.project.sequences().count();
    let r = s.execute("cut", json!({"from": item, "shorts": [{"from": 0.5, "to": 2.0}], "replace": false, "review": {"at": [10], "length": 14}})).unwrap();
    let new = ItemId(r["shorts"][0]["sequence"].as_u64().unwrap());
    assert_ne!(new, one, "added, not rebuilt: {r}");
    assert_eq!(s.project.sequences().count(), count + 1, "only the new short, no second review timeline");
    assert_eq!(s.project.sequence(one).unwrap().duration(), one_len, "the others stay as they were");
    let q = s.project.sequence(review).unwrap();
    let nest = q.video_tracks[0].items.iter().find(|c| c.item == new).expect("on the existing review");
    assert!((nest.start.seconds() - 10.0).abs() < 0.01, "at its asked start: {}", nest.start.seconds());
    assert!((q.duration().seconds() - 14.0).abs() < 0.05, "the black ends at the new length: {}", q.duration().seconds());
    let line = r["report"].to_string();
    assert!(line.contains("Added \\\"Short 3\\\" at 10.0 s on review timeline \\\"Shorts review\\\"") && line.contains("now 14"), "{line}");
    // `new=true` is the same: another short; the whole set asked again with `review` stays on the one review timeline
    s.execute("cut", json!({"from": item, "shorts": [{"from": 2.1, "to": 3.6}], "new": true})).unwrap();
    assert_eq!(s.project.sequences().count(), count + 2);
    s.execute("cut", json!({"from": item, "shorts": [{"from": 0.5, "to": 2.0}, {"from": 2.1, "to": 3.6}], "review": {"at": [0, 5]}})).unwrap();
    assert_eq!(s.project.sequences().count(), count + 2, "no second review timeline");
    let q = s.project.sequence(review).unwrap();
    assert!(q.video_tracks[0].items.iter().any(|c| c.item == new && (c.start.seconds() - 10.0).abs() < 0.01), "the added short keeps its place");
    // a review captioned again by hand (no copy of the shorts' captions): still found by its layout, captions left alone
    std::sync::Arc::make_mut(&mut s.project).sequence_mut(review).unwrap().caption_tracks.clear();
    let r = s.execute("cut", json!({"from": item, "shorts": [{"from": 0.5, "to": 2.0}], "replace": false})).unwrap();
    assert_eq!(r["review"]["sequence"].as_u64(), Some(review.0), "{r}");
    assert!(s.project.sequence(review).unwrap().caption_tracks.is_empty(), "no copy next to captions made by hand");
    assert!(r["report"].to_string().contains("caption it again"), "{r}");
}

/// The rename people guess (`sequence.rename`, `project.rename`...) renames the item.
#[test]
fn a_guessed_rename_renames_the_sequence() {
    let (mut s, item) = session();
    let r = s.execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 2.0}]})).unwrap();
    let short = r["shorts"][0]["sequence"].as_u64().unwrap();
    for (id, p) in [
        ("sequence.rename", json!({"sequence": short, "name": "A"})),
        ("project.rename", json!({"item": short, "name": "B"})),
        ("project.renameItem", json!({"id": short, "name": "C"})),
    ] {
        s.execute(id, p.clone()).unwrap();
        let want = p["name"].as_str().unwrap();
        assert_eq!(s.project.item(assembly_project::ItemId(short)).unwrap().name, want, "{id}");
    }
}

/// A short made on a later call takes the next free name, not "Short 1" again (bench 12-10 f2 next day: a new short
/// came out as a second "Short 1" and the session hunted for a rename).
#[test]
fn a_later_short_takes_the_next_free_name() {
    let (mut s, item) = session();
    s.execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 2.0}, {"from": 2.1, "to": 3.6}]})).unwrap();
    let r = s.execute("shorts.make", json!({"item": item, "picks": [{"from": "so tell", "to": "started small"}]})).unwrap();
    let id = assembly_project::ItemId(r["shorts"][0]["sequence"].as_u64().unwrap());
    assert_eq!(s.project.item(id).unwrap().name, "Short 3");
    assert!(r["report"][0].as_str().unwrap().starts_with("Short 3 = sequence"), "{r}");
}

/// `on=` on a command id (bench 12-10 f2: `sequence.move on=72` resolved its quotes on the review timeline, and
/// `captions.position on=@Short 1` placed the review's captions): the command runs on that sequence, then the
/// sequence open before is open again. A range that removes nothing is a loud error, never an ok "nothing removed".
#[test]
fn on_runs_a_command_id_on_that_sequence_and_comes_back() {
    let (mut s, item) = session();
    let r = s
        .execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 3.6}, {"from": 3.8, "to": 8.0}], "layout": {"reviewTimeline": {"gap": 1}}}))
        .unwrap();
    let review = assembly_project::ItemId(r["review"]["sequence"].as_u64().unwrap());
    let one = assembly_project::ItemId(r["shorts"][0]["sequence"].as_u64().unwrap());
    let name = s.project.item(one).unwrap().name.clone();
    s.execute("sequence.open", json!({"item": review.0})).unwrap();
    let before = s.project.sequence(one).unwrap().duration();
    // a short's opening cut to a clean sentence start ("thanks for having me.") is removed (it was dropped: the
    // opening check had nothing to say about a clean start and took the range with it)
    let r = s.execute("sequence.rippleDelete", json!({"on": format!("@{name}"), "from": 0, "to": "quote:thanks"})).unwrap();
    assert!(r["removed_s"].as_f64().unwrap() > 1.0, "{r}");
    assert_eq!(s.state.active_sequence, Some(review), "the review timeline is open again");
    assert!(s.project.sequence(one).unwrap().duration() < before);
    s.execute("sequence.open", json!({"item": one.0})).unwrap();
    assert!(said(&s).starts_with("thanks for having me."), "{}", said(&s));
    // nothing to remove: said, with the fix
    let e = s.execute("sequence.rippleDelete", json!({"from": 0, "to": 0.03})).unwrap_err().to_string();
    assert!(e.contains("nothing removed"), "{e}");
    // a name that is no sequence
    let e = s.execute("captions.position", json!({"on": "@nobody", "at": "top"})).unwrap_err().to_string();
    assert!(e.contains("no item named"), "{e}");
    let e = s.execute("captions.position", json!({"on": item, "at": "top"})).unwrap_err().to_string();
    assert!(e.contains("is not a sequence"), "{e}");
}

/// Deleting a sequence by name (bench 12-10 f2: `sequence.delete` unknown, `project.delete {"sequence":..}` asked for
/// a selection): `project.delete items=["@Short 2"]`, and the guess runs it. By name, only sequences go.
#[test]
fn a_sequence_is_deleted_by_name_and_a_name_never_deletes_media() {
    let (mut s, item) = session();
    let r = s.execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 2.0}, {"from": 2.1, "to": 3.6}, {"from": 3.8, "to": 8.0}]})).unwrap();
    let ids: Vec<assembly_project::ItemId> = (0..3).map(|i| assembly_project::ItemId(r["shorts"][i]["sequence"].as_u64().unwrap())).collect();
    let names: Vec<String> = ids.iter().map(|i| s.project.item(*i).unwrap().name.clone()).collect();
    s.execute("project.delete", json!({"items": [format!("@{}", names[0])]})).unwrap();
    s.execute("sequence.delete", json!({"sequence": format!("@{}", names[1])})).unwrap();
    s.execute("sequence.delete", json!({"sequences": [ids[2].0]})).unwrap();
    assert!(ids.iter().all(|i| s.project.item(*i).is_none()), "all three deleted");
    let media = s.project.item(assembly_project::ItemId(item)).unwrap().name.clone();
    let e = s.execute("project.delete", json!({"items": [format!("@{media}")]})).unwrap_err().to_string();
    assert!(e.contains("not a sequence"), "{e}");
    let e = s.execute("sequence.delete", json!({"sequence": item})).unwrap_err().to_string();
    assert!(e.contains("not a sequence"), "{e}");
    assert!(s.project.item(assembly_project::ItemId(item)).is_some(), "the media stays");
}

/// combo-1 (lanes 1 + 5): `on=` is taken before `file.exportStills` checks its keys, so stills of a short (and
/// `again`) work from the review timeline, which stays open; a key it does not take still fails.
#[test]
fn combo_stills_on_a_short_and_again_work_from_the_review_timeline() {
    use assembly_project::ItemId;
    let (mut s, item) = session();
    let d = std::env::temp_dir().join(format!("fc-combo1-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let d = std::fs::canonicalize(d).unwrap();
    s.prefs.media.approved_import_folders.push(d.to_string_lossy().into_owned());
    s.path = Some(d.join("p.assembly").to_string_lossy().into_owned());
    let r = s
        .execute(
            "shorts.make",
            json!({"item": item, "picks": [{"from": 0.5, "to": 3.6}, {"from": 3.8, "to": 8.0}], "captions": false, "review": {"at": [0, 5]}}),
        )
        .unwrap();
    let review = ItemId(r["review"]["sequence"].as_u64().unwrap());
    let one = ItemId(r["shorts"][0]["sequence"].as_u64().unwrap());
    let name = s.project.item(one).unwrap().name.clone();
    s.execute("sequence.open", json!({"item": review.0})).unwrap();
    let r = s
        .execute("file.exportStills", json!({"on": format!("@{name}"), "times": [0.5, 1.0], "size": 360, "pattern": "s{s:04.1f}.png", "sheet": false}))
        .unwrap();
    assert_eq!(r["stills"].as_array().map(Vec::len), Some(2), "{r}");
    assert_eq!(s.state.active_sequence, Some(review), "the review timeline is open again");
    assert!(!crate::qc::remembered(&s, one).is_empty(), "remembered for the short");
    let r = s.execute("file.exportStills", json!({"on": format!("@{name}"), "again": true})).unwrap();
    let names: Vec<&str> = r["stills"].as_array().unwrap().iter().map(|x| x["path"].as_str().unwrap().rsplit('/').next().unwrap()).collect();
    assert_eq!(names, ["s00.5.png", "s01.0.png"], "{r}");
    assert_eq!(s.state.active_sequence, Some(review));
    let e = s.execute("file.exportStills", json!({"on": format!("@{name}"), "times": [1.0], "width": 1920})).unwrap_err().to_string();
    assert!(e.contains("`width` is not a param"), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

/// combo-1 (lanes 1 + 2): a caption style on the review timeline goes to each short; one more short added later
/// (`replace=false review={at,length}`) joins that same review timeline, its copy of the captions includes the new
/// short (each at its own size), and the next caption line on the review reaches all of them.
#[test]
fn combo_review_captions_fan_out_and_one_more_short_joins_the_same_review() {
    use assembly_project::ItemId;
    let copy = crate::caption_edits::NEST_CAPTIONS;
    let (mut s, item) = session();
    let r = s
        .execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 2.0}, {"from": 2.1, "to": 3.6}], "review": {"at": [0, 5], "length": 10}}))
        .unwrap();
    let review = ItemId(r["review"]["sequence"].as_u64().unwrap());
    let mut shorts: Vec<ItemId> = r["shorts"].as_array().unwrap().iter().map(|x| ItemId(x["sequence"].as_u64().unwrap())).collect();
    if !s.project.sequence(review).unwrap().caption_tracks.iter().any(|t| t.name == copy) {
        assert!(crate::caption_edits::make_nest_copy(std::sync::Arc::make_mut(&mut s.project), review) > 0);
    }
    let size = |s: &Session, id: ItemId| s.project.sequence(id).unwrap().caption_tracks.iter().find(|t| t.name != copy).unwrap().style.size;
    s.execute("sequence.open", json!({"item": review.0})).unwrap();
    s.execute("captions.setStyle", json!({"track": "C1", "size": 81})).unwrap();
    assert!(shorts.iter().all(|sh| size(&s, *sh) == 81.0));
    let count = s.project.sequences().count();
    let r = s.execute("cut", json!({"from": item, "shorts": [{"from": 3.8, "to": 8.0}], "replace": false, "review": {"at": [12], "length": 18}})).unwrap();
    let new = ItemId(r["shorts"][0]["sequence"].as_u64().unwrap());
    assert_eq!(r["review"]["sequence"].as_u64(), Some(review.0), "{r}");
    assert_eq!(s.project.sequences().count(), count + 1, "only the new short: {r}");
    let q = s.project.sequence(review).unwrap();
    assert_eq!(q.caption_tracks.len(), 1, "one caption track on the review");
    let nest = q.video_tracks[0].items.iter().find(|c| c.item == new).expect("on the review").clone();
    assert!((nest.start.seconds() - 12.0).abs() < 0.01, "{}", nest.start.seconds());
    let c = q.caption_tracks.iter().find(|t| t.name == copy).expect("the copy stays");
    let own = s.project.sequence(new).unwrap().caption_tracks.iter().find(|t| t.name != copy).unwrap().clone();
    for a in &own.captions {
        let at = nest.start + a.start - nest.source_in;
        let b = c.captions.iter().find(|b| b.text == a.text && b.start == at).unwrap_or_else(|| panic!("{} on the copy", a.text));
        assert_eq!(a.style.size.unwrap_or(own.style.size), b.style.size.unwrap_or(c.style.size), "{}", a.text);
    }
    assert!(shorts.iter().all(|sh| size(&s, *sh) == 81.0), "the others stay as they were");
    shorts.push(new);
    s.execute("sequence.open", json!({"item": review.0})).unwrap();
    s.execute("captions.setStyle", json!({"track": "C1", "size": 90})).unwrap();
    assert!(shorts.iter().all(|sh| size(&s, *sh) == 90.0), "the next caption line reaches the added short too");
}

/// One more short on a review timeline of evenly spaced starts (bench 12-14 f2 next day r2: it landed at 203.3 s, not
/// on the 60 s grid, because the short before was still long while the build ran): it takes the next slot, the layout
/// keeps that slot, so once the short before is cut back the new one returns to it; a review of fixed length grows by
/// one slot to hold it.
#[test]
fn one_more_short_takes_the_next_slot_of_the_review_grid() {
    use assembly_project::ItemId;
    let (mut s, item) = session();
    let r = s
        .execute("shorts.make", json!({"item": item, "picks": [{"from": 0.5, "to": 6.9, "name": "One"}, {"from": 7.0, "to": 8.5, "name": "Two"}], "review": {"at": [0, 3], "length": 6}}))
        .unwrap();
    let (one, review) = (ItemId(r["shorts"][0]["sequence"].as_u64().unwrap()), ItemId(r["review"]["sequence"].as_u64().unwrap()));
    let at = |s: &Session, id: ItemId| s.project.sequence(review).unwrap().video_tracks[0].items.iter().find(|c| c.item == id).unwrap().start.seconds();
    // "Two" is pushed past its slot (One runs past 3 s); the new one is asked no start: the next slot is 6 s
    let r = s.execute("cut", json!({"from": item, "shorts": [{"from": "so tell", "to": "started small"}], "replace": false})).unwrap();
    let three = ItemId(r["shorts"][0]["sequence"].as_u64().unwrap());
    assert!(at(&s, three) > 6.5, "pushed while Two still plays there: {}", at(&s, three));
    let line = r["report"].to_string();
    assert!(line.contains("its slot 6 s"), "{line}");
    let q = s.project.sequence(review).unwrap();
    assert!(q.duration().seconds() >= 9.0 - 0.05, "the review grew by a slot: {}", q.duration().seconds());
    // One cut back under 3 s: Two returns to 3 s, the new one to its slot at 6 s (or right after Two)
    s.execute("sequence.open", json!({"item": one.0})).unwrap();
    let words: Vec<String> = crate::transcript::sequence_words(&s).iter().map(|w| w.text.to_lowercase()).collect();
    let (from, to) = (words.iter().position(|w| w == "thanks").unwrap(), words.len() - 1);
    s.execute("transcript.cut", json!({"from": from, "to": to})).unwrap();
    // (Two runs 4.3 s from its slot at 3 s: the new one starts where Two ends, never over it)
    let q = s.project.sequence(review).unwrap();
    let two = q.video_tracks[0].items.iter().find(|c| (c.start.seconds() - 3.0).abs() < 0.01).expect("Two back at 3 s");
    assert!((at(&s, three) - two.end().seconds().max(6.0)).abs() < 0.01, "back on the grid: {}", at(&s, three));
}

/// A `shorts` entry of several pieces is one short (bench 12-14 f2 next day r1: 5 ranges made 5 shorts, silently):
/// the gaps between the pieces are cut out; the first report line says how many shorts a call made.
#[test]
fn a_shorts_entry_of_several_pieces_is_one_short_and_the_reply_counts_shorts() {
    let (mut s, item) = session();
    let r = s
        .execute("cut", json!({"from": item, "shorts": [{"keep": [{"from": 0.5, "to": 2.0}, {"from": "so tell", "to": "started small"}]}], "captions": false}))
        .unwrap();
    assert_eq!(r["shorts"].as_array().unwrap().len(), 1, "{r}");
    assert!(r["report"][0].as_str().unwrap().starts_with("1 short from 2 pieces"), "{r}");
    let secs = r["shorts"][0]["seconds"].as_f64().unwrap();
    let span = r["shorts"][0]["source"][1].as_f64().unwrap() - r["shorts"][0]["source"][0].as_f64().unwrap();
    assert!(secs < span - 1.0, "the gap is cut out: {secs} of {span}");
    s.execute("sequence.open", json!({"item": r["shorts"][0]["sequence"]})).unwrap();
    let said = said(&s);
    assert!(said.contains("show.") && said.contains("tell") && !said.contains("having"), "{said}");
    // two entries: "2 new shorts" first
    let r =
        s.execute("cut", json!({"from": item, "shorts": [{"from": 0.5, "to": 2.0}, {"from": 7.0, "to": 8.5}], "replace": false, "captions": false})).unwrap();
    assert!(r["report"][0].as_str().unwrap().starts_with("2 new shorts"), "{r}");
    // out of source order and overlapping: refused
    let e = s.execute("cut", json!({"from": item, "shorts": [{"keep": [[4.0, 5.0], [1.0, 4.5]]}]})).unwrap_err().to_string();
    assert!(e.contains("overlap"), "{e}");
}

/// `keep` pieces listed out of source order play in the order listed (bench 12-14 f2 rev1 "open Short 2 on a stronger
/// line": refused before, so agents placed sequence.move lines by hand): each piece moves whole with its framing,
/// sound and captions; the length is the in-order one; the reply's words are the short as it plays.
#[test]
fn shorts_pieces_listed_out_of_source_order_play_in_that_order() {
    let make = |keep: Value| {
        let (mut s, item) = session();
        // two camera shots: the second piece's framing must travel with it
        crate::make_short::TEST_SHOTS.with(|t| *t.borrow_mut() = Some(vec![(0.0, 0.3), (3.0, 0.7)]));
        let r = s.execute("cut", json!({"from": item, "shorts": [{"keep": keep}]}));
        crate::make_short::TEST_SHOTS.with(|t| *t.borrow_mut() = None);
        let r = r.unwrap();
        let seq = r["shorts"][0]["sequence"].as_u64().unwrap();
        s.execute("sequence.open", json!({"item": seq})).unwrap();
        (s, r, seq)
    };
    let (a, b) = (json!({"from": 0.5, "to": 2.0}), json!({"from": "so tell", "to": "started small"}));
    let (s1, r1, seq1) = make(json!([a, b]));
    let (s2, r2, seq2) = make(json!([b, a]));
    let (said1, said2) = (said(&s1), said(&s2));
    assert!(said2.starts_with("so tell") && said2.trim_end().ends_with("show."), "{said2} | {r2}");
    assert!(r2["shorts"][0]["first"].as_str().unwrap().starts_with("so tell"), "{r2}");
    let words = |x: &str| {
        let mut v: Vec<String> = x.split_whitespace().map(str::to_string).collect();
        v.sort();
        v
    };
    assert_eq!(words(&said1), words(&said2), "the same words, in another order");
    let (d1, d2) = (r1["shorts"][0]["seconds"].as_f64().unwrap(), r2["shorts"][0]["seconds"].as_f64().unwrap());
    assert!((d1 - d2).abs() < 0.05, "same length: {d1} vs {d2}");
    picture_and_sound_linked(&s2, seq2);
    // each clip keeps the framing of its own source (no clip cut at the old order's joins, none left without framing)
    let frames = |s: &Session, seq: u64| -> Vec<(i64, i64, String)> {
        let q = s.project.sequence(assembly_project::ItemId(seq)).unwrap();
        let mut v: Vec<_> = q.video_tracks[0]
            .items
            .iter()
            .map(|c| ((c.source_in.seconds() * 100.0).round() as i64, (c.duration.seconds() * 100.0).round() as i64, format!("{:?}", c.effects)))
            .collect();
        v.sort();
        v
    };
    assert_eq!(frames(&s1, seq1), frames(&s2, seq2), "the same clips and framing, moved");
    // the captions follow the words
    let q = s2.project.sequence(assembly_project::ItemId(seq2)).unwrap();
    let at = |w: &str| q.caption_tracks[0].captions.iter().find(|c| c.text.contains(w)).map(|c| c.start).unwrap();
    assert!(at("so tell") < at("welcome") && at("welcome").seconds() > 3.0, "captions moved with their words");
}

/// A clip of a short framed shot by shot, lengthened by `cut edge=in` into another camera shot (bench 12-14 f2 rev2
/// r3: the gained part kept the old shot's framing): the gained part is cut at the camera change and framed on its
/// own talker; the old part keeps its framing.
#[test]
fn a_lengthened_clip_of_a_short_frames_the_shot_it_gained() {
    let (mut s, item) = session();
    crate::make_short::TEST_SHOTS.with(|t| *t.borrow_mut() = Some(vec![(0.0, 0.5)]));
    let r = s.execute("shorts.make", json!({"item": item, "picks": [{"from": 4.3, "to": 6.9}], "captions": false, "sentenceStart": false})).unwrap();
    let seq = r["shorts"][0]["sequence"].as_u64().unwrap();
    s.execute("sequence.open", json!({"item": seq})).unwrap();
    let pos = |s: &Session| -> Vec<(f64, f64)> {
        let q = s.project.sequence(assembly_project::ItemId(seq)).unwrap();
        q.video_tracks[0]
            .items
            .iter()
            .map(|c| (c.source_in.seconds(), c.effect("motion").and_then(|m| m.param("position")).and_then(|p| p.value.as_vec2()).map_or(0.0, |v| v.x)))
            .collect()
    };
    let before = pos(&s);
    assert_eq!(before.len(), 1, "{before:?}");
    let src_in = before[0].0;
    let clip = s.project.sequence(assembly_project::ItemId(seq)).unwrap().video_tracks[0].items[0].id.0;
    // the 2 s gained hold a camera change 1 s in: before it another shot, framed at 20 % across the source
    crate::make_short::TEST_SHOTS.with(|t| *t.borrow_mut() = Some(vec![(0.0, 0.2), (1.0, 0.5)]));
    let r = s.execute("cut", json!({"clip": clip, "edge": "in", "by": -2.0}));
    crate::make_short::TEST_SHOTS.with(|t| *t.borrow_mut() = None);
    let r = r.unwrap();
    assert!(r["framing"].as_str().unwrap_or("").contains("1 other camera shot"), "{r}");
    let after = pos(&s);
    assert_eq!(after.len(), 2, "cut at the camera change: {after:?}");
    assert!((after[0].0 - (src_in - 2.0)).abs() < 0.05 && (after[0].1 - before[0].1).abs() > 100.0, "the gained shot is framed on its own: {after:?}");
    assert!((after[1].1 - before[0].1).abs() < 0.5, "the old shot keeps its framing: {after:?}");
}

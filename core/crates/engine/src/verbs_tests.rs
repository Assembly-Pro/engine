use serde_json::{Value, json};

use crate::Session;

/// The test fixture with a transcript on its first footage item: "hello world" (1.0-2.0 s), a 3 s pause, "um",
/// "goodbye now" (5.0-6.5 s). Returns the session and that item's name.
fn session() -> (Session, String) {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let item = s.active_sequence().unwrap().video_tracks[0].items[0].item;
    let w = |t: &str, a: f64, b: f64| json!({"word": t, "start": a, "end": b, "speaker": 0});
    let dg = json!({"words": [w("hello", 1.0, 1.5), w("world", 1.6, 2.0), w("um", 5.0, 5.2), w("goodbye", 5.5, 6.0), w("now", 6.1, 6.5)]});
    s.execute("transcript.set", json!({"item": item.0, "transcript": dg})).unwrap();
    let name = s.project.item(item).unwrap().name.clone();
    (s, name)
}

#[test]
fn every_verb_is_a_command_and_hidden_families_are_the_editors() {
    for v in super::VERBS {
        let c = crate::commands::find(v.id).unwrap_or_else(|| panic!("{} is not a command", v.id));
        assert_eq!(c.params, v.params());
        assert!(v.main.is_empty() || v.keys.contains(&v.main), "{}: main key {} is one of its keys", v.id, v.main);
        for (_, to) in v.aliases {
            assert!(v.keys.contains(to), "{}: alias to unknown key {to}", v.id);
        }
    }
    assert_eq!(crate::commands::command_specs().iter().filter(|c| super::is_verb(c.id)).count(), super::VERBS.len(), "one command per verb");
    for id in ["playhead.next", "shortcuts.list", "mediaBrowser.open", "source.open", "review.start", "markers.goToIn", "markers.goNext"] {
        assert!(super::editor_only(id), "{id}");
    }
    for id in ["markers.add", "timeline.trim", "sequence.fromTranscript", "qc.review", "cut"] {
        assert!(!super::editor_only(id), "{id}");
    }
}

#[test]
fn a_wrong_key_answers_with_the_corrected_call() {
    let (mut s, name) = session();
    let undo = s.history.undo.len();
    let e = s.execute("cut", json!({"quote": ["hello world"], "item": format!("@{name}")})).unwrap_err().to_string();
    assert!(e.contains("`cut` has no") && e.contains("the call: cut ") && e.contains("keep=[\"hello world\"]") && e.contains("from=@"), "{e}");
    // a key nothing maps to: the keys it takes and an example
    let e = s.execute("find", json!({"bogus": 1})).unwrap_err().to_string();
    assert!(e.contains("it takes words, at") && e.contains("e.g. find"), "{e}");
    // a misspelling one letter off
    let e = s.execute("sound", json!({"dialoge": "A1"})).unwrap_err().to_string();
    assert!(e.contains("the call: sound dialogue=A1"), "{e}");
    assert_eq!(s.history.undo.len(), undo, "nothing ran");
}

#[test]
fn cut_takes_words_and_names_in_one_undo_step() {
    let (mut s, name) = session();
    let undo = s.history.undo.len();
    let r = s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world", {"from": "goodbye", "to": "now"}], "name": "Tight"})).unwrap();
    assert_eq!(r["clips"], 2, "{r}");
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
    // the same as the action on its own
    let mut t = session().0;
    let item = s.project.items.values().find(|i| i.name == name).unwrap().id.0;
    let direct =
        t.execute("sequence.fromTranscript", json!({"item": item, "keep": ["hello world", {"from": "goodbye", "to": "now"}], "name": "Tight"})).unwrap();
    assert_eq!(r["ranges"], direct["ranges"]);
    assert_eq!(r["duration"], direct["duration"]);
    // a stretch by its words, on the open cut
    let before = s.active_sequence().unwrap().duration();
    s.execute("cut", json!({"remove": "quote:goodbye now"})).unwrap();
    assert!(s.active_sequence().unwrap().duration() < before);
    // a menu, not a change
    let undo = s.history.undo.len();
    let _ = s.execute("cut", json!({"shorter": 0.2}));
    assert_eq!(s.history.undo.len(), undo, "shorter without apply only lists the clean cuts");
}

/// `cut gap=` opens room on the open cut; `cut pauses=` shortens the pauses of the open cut and says the longest one
/// left (bench 12-09: f1h "3 s title first" in 8/9 runs, f2 "pauses over 0.5 s in short 1" missing a verb).
#[test]
fn cut_makes_room_and_shortens_pauses_on_the_open_cut() {
    let (mut s, name) = session();
    s.execute("cut", json!({"from": format!("@{name}"), "keep": [{"from": "hello", "to": "now"}], "name": "Talk"})).unwrap();
    let before = s.active_sequence().unwrap().duration().seconds();
    let r = s.execute("cut", json!({"gap": 3})).unwrap();
    assert!((r["inserted_s"].as_f64().unwrap_or(0.0) - 3.0).abs() < 0.04, "whole frames: {r}");
    let q = s.active_sequence().unwrap();
    assert!((q.duration().seconds() - before - 3.0).abs() < 0.04);
    assert!(q.all_tracks().flat_map(|t| &t.items).all(|c| c.start.seconds() >= 2.99), "nothing left in the room");
    s.undo();
    let r = s.execute("cut", json!({"pauses": 0.5})).unwrap();
    let line = r["longest"].as_str().unwrap_or_default().to_string();
    // the fixture's sound is not analysed: the figure says it is a transcript gap
    assert!(line.starts_with("longest transcript gap now") && line.ends_with("sound not analysed)"), "{r}");
    let gap: f64 = line.split_whitespace().nth(4).and_then(|x| x.parse().ok()).unwrap_or(9.0);
    assert!(gap <= 0.55, "{line}");
    assert!(s.active_sequence().unwrap().duration().seconds() < before - 1.0, "the 3 s pause got shorter");
    // the object shape agents tried (sequence.cutList's own) works too
    assert!(s.execute("cut", json!({"pauses": {"minSeconds": 0.5, "keepSeconds": 0.15}})).is_ok());
}

#[test]
fn cut_edge_finds_its_clip_by_the_words_said_in_it_or_a_time() {
    let (mut s, name) = session();
    s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world", {"from": "goodbye", "to": "now"}], "name": "Talk"})).unwrap();
    let starts = |s: &Session| s.active_sequence().unwrap().audio_tracks[0].items.iter().map(|c| c.source_in.seconds()).collect::<Vec<_>>();
    let before = starts(&s);
    // the second clip's in, 0.2 s earlier: found by its words, no clip id
    s.execute("cut", json!({"clip": "quote:goodbye now", "edge": "in", "by": -0.2})).unwrap();
    let after = starts(&s);
    assert!((before[0] - after[0]).abs() < 1e-6 && (before[1] - after[1] - 0.2).abs() < 0.04, "{before:?} -> {after:?}");
    s.undo();
    // the same by a time it plays (at=)
    let t = s.active_sequence().unwrap().audio_tracks[0].items[1].start.seconds() + 0.1;
    s.execute("cut", json!({"at": t, "edge": "in", "by": -0.2})).unwrap();
    assert!((starts(&s)[1] - after[1]).abs() < 1e-6, "{:?}", starts(&s));
    // words the cut does not say: one line naming the fix
    let e = s.execute("cut", json!({"clip": "quote:not said here", "edge": "in", "by": -0.2})).unwrap_err().to_string();
    assert!(e.contains("is not said in the open cut"), "{e}");
}

#[test]
fn sound_asks_for_the_duck_depth_instead_of_inventing_one() {
    let (mut s, _) = session();
    // with lane D's sound the engine only keeps speech over the music and says so; without it the verb asks
    if !super::sound_reports_floor() {
        let e = s.execute("sound", json!({"dialogue": "A1", "music": "A2"})).unwrap_err().to_string();
        assert!(e.contains("duck=<dB>") && e.contains("your call"), "{e}");
    }
    let r = s.execute("sound", json!({})).unwrap();
    assert!(r["mix"].is_object(), "report only: {r}");
}

#[test]
fn storyboard_is_one_line_per_shot_with_the_words() {
    let (mut s, name) = session();
    s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world", "goodbye now"], "pad": 0})).unwrap();
    let r = s.execute("look", json!({"what": "storyboard"})).unwrap();
    let sb: Vec<&str> = r["storyboard"].as_array().unwrap().iter().map(|l| l.as_str().unwrap()).collect();
    assert!(sb[0].contains("fps") && sb[0].contains("shots"), "{sb:?}");
    assert!(sb.iter().any(|l| l.contains("hello world")) && sb.iter().any(|l| l.contains("goodbye now")), "{sb:?}");
    assert!(sb.len() >= 3, "head + a line per shot: {sb:?}");
    assert!(s.execute("look", json!({})).is_err());
}

#[test]
fn look_says_the_still_size_and_names_the_sheet() {
    let (mut s, _) = session();
    let dir = crate::media_test_util::tmp_dir("verbs-look-sheet");
    s.prefs.media.approved_import_folders.push(dir.to_string_lossy().into_owned());
    let r = s.execute("look", json!({"at": [0.5, 1.0, 1.5], "dir": dir.to_string_lossy(), "size": 160})).unwrap();
    let size = r["size"].as_str().unwrap_or_default().to_string();
    assert!(size.starts_with("160x"), "the stills' pixel size: {r}");
    let sheet = r["sheet"].as_str().unwrap_or_default();
    assert!(sheet.ends_with("-sheet.png") && std::path::Path::new(sheet).exists(), "the one contact sheet: {r}");
    // one still: its size, no sheet
    let one = s.execute("look", json!({"at": [0.5], "dir": dir.to_string_lossy()})).unwrap();
    assert!(one["size"].is_string() && one.get("sheet").is_none(), "{one}");
}

#[test]
fn version_save_tags_then_makes_the_next_version_with_one_tab() {
    let (mut s, name) = session();
    s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world"]})).unwrap();
    let r = s.execute("version", json!({"action": "save", "name": "Rough cut"})).unwrap();
    assert_eq!(r["label"], "v1", "{r}");
    let r = s.execute("version", json!({"action": "save", "name": "Tighter", "note": "less air"})).unwrap();
    let v2 = r["sequence"].as_u64().unwrap();
    assert_eq!(s.state.active_sequence.map(|i| i.0), Some(v2), "the new version is open");
    let list = s.execute("version", json!({})).unwrap();
    assert_eq!(list["versions"].as_array().unwrap().len(), 2, "{list}");
    assert!(list["versions"][1].as_str().unwrap().contains("less air"), "{list}");
    let c = s.execute("version", json!({"a": "v1", "b": "v2"})).unwrap();
    assert!(c["v1"]["seconds"].is_number(), "{c}");
}

/// The no-drift gate: every verb runs, the project saves, opens again through the editor's loader (`file.open`, as the
/// app's File > Open does), saves again, and the two files are the same.
#[test]
fn every_verb_round_trips_through_the_editor_loader_unchanged() {
    let dir = crate::media_test_util::tmp_dir("verbs-roundtrip");
    let movie = dir.join("take one.mov");
    crate::media_test_util::make_movie(&movie, assembly_media::DemoScene::Aurora, 320, 180, 24);
    let (mut s, name) = session();
    s.prefs.media.approved_import_folders.push(dir.to_string_lossy().into_owned());
    let first = dir.join("first.assembly");
    s.execute("file.saveAs", json!({"path": first.to_string_lossy()})).unwrap();
    let page = dir.join("card.html");
    std::fs::write(&page, "<html><body style=\"margin:0;background:transparent\"><div style=\"position:absolute;left:10%;top:40%;color:#fff;font:64px sans-serif\">Hello</div></body></html>").unwrap();
    let still_dir = dir.join("stills");
    let lines: Vec<(&str, Value)> = vec![
        ("add", json!({"files": [movie.to_string_lossy()]})),
        ("find", json!({"words": "goodbye"})),
        ("find", json!({"who": true})),
        ("cut", json!({"from": format!("@{name}"), "keep": ["hello world", {"from": "goodbye", "to": "now"}], "name": "Main"})),
        ("cut", json!({"remove": "quote:goodbye now"})),
        ("cut", json!({"shorter": 0.1})),
        ("captions", json!({"style": {"color": "#ffffff", "highlightColor": "#3FCF8E"}, "maxWords": 3})),
        ("sound", json!({"dialogue": "A1"})),
        ("page", json!({"file": page.to_string_lossy(), "at": 0.5, "for": 1})),
        ("look", json!({"what": "storyboard", "at": [0.5], "dir": still_dir.to_string_lossy(), "size": 160})),
        ("check", json!({})),
        ("check", json!({"fix": true})),
        ("version", json!({"action": "save", "name": "First"})),
        ("version", json!({"action": "option"})),
        ("notes", json!({"text": "round trip"})),
        ("why", json!({"join": 1})),
        ("cutout", json!({"item": format!("@{name}"), "at": 1})),
    ];
    let mut ran = Vec::new();
    for (id, p) in &lines {
        match s.execute(id, p.clone()) {
            Ok(_) => ran.push(*id),
            // a verb whose action another lane adds says so plainly; anything else is a failure
            // `why` / `cutout` answer from the material: this fixture has no analysed speech joins and maybe no subject
            // (their own tests cover them); a plain refusal from the material is fine, a parameter error is not
            Err(e) if matches!(*id, "why" | "cutout") => assert!(!e.to_string().contains("has no"), "{id} {p}: {e}"),
            Err(e) => assert!(e.to_string().contains("not in this build"), "{id} {p}: {e}"),
        }
    }
    for id in ["add", "find", "cut", "captions", "sound", "page", "look", "check", "version", "notes"] {
        assert!(ran.contains(&id), "{id} ran: {ran:?}");
    }
    s.execute("file.save", json!({})).unwrap();
    let saved = std::fs::read(&first).unwrap();
    let mut editor = Session::default();
    editor.execute("file.open", json!({"path": first.to_string_lossy()})).unwrap();
    // the same file name in another folder (Save As names the project after its file)
    std::fs::create_dir_all(dir.join("again")).unwrap();
    let second = dir.join("again").join("first.assembly");
    editor.execute("file.saveAs", json!({"path": second.to_string_lossy()})).unwrap();
    let again = std::fs::read(&second).unwrap();
    // each file names what sits beside it from its own folder (`project_paths`): compare them as read back
    let saved = crate::project_paths::from_disk(&saved, &first.to_string_lossy()).into_owned();
    let again = crate::project_paths::from_disk(&again, &second.to_string_lossy()).into_owned();
    let (a, b): (Value, Value) = (serde_json::from_slice(&saved).unwrap(), serde_json::from_slice(&again).unwrap());
    let mut d = Vec::new();
    diff_paths(&strip_volatile(a), &strip_volatile(b), String::new(), &mut d);
    assert!(d.is_empty(), "the editor reads and writes the verbs' project unchanged; differs at: {:?}", d.iter().take(12).collect::<Vec<_>>());
    std::fs::remove_dir_all(&dir).ok();
}

/// Fields a save rewrites on its own (when it was saved, where): everything else must match.
fn strip_volatile(mut v: Value) -> Value {
    if let Some(o) = v.as_object_mut() {
        for k in ["savedAt", "saved_at", "path", "modified"] {
            o.remove(k);
        }
    }
    v
}

/// Paths where two JSON values differ (with both values, cut short).
fn diff_paths(a: &Value, b: &Value, at: String, out: &mut Vec<String>) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for k in x.keys().chain(y.keys().filter(|k| !x.contains_key(*k))) {
                diff_paths(x.get(k).unwrap_or(&Value::Null), y.get(k).unwrap_or(&Value::Null), format!("{at}/{k}"), out);
            }
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            for (i, (p, q)) in x.iter().zip(y).enumerate() {
                diff_paths(p, q, format!("{at}[{i}]"), out);
            }
        }
        _ if a != b => {
            let cut = |v: &Value| v.to_string().chars().take(160).collect::<String>();
            out.push(format!("{at}: {} | {}", cut(a), cut(b)));
        }
        _ => {}
    }
}

/// The open sequence's caption texts, top track first.
fn caption_texts(s: &Session) -> Vec<String> {
    s.active_sequence().unwrap().caption_tracks.iter().flat_map(|t| t.captions.iter().map(|c| c.text.clone())).collect()
}

#[test]
fn caption_fixes_apply_now_and_to_captions_made_again_on_a_rebuilt_cut() {
    let (mut s, name) = session();
    s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world", {"from": "goodbye", "to": "now"}], "name": "Main"})).unwrap();
    s.execute("captions", json!({"maxWords": 3})).unwrap();
    let before: Vec<_> = s.active_sequence().unwrap().caption_tracks[0].captions.iter().map(|c| c.words.clone()).collect();
    let undo = s.history.undo.len();
    let r = s.execute("captions", json!({"fix": {"hello world": "Hullo World", "goodbye now": "bye-bye", "never said": "x"}})).unwrap();
    assert_eq!(r["fixed"]["hello world"].as_u64(), Some(1), "{r}");
    assert!(r["fixed"]["goodbye now"].as_u64() >= Some(1), "split over two captions or not: {r}");
    assert!(r.get("paramWarnings").is_none(), "{r}");
    assert_eq!(r["unmatched"], json!(["never said"]), "{r}");
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
    let texts = caption_texts(&s).join(" | ");
    assert!(texts.contains("Hullo World") && texts.contains("bye-bye") && !texts.contains("goodbye") && !texts.contains('x'), "{texts}");
    // the new words share the heard words' time; nothing else moves
    let c0 = &s.active_sequence().unwrap().caption_tracks[0].captions[0];
    let old = before.iter().find(|w| w.iter().any(|w| w.text.eq_ignore_ascii_case("hello"))).unwrap();
    assert_eq!((c0.words[0].start, c0.words[1].end), (old[0].start, old[1].end), "{:?}", c0.words);
    // a revision rebuilds the cut as a new sequence: its captions get the saved fixes without asking again
    s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world", {"from": "goodbye", "to": "now"}], "name": "Main v2"})).unwrap();
    let r = s.execute("captions", json!({"maxWords": 3})).unwrap();
    assert!(r["fixed"].as_u64() >= Some(2), "{r}");
    let texts = caption_texts(&s).join(" | ");
    assert!(texts.contains("Hullo World") && texts.contains("bye-bye"), "{texts}");
}

/// Side B (the default): `sound` sets levels only; loudness is the skill's line to ask for.
#[test]
fn sound_sets_levels_only_on_side_b() {
    crate::readout::test_side_c(false);
    let (mut s, _) = session();
    let r = s.execute("sound", json!({"dialogue": "A1"})).unwrap();
    assert!(r.get("defaults").is_none(), "{r}");
}

/// Side C (`ASSEMBLY_GUIDANCE=engine`) defaults: `sound` that sets levels brings the mix to -16 LUFS (online) unless
/// told otherwise, in one reply line; `loudness=` changes it, `off` leaves the mix as the levels set it.
#[test]
fn sound_brings_the_mix_to_online_loudness_by_default_and_says_so() {
    crate::readout::test_side_c(true);
    let (mut s, _) = session();
    let r = s.execute("sound", json!({"dialogue": "A1"})).unwrap();
    assert_eq!(r["defaults"], "loudness -16 LUFS (online) · loudness= to change", "{r}");
    if let Some(l) = r["mix"]["lufs"].as_f64() {
        assert!((l - -16.0).abs() <= 0.5, "{r}");
    }
    let r = s.execute("sound", json!({"dialogue": "A1", "loudness": -14})).unwrap();
    assert!(r.get("defaults").is_none(), "asked: no default line: {r}");
    let fader = s.active_sequence().unwrap().master_volume_db;
    let r = s.execute("sound", json!({"dialogue": "A1", "loudness": "off"})).unwrap();
    assert!(r.get("defaults").is_none() && s.active_sequence().unwrap().master_volume_db == fader, "{r}");
    // a report changes nothing
    let r = s.execute("sound", json!({})).unwrap();
    assert!(r.get("defaults").is_none() && r["mix"].get("faderDb").is_none(), "{r}");
}

/// V5 outline-first footage: `find outline item=@x` answers with one line per section (times, first and last words)
/// and how to read one section; `find from=m:ss` takes those times.
#[test]
fn find_outline_is_one_line_per_section_with_how_to_zoom() {
    crate::readout::test_side_c(true);
    let (mut s, name) = session();
    {
        let r = s.execute("find", json!({"outline": true, "item": format!("@{name}")})).unwrap();
        let lines: Vec<&str> = r["outline"].as_array().unwrap().iter().map(|l| l.as_str().unwrap()).collect();
        assert!(lines[0].contains("find from=m:ss to=m:ss item=@"), "{lines:?}");
        assert!(lines.len() >= 2 && lines[1].starts_with("0:01-0:06") && lines[1].contains("\"hello world um goodbye now\""), "{lines:?}");
        assert!(r.to_string().len() < 600, "short: {r}");
    }
    let r = s.execute("find", json!({"from": "0:05", "to": "0:07", "item": format!("@{name}")})).unwrap();
    assert!(r.to_string().contains("goodbye") && !r.to_string().contains("hello"), "{r}");
}

/// Bundle 1 (long speech): right after `add` (no cut with words yet) `find outline` outlines the sources, on both
/// sides; `on=@source` and the `m<id>` names `add` prints reach a source; `find from= to=` reads paragraphs without
/// each word's start time.
#[test]
fn find_outline_before_any_cut_outlines_the_sources_and_reads_carry_no_word_times() {
    for side_c in [false, true] {
        crate::readout::test_side_c(side_c);
        let (mut s, name) = session();
        let id = s.project.items.values().find(|i| i.name == name).unwrap().id.0;
        s.execute("file.newSequence", json!({"name": "Empty"})).unwrap();
        let r = s.execute("find", json!({"outline": true})).unwrap();
        assert!(r.to_string().contains("hello world"), "side C {side_c}: {r}");
        for on in [json!(format!("@{name}")), json!(format!("@m{id}")), json!(format!("m{id}")), json!(id)] {
            let r = s.execute("find", json!({"outline": true, "on": on})).unwrap();
            assert!(r.to_string().contains("hello world"), "side C {side_c}, on={on}: {r}");
        }
    }
    crate::readout::test_side_c(false);
    let (mut s, name) = session();
    let r = s.execute("find", json!({"from": 0, "to": 10, "item": format!("@{name}")})).unwrap();
    assert!(r.to_string().contains("goodbye") && r["p"][0].get("t").is_none(), "{r}");
    // the key offers `words=true`: a read with each word's [text, start, end], not a search for "true"
    let r = s.execute("find", json!({"from": 0, "to": 10, "item": format!("@{name}"), "words": true})).unwrap();
    assert!(r["p"][0]["words"].as_array().is_some_and(|w| !w.is_empty()), "{r}");
    s.execute("file.newSequence", json!({"name": "Empty"})).unwrap();
    let r = s.execute("find", json!({"from": 0, "to": 10})).unwrap();
    assert!(r.to_string().contains("goodbye"), "the one source, before any cut: {r}");
}

/// The sequences in the project.
fn sequence_ids(s: &Session) -> Vec<u64> {
    let mut v: Vec<u64> = s.project.sequences().map(|i| i.id.0).collect();
    v.sort();
    v
}

#[test]
fn the_same_cut_run_again_rebuilds_its_sequence_in_place_in_one_undo_step() {
    let (mut s, name) = session();
    let r = s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world", {"from": "goodbye", "to": "now"}], "name": "Main"})).unwrap();
    let main = r["sequence"].as_u64().unwrap();
    assert!(r.get("rebuilt").is_none(), "the first build makes the cut: {r}");
    // the first build is v1 of an edit named after the cut; its name stays (`@Main` keeps finding it)
    let it = s.project.item(assembly_project::ItemId(main)).unwrap();
    assert_eq!(it.name, "Main");
    let m = &it.metadata;
    assert_eq!((m["appa.edit"].as_str(), m["appa.version"].as_str(), m["appa.stage"].as_str()), ("Main", "1", "Rough cut"), "{m:?}");
    assert!(m.contains_key("appa.versionName"), "{m:?}");
    // a page's graphic made for the old cut: an engine-made item only this cut shows
    let spare = s
        .project
        .items
        .values()
        .filter(|i| i.as_media().is_some())
        .map(|i| i.id)
        .find(|id| s.project.sequences().filter_map(|q| q.as_sequence()).all(|q| q.all_tracks().all(|t| t.items.iter().all(|c| c.item != *id))));
    if let Some(g) = spare {
        s.execute("metadata.set", json!({"item": g.0, "fields": {"capture.dir": "/tmp/page x"}})).unwrap();
        s.execute("timeline.place", json!({"item": g.0, "track": "V2", "seconds": 0, "durationSeconds": 0.5, "audio": false})).unwrap();
        s.execute("metadata.set", json!({"item": main, "fields": {"assembly.page.layout": "{}", "assembly.pageLayout.clips": "{}"}})).unwrap();
    }
    let seqs = sequence_ids(&s);
    let undo = s.history.undo.len();
    let r = s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world"], "name": "Main"})).unwrap();
    assert_eq!(r["sequence"].as_u64(), Some(main), "same sequence: {r}");
    assert!(r["rebuilt"].is_string(), "{r}");
    assert_eq!(sequence_ids(&s), seqs, "no new sequence");
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
    assert_eq!(s.state.active_sequence.map(|i| i.0), Some(main));
    assert_eq!(s.state.open_sequences.iter().filter(|i| i.0 == main).count(), 1, "one tab");
    let q = s.project.sequence(assembly_project::ItemId(main)).unwrap();
    assert_eq!(q.video_tracks[0].items.len(), 1, "the new cut");
    let it = s.project.item(assembly_project::ItemId(main)).unwrap();
    assert_eq!((it.name.as_str(), it.metadata["appa.version"].as_str()), ("Main", "1"), "a fix: no new version");
    assert!(!it.metadata.contains_key("assembly.page.layout") && !it.metadata.contains_key("assembly.pageLayout.clips"), "page records go");
    if let Some(g) = spare {
        assert!(s.project.item(g).is_none(), "the old cut's engine-made graphic nothing shows any more is gone");
    }
    // undo brings the earlier cut back in the same sequence
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project.sequence(assembly_project::ItemId(main)).unwrap().video_tracks[0].items.len(), 2);
    assert_eq!(sequence_ids(&s), seqs);
    // another cut on purpose
    let r = s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world"], "name": "Main", "new": true})).unwrap();
    assert_ne!(r["sequence"].as_u64(), Some(main), "{r}");
    assert_eq!(sequence_ids(&s).len(), seqs.len() + 1);
}

#[test]
fn version_save_names_the_first_builds_v1_and_a_rebuild_fixes_the_open_version() {
    let (mut s, name) = session();
    let keep = json!(["hello world", {"from": "goodbye", "to": "now"}]);
    let main = s.execute("cut", json!({"from": format!("@{name}"), "keep": keep, "name": "Main"})).unwrap()["sequence"].as_u64().unwrap();
    let n = sequence_ids(&s).len();
    let r = s.execute("version", json!({"action": "save", "name": "First pass", "note": "all of it"})).unwrap();
    assert_eq!((r["label"].as_str(), r["sequence"].as_u64()), (Some("v1"), Some(main)), "named in place: {r}");
    assert_eq!(sequence_ids(&s).len(), n, "no copy");
    let m = &s.project.item(assembly_project::ItemId(main)).unwrap().metadata;
    assert_eq!((m["appa.versionName"].as_str(), m["appa.versionNote"].as_str()), ("First pass", "all of it"));
    // a milestone: the next version, open; the build run again fixes that one, not v1
    let v2 = s.execute("version", json!({"action": "save", "name": "Tighter"})).unwrap()["sequence"].as_u64().unwrap();
    let r = s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world"], "name": "Main"})).unwrap();
    assert_eq!(r["sequence"].as_u64(), Some(v2), "{r}");
    assert_eq!(s.project.sequence(assembly_project::ItemId(main)).unwrap().video_tracks[0].items.len(), 2, "v1 untouched");
    assert_eq!(s.project.sequence(assembly_project::ItemId(v2)).unwrap().video_tracks[0].items.len(), 1);
    assert_eq!(sequence_ids(&s).len(), n + 1);
}

/// Right first time (gym logs 12-05..12-08): the calls agents wrote first now land instead of failing once.
#[test]
fn first_tries_land_item_labels_on_sources_and_reads_with_no_cut_open() {
    let (mut s, name) = session();
    let item = s.project.items.values().find(|i| i.name == name).unwrap().id.0;
    // `m3` (the label replies print) names item 3; `on=` a source is that source
    let r = s.execute("find", json!({"from": 0.5, "to": 2.5, "item": format!("m{item}")})).unwrap();
    assert!(r.to_string().contains("hello"), "{r}");
    let r = s.execute("find", json!({"words": "outline", "on": format!("@m{item}")})).unwrap();
    assert!(r.to_string().contains("hello"), "{r}");
    // an `@name` a script left as text: the failure says it names nothing
    let e = s.execute("timeline.place", json!({"item": "@nothing.mp4"})).unwrap_err().to_string();
    assert!(e.contains("no item named `nothing.mp4`"), "{e}");
    // no cut open: a read of the words reads the only source with a transcript
    s.state.active_sequence = None;
    s.state.open_sequences.clear();
    let r = s.execute("find", json!({"from": 4.9, "to": 6.6})).unwrap();
    assert!(r.to_string().contains("goodbye") && !r.to_string().contains("hello"), "{r}");
    // an empty project says why a name finds nothing
    let e = Session::default().execute("find", json!({"from": 1, "item": "@talk.mp4"})).unwrap_err().to_string();
    assert!(e.contains("--project"), "{e}");
}

#[test]
fn keep_entries_name_their_source_any_way_and_a_quote_finds_its_own() {
    let (mut s, name) = session();
    let first = s.project.items.values().find(|i| i.name == name).unwrap().id;
    // a second source with its own words
    let other = s.project.items.values().filter(|i| i.id != first && i.as_media().is_some()).map(|i| i.id).next().unwrap();
    let w = |t: &str, a: f64, b: f64| json!({"word": t, "start": a, "end": b, "speaker": 0});
    s.execute("transcript.set", json!({"item": other.0, "transcript": {"words": [w("second", 0.5, 1.0), w("source", 1.1, 1.6)]}})).unwrap();
    // no item anywhere: each quote finds the source that says it
    let r = s.execute("cut", json!({"keep": ["hello world", "second source"], "name": "Q", "new": true})).unwrap();
    let items: Vec<u64> = r["ranges"].as_array().unwrap().iter().map(|x| x[0].as_u64().unwrap()).collect();
    assert_eq!(items, [first.0, other.0], "{r}");
    // `"item": "@name"` / `"m3"`, and from/to in seconds (numbers or text) are a range, not the whole clip
    let r = s.execute("cut", json!({"keep": [{"item": format!("@{name}"), "from": 1.0, "to": 2.0}, {"item": format!("m{}", other.0), "from": "0.5", "to": "1.6"}], "name": "S", "new": true})).unwrap();
    let ranges = r["ranges"].as_array().unwrap();
    assert_eq!((ranges[0][0].as_u64(), ranges[1][0].as_u64()), (Some(first.0), Some(other.0)), "{r}");
    assert!(r["duration"].as_f64().unwrap() < 3.5, "ranges, not whole clips: {r}");
    // a range with no source and several sources: which ones, as the entry should say it
    let e = s.execute("cut", json!({"keep": [[1.0, 2.0]], "name": "X", "new": true})).unwrap_err().to_string();
    assert!(e.contains(&format!("item=m{}", first.0)) && e.contains(&format!("item=m{}", other.0)), "{e}");
}

#[test]
fn a_sequence_param_opens_that_sequence_and_guessed_ids_point_at_the_real_command() {
    let (mut s, name) = session();
    let start = s.state.active_sequence.unwrap();
    let main = s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world"], "name": "Main"})).unwrap()["sequence"].as_u64().unwrap();
    s.execute("sequence.open", json!({"item": start.0})).unwrap();
    let r = s.execute("captions.list", json!({"sequence": main})).unwrap();
    assert_eq!(s.state.active_sequence.map(|i| i.0), Some(main));
    assert!(r.get("paramWarnings").is_none(), "{r}");
    let e = s.execute("sequence.create", json!({"name": "Ad"})).unwrap_err().to_string();
    assert!(e.contains("did you mean `file.newSequence`"), "{e}");
    let e = s.execute("timeline.tracks", json!({})).unwrap_err().to_string();
    assert!(e.contains("sequence.inspect"), "{e}");
}

/// Lookup misses answered in one go (revision lanes 12-10): a read-only verb runs the corrected call, a guessed rename
/// id points at `clip.rename`, and a ripple delete refused by a sync-locked track names `edit.clear`.
#[test]
fn read_only_verbs_run_the_corrected_call_and_misses_name_the_real_command() {
    let (mut s, _) = session();
    let undo = s.history.undo.len();
    // `why n=1` is `why join=1`: it runs (this fixture has no analysed joins, so it may answer that), never "has no"
    if let Err(e) = s.execute("why", json!({"n": 1})) {
        assert!(!e.to_string().contains("has no"), "{e}");
    }
    let r = s.execute("find", json!({"quote": "goodbye"})).unwrap();
    assert!(r.to_string().contains("goodbye"), "{r}");
    assert_eq!(s.history.undo.len(), undo, "reads change nothing");
    // a change verb still teaches first: nothing runs
    let e = s.execute("sound", json!({"dialoge": "A1"})).unwrap_err().to_string();
    assert!(e.contains("the call: sound dialogue=A1"), "{e}");
    // (sequence.rename / project.rename / project.renameItem run clip.rename: job_commands_tests)
    for id in ["timeline.rename", "sequence.setName"] {
        let e = s.execute(id, json!({"item": 1, "name": "Short 4"})).unwrap_err().to_string();
        assert!(e.contains("did you mean `clip.rename`"), "{id}: {e}");
    }
    // a clip over the talk on V2 (sync-locked): removing the talk clip and closing the gap would slide it out of sync
    let seq = s.active_sequence().unwrap();
    let talk = seq.video_tracks[0].items[0].clone();
    let secs = |t: assembly_time::Tick| t.0 as f64 / assembly_time::TICKS_PER_SECOND as f64;
    let (start, dur) = (secs(talk.start), secs(talk.duration));
    s.execute("timeline.place", json!({"item": talk.item.0, "track": "V2", "seconds": start, "durationSeconds": dur, "audio": false})).unwrap();
    let e = s.execute("edit.rippleDelete", json!({"clips": [talk.id.0]})).unwrap_err().to_string();
    assert!(e.contains("edit.clear"), "{e}");
}

/// A cut rebuilt as a new sequence under its edit's name (a build that starts with `file.newSequence`) counts on:
/// its first `version save` is v2 of that edit, not a second v1.
#[test]
fn version_save_on_a_rebuilt_sequence_counts_on_from_its_edit() {
    let (mut s, _) = session();
    let first = s.state.active_sequence.unwrap();
    let edit = s.project.item(first).unwrap().name.clone();
    let r = s.execute("version", json!({"action": "save", "name": "first build"})).unwrap();
    assert_eq!((r["version"].as_u64(), r["label"].as_str()), (Some(1), Some("v1")), "{r}");
    let again = s.execute("file.newSequence", json!({"name": edit})).unwrap()["sequence"].as_u64().unwrap();
    s.execute("sequence.open", json!({"item": again})).unwrap();
    let r = s.execute("version", json!({"action": "save", "name": "rebuilt"})).unwrap();
    assert_eq!((r["version"].as_u64(), r["label"].as_str(), r["sequence"].as_u64()), (Some(2), Some("v2"), Some(again)), "{r}");
    let list = s.execute("version", json!({})).unwrap();
    assert_eq!(list["versions"].as_array().map(Vec::len), Some(2), "{list}");
}

/// A transcript given with the footage (`take.json` in a `*transcripts*` folder beside it, or `take-transcript.json`
/// next to it) is used by `add` (also with `transcript=auto`, which then transcribes nothing), said in one line
/// (bundle-11).
#[test]
fn add_uses_the_transcripts_given_with_the_media() {
    let dir = crate::media_test_util::tmp_dir("verbs-sidecar");
    let (clips, txs) = (dir.join("clips"), dir.join("clips-transcripts"));
    std::fs::create_dir_all(&clips).unwrap();
    std::fs::create_dir_all(&txs).unwrap();
    crate::media_test_util::make_movie(&clips.join("take one.mov"), assembly_media::DemoScene::Aurora, 320, 180, 24);
    crate::media_test_util::make_movie(&clips.join("take two.mov"), assembly_media::DemoScene::Aurora, 320, 180, 24);
    let tok = |t: &str, a: f64, b: f64| json!({"text": t, "start": a, "end": b});
    let one = json!({"sentences": [{"text": "Hello there.", "start": 0.2, "end": 0.9, "tokens": [tok(" Hello", 0.2, 0.5), tok(" there.", 0.5, 0.9)]}]});
    std::fs::write(txs.join("take one.json"), one.to_string()).unwrap();
    std::fs::write(clips.join("take two-transcript.json"), one.to_string()).unwrap();
    // not a transcript: ignored
    std::fs::write(clips.join("notes.json"), "{\"a\":1}").unwrap();
    let mut s = Session::default();
    s.prefs.media.approved_import_folders.push(dir.to_string_lossy().into_owned());
    let r = s.execute("add", json!({"files": [clips.to_string_lossy()], "transcript": "auto"})).unwrap();
    let added = r["added"].to_string();
    assert!(added.contains("transcripts given with the media used (2 file(s)"), "{r}");
    assert!(!added.contains("transcribed"), "nothing left to transcribe: {r}");
    assert_eq!(s.project.transcripts.len(), 2, "{r}");
    assert!(s.project.transcripts.values().all(|t| t.words.len() == 2), "{r}");
    // a named transcript wins; nothing picked up
    let mut s = Session::default();
    s.prefs.media.approved_import_folders.push(dir.to_string_lossy().into_owned());
    let r = s
        .execute(
            "add",
            json!({"files": [clips.join("take one.mov").to_string_lossy()], "transcript": clips.join("take two-transcript.json").to_string_lossy()}),
        )
        .unwrap();
    assert!(!r["added"].to_string().contains("given with the media"), "{r}");
}

#[test]
fn a_page_until_a_quote_follows_the_cut() {
    // revision bench 12-10: pages placed at seconds were re-timed by hand after every re-cut (podcast, recipe)
    let (mut s, name) = session();
    s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world", {"from": "goodbye", "to": "now"}], "name": "Tight"})).unwrap();
    let p = json!({"file": "/x/p.html", "at": "quote:hello", "to": "quote:now:end"});
    let q = super::page_until(&mut s, &p).unwrap().unwrap();
    let long = q["for"].as_f64().unwrap();
    assert!(q.get("to").is_none(), "{q}");
    // the cut drops a line: the same build line now gives a shorter page
    s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world", {"from": "goodbye", "to": "now"}], "name": "Tight"})).unwrap();
    s.execute("cut", json!({"remove": "quote:goodbye"})).unwrap();
    let short = super::page_until(&mut s, &p).unwrap().unwrap()["for"].as_f64().unwrap();
    assert!(short < long - 0.3, "{long} -> {short}");
    // seconds stay seconds; words before the start say so
    assert!(super::page_until(&mut s, &json!({"file": "/x/p.html", "at": 1, "for": 3})).unwrap().is_none());
    let e = super::page_until(&mut s, &json!({"file": "/x/p.html", "at": "quote:now", "to": "quote:hello"})).unwrap_err().to_string();
    assert!(e.contains("not after the page's start"), "{e}");
}

#[test]
fn a_speed_asked_of_the_cut_names_the_command_that_does_it() {
    // NASA how-to bench: "speed up the slow parts" cost 4-6 hunting calls per run; `cut speed=4` listed keys and a
    // keep piece's `"speed":4` was dropped without a word
    let (mut s, name) = session();
    let e = s.execute("cut", json!({"speed": 4})).unwrap_err().to_string();
    assert!(e.contains("`speed` is its own command: `sequence.speed"), "{e}");
    let r = s.execute("cut", json!({"from": format!("@{name}"), "keep": [{"from": "hello", "to": "world", "speed": 4}], "name": "Fast"})).unwrap();
    let w = r["paramWarnings"].to_string();
    assert!(w.contains("keep[0] `speed` ignored") && w.contains("sequence.speed"), "{r}");
    // a plain cut says nothing
    let r = s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world"], "name": "Plain"})).unwrap();
    assert!(r.get("paramWarnings").is_none(), "{r}");
}

#[test]
fn footage_end_is_where_the_cut_ends() {
    let (mut s, name) = session();
    s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world"], "name": "Short"})).unwrap();
    let len = s.active_sequence().unwrap().duration().seconds();
    let end = super::footage_end(&s).unwrap();
    assert!((end - len).abs() < 0.002, "{end} vs {len}");
}

#[test]
fn look_out_writes_one_still_under_that_name() {
    let (mut s, _) = session();
    let dir = crate::media_test_util::tmp_dir("verbs-look-out");
    s.prefs.media.approved_import_folders.push(dir.to_string_lossy().into_owned());
    let f = dir.join("t001.0.png");
    s.execute("look", json!({"at": [1.0], "out": f.to_string_lossy()})).unwrap();
    assert!(f.exists(), "{f:?}");
    s.execute("look", json!({"at": [0.5, 1.5], "dir": dir.to_string_lossy(), "pattern": "t{s:05.1f}.png"})).unwrap();
    assert!(dir.join("t000.5.png").exists() && dir.join("t001.5.png").exists());
    let e = s.execute("look", json!({"at": [0.5, 1.5], "out": f.to_string_lossy()})).unwrap_err().to_string();
    assert!(e.contains("one still"), "{e}");
}

/// Where page clip `r["clips"][0]` sits on the open sequence (start, end) in seconds.
fn page_span(s: &Session, r: &Value) -> (f64, f64) {
    let id = assembly_project::ClipId(r["clips"][0].as_u64().unwrap_or(0));
    let q = s.active_sequence().unwrap();
    let items: Vec<_> = q.find_item(id).map(|(_, c)| c.item).into_iter().collect();
    let clips: Vec<_> = q.video_tracks.iter().flat_map(|t| &t.items).filter(|c| items.contains(&c.item)).collect();
    (clips.iter().map(|c| c.start.seconds()).fold(f64::MAX, f64::min), clips.iter().map(|c| c.end().seconds()).fold(0.0, f64::max))
}

#[test]
fn pages_placed_in_seconds_keep_their_words_through_a_recut_and_a_gap() {
    let dir = crate::media_test_util::tmp_dir("verbs-page-follow");
    let (mut s, name) = session();
    let src = format!("@{name}");
    s.execute("cut", json!({"from": src, "keep": [{"from": "goodbye", "to": "now"}], "name": "Main"})).unwrap();
    s.execute("file.saveAs", json!({"path": dir.join("p.assembly").to_string_lossy()})).unwrap();
    let html = "<html><body style=\"margin:0;background:transparent\"><div style=\"position:absolute;left:10%;top:40%;color:#fff;font:64px sans-serif\">Hi</div></body></html>";
    let (title, end) = (dir.join("title.html"), dir.join("end.html"));
    std::fs::write(&title, html).unwrap();
    std::fs::write(&end, html).unwrap();
    let e0 = crate::verbs::footage_end(&s).unwrap();
    // the title covers the cut's first word ("goodbye"), the end card starts where the footage ends
    let t_line = json!({"file": title.to_string_lossy(), "at": 0, "for": 0.4});
    let e_line = json!({"file": end.to_string_lossy(), "at": (e0 * 1000.0).round() / 1000.0, "for": 1});
    s.execute("page", t_line.clone()).unwrap();
    let r = s.execute("page", e_line.clone()).unwrap();
    assert!(r.get("moved").is_none(), "nothing to keep yet: {r}");
    // the build run again with "hello world" in front: the same page lines land on the same words / the new end
    s.execute("cut", json!({"from": src, "keep": ["hello world", {"from": "goodbye", "to": "now"}], "name": "Main"})).unwrap();
    let e1 = crate::verbs::footage_end(&s).unwrap();
    assert!(e1 > e0 + 0.5, "{e0} -> {e1}");
    let goodbye = crate::transcript::sequence_words(&s).iter().find(|w| w.text.starts_with("goodbye")).unwrap().start.seconds();
    let r = s.execute("page", t_line.clone()).unwrap();
    let (a, b) = page_span(&s, &r);
    assert!(a.abs() < 0.04, "a page at the cut's start stays there: {a}");
    assert!(b > goodbye && r["moved"].as_str().is_some_and(|m| m.contains("kept on its words")), "its end follows \"goodbye\" ({goodbye}): {b} {r}");
    let r = s.execute("page", e_line.clone()).unwrap();
    let (a, b) = page_span(&s, &r);
    assert!((a - e1).abs() < 0.05 && (b - e1 - 1.0).abs() < 0.05, "the end card follows the end ({e1}): {a}-{b} {r}");
    assert!(r.get("pastEnd").is_some(), "{r}");
    // seconds typed anew are placed as typed
    let r = s.execute("page", json!({"file": title.to_string_lossy(), "at": 0, "for": 0.5})).unwrap();
    assert!(r.get("moved").is_none() && (page_span(&s, &r).1 - 0.5).abs() < 0.04, "{r}");
    // room before (`cut gap=1 at=0`): the title starting at 0 stretches over it, the end card moves with the end
    let r_t = s.execute("page", t_line.clone()).unwrap();
    let before = page_span(&s, &r_t);
    s.execute("cut", json!({"gap": 1, "at": 0})).unwrap();
    let g = s.execute("edges.guard", json!({})).unwrap();
    assert!(g["edges"].as_str().is_some_and(|l| l.contains("pages moved with their words: title")), "{g}");
    let rec: Value = serde_json::from_str(&s.project.item(s.state.active_sequence.unwrap()).unwrap().metadata["assembly.pageTimes.title"]).unwrap();
    assert!(rec["at"].as_f64().unwrap().abs() < 0.04 && (rec["end"].as_f64().unwrap() - before.1 - 1.0).abs() < 0.05, "{rec} {before:?}");
    let g = s.execute("edges.guard", json!({})).unwrap();
    assert!(g.get("edges").is_none(), "placed once: {g}");
}

#[test]
fn page_times_and_end_forms_resolve_in_the_pages_own_seconds() {
    let (mut s, name) = session();
    s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world", {"from": "goodbye", "to": "now"}], "name": "Main"})).unwrap();
    let e = crate::verbs::footage_end(&s).unwrap();
    let t = crate::page_follow::times(&s, &json!({"PUSH": "end", "CARD": "end+3", "Q": "quote:goodbye now:end", "N": 2.5}), 1.0).unwrap();
    assert!((t["PUSH"].as_f64().unwrap() - (e - 1.0)).abs() < 0.002 && (t["CARD"].as_f64().unwrap() - (e + 2.0)).abs() < 0.002, "{t}");
    assert!(t["Q"].as_f64().unwrap() > 0.5 && t["N"] == json!(2.5), "{t}");
    assert!(crate::page_follow::times(&s, &json!({"X": "quote:never said here"}), 0.0).is_err());
    assert!(crate::page_follow::end_form(&s, "endcard").is_none() && crate::page_follow::end_form(&s, "end - 1").is_some());
}

/// `version open` opens exactly the version its label names once options share a number, takes bare words and the
/// version's name, and a label that is not on the list fails with the list.
#[test]
fn version_open_finds_the_listed_label_and_refuses_one_that_is_not_there() {
    let (mut s, name) = session();
    s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world"]})).unwrap();
    let v1 = s.execute("version", json!({"action": "save", "name": "One"})).unwrap()["sequence"].as_u64().unwrap();
    let b = s.execute("version", json!({"action": "option"})).unwrap()["sequence"].as_u64().unwrap();
    let v2 = s.execute("version", json!({"action": "save", "name": "Three"})).unwrap()["sequence"].as_u64().unwrap();
    let list = s.execute("version", json!({})).unwrap();
    assert_eq!(list["versions"].as_array().map(Vec::len), Some(3), "{list}");
    let err = s.execute("version", json!({"open": "v3"})).unwrap_err().to_string();
    assert!(err.contains("v1 A, v1 B, v2"), "{err}");
    assert_eq!(s.state.active_sequence.map(|i| i.0), Some(v2), "a miss opens nothing");
    for (label, want) in [("v1 B", b), ("v1b", b), ("v1 A", v1), ("V2", v2)] {
        let r = s.execute("version", json!({"open": label})).unwrap();
        assert_eq!((r["sequence"].as_u64(), s.state.active_sequence.map(|i| i.0)), (Some(want), Some(want)), "{label}: {r}");
    }
    // bare words: `version open v1 B`
    s.execute("version", json!({"action": ["open", "v1", "B"]})).unwrap();
    assert_eq!(s.state.active_sequence.map(|i| i.0), Some(b));
    s.execute("version", json!({"action": "open", "name": "Three"})).unwrap();
    assert_eq!(s.state.active_sequence.map(|i| i.0), Some(v2));
    assert!(s.execute("version", json!({"action": ["save", "Four"]})).is_err(), "a word nobody reads fails loudly");
    let c = s.execute("version", json!({"action": ["compare", "v1a", "v2"]})).unwrap();
    assert!(c["v1a"]["seconds"].is_number() && c["v2"]["seconds"].is_number(), "{c}");
}

/// Once v1 has options, plain "v1" still finds it: the version it was (option A), or the option picked as the main one.
/// `version option name=` names the option.
#[test]
fn a_plain_label_still_works_after_options_and_an_option_takes_its_name() {
    let (mut s, name) = session();
    s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world"]})).unwrap();
    let a = s.execute("version", json!({"action": "save", "name": "One"})).unwrap()["sequence"].as_u64().unwrap();
    let b = s.execute("version", json!({"action": "option", "name": "Robotics only"})).unwrap()["sequence"].as_u64().unwrap();
    let list = s.execute("version", json!({})).unwrap()["versions"].to_string();
    assert!(list.contains("v1 B Robotics only") && !list.contains("option B"), "{list}");
    let r = s.execute("version", json!({"action": ["open", "v1"]})).unwrap();
    assert_eq!((r["open"].as_str(), r["sequence"].as_u64()), (Some("v1 A"), Some(a)), "{r}");
    let c = s.execute("version", json!({"action": ["compare", "v1", "v1b"]})).unwrap();
    assert!(c["v1"]["seconds"].is_number() && c["v1b"]["seconds"].is_number(), "{c}");
    assert!(s.execute("version", json!({"open": "v2"})).is_err());
    // the picked option is what "v1" shows
    s.execute("version", json!({"open": "v1 B"})).unwrap();
    s.execute("editVersion.makeMain", json!({})).unwrap();
    s.execute("version", json!({"open": "v1 A"})).unwrap();
    let r = s.execute("version", json!({"open": "v1"})).unwrap();
    assert_eq!((r["open"].as_str(), r["sequence"].as_u64()), (Some("v1 B"), Some(b)), "{r}");
    // without a name: as before; one that is too long is refused
    s.execute("version", json!({"action": "option"})).unwrap();
    assert!(s.execute("version", json!({})).unwrap()["versions"].to_string().contains("(option C)"));
    assert!(s.execute("version", json!({"action": "option", "name": "x".repeat(500)})).is_err());
}

/// `cut clip= edge= by=`: a trim that would leave a few frames is refused, the clip stays as it was, and the reply
/// says the clip's new length.
#[test]
fn cut_edge_refuses_a_sliver_and_says_the_new_length() {
    let (mut s, name) = session();
    s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world", {"from": "goodbye", "to": "now"}], "name": "Talk"})).unwrap();
    let lens = |s: &Session| s.active_sequence().unwrap().audio_tracks[0].items.iter().map(|c| c.duration.seconds()).collect::<Vec<_>>();
    let before = lens(&s);
    let e = s.execute("cut", json!({"clip": "quote:goodbye now", "edge": "out", "by": -30})).unwrap_err().to_string();
    assert!(e.contains("less than 5 frames"), "{e}");
    let e = s.execute("cut", json!({"clip": "quote:goodbye now", "edge": "in", "by": before[1] - 0.05})).unwrap_err().to_string();
    assert!(e.contains("less than 5 frames"), "{e}");
    assert_eq!(lens(&s), before, "the clip is left as it was");
    let r = s.execute("cut", json!({"clip": "quote:goodbye now", "edge": "out", "by": -0.2})).unwrap();
    let after = lens(&s);
    assert!(after[1] < before[1], "{before:?} -> {after:?}");
    assert!(r["length"].as_str().is_some_and(|l| l.contains(&format!("{:.2} s (was {:.2} s)", after[1], before[1]))), "{r}");
}

#[test]
fn captions_refuse_numbers_out_of_range_with_the_range() {
    let (mut s, name) = session();
    s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world"]})).unwrap();
    for (p, want) in [
        (json!({"maxWords": 0}), "maxWords"),
        (json!({"maxWords": -2}), "maxWords"),
        (json!({"lines": 7}), "lines: 1-4"),
        (json!({"style": {"size": -10}}), "above 0"),
    ] {
        let e = s.execute("captions", p.clone()).unwrap_err().to_string();
        assert!(e.contains(want), "{p}: {e}");
    }
    assert!(s.execute("captions", json!({"maxWords": 3, "lines": 2})).is_ok());
}

/// A page whose script throws (or whose files are missing) says so in one line; a clean page says nothing.
#[test]
fn page_errors_is_one_line_and_silent_when_the_page_ran_clean() {
    let dir = std::env::temp_dir().join(format!("page-errors-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("nobrowser-stats.json"), r#"{"errors": []}"#).unwrap();
    assert_eq!(super::page_errors(&dir), None);
    std::fs::write(dir.join("nobrowser-stats.json"), r#"{"errors": ["TypeError: x is undefined", "TypeError: x is undefined"]}"#).unwrap();
    assert_eq!(super::page_errors(&dir).as_deref(), Some("2 errors; first: TypeError: x is undefined"));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Hunt 12-17: `check target=10` on a longer edit said nothing about the length (only `fix` reached the check).
#[test]
fn check_honours_target_and_the_other_review_params() {
    let (mut s, name) = session();
    s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world", {"from": "goodbye", "to": "now"}]})).unwrap();
    let r = s.execute("check", json!({"target": 0.1})).unwrap();
    assert!(r.to_string().contains("target 0s"), "{r}");
}

/// Hunt 12-17: removing the opening was refused with `"sentenceStart":false` as the fix, and the verb rejected it.
#[test]
fn cut_remove_takes_the_sentence_start_the_refusal_names() {
    let (mut s, name) = session();
    s.execute("cut", json!({"from": format!("@{name}"), "keep": ["hello world", {"from": "goodbye", "to": "now"}]})).unwrap();
    let r = s.execute("cut", json!({"remove": [[0.0, 0.3]], "sentenceStart": false}));
    assert!(r.as_ref().is_ok_and(|r| r["removed_s"].as_f64().is_some()), "{r:?}");
}

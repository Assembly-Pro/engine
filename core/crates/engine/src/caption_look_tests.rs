//! Caption look commands (spec 097 item 4): setLook, presets, applyPreset, createCaptions {preset}.

use serde_json::{Value, json};

use crate::Session;
use assembly_project::{CaptionStyle, Project, Transcript, Word};
use assembly_time::Tick;

/// "Hello um world." (Speaker 1), a pause, "Second speaker here." (Speaker 2) on the first A1 clip.
fn with_transcript() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let a = s.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let sec = |x: f64| a.source_in + Tick::from_seconds_f64(x);
    let mut t = Transcript { language: "en".into(), ..Default::default() };
    for (text, x, y, sp) in
        [("Hello", 0.2, 0.5, 0), ("um", 0.6, 0.9, 0), ("world.", 1.0, 1.4, 0), ("Second", 2.6, 3.0, 1), ("speaker", 3.0, 3.5, 1), ("here.", 3.5, 4.0, 1)]
    {
        let mut w = Word::new(text, sec(x), sec(y));
        w.speaker = Some(sp);
        t.words.push(w);
    }
    t.source = "fixed".into();
    s.execute("transcript.set", json!({"item": a.item.0, "transcript": t})).unwrap();
    s
}

fn look(s: &Session) -> CaptionStyle {
    s.active_sequence().unwrap().caption_tracks[0].style.clone()
}

fn round_trip(s: &mut Session, id: &str, p: Value) -> Value {
    let before: Project = (*s.project).clone();
    let r = s.execute(id, p.clone()).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
    let after: Project = (*s.project).clone();
    assert_ne!(before, after, "{id} changes the project");
    s.execute("edit.undo", json!({})).unwrap();
    assert!(*s.project == before, "{id}: undo restores the project exactly");
    s.execute("edit.redo", json!({})).unwrap();
    assert!(*s.project == after, "{id}: redo restores the edit exactly");
    r
}

#[test]
fn set_look_merges_resets_and_undoes() {
    let mut s = with_transcript();
    s.execute("transcript.createCaptions", json!({})).unwrap();
    let r = round_trip(
        &mut s,
        "captions.setLook",
        json!({"active": {"color": "#ffd400", "bg": {"color": "#000000", "radius": 0.5}}, "upcoming": {"opacity": 0.5}}),
    );
    assert_eq!(r, Value::Null);
    let l = look(&s);
    assert_eq!((l.active.color, l.upcoming.opacity), (Some([255, 212, 0, 255]), Some(0.5)));
    // deep merge: one nested field changes, the rest stays; camelCase works
    round_trip(&mut s, "captions.setLook", json!({"track": "C1", "active": {"scale": 1.2}, "letterSpacing": 0.05}));
    let l = look(&s);
    assert_eq!((l.active.color, l.active.scale, l.letter_spacing), (Some([255, 212, 0, 255]), Some(1.2), 0.05));
    // captions.list shows the compact look
    let list = s.execute("captions.list", json!({})).unwrap();
    assert_eq!(list["tracks"][0]["look"]["active"]["color"], json!("#ffd400"), "{}", list["tracks"][0]["look"]);
    // bad input changes nothing
    let before = (*s.project).clone();
    for bad in [json!({"activ": {}}), json!({"active": {"colour": "#fff"}}), json!({"case": "loud"}), json!({"track": "C9", "size": 70})] {
        assert!(s.execute("captions.setLook", bad.clone()).is_err(), "{bad}");
    }
    assert!(*s.project == before);
    round_trip(&mut s, "captions.setLook", json!({"reset": true}));
    assert_eq!(look(&s), CaptionStyle::default());
}

#[test]
fn set_style_names_a_key_it_ignores_and_the_command_to_use() {
    // combo-1 shorts rev4: `captions.setStyle position=top` answered null and the agent looked for why nothing moved
    let mut s = with_transcript();
    s.execute("transcript.createCaptions", json!({})).unwrap();
    assert_eq!(s.execute("captions.setStyle", json!({"size": 80})).unwrap(), Value::Null, "silent when fine");
    let r = s.execute("captions.setStyle", json!({"position": "top"})).unwrap();
    assert_eq!(r, json!({"paramWarnings": ["unknown param `position` ignored; it is its own command: captions.position"]}));
    // a near miss still gets its "did you mean"
    let r = s.execute("captions.setStyle", json!({"colr": "#ffffff"})).unwrap();
    assert!(r["paramWarnings"][0].as_str().unwrap().contains("did you mean `color`"), "{r}");
}

#[test]
fn presets_list_compactly_and_apply_with_variants() {
    let mut s = with_transcript();
    let r = s.execute("captions.presets", json!({})).unwrap();
    assert_eq!(r["fields"], json!(["id", "name", "tags", "variants"]));
    let rows = r["presets"].as_array().unwrap();
    assert!(rows.len() >= 8);
    assert!(rows.iter().any(|x| x[0] == "karaoke" && x[3] == json!(["green", "pink"])));
    let calm = s.execute("captions.presets", json!({"tag": "calm"})).unwrap();
    assert!(calm["presets"].as_array().unwrap().iter().all(|x| x[2].as_array().unwrap().contains(&json!("calm"))));
    println!("captions.presets: {} bytes", r.to_string().len());

    s.execute("transcript.createCaptions", json!({})).unwrap();
    s.execute("captions.setStyle", json!({})).unwrap();
    // reserved edges stay with the track when a preset is applied
    s.edit("reserve", |pr, st| {
        let q = pr.sequence_mut(st.active_sequence.unwrap()).unwrap();
        q.caption_tracks[0].style.reserve.right_px = 480.0;
        Ok(())
    })
    .unwrap();
    let r = round_trip(&mut s, "captions.applyPreset", json!({"preset": "pill-pop:yellow"}));
    assert_eq!(r, json!({"preset": "pill-pop:yellow"}));
    let l = look(&s);
    assert_eq!((l.font.as_str(), l.active.bg.map(|b| b.color), l.reserve.right_px), ("Montserrat", Some([255, 212, 0, 255]), 480.0));
    let r = s.execute("captions.applyPreset", json!({"preset": "karaoke", "variant": "pink"})).unwrap();
    assert_eq!(r["preset"], "karaoke:pink");
    assert!(s.execute("captions.applyPreset", json!({"preset": "karaoke:blue"})).is_err());
    assert!(s.execute("captions.applyPreset", json!({"preset": "nope"})).is_err());
    assert!(s.execute("captions.applyPreset", json!({})).is_err());
    // a hand-tuned preset is marked
    s.execute("captions.setLook", json!({"size": 70})).unwrap();
    assert_eq!(look(&s).preset, "karaoke:pink*");
}

#[test]
fn create_captions_with_a_preset_uses_its_look_and_page_rules() {
    let mut s = with_transcript();
    let r = s.execute("transcript.createCaptions", json!({"preset": "pill-pop"})).unwrap();
    // one line of at most 18 characters, at most 3 words: "Hello um world." | "Second speaker" | "here."
    assert_eq!((r["captions"].as_u64(), r["highlight"].as_bool()), (Some(3), Some(true)), "{r}");
    let t = &s.active_sequence().unwrap().caption_tracks[0];
    assert!(t.captions.iter().all(|c| c.words.len() <= 3 && !c.text.contains('\n')));
    let l = look(&s);
    assert_eq!((l.preset.as_str(), l.group.max_words), ("pill-pop", Some(3)));
    let r = s.execute("transcript.createCaptions", json!({"preset": "pill-pop", "maxWords": 1})).unwrap();
    assert_eq!(r["captions"].as_u64(), Some(6), "one word at a time");
    // highlight false turns every word state off; a colour goes to the look's active word
    s.execute("transcript.createCaptions", json!({"preset": "dim-karaoke", "highlight": false})).unwrap();
    assert!(!look(&s).lights_words());
    s.execute("transcript.createCaptions", json!({"preset": "pill-pop", "highlight": "#ff0000"})).unwrap();
    assert_eq!(look(&s).active.color, Some([255, 0, 0, 255]));
    assert!(s.execute("transcript.createCaptions", json!({"preset": "pill-pop:nope"})).is_err());
    // the older presets keep their exact data
    s.execute("transcript.createCaptions", json!({"preset": "social"})).unwrap();
    let l = look(&s);
    assert_eq!((l.uppercase, l.highlight, l.size), (true, Some([60, 255, 110, 255]), 84.0));
}

#[test]
fn set_look_animation_undoes_and_rejects_misplaced_kinds() {
    use assembly_project::{CaptionMotionKind, CaptionMotionUnit};
    let mut s = with_transcript();
    s.execute("transcript.createCaptions", json!({})).unwrap();
    round_trip(
        &mut s,
        "captions.setLook",
        json!({"animation": {"in": {"kind": "pop-in"}, "active": {"kind": "bounce", "amount": 1.5}, "key": {"kind": "slam"}, "out": {"kind": "fade-out", "unit": "caption"}}}),
    );
    let a = look(&s).animation;
    assert_eq!((a.enter.kind, a.active.kind, a.active.amount, a.key.kind), (CaptionMotionKind::PopIn, CaptionMotionKind::Bounce, 1.5, CaptionMotionKind::Slam));
    assert_eq!((a.exit.kind, a.exit.unit), (CaptionMotionKind::FadeOut, CaptionMotionUnit::Caption));
    // one slot changes, the others stay
    round_trip(&mut s, "captions.setLook", json!({"animation": {"in": {"kind": "type-on", "unit": "letter"}}}));
    let a = look(&s).animation;
    assert_eq!((a.enter.kind, a.enter.unit, a.key.kind), (CaptionMotionKind::TypeOn, CaptionMotionUnit::Letter, CaptionMotionKind::Slam));
    let list = s.execute("captions.list", json!({})).unwrap();
    assert_eq!(list["tracks"][0]["look"]["animation"]["in"], json!({"kind": "type-on", "unit": "letter"}));
    // a kind in the wrong slot, or an unknown kind, changes nothing
    let before = (*s.project).clone();
    for bad in
        [json!({"animation": {"in": {"kind": "slam"}}}), json!({"animation": {"active": {"kind": "fade-in"}}}), json!({"animation": {"key": {"kind": "spin"}}})]
    {
        assert!(s.execute("captions.setLook", bad.clone()).is_err(), "{bad}");
    }
    assert!(*s.project == before);
    // null clears a slot
    round_trip(&mut s, "captions.setLook", json!({"animation": {"key": null}}));
    assert_eq!(look(&s).animation.key.kind, CaptionMotionKind::None);
}

#[test]
fn forms_agents_type_work_and_a_rerun_with_nothing_to_change_is_not_a_failure() {
    // final test 12-14 (lane F3): `captions position="bottom"`, `style.set target=C1`, `sequence.open sequence=N` were
    // refused; a whole-script rerun failed on a `style.set` whose spot already held
    let mut s = with_transcript();
    let (w, h) = (s.active_sequence().unwrap().settings.width, s.active_sequence().unwrap().settings.height);
    assert!(w > h, "a landscape fixture");
    let r = s.execute("transcript.createCaptions", json!({"position": "bottom"})).unwrap();
    assert!(r["placed"]["y"].as_f64().is_some_and(|y| y > 0.8), "a fixed spot = captions.position at=bottom: {r}");
    let r = s.execute("style.set", json!({"target": "C1", "position": 0.86})).unwrap();
    assert_eq!(r["changed"].as_u64(), Some(1), "{r}");
    let r = s.execute("style.set", json!({"target": "C1", "position": 0.86})).unwrap();
    assert!(r["unchanged"].as_str().is_some_and(|x| x.contains("already sit there")), "{r}");
    // a "lower" spot inside the HD title-safe box (5% in from each edge) is not outside the safe zone
    let r = s.execute("captions.position", json!({"at": 0.91})).unwrap();
    assert_eq!(r["outside"].as_u64(), Some(0), "{r}");
    let seq = s.state.active_sequence.unwrap();
    s.execute("sequence.open", json!({"sequence": seq.0})).unwrap();
}

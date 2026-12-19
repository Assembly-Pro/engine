use serde_json::json;

use crate::Session;
use assembly_project::ClipId;
use assembly_time::{TICKS_PER_SECOND, Tick};

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

#[test]
fn captions_import_edit_export_and_burn_in() {
    let dir = std::env::temp_dir().join(format!("fc-cap-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let srt = dir.join("talk.srt");
    std::fs::write(
        &srt,
        "\u{feff}1\r\n00:00:00,500 --> 00:00:02,000\r\nHello there\r\n\r\n2\r\n00:00:02,500 --> 00:00:04,000\r\nSecond line\r\nwith two rows\r\n",
    )
    .unwrap();
    let mut s = demo();
    let r = s.execute("file.import", json!({"paths": [srt.to_string_lossy()]})).unwrap();
    assert_eq!(r["documents"][0]["captions"], 2, "{r}");
    let q = s.active_sequence().unwrap();
    let rate = q.settings.frame_rate;
    let tr = q.caption_tracks[0].clone();
    assert_eq!(tr.name, "talk");
    assert_eq!(tr.captions[0].start, rate.snap_nearest(Tick(TICKS_PER_SECOND / 2)), "snapped to frames");
    let first = tr.captions[0].id;
    let second = tr.captions[1].id;

    // edit text, split, merge, trim, move, add at playhead, delete — each one undoable
    s.execute("captions.setText", json!({"caption": first.0, "text": "Hi!", "speaker": "Ann"})).unwrap();
    let split_at = rate.tick_of(rate.frame_at(tr.captions[1].start) + 10);
    let r = s.execute("captions.split", json!({"caption": second.0, "time": split_at.0})).unwrap();
    let right = ClipId(r["captions"][0].as_u64().unwrap());
    assert_eq!(s.active_sequence().unwrap().caption_tracks[0].captions.len(), 3);
    s.execute("captions.merge", json!({"captions": [second.0, right.0]})).unwrap();
    assert_eq!(s.active_sequence().unwrap().caption_tracks[0].captions.len(), 2);
    s.execute("captions.trim", json!({"caption": second.0, "edge": "out", "deltaFrames": 12})).unwrap();
    s.execute("captions.move", json!({"captions": [second.0], "deltaFrames": 24})).unwrap();
    s.execute("playhead.set", json!({"seconds": 8.0})).unwrap();
    let r = s.execute("captions.add", json!({"text": "Added"})).unwrap();
    let added = ClipId(r["caption"].as_u64().unwrap());
    assert_eq!(s.state.caption_selection, vec![added]);
    s.execute("edit.clear", json!({})).unwrap();
    assert!(s.active_sequence().unwrap().find_caption(added).is_none(), "Clear deletes selected captions");
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.active_sequence().unwrap().find_caption(added).is_some());
    let list = s.execute("captions.list", json!({})).unwrap();
    assert_eq!(list["tracks"][0]["captions"][0]["text"], "Hi!");
    assert_eq!(list["tracks"][0]["captions"][0]["speaker"], "Ann");
    s.active_sequence().unwrap().check().unwrap();

    // export in all three formats and read back: same texts
    for ext in ["srt", "vtt", "scc"] {
        let path = dir.join(format!("out.{ext}")).to_string_lossy().to_string();
        let r = s.execute("captions.export", json!({"path": path})).unwrap();
        assert_eq!(r["captions"], 3, "{ext}: {r}");
        let back = assembly_captions::parse(&std::fs::read(&path).unwrap(), assembly_captions::Format::from_name(ext).unwrap()).unwrap();
        let texts: Vec<String> = back.cues.iter().map(|c| assembly_project::plain_text(&c.text)).collect();
        assert_eq!(texts.len(), 3, "{ext}");
        assert_eq!(texts[0], "Hi!", "{ext}");
    }

    // the program renders captions; hiding the track removes them
    s.execute("playhead.set", json!({"seconds": 1.0})).unwrap();
    let with = s.render_program(0.25).unwrap();
    s.execute("captions.hideAll", json!({})).unwrap();
    let without = s.render_program(0.25).unwrap();
    let diff = with.px.iter().zip(&without.px).filter(|(a, b)| (*a - *b).abs() > 0.05).count();
    assert!(diff > 200, "captions change the picture ({diff} samples)");
    let half = with.w * 4 * (with.h / 2);
    let top_diff = with.px[..half].iter().zip(&without.px[..half]).filter(|(a, b)| (*a - *b).abs() > 0.05).count();
    assert_eq!(top_diff, 0, "bottom-anchored captions stay in the lower half");
    s.execute("captions.showAll", json!({})).unwrap();
    let plan = assembly_render::plan::plan_frame(
        &s.project,
        s.state.active_sequence.unwrap(),
        s.playhead(),
        assembly_render::RenderOptions { scale: 0.25, captions: true, ..Default::default() },
        &s.media.provider(s.project.clone(), s.services.clone()),
    );
    let cpu = assembly_render::plan::execute_cpu(&plan);
    let pd = cpu.px.iter().zip(&with.px).filter(|(a, b)| (*a - *b).abs() > 0.02).count();
    assert!(pd < cpu.px.len() / 200, "the GPU plan matches the CPU render ({pd})");

    // save/open keeps caption tracks
    let proj = dir.join("cap.assembly").to_string_lossy().to_string();
    s.execute("file.saveAs", json!({"path": proj})).unwrap();
    let before = s.active_sequence().unwrap().caption_tracks.clone();
    s.execute("file.open", json!({"path": proj})).unwrap();
    assert_eq!(s.active_sequence().unwrap().caption_tracks, before);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn caption_track_follows_sync_locked_insert() {
    let mut s = demo();
    s.execute("captions.newTrack", json!({"format": "CEA-608"})).unwrap();
    s.execute("playhead.set", json!({"seconds": 4.0})).unwrap();
    s.execute("captions.add", json!({"text": "later"})).unwrap();
    let start = s.active_sequence().unwrap().caption_tracks[0].captions[0].start;
    let item = s.project.items.values().find(|i| i.as_media().is_some_and(|m| m.info.has_video())).unwrap().id;
    s.execute("source.open", json!({"item": item.0})).unwrap();
    s.execute("playhead.set", json!({"seconds": 0.0})).unwrap();
    s.execute("source.insert", json!({})).unwrap();
    let after = s.active_sequence().unwrap().caption_tracks[0].captions[0].start;
    assert!(after > start, "caption moved right with the insert");
    s.active_sequence().unwrap().check().unwrap();
}

#[test]
fn caption_commands_need_tracks_and_navigate() {
    let mut s = demo();
    assert!(s.execute("captions.split", json!({})).is_err(), "disabled without captions");
    for (sec, text) in [(1.0, "one"), (3.0, "two"), (6.0, "three")] {
        s.execute("playhead.set", json!({"seconds": sec})).unwrap();
        s.execute("captions.add", json!({"text": text, "durationSeconds": 1.0})).unwrap();
    }
    s.execute("playhead.set", json!({"seconds": 0.0})).unwrap();
    s.execute("captions.next", json!({})).unwrap();
    s.execute("captions.next", json!({})).unwrap();
    let id = s.state.caption_selection[0];
    assert_eq!(s.active_sequence().unwrap().find_caption(id).unwrap().1.text, "two");
    s.execute("captions.previous", json!({})).unwrap();
    let id = s.state.caption_selection[0];
    assert_eq!(s.active_sequence().unwrap().find_caption(id).unwrap().1.text, "one");
    s.execute("captions.setStyle", json!({"color": "#ffff00", "anchor": "top", "size": 40})).unwrap();
    let st = &s.active_sequence().unwrap().caption_tracks[0].style;
    assert_eq!(st.color, [255, 255, 0, 255]);
    assert!(s.execute("captions.setStyle", json!({"anchor": "sideways"})).is_err());
    s.execute("captions.setStyle", json!({"font": "Noto Serif", "shadow": 500, "shadowColor": "#ff000080", "outline": 3, "margin": 0.2})).unwrap();
    let st = &s.active_sequence().unwrap().caption_tracks[0].style;
    assert_eq!((st.font.as_str(), st.shadow, st.shadow_color, st.outline, st.margin), ("Noto Serif", 100.0, [255, 0, 0, 128], 3.0, 0.2));
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().caption_tracks[0].style.shadow, 0.0, "one undo step");
    s.execute("captions.setTimes", json!({"caption": id.0, "startSeconds": 0.5, "endSeconds": 2.5})).unwrap();
    assert!(s.execute("captions.setTimes", json!({"caption": id.0, "endSeconds": 3.5})).is_err(), "would overlap `two`");
    s.execute("captions.deleteTrack", json!({"track": "C1"})).unwrap();
    assert!(s.active_sequence().unwrap().caption_tracks.is_empty());
}

#[test]
fn set_caption_style_overrides_one_caption_and_toggles_markup() {
    let mut s = demo();
    assert!(s.execute("captions.setCaptionStyle", json!({"color": "#ff0000"})).is_err(), "disabled without captions");
    let a = s.execute("captions.add", json!({"text": "first", "seconds": 1.0, "durationSeconds": 1.0})).unwrap()["caption"].as_u64().unwrap();
    let b = s.execute("captions.add", json!({"text": "second", "seconds": 3.0, "durationSeconds": 1.0})).unwrap()["caption"].as_u64().unwrap();
    let cap = |s: &Session, id: u64| s.active_sequence().unwrap().find_caption(ClipId(id)).unwrap().1.clone();
    s.execute("captions.setCaptionStyle", json!({"caption": a, "color": "#ff0000", "anchor": "top", "size": 9999, "bold": true, "italic": true})).unwrap();
    let c = cap(&s, a);
    assert_eq!((c.style.color, c.style.size), (Some([255, 0, 0, 255]), Some(400.0)));
    assert_eq!(c.text, "<i><b>first</b></i>");
    assert!(cap(&s, b).style.is_empty(), "other captions keep the track style");
    let list = s.execute("captions.list", json!({})).unwrap();
    assert_eq!(list["tracks"][0]["captions"][0]["style"]["anchor"], "Top", "{list}");
    // null follows the track again; bold off removes only <b>
    s.execute("captions.setCaptionStyle", json!({"caption": a, "color": null, "bold": false})).unwrap();
    let c = cap(&s, a);
    assert_eq!((c.style.color, c.text.as_str()), (None, "<i>first</i>"));
    // one undo step per change; reset clears every override
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(cap(&s, a).text, "<i><b>first</b></i>");
    s.execute("captions.setCaptionStyle", json!({"caption": a, "reset": true})).unwrap();
    assert!(cap(&s, a).style.is_empty());
    // hostile params
    for bad in [json!({"caption": a, "anchor": "sideways"}), json!({"caption": a, "size": "big"}), json!({"caption": 999_999, "bold": true})] {
        assert!(s.execute("captions.setCaptionStyle", bad.clone()).is_err(), "{bad}");
    }
    // the burn-in draws the override (red on top) only for that caption
    s.execute("captions.setCaptionStyle", json!({"caption": a, "color": "#ff0000", "anchor": "top"})).unwrap();
    let seq = s.active_sequence().unwrap();
    let at = |sec: f64| assembly_captions::burn::sequence_overlays(seq, Tick::from_seconds_f64(sec), 1920, 1080);
    assert!(at(1.5)[0].y < 300 && at(3.5)[0].y > 700);
}

#[test]
fn insert_caption_before_and_after_fills_the_gap() {
    let mut s = demo();
    let a = s.execute("captions.add", json!({"text": "a", "seconds": 2.0, "durationSeconds": 1.0})).unwrap()["caption"].as_u64().unwrap();
    let b = s.execute("captions.add", json!({"text": "b", "seconds": 4.0, "durationSeconds": 1.0})).unwrap()["caption"].as_u64().unwrap();
    let times = |s: &Session| -> Vec<(f64, f64, String)> {
        s.active_sequence().unwrap().caption_tracks[0].captions.iter().map(|c| (c.start.seconds(), c.end().seconds(), c.text.clone())).collect()
    };
    // before `a`: 3 s wanted, only 2 s to the sequence start
    let n = s.execute("captions.insert", json!({"caption": a, "where": "before"})).unwrap()["caption"].as_u64().unwrap();
    assert_eq!(s.state.caption_selection, vec![ClipId(n)]);
    // after `a`: the 1 s gap to `b`
    s.execute("captions.insert", json!({"caption": a, "where": "after", "text": "mid"})).unwrap();
    let t = times(&s);
    assert_eq!(t.len(), 4, "{t:?}");
    // (times are frame-snapped)
    assert!(t[0].0 == 0.0 && t[0].1 == t[1].0, "fills back to the start: {t:?}");
    assert!(t[2].0 == t[1].1 && t[2].1 == t[3].0 && t[2].2 == "mid", "fills the gap: {t:?}");
    // no room left between them; hostile params
    assert!(s.execute("captions.insert", json!({"caption": a, "where": "after"})).is_err());
    assert!(s.execute("captions.insert", json!({"caption": b, "where": "sideways"})).is_err());
    assert!(s.execute("captions.insert", json!({"caption": 999_999})).is_err());
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(times(&s).len(), 3, "one undo step");
    s.active_sequence().unwrap().check().unwrap();
}

#[test]
fn replace_text_skips_tags_and_ignores_case() {
    use crate::captions::replace_text;
    assert_eq!(replace_text("Hello hello HELLO", "hello", "bye"), ("bye bye bye".to_string(), 3));
    assert_eq!(replace_text("<b>bob</b> b", "b", "x"), ("<b>xox</b> x".to_string(), 3), "tags untouched");
    assert_eq!(replace_text("Ünïcode ünï", "ÜNÏ", "u"), ("ucode u".to_string(), 2));
    assert_eq!(replace_text("a < b", "b", "c"), ("a < c".to_string(), 1), "a lone < is text");
    assert_eq!(replace_text("abc", "", "x"), ("abc".to_string(), 0));
}

#[test]
fn replace_and_replace_all_caption_text() {
    let mut s = demo();
    assert!(s.execute("captions.replace", json!({"find": "a", "with": "b"})).is_err(), "disabled without captions");
    let a = s.execute("captions.add", json!({"text": "the cat sat", "seconds": 1.0, "durationSeconds": 1.0})).unwrap()["caption"].as_u64().unwrap();
    let b = s.execute("captions.add", json!({"text": "The <b>cat</b> ran", "seconds": 3.0, "durationSeconds": 1.0})).unwrap()["caption"].as_u64().unwrap();
    let text = |s: &Session, id: u64| s.active_sequence().unwrap().find_caption(ClipId(id)).unwrap().1.text.clone();
    // Replace: one caption
    let r = s.execute("captions.replace", json!({"find": "CAT", "with": "dog", "caption": a})).unwrap();
    assert_eq!(r["replaced"], 1);
    assert_eq!((text(&s, a).as_str(), text(&s, b).as_str()), ("the dog sat", "The <b>cat</b> ran"));
    // Replace All: the whole track, one undo step
    let r = s.execute("captions.replace", json!({"find": "the", "with": "a"})).unwrap();
    assert_eq!(r["replaced"], 2);
    assert_eq!((text(&s, a).as_str(), text(&s, b).as_str()), ("a dog sat", "a <b>cat</b> ran"));
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!((text(&s, a).as_str(), text(&s, b).as_str()), ("the dog sat", "The <b>cat</b> ran"));
    // no match: no undo step
    let undo = s.history.undo.len();
    assert_eq!(s.execute("captions.replace", json!({"find": "zebra", "with": "x"})).unwrap()["replaced"], 0);
    assert_eq!(s.history.undo.len(), undo);
    // hostile params
    for bad in [
        json!({"find": "", "with": "x"}),
        json!({"find": "a"}),
        json!({"find": "a", "with": "b", "caption": 999_999}),
        json!({"find": "a", "with": "b", "track": "C9"}),
    ] {
        assert!(s.execute("captions.replace", bad.clone()).is_err(), "{bad}");
    }
}

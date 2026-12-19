use std::sync::{Arc, Mutex};

use assembly_media::DemoScene;
use serde_json::json;

use super::*;
use crate::media_test_util::{make_movie, session_with, tmp_dir};

/// A 12-frame clip on V1 tagged as v1 of edit "Goat", plus `n` processed files as the helper leaves them.
fn fixture(tool: &str, n: usize, frames: i64) -> (Session, ClipId, PendingEnhance) {
    let dir = tmp_dir("enhance");
    let movie = dir.join("clip.mov");
    make_movie(&movie, DemoScene::Aurora, 64, 36, 12);
    let (mut s, _, seq) = session_with(&[&movie]);
    s.execute("metadata.set", json!({"item": seq.0, "fields": {"appa.edit": "Goat", "appa.version": "1"}})).unwrap();
    s.state.open_sequences = vec![seq];
    let clip = s.active_sequence().unwrap().video_tracks[0].items[0].id;
    let outputs = (0..n)
        .map(|i| {
            let f = dir.join(format!("out{i}.mov"));
            make_movie(&f, DemoScene::Aurora, 64, 36, frames);
            let letter = if n > 1 { ["A", "B"][i].to_string() } else { String::new() };
            (format!("local.p{i}"), format!("Smoothed {i}"), format!("note {i}"), letter, f)
        })
        .collect();
    let pj = PendingEnhance { job: 1, seq, clip, tool: tool.into(), label: "Smooth voice".into(), outputs, result: Arc::new(Mutex::new(None)) };
    (s, clip, pj)
}

#[test]
fn the_built_in_menu_has_free_byo_and_paid_tools_and_every_card_is_demo() {
    let m: Value = serde_json::from_str(BUILT_IN).unwrap();
    let tools = m["tools"].as_array().unwrap();
    let kinds: Vec<&str> = tools.iter().filter_map(|t| t["kind"].as_str()).collect();
    for k in ["free", "byo", "paid"] {
        assert!(kinds.contains(&k), "{k}");
    }
    for t in tools {
        let kind = t["kind"].as_str().unwrap();
        if kind != "free" {
            let text = card_text(t);
            assert!(text.starts_with("Your laptop: ") && text.contains("Send to Assembly Pro: ") && text.ends_with(" credits"), "{text}");
            assert_eq!(t["card"]["demo"], json!(true), "{}", t["tool"]);
        } else {
            assert!(!t["providers"].as_array().unwrap().is_empty(), "{} has a local provider", t["tool"]);
        }
    }
    // Demucs weights are not bundle-clean: isolate voice is bring-your-own, never a bundled free tool
    assert_eq!(find_tool(&m, "voice-isolate").unwrap()["kind"], "byo");
    let vc = find_tool(&m, "voice-clean").unwrap();
    let letters: Vec<&str> = vc["providers"].as_array().unwrap().iter().filter_map(|p| p["option"].as_str()).collect();
    assert_eq!(letters, ["A", "B"]);
    // every Clip > Enhance menu item names a tool on the menu
    for c in commands().iter().filter(|c| c.menu == ["Clip", "Enhance"]) {
        assert!(c.id.starts_with("enhance."), "{}", c.id);
    }
    // every tool says in one line what it does (the Enhance tab's second line)
    for t in tools {
        assert!(t["what"].as_str().is_some_and(|w| !w.is_empty()), "{} has a what line", t["tool"]);
    }
}

#[test]
fn clip_enhance_is_in_the_menu_bar_with_one_item_per_tool() {
    // back with the Enhance tab (2026-11-30): Clip > Enhance lists the per-tool commands; the reads stay off menus
    let in_menu: Vec<&str> = commands().iter().filter(|c| c.menu == ["Clip", "Enhance"]).map(|c| c.id).collect();
    assert_eq!(in_menu.len(), 11, "{in_menu:?}");
    for id in ["enhance.smoothVoice", "enhance.evenLoudness", "enhance.stabilize", "enhance.eyeContact"] {
        assert!(in_menu.contains(&id), "{id}");
    }
    assert!(!in_menu.contains(&"enhance.tools") && !in_menu.contains(&"enhance.run"));
    for c in commands().iter().filter(|c| !c.menu.is_empty()) {
        assert_eq!(c.menu, ["Clip", "Enhance"], "{}", c.id);
    }
}

#[test]
fn a_paid_tool_shows_the_demo_card_and_changes_nothing() {
    let (mut s, _, _) = fixture("upscale", 0, 12);
    let undo = s.history.undo.len();
    let r = s.execute("enhance.run", json!({"tool": "eye-contact"})).unwrap();
    assert_eq!(r["status"], "needs-credits");
    assert_eq!(r["demo"], json!(true));
    assert!(r["card"]["text"].as_str().unwrap().contains("credits"));
    let r = s.execute("enhance.eyeContact", json!({})).unwrap();
    assert_eq!(r["status"], "needs-credits", "the menu item is the same command");
    assert_eq!(s.history.undo.len(), undo, "nothing changed");
    assert!(s.jobs.is_empty(), "no job");
    assert!(s.execute("enhance.run", json!({"tool": "no-such-tool"})).is_err());
    assert!(s.execute("enhance.run", json!({})).is_err());
}

#[test]
fn one_provider_makes_the_next_version_with_the_processed_media_in_one_undo() {
    let (mut s, clip, pj) = fixture("loudness-normalize", 1, 12);
    let old_item = s.active_sequence().unwrap().find_item(clip).unwrap().1.item;
    let undo = s.history.undo.len();
    let r = apply(&mut s, &pj).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "one Undo step");
    let v = &r["versions"][0];
    let seq = ItemId(v["sequence"].as_u64().unwrap());
    let meta = &s.project.item(seq).unwrap().metadata;
    assert_eq!(meta["appa.edit"], "Goat");
    assert_eq!((meta["appa.version"].as_str(), meta["appa.versionParent"].as_str()), ("2", "1"));
    assert_eq!(meta["appa.versionName"], "Smoothed 0");
    assert_eq!(meta["appa.versionNote"], "note 0");
    assert_eq!(meta["appa.enhanceTool"], "loudness-normalize");
    assert!(!meta.contains_key("appa.option"), "one provider = no option letter");
    // the copy plays the processed file; the original version still plays the footage
    let new_item = s.project.sequence(seq).unwrap().find_item(clip).unwrap().1.item;
    assert_ne!(new_item, old_item);
    assert_eq!(s.project.sequence(pj.seq).unwrap().find_item(clip).unwrap().1.item, old_item);
    // one tab per edit, showing the newest
    assert_eq!(s.state.open_sequences, vec![seq]);
    assert_eq!(s.state.active_sequence, Some(seq));
    assert_eq!(r["intermediate"], json!(true));
    s.undo();
    assert!(s.project.item(seq).is_none(), "Undo removes the version");
}

#[test]
fn two_providers_make_options_a_and_b_of_one_version() {
    let (mut s, clip, pj) = fixture("voice-clean", 2, 12);
    let r = apply(&mut s, &pj).unwrap();
    let vs = r["versions"].as_array().unwrap();
    assert_eq!(vs.len(), 2);
    let metas: Vec<_> = vs.iter().map(|v| s.project.item(ItemId(v["sequence"].as_u64().unwrap())).unwrap().metadata.clone()).collect();
    assert_eq!(metas[0]["appa.option"], "A");
    assert_eq!(metas[1]["appa.option"], "B");
    assert_eq!(metas[0]["appa.versionParent"], "1");
    assert_eq!(metas[1]["appa.versionParent"], "1", "same parent");
    assert_ne!(metas[0]["appa.version"], metas[1]["appa.version"], "own numbers");
    assert_eq!(vs[0]["label"], "v2 A");
    assert_eq!(vs[1]["label"], "v2 B");
    let a = s.project.sequence(ItemId(vs[0]["sequence"].as_u64().unwrap())).unwrap().find_item(clip).unwrap().1.item;
    let b = s.project.sequence(ItemId(vs[1]["sequence"].as_u64().unwrap())).unwrap().find_item(clip).unwrap().1.item;
    assert_ne!(a, b, "each option plays its own file");
    assert_eq!(s.state.open_sequences.len(), 1, "one tab for the edit");
}

#[test]
fn slow_motion_goes_on_a_new_track_at_its_full_length() {
    let (mut s, clip, pj) = fixture(SLOW_MO, 1, 24);
    let r = apply(&mut s, &pj).unwrap();
    let seq = ItemId(r["versions"][0]["sequence"].as_u64().unwrap());
    let q = s.project.sequence(seq).unwrap();
    assert_eq!(q.video_tracks.len(), 2);
    assert_eq!(q.video_tracks[1].name, "Slow motion");
    let slow = &q.video_tracks[1].items[0];
    let orig = q.find_item(clip).unwrap().1;
    assert_eq!(slow.start, orig.start);
    assert!(slow.duration > orig.duration, "the slowed clip is longer than the clip");
}

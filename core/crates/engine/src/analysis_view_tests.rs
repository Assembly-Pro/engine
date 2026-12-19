use std::sync::{Arc, Mutex};

use assembly_media::DemoScene;
use serde_json::json;

use super::*;
use crate::media_test_util::{make_movie, session_with, tmp_dir};

fn marker(id: u64, secs: f64, name: &str, comment: &str, color: Label) -> Marker {
    Marker {
        id: MarkerId(id),
        start: Tick::from_seconds_f64(secs),
        duration: Tick::ZERO,
        name: name.into(),
        comment: comment.into(),
        kind: MarkerKind::Comment,
        color,
    }
}

/// A 4 s clip on V1 with: tour-style sequence markers (Speech, Shot cut, Scene caption), one user marker, and a
/// helper-made Laugh clip marker on the media (media time 1 s).
fn fixture() -> (Session, ItemId, ItemId, PathBuf) {
    let dir = tmp_dir("analysis-view");
    let movie = dir.join("clip.mov");
    make_movie(&movie, DemoScene::Aurora, 64, 36, 96);
    let (mut s, items, seq) = session_with(&[&movie]);
    let media = items[0];
    s.edit("fixture", |p, _| {
        let q = p.sequence_mut(seq).ok_or(EngineError::NoSequence)?;
        q.markers.push(marker(9001, 0.5, "Speech", "Speech activity · Silero VAD v5 (local.silero-vad, MIT, 2 MB). FREE IS GREAT.", Label::Forest));
        q.markers.push(marker(9002, 2.0, "Shot cut?", "Shot cut · TransNetV2 (local.transnetv2, MIT, 30 MB + PyTorch).", Label::Teal));
        q.markers.push(marker(
            9003,
            3.0,
            "Scene: a goat on a hill",
            "A goat stands on a grassy hill · Scene caption by Qwen3-VL 8B 4-bit (local.mlx-vlm, Apache-2.0)",
            Label::Mango,
        ));
        q.markers.push(marker(9004, 1.5, "Music cue", "my own note", Label::Green));
        if let Some(ItemKind::Media(m)) = p.items.get_mut(&media).map(|i| &mut i.kind) {
            m.markers.push(marker(9005, 1.0, "Laugh", "laughter 0.90 (laughter/local-yamnet)", Label::Yellow));
        }
        Ok(())
    })
    .unwrap();
    (s, seq, media, dir)
}

#[test]
fn markers_are_grouped_by_the_tool_that_made_them_and_the_users_own_stay_out() {
    assert_eq!(classify("Laugh", "laughter 0.90 (laughter/local-yamnet)"), Some("laughs"));
    assert_eq!(classify("Silence", "Silence < -50 dB · loudness meter (local.loudness, pyloudnorm)"), Some("silence"));
    assert_eq!(classify("Text: EL GUAPO", "On-screen text \"EL GUAPO\" · Apple Vision OCR accurate (local.apple-vision, built in)"), Some("text"));
    assert_eq!(classify("Shot cut", "cut 0.70"), Some("shotCuts"));
    assert_eq!(classify("Speaker: left", "active_speaker 0.80 (speaker/local-audio-mouth)"), Some("speakers"));
    assert_eq!(classify("Inside, small room", "Sound event Inside · YAMNet (local.yamnet, Apache-2.0, 16 MB)"), Some("other"));
    assert_eq!(classify("Music cue", "my own note"), None);
    assert_eq!(classify("Laugh", ""), None);
    assert_eq!(provider_of("Shot cut · TransNetV2 (local.transnetv2, MIT)"), Some(("local.transnetv2".into(), "TransNetV2".into())));
    assert_eq!(provider_of("laughter 0.90 (laughter/local-yamnet)"), Some(("local.yamnet".into(), "local.yamnet".into())));
    assert_eq!(provider_of("no provider here"), None);

    let (s, _, _, _) = fixture();
    let v = list(&s, 50).unwrap();
    let ids: Vec<&str> = v["groups"].as_array().unwrap().iter().filter_map(|g| g["id"].as_str()).collect();
    // the 8 core types always, the extra ones only when there are some
    for g in ["laughs", "applause", "music", "silence", "shotCuts", "speakers", "text", "scenes", "speech"] {
        assert!(ids.contains(&g), "{g} in {ids:?}");
    }
    assert!(!ids.contains(&"faces") && !ids.contains(&"transcript"), "{ids:?}");
    assert_eq!(v["total"], 4, "{v}");
    let g = |id: &str| v["groups"].as_array().unwrap().iter().find(|g| g["id"] == id).unwrap().clone();
    assert_eq!(g("laughs")["count"], 1);
    // the clip marker shows at its timeline time (clip at 0, media 1 s)
    assert_eq!(g("laughs")["rows"][0]["seconds"], 1.0);
    assert_eq!(g("laughs")["rows"][0]["provider"], "local.yamnet");
    assert_eq!(g("shotCuts")["rows"][0]["providerName"], "TransNetV2");
    assert_eq!(g("scenes")["rows"][0]["provider"], "local.mlx-vlm");
    assert_eq!(g("music")["count"], 0, "the user's own 'Music cue' marker is not analysis");
}

#[test]
fn hiding_a_group_hides_its_markers_on_the_timeline_and_deletes_nothing() {
    let (mut s, seq, _, _) = fixture();
    let before = s.project.clone();
    let r = s.execute("analysis.show", json!({"group": "shotCuts", "visible": false})).unwrap();
    assert_eq!(r["hidden"], json!(["shotCuts"]));
    let q = s.project.sequence(seq).unwrap();
    let cut = q.markers.iter().find(|m| m.id == MarkerId(9002)).unwrap();
    let speech = q.markers.iter().find(|m| m.id == MarkerId(9001)).unwrap();
    assert!(hidden(&s, cut) && !hidden(&s, speech));
    assert_eq!(*s.project, *before, "the project is unchanged");
    assert_eq!(list(&s, 50).unwrap()["groups"].as_array().unwrap().iter().find(|g| g["id"] == "shotCuts").unwrap()["hidden"], true);
    // toggle back
    s.execute("analysis.show", json!({"group": "Shot cuts"})).unwrap();
    assert!(s.state.hidden_analysis_groups.is_empty());
    assert!(s.execute("analysis.show", json!({"group": "nope"})).is_err());
}

#[test]
fn find_matches_marker_text_and_captions_with_every_word() {
    let (mut s, _, _, _) = fixture();
    s.execute("captions.newTrack", json!({})).unwrap();
    s.execute("captions.add", json!({"text": "Real simple soup with arbol chiles.", "durationSeconds": 1.0})).unwrap();
    let r = find(&s, "goat hill", 100).unwrap();
    assert_eq!(r["hits"].as_array().unwrap().len(), 1, "{r}");
    assert_eq!(r["hits"][0]["source"], "marker");
    assert_eq!(r["hits"][0]["seconds"], 3.0);
    let r = find(&s, "the arbol chiles", 100).unwrap();
    assert_eq!(r["hits"][0]["source"], "captions", "{r}");
    assert_eq!(find(&s, "goat chiles", 100).unwrap()["total"], 0, "every word must match");
    assert_eq!(find(&s, "the", 100).unwrap()["total"], 0, "stop words alone find nothing");
}

#[test]
fn scene_tags_intersect_like_scenes_find() {
    let tags = r#"{"clip":"c","start":0,"end":20,"kind":"scene_tag","label":"robotic arm","source":"scenes/local-caption-words"}
{"clip":"c","start":10,"end":30,"kind":"scene_tag","label":"monitor","source":"scenes/local-caption-words"}"#;
    let work = tmp_dir("analysis-tags");
    std::fs::create_dir_all(work.join("tags/scenes")).unwrap();
    std::fs::write(work.join("tags/scenes/c.jsonl"), tags).unwrap();
    // clip shows media 5..25 s at timeline 100 s
    let u = Used { media: ItemId(1), path: PathBuf::from("/x/c.mov"), stem: "c".into(), a: 5.0, b: 25.0, start: 100.0, speed: 1.0 };
    let mut hits = Vec::new();
    tag_hits(&work, &u, &words("robot monitors"), &mut hits);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].1["seconds"], 105.0);
    assert!(hits[0].1["label"].as_str().unwrap().contains("monitor"));
    let mut none = Vec::new();
    tag_hits(&work, &u, &words("robot cigarette"), &mut none);
    assert!(none.is_empty());
}

#[test]
fn a_run_adds_what_it_found_as_clip_markers_in_one_undo_and_skips_repeats() {
    let (mut s, _, media, _) = fixture();
    let work = tmp_dir("analysis-run");
    std::fs::create_dir_all(work.join("tags/laughter")).unwrap();
    // inside the clip: a laugh at 1.0 (already a marker), applause at 2.5; outside (media 9 s): skipped
    std::fs::write(
        work.join("tags/laughter/clip.jsonl"),
        r#"{"clip":"clip","start":1.0,"end":1.8,"kind":"laughter","label":"laugh","confidence":0.9,"source":"laughter/local-yamnet"}
{"clip":"clip","start":2.5,"end":3.0,"kind":"applause","label":"applause","confidence":0.7,"source":"laughter/local-yamnet"}
{"clip":"clip","start":9.0,"end":9.5,"kind":"music","label":"music","confidence":0.7,"source":"laughter/local-yamnet"}
"#,
    )
    .unwrap();
    let pj = PendingAnalysis {
        job: 1,
        group: "laughs",
        plugins: vec!["laughter".into()],
        targets: vec![(media, work.clone(), "clip".into(), 0.0, 4.0)],
        result: Arc::new(Mutex::new(None)),
        found: Arc::default(),
    };
    let undo_before = s.history.undo.len();
    let r = apply(&mut s, &pj).unwrap();
    assert_eq!(r["added"], 1, "{r}");
    assert_eq!(s.history.undo.len(), undo_before + 1, "one Undo step");
    let m = s.project.item(media).unwrap().as_media().unwrap().markers.clone();
    let applause = m.iter().find(|x| x.name == "Applause").unwrap();
    assert_eq!(applause.color, Label::Mango);
    assert_eq!(group_of(applause), Some("applause"));
    assert_eq!(applause.comment, "applause 0.70 (laughter/local-yamnet)");
    // again: nothing new, no Undo step
    assert_eq!(apply(&mut s, &pj).unwrap()["added"], 0);
    assert_eq!(s.history.undo.len(), undo_before + 1);
    s.execute("edit.undo", json!({})).unwrap();
    assert!(!s.project.item(media).unwrap().as_media().unwrap().markers.iter().any(|x| x.name == "Applause"));
}

#[test]
fn router_routes_become_free_or_credit_badges_and_paid_cards_are_demo() {
    let g = group("laughs").unwrap();
    let free = from_route(
        g,
        &json!({"tool":"laughter","status":"ok","chosen":{"id":"local.yamnet","tier":"free-local","est_seconds":8.5,"credits":0},
            "upsell":{"credits":1.7,"card":"Your laptop: ~8 s. Send to Assembly Pro: ~12 s, 1.7 credits","provider":{"id":"cloud.elevenlabs-scribe"}}}),
    );
    assert_eq!(free["kind"], "free");
    assert_eq!(free["badge"], "Free on this Mac");
    assert_eq!(free["upsell"]["badge"], "1.7 credits");
    assert_eq!(free["upsell"]["card"]["demo"], true);
    let paid = from_route(
        g,
        &json!({"tool":"laughter","status":"needs-credits","chosen":{"id":"cloud.x","tier":"our-cloud","credits":15.0},"upsell":{"card":"Your laptop: not possible. Send to Assembly Pro: ~12 s, 15 credits"}}),
    );
    assert_eq!(paid["kind"], "paid");
    assert_eq!(paid["badge"], "15 credits");
    assert_eq!(paid["card"]["demo"], true);
    assert_eq!(needs_credits(&paid)["changed"], false);
    let none = from_route(g, &json!({"tool":"laughter","status":"no-provider","chosen":null}));
    assert_eq!(none["kind"], "none");
    assert_eq!(credits_text(0.17), "0.17 credits");
    assert_eq!(credits_text(1.0), "1 credit");
    assert_eq!(credits_text(4.55), "4.55 credits");
    // the built-in list: every runnable type is free
    let b = built_in();
    assert!(b["types"].as_array().unwrap().iter().all(|t| t["kind"] == "free" && t["badge"] == "Free on this Mac"));
    assert_eq!(b["types"].as_array().unwrap().len(), GROUPS.iter().filter(|g| !g.plugins.is_empty()).count());
}

#[test]
fn run_refuses_unknown_and_tool_less_types_without_changing_anything() {
    let (mut s, _, _, _) = fixture();
    let before = s.project.clone();
    assert!(s.execute("analysis.run", json!({"type": "nope"})).is_err());
    assert!(s.execute("analysis.run", json!({"type": "transcript"})).is_err());
    assert!(s.execute("analysis.run", json!({})).is_err());
    assert_eq!(*s.project, *before);
    assert!(s.analysis_jobs.is_empty());
}

#[test]
fn run_badges_follow_the_tools_library_default() {
    // Tools library step wiring (2026-11-29): the router's route asked with --runnable
    let g = group("shotCuts").expect("group");
    let ok = json!({"status": "ok", "default": "local.ffmpeg-scdet",
        "chosen": {"id": "local.ffmpeg-scdet", "name": "FFmpeg scene detect", "tier": "free-local", "runner": true}});
    let v = from_route(g, &ok);
    assert_eq!((v["kind"].as_str(), v["runs"].as_str(), v["job"].as_str()), (Some("free"), Some("FFmpeg scene detect, your default"), Some("shot-cuts")));
    let none = json!({"status": "ok", "default": "local.appa-scene-detect",
        "chosen": {"id": "local.appa-scene-detect", "name": "Scene edit detection (built in)", "tier": "free-local", "runner": false}});
    let v = from_route(g, &none);
    assert_eq!(v["kind"], "no-runner");
    assert!(v["message"].as_str().unwrap_or("").contains("can't run in the app yet"), "{v}");
    let cloud = json!({"status": "needs-credits", "default": "cloud.appa-shot-cuts",
        "chosen": {"id": "cloud.appa-shot-cuts", "name": "Assembly Pro cloud", "tier": "our-cloud", "credits": null}});
    let v = from_route(g, &cloud);
    assert_eq!((v["kind"].as_str(), v["badge"].as_str()), (Some("paid"), Some("Price not set yet")));
    assert_eq!(v["card"]["job"], "shot-cuts");
}

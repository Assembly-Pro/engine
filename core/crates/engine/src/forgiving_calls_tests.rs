//! First-try calls agents make: effect display names and param labels, explicit clips on
//! selection commands, clip reads, caption overlaps, graphic layer names. Each failure names
//! what exists and a corrected call.
use serde_json::{Value, json};

use crate::Session;

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

/// The first clip on a video track.
fn video_clip(s: &Session) -> u64 {
    let q = s.active_sequence().unwrap();
    q.video_tracks.iter().flat_map(|t| &t.items).next().unwrap().id.0
}

fn err(s: &mut Session, id: &str, p: Value) -> String {
    s.execute(id, p).unwrap_err().to_string()
}

#[test]
fn set_param_takes_display_names_labels_and_explains_misses() {
    let mut s = demo();
    let c = video_clip(&s);
    s.execute("effects.apply", json!({"clips":[c],"effect":"Crop"})).unwrap();
    s.execute("effects.setParam", json!({"clip":c,"effect":"Crop","param":"Left","value":25})).unwrap();
    s.execute("effects.setParam", json!({"clip":c,"effect":"crop","param":"right","value":20})).unwrap();
    let fx = s.execute("effects.inspect", json!({"clip":c,"effect":"Crop"})).unwrap();
    assert_eq!(fx["effects"][0]["params"]["left"], 25.0, "{fx}");
    assert_eq!(fx["effects"][0]["params"]["right"], 20.0, "{fx}");

    // an effect the clip lacks: the clip's effects, and the effects.apply call when it is a known effect
    let e = err(&mut s, "effects.setParam", json!({"clip":c,"effect":"Gaussian Blur","param":"blurriness","value":25}));
    assert!(e.contains("crop \"Crop\"") && e.contains(r#""effect":"gaussian_blur""#) && e.contains("effects.apply"), "{e}");
    // a wrong index: the effect that has the param; an unknown param: the effect's params
    let e = err(&mut s, "effects.setParam", json!({"clip":c,"effect":2,"param":"left","value":25}));
    assert!(e.contains("effect 0 `crop` has it") && e.contains(r#""effect":"crop""#), "{e}");
    let e = err(&mut s, "effects.setParam", json!({"clip":c,"effect":"crop","param":"nope","value":1}));
    assert!(e.contains("Its params: left, top") && e.contains("Example:"), "{e}");
    // toggleAnimation resolves the same way
    s.execute("effects.toggleAnimation", json!({"clip":c,"effect":"Crop","param":"Left"})).unwrap();
}

#[test]
fn clip_and_effects_inspect_are_compact_reads() {
    let mut s = demo();
    let c = video_clip(&s);
    let one = s.execute("clip.inspect", json!({"clip":c})).unwrap();
    assert_eq!(one["id"], c);
    assert!(one["track"].as_str().unwrap().starts_with('V'), "{one}");
    assert!(one["effects"].as_array().unwrap().iter().any(|e| e["effect"] == "motion"), "{one}");
    assert!(one["effects"][0].get("params").is_none(), "clip.inspect lists only changed params: {one}");
    let all = s.execute("effects.inspect", json!({"clip":c})).unwrap();
    let motion = all["effects"].as_array().unwrap().iter().find(|e| e["effect"] == "motion").unwrap();
    assert!(motion["params"].get("scale").is_some(), "{motion}");
    let e = err(&mut s, "clip.inspect", json!({"clip":999_999}));
    assert!(e.contains("sequence.inspect"), "{e}");
    let e = err(&mut s, "inspect", json!({}));
    assert!(e.contains("`sequence.inspect`"), "{e}");
}

#[test]
fn selection_commands_take_explicit_clips() {
    let mut s = demo();
    let c = video_clip(&s);
    s.execute("edit.deselectAll", json!({})).unwrap();
    // documented `clips` but gated on a selection
    s.execute("clip.speedDuration", json!({"clips":[c],"speed":200,"ripple":false})).unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.find_item(assembly_project::ClipId(c)).unwrap().1.speed, 2.0);
    // undocumented `clip` on a selection-only command
    s.execute("edit.deselectAll", json!({})).unwrap();
    s.execute("edit.clear", json!({"clip":c})).unwrap();
    assert!(s.active_sequence().unwrap().find_item(assembly_project::ClipId(c)).is_none());
    // without clips or a selection it still says why
    let e = err(&mut s, "edit.clear", json!({}));
    assert!(e.contains("nothing selected"), "{e}");
}

#[test]
fn caption_overlaps_name_the_neighbour_and_trim_on_request() {
    let mut s = demo();
    let a = s.execute("captions.add", json!({"seconds":1.0,"durationSeconds":1.0,"text":"one"})).unwrap()["caption"].as_u64().unwrap();
    let b = s.execute("captions.add", json!({"seconds":2.0,"durationSeconds":1.0,"text":"two"})).unwrap()["caption"].as_u64().unwrap();
    let e = err(&mut s, "captions.setTimes", json!({"caption":b,"startSeconds":1.5,"endSeconds":3.0}));
    assert!(e.contains(&format!("caption {a} (")) && e.contains(r#""trimNeighbors":true"#), "{e}");
    s.execute("captions.setTimes", json!({"caption":b,"startSeconds":1.5,"endSeconds":3.0,"trimNeighbors":true})).unwrap();
    let t = &s.active_sequence().unwrap().caption_tracks[0];
    let (ca, cb) = (t.captions.iter().find(|c| c.id.0 == a).unwrap(), t.captions.iter().find(|c| c.id.0 == b).unwrap());
    assert_eq!(ca.end(), cb.start, "the earlier caption now ends where the moved one starts");

    // a scripted add (given seconds) trims by default; `trimNeighbors: false` asks for the error
    let e = err(&mut s, "captions.add", json!({"seconds":2.5,"durationSeconds":1.0,"text":"three","trimNeighbors":false}));
    assert!(e.contains(&format!("caption {b}")), "{e}");
    s.execute("captions.add", json!({"seconds":2.5,"durationSeconds":1.0,"text":"three"})).unwrap();
    assert_eq!(s.active_sequence().unwrap().caption_tracks[0].captions.len(), 3);
}

#[test]
fn project_panel_commands_take_explicit_items() {
    let mut s = demo();
    let item = s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).next().unwrap().item.0;
    s.execute("project.select", json!({"items": []})).unwrap();
    let r = s.execute("file.newSequenceFromClip", json!({"items":[item]})).unwrap();
    assert!(r["sequence"].is_u64(), "{r}");
}

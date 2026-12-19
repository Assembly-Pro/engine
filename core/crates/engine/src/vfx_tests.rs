//! M5.11: every video effect is listed with its folder and badges, applies by id or name through
//! `effects.apply` (undoable), takes parameters through `effects.setParam`, and renders.

use assembly_project::{EffectKind, effect_defs};
use serde_json::{Value, json};

use crate::Session;

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

fn first_v1_clip(s: &Session) -> u64 {
    s.active_sequence().unwrap().video_tracks[0].items[0].id.0
}

fn video_effects() -> Vec<&'static assembly_project::EffectDef> {
    effect_defs().iter().filter(|d| d.kind == EffectKind::Video && !d.intrinsic && !assembly_project::graphic::is_layer_id(d.id)).collect()
}

#[test]
fn effects_list_reports_folders_and_badges() {
    let mut s = demo();
    let list = s.execute("effects.list", json!({})).unwrap();
    let arr = list.as_array().unwrap();
    let find = |id: &str| arr.iter().find(|e| e["id"] == id).cloned().unwrap_or_else(|| panic!("{id} not listed"));
    let wsz = find("stabilizer");
    assert_eq!(wsz["folder"], "Distort");
    assert_eq!(wsz["category"], json!(["Video Effects", "Distort"]));
    assert_eq!(find("vr_rotate_sphere")["folder"], "Immersive Video");
    assert_eq!(find("crop")["category"], json!(["Legacy", "Video Effects"]));
    assert_eq!(find("luma_key")["badges"], json!({"accelerated": false, "float32": true, "yuv": false}));
    assert_eq!(find("lens_flare")["folder"], "Lights & Glows");
    let n =
        arr.iter().filter(|e| e["kind"] == "Video" && e["category"][0] == "Video Effects" && e["folder"] != "Obsolete" && e["folder"] != Value::Null).count();
    assert_eq!(n, 93, "Premiere 26's current Video Effects");
}

#[test]
fn applying_an_effect_to_the_wrong_clip_kind_reports_the_problem_without_an_edit() {
    let mut s = demo();
    let video = first_v1_clip(&s);
    let audio = s.active_sequence().unwrap().audio_tracks[0].items[0].id.0;
    let before = s.execute("sequence.inspect", json!({})).unwrap();
    let undo_len = s.history.undo.len();
    let video_error = s.execute("effects.apply", json!({"clips": [audio], "effect": "crop"})).unwrap_err().to_string();
    assert!(video_error.contains("select a video clip for Crop"), "{video_error}");
    let audio_error = s.execute("effects.apply", json!({"clips": [video], "effect": "mute"})).unwrap_err().to_string();
    assert!(audio_error.contains("select an audio clip for Mute"), "{audio_error}");
    assert_eq!(s.execute("sequence.inspect", json!({})).unwrap(), before);
    assert_eq!(s.history.undo.len(), undo_len);
}

#[test]
fn every_video_effect_applies_by_id_and_name_and_renders() {
    let mut s = demo();
    let clip = first_v1_clip(&s);
    for d in video_effects() {
        s.execute("effects.apply", json!({"clips": [clip], "effect": d.id})).unwrap_or_else(|e| panic!("{}: {e}", d.id));
        let it = s.active_sequence().unwrap().find_item(assembly_project::ClipId(clip)).unwrap().1.clone();
        let inst = it.effects.iter().find(|e| e.effect == d.id).unwrap_or_else(|| panic!("{} not on the clip", d.id));
        // auto points were resolved against the frame
        for (k, p) in &inst.params {
            if let Some(v) = p.value.as_vec2() {
                assert!(v.x.is_finite() && v.y.is_finite(), "{}.{k} unresolved", d.id);
            }
        }
        if !matches!(d.id, "stabilizer" | "reframe" | "echo") {
            let img = s.render_program(0.125).unwrap();
            assert!(img.px.iter().all(|v| v.is_finite()), "{} rendered non-finite pixels", d.id);
        }
        s.execute("edit.undo", json!({})).unwrap();
        assert!(s.active_sequence().unwrap().find_item(assembly_project::ClipId(clip)).unwrap().1.effects.iter().all(|e| e.effect != d.id), "{} undo", d.id);
        // by display name (MCP / CLI agents use either)
        s.execute("effects.apply", json!({"clips": [clip], "effect": d.name})).unwrap_or_else(|e| panic!("{} by name: {e}", d.name));
        s.execute("edit.undo", json!({})).unwrap();
    }
}

#[test]
fn new_effect_params_are_settable_and_keyframable() {
    let mut s = demo();
    let clip = first_v1_clip(&s);
    s.execute("effects.apply", json!({"clips": [clip], "effect": "Turbulent Displace"})).unwrap();
    s.execute("effects.setParam", json!({"clip": clip, "effect": "turbulent_displace", "param": "amount", "value": 120.0})).unwrap();
    s.execute("effects.toggleAnimation", json!({"clip": clip, "effect": "turbulent_displace", "param": "evolution"})).unwrap();
    s.execute("effects.apply", json!({"clips": [clip], "effect": "simple_text"})).unwrap();
    s.execute("effects.setParam", json!({"clip": clip, "effect": "simple_text", "param": "text", "value": "Hello"})).unwrap();
    s.execute("effects.apply", json!({"clips": [clip], "effect": "corner_pin"})).unwrap();
    s.execute("effects.setParam", json!({"clip": clip, "effect": "corner_pin", "param": "upper_left", "value": [100.0, 50.0]})).unwrap();
    let it = s.active_sequence().unwrap().find_item(assembly_project::ClipId(clip)).unwrap().1.clone();
    let td = it.effect("turbulent_displace").unwrap();
    assert_eq!(td.param("amount").unwrap().value.as_f64(), Some(120.0));
    assert!(td.param("evolution").unwrap().is_animated() || !td.param("evolution").unwrap().keyframes.is_empty());
    assert!(matches!(&it.effect("simple_text").unwrap().param("text").unwrap().value, assembly_project::ParamValue::Text(t) if t == "Hello"));
    let img = s.render_program(0.125).unwrap();
    assert!(img.px.iter().all(|v| v.is_finite()));
}

/// FX-038: a Stabilizer analysis is saved in the project (the reference editor): once a frame analysed
/// the clip, the project carries it (not an undo step; the project is marked changed); a reopened
/// project stabilizes from it without analysing again; removing the effect drops it; Analyze
/// forgets it until the new analysis finishes; broken saved data doesn't crash.
#[test]
fn warp_stabilizer_analysis_is_saved_in_the_project() {
    use assembly_time::FrameRate;
    use std::sync::Arc;
    let dir = crate::media_test_util::tmp_dir("warp-saved");
    let path = dir.join("m.mov");
    crate::media_test_util::make_movie(&path, assembly_media::DemoScene::CityNight, 64, 36, 24);
    let mut s = Session::default();
    let item = s.execute("file.import", json!({"paths": [path.to_string_lossy()]})).unwrap()["items"][0].as_u64().unwrap();
    s.execute("file.newSequence", json!({"name": "S", "fps": 24.0, "width": 64, "height": 36})).unwrap();
    s.execute("timeline.place", json!({"item": item, "track": "V1", "time": 0})).unwrap();
    let clip = first_v1_clip(&s);
    s.execute("effects.apply", json!({"clips": [clip], "effect": "stabilizer"})).unwrap();
    s.set_playhead(FrameRate::FPS_24.tick_of(12));
    s.sync_stabilizer();
    assert!(s.project.stabilizer.is_empty(), "nothing analysed yet");
    let undo = s.history.undo.len();
    let graded = s.render_program(1.0).unwrap().px;
    s.sync_stabilizer();
    assert_eq!(s.project.stabilizer.len(), 1, "the analysis is saved");
    assert_eq!(s.history.undo.len(), undo, "not an undo step");
    assert!(s.is_dirty());
    let saved = s.project.stabilizer.values().next().unwrap().clone();
    assert_eq!(saved.steps.len(), 23, "one step per frame pair");
    // reopen: the saved project, nothing in memory
    let reopened: assembly_project::Project = serde_json::from_str(&serde_json::to_string(&*s.project).unwrap()).unwrap();
    assert_eq!(reopened.stabilizer, s.project.stabilizer);
    s.project = Arc::new(reopened.clone());
    assembly_render::vfx::clear_stabilizer_cache();
    assert_eq!(s.render_program(1.0).unwrap().px, graded, "same picture from the saved analysis");
    // the saved analysis is what renders: a doctored one moves the picture
    let mut doctored = reopened.clone();
    let key = *doctored.stabilizer.keys().next().unwrap();
    let mut a = (*saved).clone();
    a.steps.iter_mut().for_each(|m| *m = [1.0, 0.0, 0.0, 1.0, 3.0, 0.0]);
    doctored.stabilizer.insert(key, Arc::new(a));
    s.project = Arc::new(doctored);
    assembly_render::vfx::clear_stabilizer_cache();
    assert_ne!(s.render_program(1.0).unwrap().px, graded);
    // broken saved data: no crash
    let mut broken = reopened.clone();
    broken.stabilizer.insert(key, Arc::new(assembly_project::StabilizerAnalysis { w: 0, h: 0, fps: f64::NAN, steps: vec![] }));
    s.project = Arc::new(broken);
    assembly_render::vfx::clear_stabilizer_cache();
    let _ = s.render_program(1.0);
    // Analyze forgets it; the new analysis is saved again
    s.project = Arc::new(reopened);
    s.execute("effects.stabilizerAnalyze", json!({})).unwrap();
    assert!(s.project.stabilizer.is_empty());
    let _ = s.render_program(1.0);
    s.sync_stabilizer();
    assert_eq!(s.project.stabilizer.len(), 1);
    // removing the effect drops it
    let idx = s.active_sequence().unwrap().video_tracks[0].items[0].effects.iter().position(|e| e.effect == "stabilizer").unwrap();
    s.execute("effects.remove", json!({"clip": clip, "index": idx})).unwrap();
    s.sync_stabilizer();
    assert!(s.project.stabilizer.is_empty(), "no Stabilizer, nothing saved");
}

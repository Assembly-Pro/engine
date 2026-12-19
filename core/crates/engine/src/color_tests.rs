use serde_json::json;

use crate::Session;
use assembly_color::{Lut, Lut3d};
use assembly_project::{ClipId, ParamValue};

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

/// The first V1 clip under the playhead, selected.
fn pick_clip(s: &mut Session) -> ClipId {
    let q = s.active_sequence().unwrap();
    let t = s.playhead();
    // the demo opens with the playhead inside the first V1 clip (its first frames fade from black)
    let id = q.video_tracks[0].item_at(t).unwrap().id;
    s.state.selection = vec![id];
    id
}

fn lumetri_text(s: &Session, clip: ClipId, p: &str) -> String {
    let q = s.active_sequence().unwrap();
    let (_, it) = q.find_item(clip).unwrap();
    let e = it.effects.iter().find(|e| e.effect == "color_grade").unwrap();
    match e.param(p).map(|v| &v.value) {
        Some(ParamValue::Text(t)) => t.clone(),
        _ => String::new(),
    }
}

fn mean(img: &assembly_render::Image) -> [f32; 3] {
    assert!(img.px.iter().any(|v| *v > 0.01), "blank render");
    let mut m = [0f64; 3];
    for p in img.px.as_chunks::<4>().0 {
        for k in 0..3 {
            m[k] += p[k] as f64;
        }
    }
    let n = (img.px.len() / 4) as f64;
    m.map(|v| (v / n) as f32)
}

fn tmp(name: &str) -> String {
    let d = std::env::temp_dir().join(format!("assembly-color-{}-{name}", std::process::id()));
    d.to_string_lossy().to_string()
}

#[test]
fn import_lut_set_input_and_look_then_undo() {
    let mut s = demo();
    let clip = pick_clip(&mut s);
    let before = mean(&s.render_program(0.125).unwrap());
    // a LUT that swaps red and blue
    let path = tmp("swap.cube");
    std::fs::write(&path, Lut::from_cube(Lut3d::from_fn(17, |c| [c[2], c[1], c[0]])).to_cube()).unwrap();
    let r = s.execute("color.setInputLut", json!({"path": path})).unwrap();
    let lref = r["lut"].as_str().unwrap().to_string();
    assert!(lref.starts_with("lib:"));
    assert_eq!(s.project.luts.len(), 1);
    assert_eq!(lumetri_text(&s, clip, "input_lut"), lref);
    let after = mean(&s.render_program(0.125).unwrap());
    assert!((after[0] - before[2]).abs() < 0.02 && (after[2] - before[0]).abs() < 0.02, "{before:?} → {after:?}");
    // importing the same file again reuses the library entry
    let again = s.execute("lut.import", json!({"path": path})).unwrap();
    assert_eq!(again["reused"], true);
    // Input LUT section switch: Basic Correction off bypasses it
    s.execute("color.setSection", json!({"section": "basic", "on": false})).unwrap();
    let off = mean(&s.render_program(0.125).unwrap());
    assert!((off[0] - before[0]).abs() < 0.01, "{off:?} vs {before:?}");
    s.execute("color.setSection", json!({"section": "basic"})).unwrap();
    // built-in look by reference
    s.execute("color.setLook", json!({"lut": "builtin:look-monochrome"})).unwrap();
    let mono = mean(&s.render_program(0.125).unwrap());
    assert!((mono[0] - mono[2]).abs() < 0.03, "{mono:?}");
    assert!(s.execute("color.setLook", json!({"lut": "lib:nope"})).is_err());
    // the library and the references survive save/load
    let lib = s.execute("lut.list", json!({})).unwrap();
    assert_eq!(lib["library"].as_array().unwrap().len(), 1);
    assert!(lib["builtin"].as_array().unwrap().iter().any(|b| b["ref"] == "builtin:slog3-sgamut3cine-to-rec709"));
    let js = serde_json::to_string(&*s.project).unwrap();
    let back: assembly_project::Project = serde_json::from_str(&js).unwrap();
    assert_eq!(back.luts, s.project.luts);
    // undo the look and the section toggles (re-importing the same file changed nothing: no step)
    for _ in 0..3 {
        s.execute("edit.undo", json!({})).unwrap();
    }
    assert_eq!(lumetri_text(&s, clip, "look_lut"), "");
    assert_eq!(lumetri_text(&s, clip, "input_lut"), lref);
    // the input LUT and the Color Grade it added are one step
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.active_sequence().unwrap().find_item(clip).unwrap().1.effects.iter().all(|e| e.effect != "color_grade"));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn export_builtin_and_library_luts() {
    let mut s = demo();
    for (fmt, ext) in [("cube", "cube"), ("3dl", "3dl")] {
        let path = tmp(&format!("slog3.{ext}"));
        s.execute("lut.export", json!({"lut": "builtin:slog3-sgamut3cine-to-rec709", "path": path, "format": fmt})).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let back = Lut::parse(&text, assembly_color::LutFormat::from_path(&path)).unwrap();
        let orig = assembly_render::luts::resolve(None, "builtin:slog3-sgamut3cine-to-rec709").unwrap();
        for c in [[0.4, 0.4, 0.4], [0.6, 0.3, 0.2]] {
            let (a, b) = (orig.apply(c), back.apply(c));
            assert!((0..3).all(|k| (a[k] - b[k]).abs() < 2e-3), "{fmt}: {a:?} vs {b:?}");
        }
        // round trip through the library
        let r = s.execute("lut.import", json!({"path": path})).unwrap();
        assert!(r["ref"].as_str().unwrap().starts_with("lib:"));
        let _ = std::fs::remove_file(&path);
    }
    assert_eq!(s.project.luts.len(), 2);
    let id = s.project.luts[0].id.clone();
    s.execute("lut.remove", json!({"id": id})).unwrap();
    assert_eq!(s.project.luts.len(), 1);
    assert!(s.execute("lut.import", json!({"path": "/nonexistent.cube"})).is_err());
}

#[test]
fn set_param_fills_in_parameters_missing_from_old_instances() {
    let mut s = demo();
    let clip = pick_clip(&mut s);
    s.execute("effects.apply", json!({"clips": [clip.0], "effect": "color_grade"})).unwrap();
    // simulate an instance saved before the section switches existed
    s.edit_sequence("strip", |q, _, _| {
        let (_, it) = q.find_item_mut(clip).unwrap();
        let e = it.effects.iter_mut().find(|e| e.effect == "color_grade").unwrap();
        e.params.remove("vignette_on");
        Ok(())
    })
    .unwrap();
    s.execute("effects.setParam", json!({"clip": clip.0, "effect": "color_grade", "param": "vignette_on", "value": false})).unwrap();
}

#[test]
fn apply_match_grades_the_clip_towards_the_reference() {
    let mut s = demo();
    let clip = pick_clip(&mut s);
    let q = s.active_sequence().unwrap();
    // reference: the middle of the last clip on V1 (a different shot)
    let other = q.video_tracks[0].items.iter().rfind(|i| i.id != clip).unwrap();
    let reference = other.start + assembly_time::Tick(other.duration.0 / 2);
    let r = s.execute("color.applyMatch", json!({"referenceTime": reference.0, "faceDetection": true})).unwrap();
    let (before, after) = (r["distanceBefore"].as_f64().unwrap(), r["distanceAfter"].as_f64().unwrap());
    assert!(after < before * 0.8, "match improves the statistics distance: {r}");
    let q = s.active_sequence().unwrap();
    let e = q.find_item(clip).unwrap().1.effects.iter().find(|e| e.effect == "color_grade").unwrap().clone();
    let moved = ["wheel_shadows", "wheel_midtones", "wheel_highlights"]
        .iter()
        .any(|w| e.param(w).and_then(|p| p.value.as_vec2()).is_some_and(|v| v.x.abs() + v.y.abs() > 1e-3));
    assert!(moved, "{r}");
    // one undo step, the Color Grade it added included
    s.execute("edit.undo", json!({})).unwrap();
    let q = s.active_sequence().unwrap();
    assert!(q.find_item(clip).unwrap().1.effects.iter().all(|e| e.effect != "color_grade"));
    // a reference inside the clip itself is refused
    let inside = s.playhead();
    assert!(s.execute("color.applyMatch", json!({"referenceTime": inside.0})).is_err());
    assert!(s.execute("color.applyMatch", json!({})).is_err());
}

#[test]
fn interpret_footage_and_sequence_colour_settings() {
    let mut s = demo();
    let clip = pick_clip(&mut s);
    let item = s.active_sequence().unwrap().find_item(clip).unwrap().1.item;
    let sdr = mean(&s.render_program(0.125).unwrap());
    // metadata: the demo footage is SDR
    let info = s.execute("media.colorInfo", json!({"item": item.0})).unwrap();
    assert_eq!(info["override"], serde_json::Value::Null);
    assert_eq!(info["hdr"], false);
    // interpret it as S-Log3: decoded as log (lifted signal → brighter scene light), tone mapped
    let r = s.execute("clip.interpretFootage", json!({"colorSpace": "slog3-sgamut3cine"})).unwrap();
    assert_eq!(r["items"][0], item.0);
    let info = s.execute("media.colorInfo", json!({"item": item.0})).unwrap();
    assert_eq!(info["effective"], "slog3-sgamut3cine");
    assert_eq!(info["hdr"], true);
    let log = mean(&s.render_program(0.125).unwrap());
    assert!((log[0] - sdr[0]).abs() + (log[1] - sdr[1]).abs() > 0.02, "{sdr:?} vs {log:?}");
    assert!(log.iter().all(|v| *v <= 1.0 + 1e-3), "tone mapped into SDR: {log:?}");
    assert!(s.execute("clip.interpretFootage", json!({"colorSpace": "nope"})).is_err());
    s.execute("edit.undo", json!({})).unwrap();
    let back = mean(&s.render_program(0.125).unwrap());
    assert!((back[0] - sdr[0]).abs() < 1e-4, "undo restores the metadata interpretation");
    // a PQ sequence: SDR media keeps its values in working space; the monitor shows the same SDR
    let r = s.execute("sequence.colorSettings", json!({"workingSpace": "Rec. 2100 PQ"})).unwrap();
    assert_eq!(r["workingSpace"], "rec2100-pq");
    assert_eq!(s.active_sequence().unwrap().settings.working_space, "Rec. 2100 PQ");
    let work = mean(&s.render_program_working(0.125).unwrap());
    let disp = mean(&s.render_program(0.125).unwrap());
    assert!(work.iter().zip(&sdr).all(|(a, b)| (a - b).abs() < 0.08), "BT.2020 working values ≈ BT.709 SDR values: {work:?} vs {sdr:?}");
    assert!(disp.iter().zip(&sdr).all(|(a, b)| (a - b).abs() < 0.08), "display transform: {disp:?} vs {sdr:?}");
    let spaces = s.execute("color.spaces", json!({})).unwrap();
    assert_eq!(spaces["colorSpaces"].as_array().unwrap().len(), assembly_color::ColorSpace::ALL.len());
    assert!(s.execute("sequence.colorSettings", json!({"workingSpace": "xyz"})).is_err());
}

#[test]
fn lumetri_presets_list_apply_and_thumbnails() {
    let mut s = demo();
    let clip = pick_clip(&mut s);
    let r = s.execute("color.presets", json!({})).unwrap();
    assert_eq!(r["folders"], json!(["Cinematic", "Film Emulation", "Monochrome", "Camera Log", "Technical"]));
    let mono = s.execute("color.presets", json!({"folder": "monochrome"})).unwrap();
    assert!(mono["presets"].as_array().unwrap().iter().all(|p| p["folder"] == "Monochrome"));
    // apply: one undo step adding a configured colour grade before the intrinsic effects
    let before = s.active_sequence().unwrap().find_item(clip).unwrap().1.effects.len();
    let r = s.execute("color.applyPreset", json!({"name": "Neutral Mono"})).unwrap();
    assert_eq!(r["clips"], 1);
    let it = s.active_sequence().unwrap().find_item(clip).unwrap().1.clone();
    assert_eq!(it.effects.len(), before + 1);
    let k = it.effects.iter().position(|e| e.effect == "color_grade").unwrap();
    assert!(it.effects[k + 1..].iter().all(|e| e.def().is_some_and(|d| d.intrinsic)) || k + 1 == it.effects.len());
    assert_eq!(it.effects[k].param("saturation").unwrap().value, ParamValue::Float(0.0));
    let img = s.render_program(0.25).unwrap();
    let grey = img.px.as_chunks::<4>().0.iter().filter(|p| p[3] > 0.5).all(|p| (p[0] - p[1]).abs() < 0.01 && (p[1] - p[2]).abs() < 0.01);
    assert!(grey, "the program is black and white");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().find_item(clip).unwrap().1.effects.len(), before);
    assert!(s.execute("color.applyPreset", json!({"name": "No Such Look"})).is_err());
    // thumbnails of a folder, written as a PNG
    let path = tmp("lumetri-presets.png");
    let r = s.execute("color.presetThumbnails", json!({"folder": "Technical", "width": 64, "columns": 3, "path": path})).unwrap();
    let n = r["presets"].as_array().unwrap().len();
    assert_eq!((r["width"].as_u64(), r["height"].as_u64()), (Some(3 * 68 + 4), Some((n.div_ceil(3) * 40 + 4) as u64)));
    assert!(std::fs::read(&path).unwrap().starts_with(b"\x89PNG"));
}

#[test]
fn hdr_lumetri_and_mastering_metadata_through_commands() {
    let mut s = demo();
    let clip = pick_clip(&mut s);
    s.execute("sequence.colorSettings", json!({"workingSpace": "rec2100-pq"})).unwrap();
    s.execute("effects.apply", json!({"clips": [clip.0], "effect": "color_grade"})).unwrap();
    let idx = s.active_sequence().unwrap().find_item(clip).unwrap().1.effects.iter().position(|e| e.effect == "color_grade").unwrap();
    // +1 stop doubles the light of the (SDR) clip in the PQ working space: no clipping at
    // 203 cd/m², the HDR working output keeps the values above reference white
    let base = s.render_program_working(0.25).unwrap();
    s.execute("effects.setParam", json!({"clip": clip.0, "effect": idx, "param": "exposure", "value": 1.0})).unwrap();
    let up = s.render_program_working(0.25).unwrap();
    let (m0, m1) = (mean(&base), mean(&up));
    for k in 0..3 {
        assert!((m1[k] / m0[k] - 2.0).abs() < 0.08, "channel {k}: {m0:?} → {m1:?}");
    }
    assert!(up.px.as_chunks::<4>().0.iter().any(|p| p[1] > 1.2), "values above reference white survive");
    // HDR White / HDR Specular / HDR Range are ordinary colour grade parameters
    s.execute("effects.setParam", json!({"clip": clip.0, "effect": idx, "param": "hdr_white", "value": 2000.0})).unwrap();
    s.execute("effects.setParam", json!({"clip": clip.0, "effect": idx, "param": "hdr_specular", "value": -50.0})).unwrap();
    s.execute("effects.setParam", json!({"clip": clip.0, "effect": idx, "param": "curves_hdr_range", "value": 4000.0})).unwrap();
    let it = s.active_sequence().unwrap().find_item(clip).unwrap().1.clone();
    assert_eq!(it.effects[idx].param("hdr_white").unwrap().value, ParamValue::Float(2000.0));
    // media.colorInfo reports the HDR metadata (none for the demo's generated media)
    let item = it.item;
    let r = s.execute("media.colorInfo", json!({"item": item.0})).unwrap();
    assert!(r["hdrMetadata"].is_null() && r["toneMapPeakNits"].is_null(), "{r}");
}

/// PRJ-032: Interpret Footage ▸ Invert / Ignore Alpha Channel reach the render, one undo each.
#[test]
fn interpret_footage_alpha_channel_options() {
    let mut s = demo();
    let clip = pick_clip(&mut s);
    let item = s.active_sequence().unwrap().find_item(clip).unwrap().1.item;
    let before = mean(&s.render_program(0.125).unwrap());
    // opaque footage inverted = fully transparent: the program shows what is below (black)
    let r = s.execute("clip.interpretFootage", json!({"items": [item.0], "invertAlpha": true})).unwrap();
    assert_eq!(r["invertAlpha"], true);
    let m = s.project.item(item).unwrap().as_media().unwrap().interpret.clone();
    assert!(m.invert_alpha && !m.ignore_alpha && m.color_space.is_none(), "colour space untouched");
    let inverted = s.render_program(0.125).unwrap();
    assert!(inverted.px.iter().all(|v| v.abs() < 1e-4), "the inverted clip is transparent: {before:?}");
    // Ignore wins over Invert: opaque again
    s.execute("clip.interpretFootage", json!({"items": [item.0], "ignoreAlpha": true})).unwrap();
    let ignored = mean(&s.render_program(0.125).unwrap());
    assert!((ignored[0] - before[0]).abs() < 1e-3, "{before:?} vs {ignored:?}");
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert!(!s.project.item(item).unwrap().as_media().unwrap().interpret.invert_alpha);
    assert!(s.execute("clip.interpretFootage", json!({"items": [item.0], "ignoreAlpha": "yes"})).is_err());
    assert!(s.execute("clip.interpretFootage", json!({"items": [item.0]})).is_err());
}

/// A one-clip sequence of a colour matte with colour grade applied: (session, clip).
fn matte_with_lumetri(hex: &str) -> (Session, ClipId) {
    let mut s = Session::default();
    let item = s.execute("file.newColorMatte", json!({"color": hex, "width": 64, "height": 36, "seconds": 2})).unwrap()["item"].as_u64().unwrap();
    s.execute("file.newSequenceFromClip", json!({"items": [item]})).unwrap();
    let clip = s.active_sequence().unwrap().video_tracks[0].items[0].id;
    s.state.selection = vec![clip];
    s.execute("effects.apply", json!({"clips": [clip.0], "effect": "color_grade"})).unwrap();
    (s, clip)
}

fn lumetri_f(s: &Session, clip: ClipId, p: &str) -> f64 {
    let (_, it) = s.active_sequence().unwrap().find_item(clip).unwrap();
    let e = it.effects.iter().find(|e| e.effect == "color_grade").unwrap();
    e.param(p).and_then(|v| v.value.as_f64()).unwrap_or_else(|| e.def().unwrap().param(p).unwrap().default.as_f64().unwrap())
}

/// The Program frame's centre pixel (sRGB).
fn program_centre(s: &Session) -> [f32; 3] {
    crate::color_pick::sample(s, &s.project, 0.5, 0.5, false).unwrap()
}

#[test]
fn white_balance_selector_neutralises_the_sampled_colour_in_one_undo_step() {
    let (mut s, clip) = matte_with_lumetri("#908880");
    let before = s.project.clone();
    let history = s.history.undo.len();
    let r = s.execute("color.whiteBalance", json!({"clip": clip.0, "x": 0.5, "y": 0.5})).unwrap();
    assert!(lumetri_f(&s, clip, "temperature") < -10.0, "warm cast → cooler: {r}");
    let c = program_centre(&s);
    assert!((c[0] - c[1]).abs() < 0.01 && (c[1] - c[2]).abs() < 0.01, "neutral after the pick: {c:?} ({r})");
    assert_eq!(s.history.undo.len(), history + 1);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project, before);
    for bad in [json!({"clip": clip.0, "x": 1.0, "y": 0.5}), json!({"clip": clip.0, "y": 0.5}), json!({"clip": 999, "x": 0.5, "y": 0.5})] {
        assert!(s.execute("color.whiteBalance", bad).is_err());
        assert_eq!(s.project, before);
    }
    // black has no colour to neutralise
    let (mut s, clip) = matte_with_lumetri("#000000");
    assert!(s.execute("color.whiteBalance", json!({"clip": clip.0, "x": 0.5, "y": 0.5})).is_err());
}

#[test]
fn auto_tone_brightens_a_dark_frame_and_reset_restores_basic_defaults() {
    let (mut s, clip) = matte_with_lumetri("#303030");
    s.execute("effects.setParam", json!({"clip": clip.0, "effect": 0, "param": "contrast", "value": 40})).unwrap();
    let dark = program_centre(&s);
    let history = s.history.undo.len();
    let r = s.execute("color.auto", json!({})).unwrap();
    assert!(lumetri_f(&s, clip, "exposure") > 0.5, "{r}");
    assert_eq!(lumetri_f(&s, clip, "contrast"), 0.0);
    assert!(program_centre(&s)[1] > dark[1] + 0.1, "{r}");
    assert_eq!(s.history.undo.len(), history + 1);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(lumetri_f(&s, clip, "contrast"), 40.0);
    // Basic ▸ Reset: every Basic slider back to its default, one undo step; other sections untouched
    s.execute("effects.setParam", json!({"clip": clip.0, "effect": 0, "param": "tint", "value": 30})).unwrap();
    s.execute("effects.setParam", json!({"clip": clip.0, "effect": 0, "param": "saturation", "value": 150})).unwrap();
    s.execute("effects.setParam", json!({"clip": clip.0, "effect": 0, "param": "vibrance", "value": 20})).unwrap();
    let history = s.history.undo.len();
    s.execute("color.resetSection", json!({"section": "basic"})).unwrap();
    for (p, v) in [("contrast", 0.0), ("tint", 0.0), ("saturation", 100.0), ("vibrance", 20.0)] {
        assert_eq!(lumetri_f(&s, clip, p), v, "{p}");
    }
    assert_eq!(s.history.undo.len(), history + 1);
    s.execute("color.resetSection", json!({"section": "hsl"})).unwrap();
    assert!(s.execute("color.resetSection", json!({"section": "nope"})).is_err());
}

#[test]
fn lumetri_commands_edit_the_chosen_instance() {
    let (mut s, clip) = matte_with_lumetri("#808080");
    s.execute("effects.apply", json!({"clips": [clip.0], "effect": "color_grade"})).unwrap();
    let lumetris = |s: &Session| -> Vec<usize> {
        let (_, it) = s.active_sequence().unwrap().find_item(clip).unwrap();
        it.effects.iter().enumerate().filter(|(_, e)| e.effect == "color_grade").map(|(i, _)| i).collect()
    };
    let idx = lumetris(&s);
    assert_eq!(idx.len(), 2);
    let on = |s: &Session, i: usize| {
        let (_, it) = s.active_sequence().unwrap().find_item(clip).unwrap();
        it.effects[i].param("creative_on").and_then(|p| p.value.as_bool())
    };
    s.execute("color.setSection", json!({"clip": clip.0, "effect": idx[1], "section": "creative", "on": false})).unwrap();
    assert_eq!((on(&s, idx[0]), on(&s, idx[1])), (Some(true), Some(false)));
    // without `effect`: the first instance
    s.execute("color.setSection", json!({"clip": clip.0, "section": "creative", "on": false})).unwrap();
    assert_eq!(on(&s, idx[0]), Some(false));
    s.execute("color.resetSection", json!({"clip": clip.0, "effect": idx[1], "section": "basic"})).unwrap();
    // an index that is not a colour grade (the intrinsic Motion) or out of range is refused
    let before = s.project.clone();
    let motion = s.active_sequence().unwrap().find_item(clip).unwrap().1.effects.iter().position(|e| e.effect == "motion").unwrap();
    for bad in [json!(motion), json!(99), json!("x")] {
        assert!(s.execute("color.setSection", json!({"clip": clip.0, "effect": bad, "section": "basic"})).is_err());
    }
    assert_eq!(s.project, before);
}

#[test]
fn hsl_key_edit_sets_adds_and_removes() {
    use crate::color::{KeyEdit, key_edit};
    let k = key_edit(KeyEdit::Set, [200.0, 60.0, 40.0], [0.0; 6]);
    assert_eq!(k, [200.0, 30.0, 35.0, 85.0, 15.0, 65.0]);
    // adding a hue 40° past the centre widens the arc towards it, keeping the far edge
    let a = key_edit(KeyEdit::Add, [240.0, 60.0, 40.0], k);
    assert_eq!((a[0], a[1]), (217.5, 65.0));
    assert_eq!((a[2], a[5]), (35.0, 65.0));
    let a = key_edit(KeyEdit::Add, [350.0, 10.0, 90.0], [10.0, 30.0, 20.0, 80.0, 20.0, 80.0]);
    assert_eq!(a, [2.5, 45.0, 0.0, 80.0, 20.0, 100.0], "the arc grows through 0°");
    // removing a colour inside the key cuts the nearer end of each range past it
    let r = key_edit(KeyEdit::Remove, [205.0, 80.0, 20.0], k);
    assert!(r[1] < 30.0 && r[0] < 200.0, "{r:?}");
    assert_eq!((r[3], r[4]), (70.0, 30.0));
    assert_eq!(key_edit(KeyEdit::Remove, [20.0, 10.0, 90.0], k), k, "outside: unchanged");
}

#[test]
fn hsl_key_eyedropper_keys_the_sampled_colour() {
    let (mut s, clip) = matte_with_lumetri("#c03030");
    let history = s.history.undo.len();
    let r = s.execute("color.hslKey", json!({"x": 0.5, "y": 0.5, "mode": "set"})).unwrap();
    assert!(lumetri_f(&s, clip, "hsl_hue") < 2.0 || lumetri_f(&s, clip, "hsl_hue") > 358.0, "{r}");
    assert_eq!(s.history.undo.len(), history + 1);
    // White/Black mask view: the matte is keyed (white)
    s.execute("effects.setParam", json!({"clip": clip.0, "effect": 0, "param": "hsl_show_mask", "value": 3})).unwrap();
    assert!(program_centre(&s)[1] > 0.95, "{:?}", program_centre(&s));
    // the eyedropper samples the picture without HSL Secondary (the mask view is not sampled)
    s.execute("color.hslKey", json!({"x": 0.5, "y": 0.5, "mode": "remove"})).unwrap();
    assert!(program_centre(&s)[1] < 0.05, "removed from the key: {:?}", program_centre(&s));
    s.execute("color.hslKey", json!({"x": 0.5, "y": 0.5, "mode": "add"})).unwrap();
    assert!(program_centre(&s)[1] > 0.95, "added back: {:?}", program_centre(&s));
    assert!(s.execute("color.hslKey", json!({"x": 0.5, "y": 0.5, "mode": "nope"})).is_err());
    assert!(s.execute("color.hslKey", json!({"x": 2, "y": 0.5})).is_err());
}

#[test]
fn export_cube_bakes_the_grade() {
    let (mut s, clip) = matte_with_lumetri("#c06030");
    for (p, v) in [("saturation", json!(0)), ("exposure", json!(0.5)), ("vignette_amount", json!(-3))] {
        s.execute("effects.setParam", json!({"clip": clip.0, "effect": 0, "param": p, "value": v})).unwrap();
    }
    let path = tmp("grade.cube");
    let history = s.history.undo.len();
    let r = s.execute("color.exportCube", json!({"path": path, "size": 17})).unwrap();
    assert_eq!(r["size"], 17);
    assert_eq!(s.history.undo.len(), history, "exporting is not an edit");
    let lut = Lut::parse(&std::fs::read_to_string(&path).unwrap(), None).unwrap();
    let cube = lut.cube.unwrap();
    assert_eq!(cube.size, 17);
    // the LUT reproduces the graded centre pixel (the vignette is left out: it is spatial)
    let graded = program_centre(&s);
    let baked = cube.apply([0xc0 as f32 / 255.0, 0x60 as f32 / 255.0, 0x30 as f32 / 255.0]);
    for k in 0..3 {
        assert!((graded[k] - baked[k]).abs() < 0.02, "{graded:?} vs {baked:?}");
    }
    assert!((baked[0] - baked[2]).abs() < 0.01, "saturation 0 bakes to grey: {baked:?}");
    // no colour grade on the clip: refused, and nothing is added
    let (mut s2, clip2) = matte_with_lumetri("#808080");
    s2.execute("effects.remove", json!({"clip": clip2.0, "index": 0})).unwrap();
    let before = s2.project.clone();
    assert!(s2.execute("color.exportCube", json!({"path": tmp("none.cube")})).is_err());
    assert_eq!(s2.project, before);
    assert!(s.execute("color.exportCube", json!({"path": path, "size": 500})).is_err());
}

#[test]
fn curve_eyedropper_adds_three_points_on_the_curve() {
    use crate::color::add_curve_points;
    let p = add_curve_points(&[], 0.5, true);
    assert_eq!(p.len(), 3);
    assert!(p.iter().all(|q| (q[1] - 0.5).abs() < 1e-6) && (p[0][0] - 0.42).abs() < 1e-6, "{p:?}");
    // a hue near 0 wraps; existing shape is kept under the new points
    let p = add_curve_points(&[[0.5, 0.8]], 0.02, true);
    assert_eq!(p.len(), 4);
    assert!(p.iter().any(|q| (q[0] - 0.94).abs() < 1e-5), "{p:?}");
    assert!(p.iter().all(|q| (q[1] - 0.8).abs() < 1e-5), "{p:?}");
    let p = add_curve_points(&[[0.0, 0.2], [1.0, 0.6]], 0.5, false);
    assert!(p.iter().any(|q| q[0] == 0.5 && (q[1] - 0.4).abs() < 1e-5), "{p:?}");
    // the command samples the matte's hue (red ≈ 0) and adds the points in one undo step
    let (mut s, clip) = matte_with_lumetri("#c03030");
    let history = s.history.undo.len();
    let r = s.execute("color.curveSample", json!({"curve": "hue_vs_sat", "x": 0.5, "y": 0.5})).unwrap();
    assert!(r["at"].as_f64().unwrap() < 0.01, "{r}");
    assert_eq!(r["points"].as_array().unwrap().len(), 3, "{r}");
    assert_eq!(s.history.undo.len(), history + 1);
    let (_, it) = s.active_sequence().unwrap().find_item(clip).unwrap();
    assert_eq!(it.effects[0].param("hue_vs_sat").and_then(|v| v.value.as_curve().map(|c| c.len())), Some(3));
    assert!(s.execute("color.curveSample", json!({"curve": "curve_luma", "x": 0.5, "y": 0.5})).is_err());
}

/// PRJ-026: Interpret Footage ▸ Assume this frame rate. A 24 fps, 48-frame movie interpreted at
/// 48 fps lasts 1 s; the clip already in the sequence keeps its In frame and plays file frame n
/// at n / 48 s; "file" restores it; one undo; bad rates are refused.
#[test]
fn interpret_footage_frame_rate_retimes_media() {
    use assembly_time::{FrameRate, Tick};
    let dir = crate::media_test_util::tmp_dir("interpret-rate");
    let path = dir.join("m.mov");
    crate::media_test_util::make_movie(&path, assembly_media::DemoScene::CityNight, 64, 36, 48);
    let mut s = Session::default();
    let item = s.execute("file.import", json!({"paths": [path.to_string_lossy()]})).unwrap()["items"][0].as_u64().unwrap();
    let id = assembly_project::ItemId(item);
    s.execute("file.newSequence", json!({"name": "S", "fps": 24.0, "width": 64, "height": 36})).unwrap();
    let r24 = FrameRate::FPS_24;
    // the clip starts at file frame 12, 24 frames long
    s.execute(
        "timeline.place",
        json!({"item": item, "track": "V1", "audioTrack": "A1", "time": 0, "sourceIn": r24.tick_of(12).0, "duration": r24.tick_of(24).0}),
    )
    .unwrap();
    let frame = |s: &mut Session, f: i64| {
        s.set_playhead(r24.tick_of(f));
        s.render_program(1.0).unwrap().px
    };
    let file = |s: &mut Session, n: i64| frame(s, n - 12); // file frame n before interpreting
    let (f12, f16, f30) = (file(&mut s, 12), file(&mut s, 16), file(&mut s, 30));
    assert_ne!(f12, f16, "the scene moves");
    s.execute("clip.interpretFootage", json!({"items": [item], "frameRate": 48.0})).unwrap();
    let m = s.project.item(id).unwrap().as_media().unwrap().clone();
    assert_eq!(m.interpret.frame_rate, Some(FrameRate::from_f64(48.0)));
    assert_eq!(m.duration(), Tick(assembly_time::TICKS_PER_SECOND), "48 frames at 48 fps");
    let q = s.active_sequence().unwrap();
    let (a, v) = (&q.audio_tracks[0].items[0], &q.video_tracks[0].items[0]);
    assert_eq!(v.source_in, Tick(assembly_time::TICKS_PER_SECOND / 4), "In stays on file frame 12 (12 / 48 s)");
    assert_eq!(v.duration, r24.tick_of(18), "cut to the media's new end (36 frames left = 18 at 24 fps × 2)");
    assert_eq!((a.source_in, a.duration), (v.source_in, v.duration), "audio re-timed with it");
    // sequence frame k now shows file frame 12 + 2k
    assert_eq!(frame(&mut s, 0), f12);
    assert_eq!(frame(&mut s, 2), f16);
    assert_eq!(frame(&mut s, 9), f30);
    // back to the file's rate: everything as before (the cut-off length stays cut)
    s.execute("clip.interpretFootage", json!({"items": [item], "frameRate": "file"})).unwrap();
    assert_eq!(s.project.item(id).unwrap().as_media().unwrap().interpret.frame_rate, None);
    assert_eq!(s.active_sequence().unwrap().video_tracks[0].items[0].source_in, r24.tick_of(12));
    assert_eq!(frame(&mut s, 4), f16);
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks[0].items[0].duration, r24.tick_of(24), "two undos");
    for bad in [json!(0.0), json!(-24.0), json!("fast"), json!(1e9)] {
        assert!(s.execute("clip.interpretFootage", json!({"items": [item], "frameRate": bad})).is_err(), "{bad}");
    }
}

/// PRJ-031: Interpret Footage ▸ Pixel Aspect Ratio. A 64×36 clip conformed to 2:1 pixels shows
/// 128 wide (it fills a 128×36 sequence, centre on centre, x stretched ×2); "file" restores
/// square pixels; one undo; bad ratios are refused.
#[test]
fn interpret_footage_pixel_aspect_stretches_the_picture() {
    let dir = crate::media_test_util::tmp_dir("interpret-par");
    let path = dir.join("m.mov");
    crate::media_test_util::make_movie(&path, assembly_media::DemoScene::CityNight, 64, 36, 24);
    let mut s = Session::default();
    let item = s.execute("file.import", json!({"paths": [path.to_string_lossy()]})).unwrap()["items"][0].as_u64().unwrap();
    s.execute("file.newSequence", json!({"name": "S", "fps": 24.0, "width": 128, "height": 36})).unwrap();
    s.execute("timeline.place", json!({"item": item, "track": "V1", "time": 0})).unwrap();
    let px = |img: &assembly_render::Image, x: usize| {
        let i = (18 * img.w + x) * 4;
        [img.px[i], img.px[i + 1], img.px[i + 2], img.px[i + 3]]
    };
    let close = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.08);
    let square = s.render_program(1.0).unwrap();
    assert!(px(&square, 8)[3] < 1e-3, "square pixels: the sides are empty");
    let r = s.execute("clip.interpretFootage", json!({"items": [item], "pixelAspect": 2.0})).unwrap();
    assert_eq!(r["pixelAspect"], json!([2, 1]));
    let id = assembly_project::ItemId(item);
    assert_eq!(s.project.item(id).unwrap().as_media().unwrap().display_size(), Some((128, 36)));
    let wide = s.render_program(1.0).unwrap();
    assert!(px(&wide, 2)[3] > 0.99, "2:1 pixels fill the width");
    // output x maps to source column 32 + x / 2 of the square render
    for x in [20usize, 64, 100] {
        assert!(close(px(&wide, x), px(&square, 32 + x / 2)), "x {x}: {:?} vs {:?}", px(&wide, x), px(&square, 32 + x / 2));
    }
    s.execute("clip.interpretFootage", json!({"items": [item], "pixelAspect": "file"})).unwrap();
    assert_eq!(s.render_program(1.0).unwrap().px, square.px);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project.item(id).unwrap().as_media().unwrap().interpret.par, Some((2, 1)));
    s.execute("clip.interpretFootage", json!({"items": [item], "pixelAspect": [10, 11]})).unwrap();
    assert_eq!(s.project.item(id).unwrap().as_media().unwrap().interpret.par, Some((10, 11)));
    for bad in [json!(0.0), json!(50.0), json!("wide"), json!([1, 0]), json!([1])] {
        assert!(s.execute("clip.interpretFootage", json!({"items": [item], "pixelAspect": bad})).is_err(), "{bad}");
    }
}

#[test]
fn fast_color_corrector_auto_levels() {
    let (mut s, clip) = matte_with_lumetri("#303030");
    s.execute("effects.remove", json!({"clip": clip.0, "index": 0})).unwrap();
    s.execute("effects.apply", json!({"clips": [clip.0], "effect": "fast_color_corrector"})).unwrap();
    let idx = s.active_sequence().unwrap().find_item(clip).unwrap().1.effects.iter().position(|e| e.effect == "fast_color_corrector").unwrap();
    let level = |s: &Session, k: &str| s.active_sequence().unwrap().find_item(clip).unwrap().1.effects[idx].param(k).and_then(|p| p.value.as_f64());
    let auto = |s: &mut Session, mode: &str| s.execute("color.fastAuto", json!({"clip": clip.0, "effect": idx, "mode": mode}));
    // a flat grey frame has nothing to stretch: Auto Contrast refuses, no undo step
    let history = s.history.undo.len();
    assert!(auto(&mut s, "contrast").is_err());
    assert_eq!(s.history.undo.len(), history);
    // Auto White: Input White goes to the frame's grey (0x30 = 48), so it renders white; one undo
    auto(&mut s, "white").unwrap();
    assert_eq!(level(&s, "input_white"), Some(48.0));
    assert!(program_centre(&s)[1] > 0.95, "{:?}", program_centre(&s));
    assert_eq!(s.history.undo.len(), history + 1);
    s.execute("edit.undo", json!({})).unwrap();
    // Auto Black: Input Black to 48, the grey goes black
    auto(&mut s, "black").unwrap();
    assert_eq!(level(&s, "input_black"), Some(48.0));
    assert!(program_centre(&s)[1] < 0.05);
    // hostile input
    assert!(auto(&mut s, "sideways").is_err());
    assert!(s.execute("color.fastAuto", json!({"clip": clip.0, "effect": 99, "mode": "black"})).is_err());
    assert!(s.execute("color.fastAuto", json!({"clip": clip.0, "mode": "black"})).is_err());
}

/// CLR-105: Three-Way Color Corrector ▸ Auto White Level sets its Master Input White.
#[test]
fn three_way_color_corrector_auto_levels() {
    let (mut s, clip) = matte_with_lumetri("#303030");
    s.execute("effects.remove", json!({"clip": clip.0, "index": 0})).unwrap();
    s.execute("effects.apply", json!({"clips": [clip.0], "effect": "three_way_color_corrector"})).unwrap();
    let idx = s.active_sequence().unwrap().find_item(clip).unwrap().1.effects.iter().position(|e| e.effect == "three_way_color_corrector").unwrap();
    let history = s.history.undo.len();
    s.execute("color.fastAuto", json!({"clip": clip.0, "effect": idx, "mode": "white"})).unwrap();
    let e = &s.active_sequence().unwrap().find_item(clip).unwrap().1.effects[idx];
    assert_eq!(e.param("input_white").and_then(|p| p.value.as_f64()), Some(48.0));
    assert!(program_centre(&s)[1] > 0.95, "{:?}", program_centre(&s));
    assert_eq!(s.history.undo.len(), history + 1);
    s.execute("edit.undo", json!({})).unwrap();
    assert!(program_centre(&s)[1] < 0.25, "back to the grey");
}

#[test]
fn hsl_key_preset_sets_the_key_in_one_undo_step() {
    let (mut s, clip) = matte_with_lumetri("#d03030");
    let history = s.history.undo.len();
    s.execute("color.hslPreset", json!({"clip": clip.0, "preset": "blue"})).unwrap();
    assert_eq!(lumetri_f(&s, clip, "hsl_hue"), 240.0);
    assert_eq!(lumetri_f(&s, clip, "hsl_hue_range"), 30.0);
    assert_eq!(s.history.undo.len(), history + 1);
    s.execute("color.hslPreset", json!({"preset": "skin"})).unwrap();
    assert_eq!(lumetri_f(&s, clip, "hsl_sat_max"), 60.0);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(lumetri_f(&s, clip, "hsl_hue"), 240.0);
    assert!(s.execute("color.hslPreset", json!({"preset": "plaid"})).is_err());
    assert!(s.execute("color.hslPreset", json!({})).is_err());
    assert_eq!(s.history.undo.len(), history + 1, "refused presets add no undo step");
}

/// CLR-062: a whole colour grade (LUT references, curves, HSL Secondary, wheels) copies to other
/// clips through Copy / Paste Effects and through Paste Attributes, one undo step each.
#[test]
fn lumetri_grade_pastes_completely_including_lut_references() {
    let mut s = demo();
    let a = pick_clip(&mut s);
    let path = tmp("paste-swap.cube");
    std::fs::write(&path, Lut::from_cube(Lut3d::from_fn(9, |c| [c[2], c[1], c[0]])).to_cube()).unwrap();
    s.execute("color.setInputLut", json!({"path": path})).unwrap();
    s.execute("color.setLook", json!({"lut": "builtin:look-monochrome"})).unwrap();
    let idx = s.active_sequence().unwrap().find_item(a).unwrap().1.effects.iter().position(|e| e.effect == "color_grade").unwrap();
    for (param, value) in [
        ("exposure", json!(0.4)),
        ("curve_luma", json!([[0.0, 0.1], [1.0, 0.9]])),
        ("hsl_on", json!(true)),
        ("hsl_hue", json!(200.0)),
        ("hsl_denoise", json!(30.0)),
        ("wheel_shadows", json!([0.2, -0.1])),
    ] {
        s.execute("effects.setParam", json!({"clip": a.0, "effect": idx, "param": param, "value": value})).unwrap();
    }
    let grade = |s: &Session, c: ClipId| {
        s.active_sequence().unwrap().find_item(c).unwrap().1.effects.iter().find(|e| e.effect == "color_grade").map(|e| e.params.clone())
    };
    let want = grade(&s, a).unwrap();
    let v1: Vec<ClipId> = s.active_sequence().unwrap().video_tracks[0].items.iter().map(|i| i.id).collect();
    let (b, c) = (v1[1], v1[2]);
    // Copy / Paste Effects
    s.execute("effects.copy", json!({"clip": a.0, "indices": [idx]})).unwrap();
    let undo = s.history.undo.len();
    s.execute("effects.paste", json!({"clips": [b.0]})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1);
    assert_eq!(grade(&s, b).as_ref(), Some(&want), "every Color Grade parameter, LUT references included");
    // Paste Attributes
    s.state.selection = vec![a];
    s.execute("edit.copy", json!({})).unwrap();
    s.state.selection = vec![c];
    s.execute("edit.pasteAttributes", json!({})).unwrap();
    assert_eq!(grade(&s, c).as_ref(), Some(&want));
    s.execute("edit.undo", json!({})).unwrap();
    assert!(grade(&s, c).is_none_or(|g| g != want), "one undo step");
}

/// CLR-045: `master` targets the master clip's colour grade (the project item's effects): added when
/// missing, LUT / section / reset / HSL preset edits land there (one undo step each), the
/// sequence clip's effects stay untouched and the render shows the grade; sampling commands
/// refuse `master`.
#[test]
fn lumetri_commands_edit_the_master_clip() {
    let mut s = demo();
    let clip = pick_clip(&mut s);
    let item = s.active_sequence().unwrap().find_item(clip).unwrap().1.item;
    let m = item.0;
    let clip_fx = |s: &Session| s.active_sequence().unwrap().find_item(clip).unwrap().1.effects.len();
    let n = clip_fx(&s);
    let master = |s: &Session| s.project.item(item).unwrap().effects.iter().filter(|e| e.effect == "color_grade").cloned().collect::<Vec<_>>();
    let before = mean(&s.render_program(0.125).unwrap());
    let r = s.execute("color.setLook", json!({"master": m, "lut": "builtin:film-silver-mono"})).unwrap();
    assert_eq!(r["master"], m);
    assert_eq!(master(&s).len(), 1, "Color Grade added to the master clip");
    assert_eq!(clip_fx(&s), n, "the sequence clip is untouched");
    let mono = mean(&s.render_program(0.125).unwrap());
    assert!((mono[0] - mono[1]).abs() < 0.01 && (mono[1] - mono[2]).abs() < 0.01, "master look renders: {mono:?}");
    assert!((before[0] - before[2]).abs() > 0.01, "the demo frame is not grey to begin with: {before:?}");
    s.execute("color.setSection", json!({"master": m, "section": "creative", "on": false})).unwrap();
    assert_eq!(master(&s)[0].param("creative_on").unwrap().value.as_bool(), Some(false));
    let off = mean(&s.render_program(0.125).unwrap());
    assert!((off[0] - before[0]).abs() < 0.01, "section off restores the picture");
    s.execute("color.hslPreset", json!({"master": m, "preset": "skin"})).unwrap();
    assert_eq!(master(&s)[0].f64_at("hsl_hue", assembly_time::Tick::ZERO), 22.0);
    s.execute("effects.setParam", json!({"master": m, "effect": "color_grade", "param": "exposure", "value": 2.0})).unwrap();
    s.execute("color.resetSection", json!({"master": m, "section": "basic"})).unwrap();
    assert_eq!(master(&s)[0].f64_at("exposure", assembly_time::Tick::ZERO), 0.0);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(master(&s)[0].f64_at("exposure", assembly_time::Tick::ZERO), 2.0, "reset is one undo step");
    for (cmd, p) in [
        ("color.auto", json!({"master": m})),
        ("color.whiteBalance", json!({"master": m, "x": 0.5, "y": 0.5})),
        ("color.setSection", json!({"master": 999_999, "section": "basic"})),
        ("color.setSection", json!({"master": "x", "section": "basic"})),
        ("color.setSection", json!({"master": m, "effect": 99, "section": "basic"})),
    ] {
        assert!(s.execute(cmd, p.clone()).is_err(), "{cmd} {p}");
    }
    // setLook (adding Color Grade is part of its step), setSection, hslPreset, setParam
    for _ in 0..4 {
        s.execute("edit.undo", json!({})).unwrap();
    }
    assert!(master(&s).is_empty(), "everything undoes, the added Color Grade too");
    assert_eq!(clip_fx(&s), n);
}

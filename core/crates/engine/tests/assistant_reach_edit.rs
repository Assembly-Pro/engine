//! Editing tools opened to the Assistant for interview episodes (multi-camera, loudness and
//! ducking, automatic color): each previews without touching the live session, applies as one
//! native Undo item, and is checked against its typed parameter contract.
use assembly_engine::{Session, podcast_assistant};
use assembly_time::{TICKS_PER_SECOND, Tick};
use serde_json::{Value, json};

fn plan(s: &mut Session, commands: Value) -> Value {
    let c = s.execute("podcast.assistant.context", json!({})).unwrap();
    json!({"revision":c["revision"],"sequence":c["sequence"],"state":c["state"],"commands":commands})
}
fn state(s: &Session) -> Value {
    json!({"project":s.project,"editor":s.state,"revision":s.revision,"undo":s.history.undo.len(),"redo":s.history.redo.len(),"prefs":s.prefs})
}
/// Preview leaves everything untouched; Apply adds exactly one Undo item that restores the project.
fn one_undo(s: &mut Session, commands: Value) -> Value {
    let request = plan(s, commands);
    let before = state(s);
    let project = s.project.clone();
    podcast_assistant::preview_batch(s, &request).unwrap();
    assert_eq!(state(s), before, "preview must preserve live project, view and history");
    let undo = s.history.undo.len();
    let applied = podcast_assistant::apply_batch(s, &request).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "Apply publishes one native Undo item");
    assert_ne!(s.project, project);
    let after = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, project);
    s.redo().unwrap();
    assert_eq!(s.project, after);
    applied
}
fn rejected(s: &mut Session, commands: Value) -> String {
    let request = plan(s, commands);
    let before = state(s);
    let error = podcast_assistant::preview_batch(s, &request).unwrap_err().to_string();
    assert!(podcast_assistant::apply_batch(s, &request).is_err());
    assert_eq!(state(s), before);
    error
}
fn sequence(s: &mut Session) {
    s.execute("file.newSequence", json!({"name":"Episode","width":320,"height":180,"video":2,"audio":2,"fps":30})).unwrap();
}
fn bars(s: &mut Session, seconds: u64) -> Value {
    s.execute("file.newBarsAndTone", json!({"seconds":seconds})).unwrap()["item"].clone()
}
fn place(s: &mut Session, item: &Value, track: &str, at: i64, seconds: i64) -> Vec<u64> {
    let audio = format!("A{}", &track[1..]);
    let r = s
        .execute("timeline.place", json!({"item":item,"track":track,"audioTrack":audio,"time":at*TICKS_PER_SECOND,"duration":seconds*TICKS_PER_SECOND}))
        .unwrap();
    r["clips"].as_array().unwrap().iter().map(|c| c.as_u64().unwrap()).collect()
}

/// An audio-only item (a separate mic), imported natively by the test, not by the Assistant.
fn wav(s: &mut Session) -> Value {
    let (rate, samples) = (48_000u32, 48_000u32 * 2);
    let mut b = Vec::new();
    for (tag, n) in [("RIFF", 36 + samples * 2), ("WAVE", 0)] {
        b.extend(tag.as_bytes());
        if tag == "RIFF" {
            b.extend(n.to_le_bytes());
        }
    }
    b.extend(b"fmt ");
    b.extend(16u32.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(rate.to_le_bytes());
    b.extend((rate * 2).to_le_bytes());
    b.extend(2u16.to_le_bytes());
    b.extend(16u16.to_le_bytes());
    b.extend(b"data");
    b.extend((samples * 2).to_le_bytes());
    for i in 0..samples {
        b.extend((((i as f32 * 0.05).sin() * 8000.0) as i16).to_le_bytes());
    }
    let path = std::env::temp_dir().join(format!("appa-reach-edit-mic-{}.wav", std::process::id()));
    std::fs::write(&path, b).unwrap();
    let r = s.execute("file.import", json!({"paths":[path]})).unwrap();
    std::fs::remove_file(path).unwrap();
    r["items"][0].clone()
}

#[test]
fn opened_tools_are_proposable_with_typed_contracts_and_the_rest_stays_blocked() {
    let mut s = Session::default();
    let mut rows = std::collections::BTreeMap::new();
    let mut offset = 0;
    loop {
        let page = s.execute("podcast.assistant.catalog", json!({"offset":offset,"limit":100})).unwrap();
        for row in page["entries"].as_array().unwrap().iter().filter(|r| r["kind"] == "nativeCommand") {
            rows.insert(row["id"].as_str().unwrap().to_owned(), row.clone());
        }
        match page["nextOffset"].as_u64() {
            Some(n) => offset = n,
            None => break,
        }
    }
    let opened = [
        "clip.createMulticam",
        "clip.mergeClips",
        "clip.synchronize",
        "multicam.cutToCamera",
        "soundCleanup.autoMatch",
        "soundCleanup.generateDucking",
        "sequence.normalizeMixTrack",
        "color.fastAuto",
        "color.applyMatch",
        "color.applyPreset",
        "color.auto",
        "color.curveSample",
        "color.hslKey",
        "color.setInputLut",
        "color.setLook",
        "color.whiteBalance",
        "media.importApproved",
    ];
    for id in opened {
        assert_eq!(rows[id]["proposalAllowed"], true, "{id}");
        let schema = &rows[id]["parameterSchema"];
        assert_eq!(schema["additionalProperties"], false, "{id} needs a typed contract");
        assert!(schema["description"].as_str().unwrap().len() > 20, "{id}");
    }
    for id in ["color.presets", "multicam.grid", "scopes.read"] {
        assert_eq!(rows[id]["queryAllowed"], true, "{id}");
    }
    for id in [
        "file.import",
        "clip.sceneEditDetection",
        "multicam.cutToCamera1",
        "multicam.recordStart",
        "lut.import",
        "color.exportCube",
        "soundCleanup.savePreset",
        "file.exportMedia",
        "project.delete",
        "prefs.set",
        "edit.undo",
    ] {
        assert_eq!(rows[id]["proposalAllowed"], false, "{id} must stay blocked");
        assert_eq!(rows[id]["queryAllowed"], false, "{id} must stay blocked");
    }
    // + the 5 make actions (assistant_make.rs) + 5 3D clip edits (scene3d.add/keyframe/reload/setCode/setControl)
    // + 2 3D Scene layer edits (compose3d.addSceneLayer/convertClip, docs/compose-3d.md)
    // (V1 removed setOverride, the 13 3D editor edits and compose3d.addLabel)
    // + 5 2D code layer edits (compose3d.addCodeLayer, code.setCode/setControl/keyframe; ceiling code-layer-2d;
    //   code.audioToControl, V1 item 2)
    // + podcast.graphic.fromSpec (docs/comp-spec.md)
    // + 2 edit-ops batch edits (sequence.cutList, timeline.placeMany)
    // + sequence.makeShort (make_short.rs)
    // + sequence.reorderRanges (Review big change, audited "big" edit)
    // + 6 caption edits (captions.setWord/setKeyWords/setLook/applyPreset/colorSpeakers/censor, captions round)
    // + shorts.make / episode.make / social.finish (job_commands.rs)
    // + sequence.fromTranscript / sequence.applyEditList / transcript.import (edit_list.rs, transcript import)
    // + captions.emphasize / captions.position (caption_edits.rs)
    // - transcript.set (an alias of transcript.import since the cleanup; no capability row of its own)
    // + podcast.graphic.replay (Chat's code-first graphics, chat-graphics)
    // + 7 version edits (editVersion.rename/hide/show/duplicate/addOption/makeMain/options; edit_versions.rs, "big")
    // + editVersion.setTier (version tiers, 2026-11-30)
    // + timeline.nudge (typed +N / -N frames on selected clips, edit parity TRM-038)
    // + 4 scene alternatives edits (alternatives.create/pick/switch/play, scene_alternatives.rs, 2026-11-30)
    assert_eq!(
        rows.values().filter(|r| r["proposalAllowed"] == true).count(),
        326 + opened.len() + 5 + 5 + 2 + 5 + 1 + 2 + 1 + 1 + 6 + 3 + 3 + 2 - 1 + 1 + 7 + 1 + 1 + 4
    );
    assert_eq!(
        rows.values().filter(|r| r["queryAllowed"] == true).count(),
        39 + 3 + 1 + 7 + 6 + 2 + 1 + 3 + 2 + 2 + 1 + 2 + 2 + 2 + 1 - 7 + 9 + 1 + 1 + 1 + 3 + 4 + 2 + 3
    ); // + media.beats/motion/quality (measure.rs, footage measures); + transcript.speakers/pauses (transcript_answers.rs); + alternatives.list, assistant.lookGallery, looks.text (Chat review 11-30), clip.inspect (Chat overnight G); + analysis.list/find/tools (the Analysis panel, analysis_view.rs); + enhance.tools (the Enhance sheet reads it); + bobblehead.inspect (Chat's head size card, bobblehead.rs); + media.approvedFolders.find (the user's own media by name, media_import.rs); + 9 Chat reads (graphics.style/code.read/code.capture, 5 export settings reads, project.summary); - 7 read commands the v2 cleanup hid from agents (deprecated.rs); + qc.review, sequence.editList; + captions.presets/qc.captions (captions round); + assets.search/import (asset_library.rs); 39: V1 removed transcript.models with the built-in speech-to-text; + moment.resolve (judgment lane), + 7 graphics reads, + the 6 assistant lookups (assistant_lookup.rs), + scene3d.check/guide (V1 removed scene3d.outline/validate, compose3d.guide/validate), + podcast.graphic.toSpec, + file.exportStills/qc.motion/qc.sequence (qc.rs), + transcript.read/outline, + guide.editing/motion, + code.guide; + captions.suggest (caption_match.rs)
}

#[test]
fn multicam_build_merge_sync_and_cut_to_camera_each_land_as_one_undo() {
    let mut s = Session::default();
    let cams: Vec<Value> = (0..3).map(|_| bars(&mut s, 6)).collect();
    let made = one_undo(
        &mut s,
        json!([{"id":"project.select","params":{"items":cams}},{"id":"clip.createMulticam","params":{"items":cams,"method":"in","cameraNames":"enumerate","audio":"camera1"}}]),
    );
    let multicam = made["results"][1]["sequence"].clone();
    assert_eq!(made["results"][1]["cameras"].as_array().unwrap().len(), 3);
    s.execute("project.select", json!({"items":cams})).unwrap();
    s.execute("clip.createMulticam", json!({"items":cams,"method":"in"})).unwrap();
    let mic = wav(&mut s);
    let merged = one_undo(
        &mut s,
        json!([{"id":"project.select","params":{"items":[cams[0], mic]}},{"id":"clip.mergeClips","params":{"items":[cams[0], mic],"method":"in","name":"Merged"}}]),
    );
    assert!(merged["results"][1]["item"].is_u64());

    sequence(&mut s);
    s.execute("source.open", json!({"item":multicam})).unwrap();
    s.execute("source.overwrite", json!({})).unwrap();
    let cut = one_undo(&mut s, json!([{"id":"multicam.cutToCamera","params":{"camera":2,"time":2*TICKS_PER_SECOND}}]));
    assert_eq!(cut["results"][0]["angle"], 1);
    let q = s.active_sequence().unwrap();
    let angles: Vec<_> = q.video_tracks[0].items.iter().map(|i| (i.start, i.multicam.map(|m| m.angle))).collect();
    assert!(angles.contains(&(Tick(2 * TICKS_PER_SECOND), Some(1))), "camera 2 from the cut point: {angles:?}");

    let mut s = Session::default();
    sequence(&mut s);
    let (a, b) = (bars(&mut s, 6), bars(&mut s, 6));
    let first = place(&mut s, &a, "V1", 0, 4);
    let second = place(&mut s, &b, "V2", 2, 4);
    let synced = one_undo(&mut s, json!([{"id":"clip.synchronize","params":{"method":"in","clips":[first[0], second[0]],"track":"V1"}}]));
    assert!(synced["results"][0]["clips"].is_array());
}

#[test]
fn loudness_match_ducking_and_mix_normalize_land_as_one_undo() {
    let mut s = Session::default();
    sequence(&mut s);
    let (voice, music) = (bars(&mut s, 4), bars(&mut s, 4));
    place(&mut s, &voice, "V1", 0, 4);
    place(&mut s, &music, "V2", 0, 4);
    let q = s.active_sequence().unwrap();
    let audio: Vec<u64> = q.audio_tracks.iter().filter_map(|t| t.items.first()).map(|i| i.id.0).collect();
    assert_eq!(audio.len(), 2, "bars and tone places sound on A1 and A2");
    s.execute("soundCleanup.setType", json!({"clips":[audio[0]],"type":"dialogue"})).unwrap();
    s.execute("soundCleanup.setType", json!({"clips":[audio[1]],"type":"music"})).unwrap();
    let applied = one_undo(
        &mut s,
        json!([
            {"id":"soundCleanup.autoMatch","params":{"clips":[audio[0]],"target":-20.0}},
            {"id":"soundCleanup.generateDucking","params":{"clips":[audio[1]]}},
            {"id":"sequence.normalizeMixTrack","params":{"db":-1.0}}
        ]),
    );
    assert_eq!(applied["results"][0]["clips"][0]["targetLufs"], -20.0);
    assert!(!applied["results"][1]["clips"][0]["keyframes"].as_array().unwrap().is_empty());
    assert!(applied["results"][2]["peakDb"].as_f64().unwrap() <= -0.9);
    let q = s.active_sequence().unwrap();
    let music = q.audio_tracks[1].items[0].clone();
    assert!(!music.effect("volume").unwrap().param("level").unwrap().keyframes.is_empty());
}

#[test]
fn auto_color_shot_match_eyedroppers_presets_and_looks_land_as_one_undo() {
    let mut s = Session::default();
    sequence(&mut s);
    let (a, b) = (bars(&mut s, 4), bars(&mut s, 4));
    let first = place(&mut s, &a, "V1", 0, 2)[0];
    let second = place(&mut s, &b, "V1", 2, 2)[0];
    s.execute("effects.apply", json!({"clips":[first],"effect":"fast_color_corrector"})).unwrap();
    let cc = s
        .active_sequence()
        .unwrap()
        .find_item(assembly_project::ClipId(first))
        .unwrap()
        .1
        .effects
        .iter()
        .position(|e| e.effect == "fast_color_corrector")
        .unwrap();
    let presets = s.execute("podcast.assistant.query", json!({"id":"color.presets","params":{}})).unwrap();
    let preset = presets["result"]["presets"][0]["name"].clone();
    // Frame samplers read the clip under the playhead, so each shot is its own reviewed batch.
    s.set_playhead(Tick(TICKS_PER_SECOND));
    let applied = one_undo(
        &mut s,
        json!([
            {"id":"color.auto","params":{"clip":first}},
            {"id":"color.whiteBalance","params":{"clip":first,"x":0.05,"y":0.3}},
            {"id":"color.hslKey","params":{"clip":first,"x":0.05,"y":0.3,"mode":"set"}},
            {"id":"color.curveSample","params":{"clip":first,"curve":"hue_vs_sat","x":0.05,"y":0.3}},
            {"id":"color.fastAuto","params":{"clip":first,"effect":cc,"mode":"contrast"}}
        ]),
    );
    assert_eq!(applied["applied"], 5);
    s.set_playhead(Tick(3 * TICKS_PER_SECOND));
    let applied = one_undo(
        &mut s,
        json!([
            {"id":"color.applyMatch","params":{"clip":second,"referenceTime":TICKS_PER_SECOND}},
            {"id":"color.applyPreset","params":{"name":preset,"clips":[second]}},
            {"id":"color.setLook","params":{"clip":second,"lut":""}},
            {"id":"color.setInputLut","params":{"clip":second,"lut":""}}
        ]),
    );
    assert_eq!(applied["applied"], 4);
    let q = s.active_sequence().unwrap();
    assert!(q.find_item(assembly_project::ClipId(first)).unwrap().1.effects.iter().any(|e| e.effect == "color_grade"));
    assert!(q.find_item(assembly_project::ClipId(second)).unwrap().1.effects.iter().filter(|e| e.effect == "color_grade").count() >= 2);
}

#[test]
fn contracts_reject_file_paths_page_relative_cameras_and_out_of_bounds_values() {
    let mut s = Session::default();
    sequence(&mut s);
    let item = bars(&mut s, 2);
    let clip = place(&mut s, &item, "V1", 0, 2)[0];
    for command in [
        json!({"id":"color.setLook","params":{"clip":clip,"path":"/etc/hosts"}}),
        json!({"id":"color.setInputLut","params":{"clip":clip,"path":"look.cube"}}),
        json!({"id":"multicam.cutToCamera","params":{"camera":1,"pageRelative":true}}),
        json!({"id":"multicam.cutToCamera","params":{"camera":17}}),
        json!({"id":"multicam.cutToCamera","params":{"camera":"2"}}),
        json!({"id":"soundCleanup.autoMatch","params":{"target":5.0}}),
        json!({"id":"sequence.normalizeMixTrack","params":{"db":1000.0}}),
        json!({"id":"color.whiteBalance","params":{"clip":clip,"x":1.0,"y":0.5}}),
        json!({"id":"color.whiteBalance","params":{"clip":clip,"x":0.5}}),
        json!({"id":"color.fastAuto","params":{"clip":clip,"effect":0,"mode":"gamma"}}),
        json!({"id":"clip.createMulticam","params":{"items":[item],"method":"clap"}}),
        json!({"id":"clip.createMulticam","params":{"items":(0..17).collect::<Vec<_>>()}}),
        json!({"id":"clip.synchronize","params":{"method":"in","track":"X9"}}),
        json!({"id":"clip.synchronize","params":{"method":"in","wait":true}}),
    ] {
        let error = rejected(&mut s, json!([command]));
        assert!(error.contains("parameterSchema"), "contract, not native, rejects {command}: {error}");
    }
}

#[test]
fn read_side_queries_leave_the_live_session_untouched() {
    let mut s = Session::default();
    sequence(&mut s);
    let item = bars(&mut s, 2);
    place(&mut s, &item, "V1", 0, 2);
    for (id, params) in [("color.presets", json!({})), ("multicam.grid", json!({})), ("scopes.read", json!({"scopes":["histogram"]}))] {
        let before = state(&s);
        let result = s.execute("podcast.assistant.query", json!({"id":id,"params":params})).unwrap();
        assert_eq!(result["id"], id);
        assert_eq!(state(&s), before, "{id}");
    }
}

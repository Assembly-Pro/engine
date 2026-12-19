use assembly_engine::{Services, Session};
use assembly_media::{Generator, generators::GeneratorSource};
use assembly_project::{ItemId, ItemKind};
use assembly_time::{FrameRate, Tick};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

struct Files(BTreeMap<String, Vec<u8>>);
impl Services for Files {
    fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
        self.0.get(path).cloned().ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))
    }
    fn write_file(&self, _: &str, _: &[u8]) -> std::io::Result<()> {
        panic!("Import must never write into the episode package");
    }
}

fn fixture(change: impl FnOnce(&mut BTreeMap<String, Vec<u8>>)) -> Session {
    let mut files = BTreeMap::new();
    for (folder, title, media) in [("/a", "Design Conversations", "voice.wav"), ("/b", "Science Weekly", "video.camera")] {
        let sheet = json!({"version":2,"episode":{"id":folder,"title":title,"durationSeconds":6,
            "sources":[{"id":"main","role":if folder == "/a" { "audio" } else { "video" },"file":media}],
            "speakers":[{"id":7,"name":"Morgan"}]},"edits":[
            {"id":"topic","kind":"topic","start":0,"label":"Opening","status":"approved"},
            {"id":"cut","kind":"cut","start":2,"end":3,"label":"Repeat","status":"approved","applied":true},
            {"id":"future","kind":"future_edit","start":4,"label":"Future feature","status":"pending","custom":{"value":42}}
        ],"custom":{"keep":"exactly"}});
        files.insert(format!("{folder}/edits.json"), serde_json::to_vec_pretty(&sheet).unwrap());
        files.insert(
            format!("{folder}/transcript.json"),
            serde_json::to_vec(&json!({"words":[
                {"word":"Hello,","start":1,"end":1.5,"speaker":7,"confidence":0.8},
                {"word":"podcast.","start":4,"end":5,"speaker":7}
            ]}))
            .unwrap(),
        );
        files.insert(format!("{folder}/graphics-edits.json"), br#"{ "overlays": [{"element":"chart","custom":"retain"}] }"#.to_vec());
        let bytes = if folder == "/a" { assembly_media::wav::write_wav16(&vec![0.1; 6 * 8000], 1, 8000) } else { vec![1, 2, 3] };
        files.insert(format!("{folder}/{media}"), bytes);
    }
    change(&mut files);
    let s = Session::new(Arc::new(Files(files)));
    s.media.register_opener(|name, _| {
        name.ends_with(".camera").then(|| {
            Ok(Arc::new(GeneratorSource::new(Generator::BarsAndTone, 640, 360, FrameRate::FPS_25, Tick::from_seconds_f64(6.0))) as assembly_media::SharedSource)
        })
    });
    s
}

#[test]
fn fresh_import_generates_native_pauses_once_and_keeps_history_authoritative() {
    let mut s = fixture(|files| {
        revise_sheet(files, "/a", |sheet| sheet["edits"] = json!([]));
        files.insert(
            "/a/transcript.json".into(),
            serde_json::to_vec(&json!({"words":[
                {"word":"One","start":0,"end":0.2,"speaker":0},
                {"word":"sentence.","start":0.8,"end":1.2,"speaker":0},
                {"word":"Next.","start":2.1,"end":2.4,"speaker":0},
                {"word":"Turn.","start":3.5,"end":4,"speaker":1}
            ]}))
            .unwrap(),
        );
    });
    let source_sheet = s.services.read_file("/a/edits.json").unwrap();
    let before = s.project.clone();
    assert_eq!(s.execute("podcast.episode.inspectPackage", json!({"path":"/a"})).unwrap()["edits"], json!([]));
    assert_eq!(s.project, before, "package inspection never generates or saves decisions");
    let result = s.execute("podcast.episode.import", json!({"path":"/a"})).unwrap();
    let source = ItemId(result["sequence"].as_u64().unwrap());
    assert_eq!(result["cuts"].as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap()).collect::<Vec<_>>(), vec!["pause-325", "pause-1450", "pause-2725"]);
    assert_eq!(result["cuts"].as_array().unwrap().iter().filter(|e| e["included"] == true).count(), 3);
    assert_eq!(s.active_sequence().unwrap().duration(), Tick::from_seconds_f64(6.0));
    assert_eq!(s.history.undo.len(), 1, "import and pause generation share one Undo");
    assert_eq!(s.services.read_file("/a/edits.json").unwrap(), source_sheet);
    let imported = s.project.clone();
    assert_eq!(*imported, assembly_format::decode(&assembly_format::encode(&imported, true).unwrap()).unwrap().project);
    s.undo().unwrap();
    assert_eq!(s.project, before);
    assert!(s.execute("podcast.episode.panelInspect", json!({})).is_err());
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, imported);
    assert_eq!(s.state.active_sequence, Some(source), "Redo reopens an imported episode");
    assert!(s.state.open_sequences.contains(&source));
    assert!(s.execute("podcast.episode.import", json!({"path":"/a"})).is_err());
    assert_eq!(s.project, imported);
    assert_eq!(s.execute("podcast.episode.applyCuts", json!({})).unwrap()["removedSeconds"], json!(1.2));
    assert_eq!(s.project.sequence(source), imported.sequence(source));
    s.undo().unwrap();
    assert_eq!(s.project, imported);
    // A native snapshot without suggestions remains authoritative during panel
    // hydration and after reopening; it must not rerun the source loader's generator.
    s.edit("Remove native pause suggestions", |project, _| {
        let record = project.podcast_episodes.get_mut(&source).unwrap();
        let mut sheet: Value = serde_json::from_str(&record.documents["edits.json"]).unwrap();
        sheet["edits"] = json!([]);
        record.documents.insert("edits.json".into(), sheet.to_string().into());
        Ok(())
    })
    .unwrap();
    let empty = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, imported);
    s.redo().unwrap();
    assert_eq!(s.project, empty);
    let history = s.history.undo.len();
    assert_eq!(s.execute("podcast.episode.inspect", json!({})).unwrap()["cuts"], json!([]));
    assert_eq!(s.execute("podcast.episode.panelInspect", json!({})).unwrap()["sheet"]["edits"], json!([]));
    assert_eq!(s.project, empty);
    assert_eq!(s.history.undo.len(), history);
    let reopened = assembly_format::decode(&assembly_format::encode(&empty, true).unwrap()).unwrap().project;
    s.project = Arc::new(reopened);
    assert_eq!(s.execute("podcast.episode.panelInspect", json!({})).unwrap()["sheet"]["edits"], json!([]));
    assert_eq!(s.project, empty);
    assert_eq!(s.services.read_file("/a/edits.json").unwrap(), source_sheet);
}

#[test]
fn original_panel_structure_and_clip_keep_synchronized_video_and_source() {
    let mut s = fixture(|_| {});
    let import = s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let source = ItemId(import["sequence"].as_u64().unwrap());
    let original = s.project.clone();
    let history = s.history.undo.len();
    let out = s.execute("podcast.episode.applyStructure", json!({"trims":[{"start":0,"end":1},{"start":5,"toEnd":true}]})).unwrap();
    let id = ItemId(out["sequence"].as_u64().unwrap());
    let q = s.project.sequence(id).unwrap();
    assert_eq!(q.duration(), Tick::from_seconds_f64(4.0));
    assert_eq!(q.video_tracks[0].items[0].source_in, Tick::from_seconds_f64(1.0));
    assert_eq!(q.video_tracks[0].items[0].link, q.audio_tracks[0].items[0].link);
    assert_eq!(s.project.sequence(source), original.sequence(source));
    assert_eq!(s.history.undo.len(), history + 1);
    s.undo().unwrap();
    assert_eq!(s.project, original);
    let clip = s.execute("podcast.episode.buildClip", json!({"name":"Two moments","segments":[{"start":0.5,"end":1.5},{"start":4,"end":5}]})).unwrap();
    let q = s.project.sequence(ItemId(clip["sequenceId"].as_u64().unwrap())).unwrap();
    assert!((q.duration().seconds() - 2.0).abs() < 0.041);
    assert_eq!(q.video_tracks[0].items.len(), 2);
    assert_eq!(q.audio_tracks[0].items.len(), 2);
    for (v, a) in q.video_tracks[0].items.iter().zip(&q.audio_tracks[0].items) {
        assert_eq!(v.source_in, a.source_in);
        assert_eq!(v.start, a.start);
        assert_eq!(v.duration, a.duration);
        assert_eq!(v.link, a.link);
    }
    assert_eq!(s.project.sequence(source), original.sequence(source));
    let saved = s.project.clone();
    assert_eq!(*saved, assembly_format::decode(&assembly_format::encode(&saved, true).unwrap()).unwrap().project);
    s.undo().unwrap();
    assert_eq!(s.project, original);
    s.redo().unwrap();
    assert_eq!(s.project, saved);
}

#[test]
fn original_panel_timeline_rejects_invalid_ranges_and_sync_without_mutation() {
    let mut s = fixture(|_| {});
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let initial = s.project.clone();
    for payload in [
        json!({"trims":[{"start":0,"end":6}]}),
        json!({"trims":[{"start":4,"end":3}]}),
        json!({"trims":[{"start":-1,"end":2}]}),
        json!({"trims":[{"start":1,"end":99}]}),
        json!({"trims":[{"start":1,"end":1.001}]}),
        json!({"inserts":[{"at":99,"path":"/b/video.camera"}]}),
    ] {
        assert!(s.execute("podcast.episode.applyStructure", payload).is_err());
        assert_eq!(s.project, initial);
    }
    assert!(s.execute("podcast.episode.buildClip", json!({"name":"Invalid","segments":[{"start":4,"end":8}]})).is_err());
    assert_eq!(s.project, initial);
    let id = s.state.active_sequence.unwrap();
    s.edit("Unsync track", |project, _| {
        project.sequence_mut(id).unwrap().audio_tracks[0].sync_lock = false;
        Ok(())
    })
    .unwrap();
    let unsynced = s.project.clone();
    assert!(s.execute("podcast.episode.applyStructure", json!({"trims":[{"start":0,"end":1}]})).is_err());
    assert_eq!(s.project, unsynced);
}

#[test]
fn original_panel_state_preserves_fields_and_uses_one_native_undo() {
    let mut s = fixture(|_| {});
    s.execute("podcast.episode.import", json!({"path":"/a"})).unwrap();
    s.execute("podcast.episode.reviewCut", json!({"id":"cut","status":"skipped"})).unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    let records = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
    assert_eq!(records["sheet"]["edits"][1]["status"], "dismissed");
    assert_eq!(records["documents"]["edits.json"]["custom"]["keep"], "exactly");
    assert_eq!(records["source"]["packagePath"], "/a/edits.json");
    let mut sheet = records["sheet"].clone();
    sheet["structure"] = json!({"templateName":"My show","segments":[{"id":"opening","type":"content","start":0,"end":6}]});
    sheet["captionStyle"] = json!({"font":"Test sans","future":{"keep":true}});
    let payload = json!({"label":"Choose panel styles","sheet":sheet,"overrides":{"layout":{"speakers":1,"gap":0.02},"graphicsTriage":{"style":{"graphic-1":"editorial"}}},
        "panelState":{"ct-caption-profiles":"[{\"name\":\"My look\"}]","ct-gfxtriage:/a":"{\"style\":{\"graphic-1\":\"editorial\"}}"}});
    assert_eq!(s.execute("podcast.episode.savePanelState", payload.clone()).unwrap()["saved"], true);
    assert_eq!(s.history.undo.len(), history + 1);
    let after = s.project.clone();
    let records = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
    assert_eq!(records["sheet"]["custom"]["keep"], "exactly");
    assert_eq!(records["sheet"]["edits"][2]["custom"]["value"], 42);
    assert_eq!(records["sheet"]["edits"][1]["status"], "dismissed");
    assert_eq!(records["documents"]["panel-state.json"]["ct-caption-profiles"], "[{\"name\":\"My look\"}]");
    assert_eq!(s.execute("podcast.episode.savePanelState", payload).unwrap()["saved"], false);
    assert_eq!(s.history.undo.len(), history + 1, "original render-triggered saves must not fill history");
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, after);
    let reopened = assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project;
    assert_eq!(*s.project, reopened);
}

#[test]
fn original_panel_transcript_save_updates_native_words_and_rolls_back_invalid_edits() {
    let mut s = fixture(|_| {});
    s.execute("podcast.episode.import", json!({"path":"/a"})).unwrap();
    let initial = s.project.clone();
    let records = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
    let mut transcript = records["documents"]["transcript.json"].clone();
    transcript["words"][0]["word"] = json!("Welcome,");
    transcript["words"][0]["confidence"] = json!(1.0);
    let mut sheet = records["sheet"].clone();
    sheet["episode"]["speakers"].as_array_mut().unwrap().push(json!({"id":8,"name":"Taylor"}));
    transcript["words"][0]["speaker"] = json!(8);
    s.execute("podcast.episode.savePanelState", json!({"sheet":sheet,"transcript":transcript})).unwrap();
    let native = assembly_engine::transcript::sequence_words(&s);
    assert_eq!(native[0].text, "Welcome,");
    assert_eq!(native[0].speaker.as_deref(), Some("Taylor"));
    let saved = s.project.clone();
    let history = s.history.undo.len();
    let mut invalid = transcript.clone();
    invalid["words"][1]["start"] = json!(3.5);
    assert!(s.execute("podcast.episode.savePanelState", json!({"transcript":invalid,"panelState":{"ct-test":"must not save"}})).is_err());
    assert_eq!(s.project, saved);
    assert_eq!(s.history.undo.len(), history);
    invalid = transcript.clone();
    invalid["words"].as_array_mut().unwrap().pop();
    assert!(s.execute("podcast.episode.savePanelState", json!({"transcript":invalid})).is_err());
    assert_eq!(s.project, saved);
    s.undo().unwrap();
    assert_eq!(s.project, initial);
}

#[test]
fn original_panel_state_rejects_cross_episode_paths_and_invalid_decisions() {
    let mut s = fixture(|_| {});
    s.execute("podcast.episode.import", json!({"path":"/a"})).unwrap();
    let initial = s.project.clone();
    let history = s.history.undo.len();
    let records = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
    let mut changed = records["sheet"].clone();
    changed["episode"]["id"] = json!("/other");
    for payload in [
        json!({"sheet":changed}),
        json!({"documents":{"../../edits.json":{}}}),
        json!({"overrides":{"episodeId":"/other"}}),
        json!({"panelState":{"ct-test":17}}),
        json!({"sheet":{"edits":[{"id":"new","kind":"cut","start":4,"end":3,"status":"approved"}]}}),
        json!({"sheet":{"edits":[{"id":"new","kind":"cut","start":0,"end":90,"status":"approved"}]}}),
    ] {
        assert!(s.execute("podcast.episode.savePanelState", payload).is_err());
        assert_eq!(s.project, initial);
        assert_eq!(s.history.undo.len(), history);
    }
    s.execute("podcast.episode.applyCuts", json!({})).unwrap();
    let edited = s.project.clone();
    s.execute("podcast.episode.savePanelState", json!({"panelState":{"ct-test":"edited style"}})).unwrap();
    assert_eq!(s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["panel-state.json"]["ct-test"], "edited style");
    s.undo().unwrap();
    assert_eq!(s.project, edited);
    let mut changed = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["sheet"].clone();
    changed["edits"][0]["label"] = json!("Changed source decision");
    assert!(s.execute("podcast.episode.savePanelState", json!({"sheet":changed})).is_err());
    assert_eq!(s.project, edited);
}

#[test]
fn imports_two_unrelated_episodes_into_native_media_transcript_and_records() {
    let mut s = fixture(|_| {});
    s.execute("file.newSequence", json!({"name":"Existing work"})).unwrap();
    let original = s.project.clone();
    let a = s.execute("podcast.episode.import", json!({"path":"/a"})).unwrap();
    let a_seq = ItemId(a["sequence"].as_u64().unwrap());
    let a_media = ItemId(a["media"].as_u64().unwrap());
    let sequence = s.project.sequence(a_seq).unwrap();
    assert_eq!(sequence.duration(), Tick::from_seconds_f64(6.0), "saved cut must not apply on import");
    assert_eq!(sequence.audio_tracks[0].items.len(), 1);
    assert_eq!(sequence.markers.len(), 3, "unknown edit kinds remain plain markers");
    assert_eq!(sequence.settings.width, 1920, "audio podcasts must not inherit the old vertical fixture");
    assert_eq!(s.project.transcripts[&a_media].speakers[0].name, "Morgan");
    assert_eq!(s.project.transcripts[&a_media].words[0].start, Tick::from_seconds_f64(1.0));
    assert_eq!(a["edits"][1]["applied"], true, "original decisions remain intact, distinct from native application");
    assert_eq!(a["timeline"], "source");
    assert!(s.project.podcast_episodes[&a_seq].documents["graphics-edits.json"].contains("\"custom\":\"retain\""));
    let imported = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, original, "one undo removes the complete import");
    s.redo().unwrap();
    assert_eq!(s.project, imported);
    let b = s.execute("podcast.episode.import", json!({"path":"/b/edits.json"})).unwrap();
    let b_seq = ItemId(b["sequence"].as_u64().unwrap());
    let q = s.project.sequence(b_seq).unwrap();
    assert_eq!((q.settings.width, q.settings.height, q.settings.frame_rate), (640, 360, FrameRate::FPS_25));
    assert_eq!(q.video_tracks[0].items[0].source_in, Tick::ZERO);
    assert_eq!(q.video_tracks[0].items[0].link, q.audio_tracks[0].items[0].link);
    assert!(q.video_tracks[0].items[0].link.is_some());
    assert_eq!(s.project.podcast_episodes.len(), 2);
    let saved = assembly_format::encode(&s.project, true).unwrap();
    let reopened = assembly_format::decode(&saved).unwrap().project;
    assert_eq!(*s.project, reopened, "all decision documents survive save/reopen");
    assert!(matches!(s.project.item(a_media).unwrap().kind, ItemKind::Media(_)));
    let before = s.project.clone();
    assert!(s.execute("podcast.episode.import", json!({"path":"/a"})).is_err());
    assert_eq!(s.project, before, "repeated import must not duplicate work");
    s.execute("podcast.graphic.add", json!({"title":"Reusable title"})).unwrap();
    assert_eq!(s.project.podcast_graphics.len(), 1, "imported episodes use the same embedded graphics engine");
}

#[test]
fn review_preview_is_read_only_clamped_and_rejects_gaps_and_bad_ids() {
    let mut s = fixture(|files| {
        revise_sheet(files, "/a", |sheet| {
            sheet["edits"].as_array_mut().unwrap().extend([
                json!({"id":"opening","kind":"cut","start":0,"end":0.2,"status":"pending"}),
                json!({"id":"closing","kind":"cut","start":5.8,"end":6,"status":"pending"}),
            ]);
        });
    });
    s.execute("podcast.episode.import", json!({"path":"/a"})).unwrap();
    s.set_playhead(Tick::from_seconds_f64(4.0));
    let original = s.project.clone();
    let history = s.history.undo.len();
    let ranges = |pairs: &[(f64, f64)]| -> Value {
        json!(pairs.iter().map(|&(a, b)| assembly_time::TimeRange::from_bounds(Tick::from_seconds_f64(a), Tick::from_seconds_f64(b))).collect::<Vec<_>>())
    };
    for (ids, after, expected) in [
        (json!(["cut"]), false, ranges(&[(1.0, 4.0)])),
        (json!(["cut"]), true, ranges(&[(1.0, 2.0), (3.0, 4.0)])),
        (json!(["opening"]), true, ranges(&[(0.2, 1.2)])),
        (json!(["closing"]), true, ranges(&[(4.8, 5.8)])),
    ] {
        let plan = s.execute("podcast.episode.previewCuts", json!({"ids":ids,"after":after})).unwrap();
        assert_eq!(plan["segments"], expected);
    }
    for params in [
        json!({"ids":[],"after":true}),
        json!({"ids":["missing"],"after":true}),
        json!({"ids":["cut","cut"],"after":true}),
        json!({"ids":[12],"after":true}),
        json!({"ids":["cut"],"after":"true"}),
    ] {
        assert!(s.execute("podcast.episode.previewCuts", params).is_err());
    }
    assert_eq!(s.project, original);
    assert_eq!(s.history.undo.len(), history);
    assert_eq!(s.playhead(), Tick::from_seconds_f64(4.0));
    // Endpoints still match, but a manual lift left a hole inside the sentence.
    s.edit_sequence("Lift middle", |seq, ctx, _| {
        let head = &mut seq.audio_tracks[0].items[0];
        let mut tail = head.clone();
        head.duration = Tick::from_seconds_f64(2.0);
        tail.id = assembly_project::ClipId(ctx.alloc());
        tail.start = Tick::from_seconds_f64(3.0);
        tail.source_in = tail.start;
        tail.duration = Tick::from_seconds_f64(3.0);
        seq.audio_tracks[0].items.push(tail);
        Ok(())
    })
    .unwrap();
    let lifted = s.project.clone();
    let history = s.history.undo.len();
    assert!(s.execute("podcast.episode.previewCuts", json!({"ids":["cut"],"after":false})).is_err());
    // After legitimately skips exactly that missing span, so both retained ranges work.
    assert!(s.execute("podcast.episode.previewCuts", json!({"ids":["cut"],"after":true})).is_ok());
    assert_eq!(s.project, lifted);
    assert_eq!(s.history.undo.len(), history);
}

#[test]
fn malformed_or_incomplete_packages_leave_existing_work_and_undo_unchanged() {
    for case in 0..8 {
        let mut s = fixture(|files| {
            let path = "/a/edits.json";
            let mut sheet: Value = serde_json::from_slice(&files[path]).unwrap();
            match case {
                0 => {
                    files.remove("/a/voice.wav");
                }
                1 => {
                    sheet["episode"]["durationSeconds"] = json!(500);
                }
                2 => {
                    sheet["edits"][0]["start"] = json!(-1);
                }
                3 => {
                    sheet["episode"]["sources"][0]["file"] = json!("../b/video.camera");
                }
                4 => {
                    files.insert("/a/transcript.json".into(), b"{bad".to_vec());
                }
                5 => {
                    sheet["version"] = json!(900);
                }
                6 => {
                    sheet["episode"]["sources"] = json!([]);
                }
                _ => {
                    files.insert("/a/graphics-edits.json".into(), vec![b' '; 16 * 1024 * 1024 + 1]);
                }
            }
            files.insert(path.into(), serde_json::to_vec(&sheet).unwrap());
        });
        s.execute("file.newSequence", json!({"name":"Unsaved work"})).unwrap();
        let before = s.project.clone();
        let state = s.state.clone();
        let result = s.execute("podcast.episode.import", json!({"path":"/a"}));
        assert!(result.is_err(), "case {case} should fail");
        assert_eq!(s.project, before);
        assert_eq!(s.state.active_sequence, state.active_sequence);
        s.undo().unwrap();
        assert_eq!(s.project.sequences().count(), 0, "failed import must add no undo step");
    }
}

#[test]
fn inspection_is_read_only_and_optional_transcript_is_reported() {
    let mut s = fixture(|files| {
        files.remove("/a/transcript.json");
    });
    let before = s.project.clone();
    let read = s.execute("podcast.episode.inspectPackage", json!({"path":"/a"})).unwrap();
    assert_eq!(s.project, before);
    assert!(!s.history.can_undo());
    assert!(read["warnings"].as_array().unwrap().iter().any(|v| v.as_str().unwrap().contains("No transcript")));
    let imported = s.execute("podcast.episode.import", json!({"path":"/a"})).unwrap();
    let seq = ItemId(imported["sequence"].as_u64().unwrap());
    s.state.project_selection = vec![seq];
    let copy = s.execute("edit.duplicate", json!({})).unwrap();
    let copy = ItemId(copy["items"][0].as_u64().unwrap());
    assert_eq!(s.project.podcast_episodes[&seq], s.project.podcast_episodes[&copy]);
    s.execute("project.delete", json!({"items":[copy.0]})).unwrap();
    assert!(!s.project.podcast_episodes.contains_key(&copy));
    s.undo().unwrap();
    assert!(s.project.podcast_episodes.contains_key(&copy));
}

#[test]
fn saved_record_navigation_follows_trims_and_rejects_removed_source_time() {
    let mut s = fixture(|_| {});
    s.execute("podcast.episode.import", json!({"path":"/a"})).unwrap();
    s.edit_sequence("Trim opening", |sequence, _, _| {
        let clip = &mut sequence.audio_tracks[0].items[0];
        clip.source_in = Tick::from_seconds_f64(1.0);
        clip.duration = Tick::from_seconds_f64(5.0);
        Ok(())
    })
    .unwrap();
    s.execute("podcast.episode.seek", json!({"seconds":2})).unwrap();
    assert_eq!(s.playhead(), Tick::from_seconds_f64(1.0));
    assert!(s.execute("podcast.episode.seek", json!({"seconds":0.5})).is_err());
    assert_eq!(s.playhead(), Tick::from_seconds_f64(1.0), "removed source time must not seek elsewhere");
}

fn revise_sheet(files: &mut BTreeMap<String, Vec<u8>>, folder: &str, update: impl FnOnce(&mut Value)) {
    let path = format!("{folder}/edits.json");
    let mut sheet: Value = serde_json::from_slice(&files[&path]).unwrap();
    update(&mut sheet);
    files.insert(path, serde_json::to_vec(&sheet).unwrap());
}

#[test]
fn review_apply_union_refined_ranges_preserves_source_graphics_and_undo_save() {
    let mut s = fixture(|files| {
        revise_sheet(files, "/a", |sheet| {
            sheet["edits"].as_array_mut().unwrap().extend([
                json!({"id":"overlap","kind":"cut","start":2.5,"end":3.5,"status":"pending"}),
                json!({"id":"refined","kind":"cut","start":0,"end":0.2,"aiRefined":{"start":0.25,"end":0.75},"status":"approved"}),
                json!({"id":"pending","kind":"cut","start":4,"end":4.25,"status":"pending"}),
            ]);
        })
    });
    let imported = s.execute("podcast.episode.import", json!({"path":"/a"})).unwrap();
    let source = ItemId(imported["sequence"].as_u64().unwrap());
    // An existing embedded title must stay in the edit, moving with the retained content.
    s.execute("podcast.graphic.add", json!({"time":Tick::from_seconds_f64(4.5).0,"duration":1.5,"title":"Closing"})).unwrap();
    let original = s.project.clone();
    s.execute("podcast.episode.reviewCut", json!({"id":"overlap","status":"approved"})).unwrap();
    s.execute("podcast.episode.reviewCut", json!({"id":"pending","status":"skipped"})).unwrap();
    s.undo().unwrap();
    assert!(!s.project.podcast_episodes[&source].cut_review.contains_key("pending"));
    s.redo().unwrap();
    let reviewed = s.project.clone();
    let out = s.execute("podcast.episode.applyCuts", json!({})).unwrap();
    let edited = ItemId(out["sequence"].as_u64().unwrap());
    // A graphic means this timeline snaps to its 30 fps grid: .25 -> .2333, .75 -> .7333.
    assert!((out["removedSeconds"].as_f64().unwrap() - 2.0).abs() < 1e-6);
    assert_eq!(s.project.sequence(edited).unwrap().duration(), Tick::from_seconds_f64(4.0));
    assert_eq!(s.project.sequence(source), reviewed.sequence(source));
    assert_eq!(s.project.podcast_episodes[&source], reviewed.podcast_episodes[&source]);
    assert_eq!(s.project.podcast_episodes[&edited].documents, original.podcast_episodes[&source].documents);
    assert_eq!(s.project.podcast_episodes[&edited].applied_cuts.len(), 2, "overlapping cuts merged once");
    let q = s.active_sequence().unwrap();
    let audio = &q.audio_tracks[0].items;
    assert_eq!(audio.len(), 3);
    assert_eq!(audio[2].source_in, Tick::from_seconds_f64(3.5));
    let graphic = q.video_tracks.iter().flat_map(|t| &t.items).find(|c| s.project.podcast_graphics.contains_key(&c.item)).unwrap();
    assert_eq!(graphic.start, Tick::from_seconds_f64(2.5));
    assert_eq!(graphic.duration, Tick::from_seconds_f64(1.5));
    let words = s.execute("transcript.inspect", json!({})).unwrap();
    assert_eq!(words["words"][1]["start"], Tick::from_seconds_f64(2.0).0);
    assert_eq!(s.execute("podcast.episode.inspect", json!({})).unwrap()["timeline"], "edited");
    s.execute("podcast.episode.seek", json!({"seconds":4})).unwrap();
    assert_eq!(s.playhead(), Tick::from_seconds_f64(2.0));
    assert!(s.execute("podcast.episode.seek", json!({"seconds":2.5})).is_err());
    let applied = s.project.clone();
    assert!(s.execute("podcast.episode.applyCuts", json!({})).is_err(), "never double-cut an edited timeline");
    assert!(s.execute("podcast.episode.reviewCut", json!({"id":"cut","status":"skipped"})).is_err());
    assert_eq!(s.project, applied);
    s.undo().unwrap();
    assert_eq!(s.project, reviewed, "one undo removes the new sequence, retaining review decisions");
    s.redo().unwrap();
    assert_eq!(s.project, applied);
    assert_eq!(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project, *applied);
    s.execute("sequence.open", json!({"item":source.0})).unwrap();
    s.execute("podcast.episode.reviewCut", json!({"id":"cut","status":"skipped"})).unwrap();
    let second = s.execute("podcast.episode.applyCuts", json!({})).unwrap();
    assert_ne!(second["sequence"], out["sequence"]);
    assert_eq!(s.project.sequence(edited), applied.sequence(edited), "a new version must not overwrite the previous edit");
}

#[test]
fn audio_subframe_cuts_and_video_linked_cuts_use_correct_timebase() {
    for folder in ["/a", "/b"] {
        let mut s = fixture(|files| {
            revise_sheet(files, folder, |sheet| {
                sheet["edits"][1]["start"] = json!(2.013);
                sheet["edits"][1]["end"] = json!(3.117);
            })
        });
        s.execute("podcast.episode.import", json!({"path":folder})).unwrap();
        s.execute("podcast.episode.applyCuts", json!({})).unwrap();
        let q = s.active_sequence().unwrap();
        let expected = if folder == "/a" { 4.896 } else { 4.88 };
        assert_eq!(q.duration(), Tick::from_seconds_f64(expected));
        if folder == "/b" {
            for (a, v) in q.audio_tracks[0].items.iter().zip(&q.video_tracks[0].items) {
                assert_eq!((a.start, a.duration, a.source_in, a.link), (v.start, v.duration, v.source_in, v.link));
            }
        }
    }
}

#[test]
fn unsafe_apply_and_invalid_reviews_are_atomic() {
    for case in 0..10 {
        let mut s = fixture(|files| {
            revise_sheet(files, "/a", |sheet| match case {
                0 => sheet["edits"][1]["status"] = json!("pending"),
                1 => sheet["edits"][1]["aiRefined"] = json!({"start":2,"end":50}),
                2 => sheet["edits"][1]["aiRefined"] = json!({"start":3,"end":2}),
                3 => {
                    sheet["edits"][1]["start"] = json!(0);
                    sheet["edits"][1]["end"] = json!(6);
                }
                _ => {}
            })
        });
        s.execute("podcast.episode.import", json!({"path":"/a"})).unwrap();
        if case == 4 || case == 5 || case == 9 {
            s.edit_sequence("Manual edit", |q, _, _| {
                if case == 4 {
                    q.audio_tracks[0].locked = true;
                } else if case == 5 {
                    q.audio_tracks[0].items[0].source_in = Tick::from_seconds_f64(1.0);
                } else {
                    let mut p = assembly_project::Param::new(assembly_project::ParamValue::Float(0.0));
                    p.keyframes.push(assembly_project::Keyframe::new(Tick::from_seconds_f64(4.0), assembly_project::ParamValue::Float(-6.0)));
                    q.master_mixer.lanes.insert("volume".into(), p);
                }
                Ok(())
            })
            .unwrap();
        }
        let before = s.project.clone();
        let active = s.state.active_sequence;
        let result = match case {
            6 => s.execute("podcast.episode.reviewCut", json!({"id":"topic","status":"approved"})),
            7 => s.execute("podcast.episode.reviewCut", json!({"id":"cut","status":"maybe"})),
            8 => s.execute("podcast.episode.reviewCut", json!({"id":"unknown","status":"approved"})),
            _ => s.execute("podcast.episode.applyCuts", json!({})),
        };
        assert!(result.is_err(), "case {case}");
        assert_eq!(s.project, before, "case {case}");
        assert_eq!(s.state.active_sequence, active);
        s.undo().unwrap();
        assert_ne!(s.project, before, "failure adds no undo step");
    }
    let mut s = fixture(|files| revise_sheet(files, "/a", |sheet| sheet["edits"][2]["id"] = json!("cut")));
    assert!(s.execute("podcast.episode.import", json!({"path":"/a"})).is_err());
    assert!(!s.history.can_undo());
}

#[test]
fn synchronized_sources_share_episode_clock_and_batch_import_is_atomic() {
    let mut s = fixture(|_| {});
    let result = s
        .execute(
            "podcast.episode.import",
            json!({"path":"/a","sources":[
                {"id":"camera","path":"/b/video.camera","role":"video","offsetSeconds":-0.25},
                {"id":"mix","path":"/a/voice.wav","role":"audio"}
            ]}),
        )
        .unwrap();
    let seq = ItemId(result["sequence"].as_u64().unwrap());
    let q = s.active_sequence().unwrap();
    assert_eq!((q.settings.width, q.settings.height, q.settings.frame_rate), (640, 360, FrameRate::FPS_25));
    assert_eq!(q.audio_tracks[0].items[0].start, Tick::ZERO);
    assert!(q.audio_tracks[0].enabled);
    assert_eq!(q.audio_tracks.len(), 1, "unused camera guide audio must not create a timeline lane");
    assert!(s.project.podcast_episodes[&seq].sources[1].audio_track.is_none());
    assert_eq!(q.video_tracks[0].items[0].source_in, Tick::from_seconds_f64(0.24));
    assert_eq!(s.project.podcast_episodes[&seq].sources[1].offset, Tick::from_seconds_f64(-0.24));
    assert_eq!(s.execute("transcript.inspect", json!({})).unwrap()["words"].as_array().unwrap().len(), 2);
    let imported = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project.sequences().count(), 0, "one undo for all imported sources");
    s.redo().unwrap();
    assert_eq!(s.project, imported);
    assert_eq!(s.state.active_sequence, Some(seq));
    assert_eq!(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project, *imported);
    s.execute("podcast.episode.applyCuts", json!({})).unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.duration(), Tick::from_seconds_f64(5.0));
    assert_eq!(q.video_tracks[0].items[1].source_in, Tick::from_seconds_f64(3.24));
    assert_eq!(q.video_tracks[0].items[1].start, q.audio_tracks[0].items[1].start);
    let mut bad = fixture(|_| {});
    let original = bad.project.clone();
    assert!(
        bad.execute(
            "podcast.episode.import",
            json!({"path":"/a","sources":[
                {"id":"mix","path":"/a/voice.wav","role":"audio"},
                {"id":"missing","path":"/missing.mov","role":"video","offsetSeconds":0}
            ]})
        )
        .is_err()
    );
    assert_eq!(bad.project, original);
    assert!(!bad.history.can_undo());
}

#[test]
fn audio_sync_recovers_offset_and_rejects_ambiguous_or_unspecified_sync() {
    let mut s = fixture(|files| {
        let mut seed = 19u32;
        let signal: Vec<f32> = (0..6 * 8000)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                ((seed >> 16) as f32 / 65536.0 - 0.5) * 0.5
            })
            .collect();
        let mut shifted = vec![0.0; 2800];
        shifted.extend(&signal);
        files.insert("/a/voice.wav".into(), assembly_media::wav::write_wav16(&signal, 1, 8000));
        files.insert("/a/second.wav".into(), assembly_media::wav::write_wav16(&shifted, 1, 8000));
        files.insert("/a/silent.wav".into(), assembly_media::wav::write_wav16(&vec![0.0; 48000], 1, 8000));
    });
    s.execute("podcast.episode.import", json!({"path":"/a"})).unwrap();
    let before = s.project.clone();
    for params in [
        json!({"id":"none","path":"/a/second.wav"}),
        json!({"id":"silent","path":"/a/silent.wav","sync":"audio"}),
        json!({"id":"tc","path":"/a/second.wav","sync":"timecode"}),
        json!({"id":"outside","path":"/a/second.wav","offsetSeconds":40}),
    ] {
        assert!(s.execute("podcast.episode.addSource", params).is_err());
        assert_eq!(s.project, before);
    }
    let source = s.execute("podcast.episode.addSource", json!({"id":"mic","path":"/a/second.wav","role":"audio","sync":"audio"})).unwrap();
    assert!((source["offsetSeconds"].as_f64().unwrap() + 0.35).abs() < 0.002, "{source}");
    assert!(!s.active_sequence().unwrap().audio_tracks[1].enabled);
    s.undo().unwrap();
    assert_eq!(s.project, before);
}

#[test]
fn all_saved_decisions_apply_before_cuts_without_changing_source_and_undo_together() {
    let mut s = fixture(|files| {
        let mut sheet: Value = serde_json::from_slice(&files["/b/edits.json"]).unwrap();
        sheet["feeds"] = json!([{"id":"cam","source":"main","people":[7],"kind":"camera","track":0}]);
        sheet["shotPlan"] = json!([{"start":0.0,"end":6.0,"feeds":["cam"]}]);
        sheet["edits"].as_array_mut().unwrap().extend([
            json!({"id":"punch","kind":"punch_in","start":3.0,"end":5.0,"scale":120,"status":"approved"}),
            json!({"id":"insert","kind":"insert","start":4.0,"end":5.0,"media":{"file":"video.camera","type":"video"},"status":"approved"}),
            json!({"id":"censor","kind":"censor","start":1.0,"end":1.5,"treatment":"beep","status":"approved"}),
            json!({"id":"advice","kind":"reframe","start":1.0,"end":2.0,"status":"approved"}),
        ]);
        files.insert("/b/edits.json".into(), serde_json::to_vec(&sheet).unwrap());
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let source = s.state.active_sequence.unwrap();
    let source_q = s.active_sequence().unwrap().clone();
    let before = s.project.clone();
    let result = s.execute("podcast.episode.applyEdits", json!({})).unwrap();
    let edited = s.state.active_sequence.unwrap();
    assert_ne!(source, edited);
    assert_eq!(*s.project.sequence(source).unwrap(), source_q);
    assert_eq!(s.active_sequence().unwrap().duration(), Tick::from_seconds_f64(5.0));
    assert_eq!(result["appliedDecisions"].as_array().unwrap().len(), 4);
    assert!(result["retained"].as_array().unwrap().iter().any(|v| v.as_str().unwrap().contains("advice")));
    let q = s.active_sequence().unwrap();
    assert!(!q.video_tracks[0].enabled);
    let cameras = q.video_tracks.iter().find(|t| t.name == "Podcast camera 1").unwrap();
    let punched = cameras.items.iter().find(|c| c.start == Tick::from_seconds_f64(2.0)).unwrap();
    assert_eq!(punched.effects.iter().find(|e| e.effect == "motion").unwrap().params["scale"].value, assembly_project::ParamValue::Float(120.0));
    assert_eq!(q.video_tracks.last().unwrap().items[0].start, Tick::from_seconds_f64(3.0));
    assert!(q.audio_tracks[0].items.iter().any(|c| !c.enabled && c.start == Tick::from_seconds_f64(1.0)));
    assert_eq!(q.audio_tracks.last().unwrap().name, "Censor");
    let after = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, after);
    assert_eq!(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project, *s.project);
    s.execute("sequence.open", json!({"item":edited.0})).unwrap();
    assert!(s.execute("podcast.episode.applyEdits", json!({})).is_err());
}

#[test]
fn missing_approved_asset_rolls_back_whole_new_version() {
    let mut s = fixture(|files| {
        let mut sheet: Value = serde_json::from_slice(&files["/b/edits.json"]).unwrap();
        sheet["edits"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"missing","kind":"insert","start":1,"end":2,"status":"approved","media":{"file":"missing.png","type":"image"}}));
        files.insert("/b/edits.json".into(), serde_json::to_vec(&sheet).unwrap());
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let before = s.project.clone();
    let id = s.state.active_sequence;
    assert!(s.execute("podcast.episode.applyEdits", json!({})).is_err());
    assert_eq!(s.project, before);
    assert_eq!(s.state.active_sequence, id);
    s.undo().unwrap();
    assert!(s.project.podcast_episodes.is_empty(), "failure must not add undo history");
}

#[test]
fn episode_graphics_are_layers_and_dropped_graphics_stay_dropped() {
    let mut s = fixture(|files| {
        files.insert(
            "/b/graphics-edits.json".into(),
            serde_json::to_vec(&json!({"overlays":[
                {"id":"name","element":"lower_third","start":0,"end":2,"content":{"name":"Guest","title":"Researcher"}},
                {"id":"list","element":"list_build","start":3,"end":6,"content":{"heading":"Three ideas","items":["First","Second","Third"]}},
                {"id":"drop","element":"title_card","start":0,"end":2,"content":{"title":"Discarded"}}
            ]}))
            .unwrap(),
        );
        files.insert(
            "/b/graphics-decisions.json".into(),
            serde_json::to_vec(&json!({"decisions":{"drop":{"op":"drop"},"name":{"op":"content","content":{"name":"Changed guest"}}}})).unwrap(),
        );
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let source = s.project.clone();
    let result = s.execute("podcast.episode.applyEdits", json!({})).unwrap();
    assert_eq!(s.project.podcast_graphics.len(), 2);
    assert_eq!(result["appliedDecisions"], json!(["name", "list"]));
    let mut saw_name = false;
    for item in s.project.podcast_graphics.keys() {
        let value = assembly_engine::podcast_graphics::describe(&s, *item).unwrap();
        saw_name |= value["layers"].as_array().unwrap().iter().any(|l| l["text"] == "Changed guest");
        let image = s.source(*item).unwrap().video_frame(assembly_media::FrameRequest::full(Tick::from_seconds_f64(1.0))).unwrap().to_rgba8();
        assert!(image.chunks_exact(4).filter(|p| p[0] > 170 && p[1] > 170 && p[2] > 170 && p[3] > 200).count() > 100, "readable foreground must render");
    }
    assert!(saw_name);
    assert!(s.active_sequence().unwrap().video_tracks.iter().any(|t| t.items.iter().any(|c| c.name == "list" && c.start == Tick::from_seconds_f64(2.0))));
    let after = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, source);
    s.redo().unwrap();
    assert_eq!(s.project, after);
}

#[test]
fn cropped_camera_grid_preserves_the_complete_picture_and_rejects_cycles() {
    let setup = |cycle| {
        fixture(|files| {
            let mut sheet: Value = serde_json::from_slice(&files["/b/edits.json"]).unwrap();
            sheet["feeds"] = json!([
                {"id":"camera","kind":"camera","track":0},
                {"id":"left","kind":"crop","parent":if cycle{"left"}else{"camera"},"region":{"x":0,"y":0,"w":0.5,"h":1}},
                {"id":"right","kind":"crop","parent":"camera","region":{"x":0.5,"y":0,"w":0.5,"h":1}}
            ]);
            sheet["shotPlan"] = json!([{"start":0,"end":6,"feeds":["left","right"]}]);
            files.insert("/b/edits.json".into(), serde_json::to_vec(&sheet).unwrap());
        })
    };
    let mut s = setup(false);
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let source = s.state.active_sequence.unwrap();
    let render = |s: &Session, id| {
        let provider = s.media.full_res_provider(s.project.clone(), s.services.clone());
        assembly_render::render_sequence(&s.project, id, Tick::from_seconds_f64(1.0), Default::default(), &provider).to_rgba8()
    };
    let before = render(&s, source);
    s.execute("podcast.episode.applyEdits", json!({})).unwrap();
    assert_eq!(render(&s, s.state.active_sequence.unwrap()), before, "two half-camera crops should reassemble the original picture exactly");
    let mut s = setup(true);
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let before = s.project.clone();
    assert!(s.execute("podcast.episode.applyEdits", json!({})).is_err());
    assert_eq!(s.project, before);
}

#[test]
fn optional_podcast_captions_use_the_edited_clock_and_share_undo() {
    let mut s = fixture(|_| {});
    s.execute("podcast.episode.import", json!({"path":"/a"})).unwrap();
    let before = s.project.clone();
    s.execute("podcast.episode.applyEdits", json!({"captions":true})).unwrap();
    let q = s.active_sequence().unwrap();
    let captions: Vec<_> = q.caption_tracks.iter().flat_map(|t| &t.captions).collect();
    assert!(!captions.is_empty());
    assert!(captions.iter().all(|c| c.end() <= Tick::from_seconds_f64(5.0)));
    assert!(captions.iter().any(|c| c.text.contains("podcast")));
    s.undo().unwrap();
    assert_eq!(s.project, before);
}

#[test]
fn saved_custom_layout_background_and_overrides_survive_undo_reopen() {
    let mut s = fixture(|files| {
        files.insert(
            "/b/choices.json".into(),
            serde_json::to_vec(&json!({"version":1,"episodeId":"/b","activeComp":"layout",
            "layout":{"speakers":2,"order":[0,0],"variant":"stacked","sidebar":false,"gap":0.02,"frames":[{"z":0.8,"px":0.3,"py":-0.2}],"bg":"#112233"},
            "sidebarStyle":{"splitRatio":0.6,"frameInset":0.04,"bgGrad":"#886622"}}))
            .unwrap(),
        );
        files.insert("/b/wrong.json".into(), br#"{"version":1,"episodeId":"another"}"#.to_vec());
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let original = s.project.clone();
    assert!(s.execute("podcast.episode.importOverrides", json!({"path":"/b/wrong.json"})).is_err());
    assert_eq!(s.project, original);
    s.execute("podcast.episode.importOverrides", json!({"path":"/b/choices.json"})).unwrap();
    let source = s.project.clone();
    s.execute("podcast.episode.applyEdits", json!({})).unwrap();
    let q = s.active_sequence().unwrap();
    let bg = q.video_tracks.iter().find(|t| t.name == "Podcast backdrop").unwrap();
    assert!(bg.items[0].effects.iter().any(|e| e.effect == "ramp"));
    let cameras: Vec<_> = q.video_tracks.iter().filter(|t| t.name.starts_with("Podcast camera")).collect();
    assert_eq!(cameras.len(), 2);
    let pos = |c: &assembly_project::TrackItem| c.effects.iter().find(|e| e.effect == "motion").unwrap().params["position"].value.as_vec2().unwrap();
    assert!(pos(&cameras[0].items[0]).y < pos(&cameras[1].items[0]).y);
    assert_eq!(q.duration(), Tick::from_seconds_f64(5.0));
    let applied = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, source);
    s.redo().unwrap();
    assert_eq!(s.project, applied);
    assert_eq!(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project, *s.project);
}

#[test]
fn cut_edge_fades_only_at_joins_and_never_restore_removed_audio() {
    let mut s = fixture(|files| {
        let mut sheet: Value = serde_json::from_slice(&files["/a/edits.json"]).unwrap();
        sheet["edits"][1]["crossfadeMs"] = json!(20);
        files.insert("/a/edits.json".into(), serde_json::to_vec(&sheet).unwrap());
        let mut samples = vec![0.2f32; 6 * 8000];
        samples[2 * 8000..3 * 8000].fill(1.0);
        files.insert("/a/voice.wav".into(), assembly_media::wav::write_wav16(&samples, 1, 8000));
    });
    s.execute("podcast.episode.import", json!({"path":"/a"})).unwrap();
    s.execute("podcast.episode.applyCuts", json!({})).unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.audio_tracks[0].transitions.len(), 2);
    assert_eq!(q.duration(), Tick::from_seconds_f64(5.0));
    let sources = s.media.full_res_provider(s.project.clone(), s.services.clone());
    let samples = assembly_render::audio::mix_sequence(&s.project, q, 95040, 1920, &sources);
    assert!(samples.channels.iter().flatten().all(|v| v.abs() <= 0.201));
    assert!(samples.channels[0].iter().any(|v| v.abs() < 0.03));
}

#[test]
fn saved_broll_pip_choices_become_fullscreen_and_custom_censors_remain_native() {
    let mut s = fixture(|files| {
        let mut sheet: Value = serde_json::from_slice(&files["/b/edits.json"]).unwrap();
        sheet["edits"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"censor","kind":"censor","start":4,"end":4.5,"status":"approved","treatment":"custom","label":"Censor"}));
        files.insert("/b/edits.json".into(), serde_json::to_vec(&sheet).unwrap());
        files.insert("/b/premiere-overrides.json".into(),serde_json::to_vec(&json!({"version":1,"episodeId":"/b","censorAssets":{"custom":"sound.wav"},"hostBrollOverride":{"host":{"presentation":"focus_pip","corner":"tl"}}})).unwrap());
        files.insert("/b/sound.wav".into(), assembly_media::wav::write_wav16(&vec![0.3; 800], 1, 8000));
        files
            .insert("/b/broll-host.json".into(), serde_json::to_vec(&json!({"suggestions":[{"id":"host","start":0,"end":1,"asset":"video.camera"}]})).unwrap());
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let before = s.project.clone();
    s.execute("podcast.episode.applyEdits", json!({})).unwrap();
    let q = s.active_sequence().unwrap();
    assert!(!q.video_tracks.iter().any(|t| t.name == "B-roll speaker inset"));
    let image = q.video_tracks.iter().find(|t| t.name == "Podcast B-roll").unwrap();
    assert_eq!(image.items[0].effect("motion").unwrap().param("scale").unwrap().value, assembly_project::ParamValue::Float(100.0));
    let fx = q.audio_tracks.iter().find(|t| t.name == "Censor SFX").unwrap();
    assert_eq!(fx.items.len(), 5);
    assert_eq!(fx.items[0].start, Tick::from_seconds_f64(3.0));
    assert_eq!(fx.items.last().unwrap().end(), Tick::from_seconds_f64(3.48)); // video-frame-rounded censor end
    s.undo().unwrap();
    assert_eq!(s.project, before);
}

#[test]
fn legacy_saved_broll_modes_apply_as_fullscreen() {
    for mode in ["pip", "focus_pip"] {
        let mut s = fixture(|files| {
            files.insert(
                "/b/broll-host.json".into(),
                serde_json::to_vec(&json!({"suggestions":[{
                    "id":"host","start":0,"end":1,"asset":"video.camera","presentation":{"mode":mode,"fit":"contain","pip":{"corner":"tl"}}
                }]}))
                .unwrap(),
            );
        });
        s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
        s.execute("podcast.episode.applyEdits", json!({})).unwrap();
        let q = s.active_sequence().unwrap();
        assert!(!q.video_tracks.iter().any(|t| t.name == "B-roll speaker inset"));
        let image = q.video_tracks.iter().find(|t| t.name == "Podcast B-roll").unwrap();
        assert_eq!(image.items[0].effect("motion").unwrap().param("scale").unwrap().value, assembly_project::ParamValue::Float(100.0));
    }
}

#[test]
fn assistant_edits_share_history_and_reject_stale_or_partial_batches() {
    let mut s = fixture(|_| {});
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    s.execute("podcast.graphic.add", json!({"title":"Original"})).unwrap();
    let context = s.execute("podcast.assistant.context", json!({})).unwrap();
    assert!(context["graphicCommands"].is_object() || context["graphicCommands"].is_array());
    let mut request = json!({"revision":context["revision"],"sequence":context["sequence"],"state":context["state"],"commands":[{"id":"podcast.graphic.update","params":"{\"title\":\"Updated\"}"}]});
    let before = s.project.clone();
    request["commands"].as_array_mut().unwrap().push(json!({"id":"file.new","params":{}}));
    assert!(assembly_engine::podcast_assistant::apply_batch(&mut s, &request).is_err());
    assert_eq!(s.project, before);
    request["commands"].as_array_mut().unwrap().pop();
    assembly_engine::podcast_assistant::apply_batch(&mut s, &request).unwrap();
    let after = s.project.clone();
    assert_ne!(before, after);
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, after);
    assert!(assembly_engine::podcast_assistant::apply_batch(&mut s, &request).is_err());
    assert_eq!(s.project, after);
    let context = s.execute("podcast.assistant.context", json!({})).unwrap();
    let request = json!({"revision":context["revision"],"sequence":context["sequence"],"state":context["state"],"commands":[{"id":"podcast.graphic.update","params":{"title":"Wrong"}}]});
    s.execute("timeline.select", json!({"clips":[]})).unwrap();
    assert!(assembly_engine::podcast_assistant::apply_batch(&mut s, &request).is_err());
    assert_eq!(s.project, after);
}

#[test]
fn footprint_graphics_keep_video_visible_and_slide_images_have_native_cues() {
    let mut s = fixture(|files| {
        files.insert("/b/graphics-edits.json".into(),serde_json::to_vec(&json!({"overlays":[
            {"id":"scene","element":"thinker_scene","start":0,"end":6,"footprint":"lecture-half-right","content":{"name":"Designer","slides":[{"at":0,"title":"First","asset":"video.camera"},{"at":4,"title":"Second","asset":"video.camera"}]}},
            {"id":"absorbed","element":"definition","start":0,"end":1,"content":{"hostedRender":"scene","term":"Duplicate"}}
        ]})).unwrap());
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    s.execute("podcast.episode.applyEdits", json!({})).unwrap();
    assert_eq!(s.project.podcast_graphics.len(), 1);
    let g = s.project.podcast_graphics.values().next().unwrap();
    let ec = assembly_motion_engine::project::Project::from_json(&g.project).unwrap();
    let comp = ec.comp(assembly_motion_engine::project::ItemId(g.comp)).unwrap();
    assert_eq!(comp.width, 320);
    assert_eq!(comp.height, 335);
    let layers = comp.layers.iter().filter(|l| l.name.contains("illustration")).collect::<Vec<_>>();
    assert_eq!(layers.len(), 2);
    let q = s.active_sequence().unwrap();
    let clip = q.video_tracks.iter().flat_map(|t| &t.items).find(|c| s.project.podcast_graphics.contains_key(&c.item)).unwrap();
    let motion = clip.effects.iter().find(|e| e.effect == "motion").unwrap();
    assert_eq!(motion.params["anchor"].value.as_vec2().unwrap().x, 160.0);
    assert_eq!(motion.params["position"].value.as_vec2().unwrap().x, 480.0);
    assert_eq!(q.duration(), Tick::from_seconds_f64(5.0));
}

#[test]
fn camera_tail_hold_is_bounded_and_preserves_the_audio() {
    for (short, ok) in [(0.12, true), (0.4, false)] {
        let mut s = fixture(|files| {
            let mut sheet: Value = serde_json::from_slice(&files["/b/edits.json"]).unwrap();
            sheet["activeComp"] = json!("shots");
            sheet["feeds"] = json!([{"id":"cam","kind":"camera","track":0,"people":[7]}]);
            files.insert("/b/edits.json".into(), serde_json::to_vec(&sheet).unwrap());
        });
        s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
        let id = s.state.active_sequence.unwrap();
        s.edit("Short proxy fixture", |p, _| {
            p.sequence_mut(id).unwrap().video_tracks[0].items[0].duration -= Tick::from_seconds_f64(short);
            Ok(())
        })
        .unwrap();
        // The primary importer correctly rejects manually trimmed recordings; use a separate
        // video source record while retaining the full audio source as the reference.
        let audio_item = s.active_sequence().unwrap().audio_tracks[0].items[0].item;
        let mut original_video = s.project.item(audio_item).unwrap().kind.clone();
        if let ItemKind::Media(ref mut m) = original_video {
            m.media = assembly_project::MediaRef::File { path: "/b/short.camera".into() };
        }
        s.edit("Independent proxy fixture", |p, _| {
            let proxy = p.add_item("Short camera", assembly_project::Label::Teal, original_video, None);
            p.sequence_mut(id).unwrap().video_tracks[0].items[0].item = proxy;
            p.podcast_episodes.get_mut(&id).unwrap().sources = vec![assembly_project::PodcastSource {
                id: "camera".into(),
                item: proxy,
                offset: Tick::ZERO,
                video_track: Some(p.sequence(id).unwrap().video_tracks[0].id),
                audio_track: None,
                sync_method: "declared".into(),
            }];
            Ok(())
        })
        .unwrap();
        let before = s.project.clone();
        let result = s.execute("podcast.episode.applyEdits", json!({}));
        assert_eq!(result.is_ok(), ok, "{result:?}");
        if ok {
            assert_eq!(s.active_sequence().unwrap().duration(), Tick::from_seconds_f64(5.0));
            assert!(s.active_sequence().unwrap().video_tracks.iter().filter(|t| t.enabled).flat_map(|t| &t.items).any(|c| c.frame_hold.is_some()));
        } else {
            assert_eq!(s.project, before);
        }
    }
}

#[test]
fn native_graphic_text_fits_narrow_cards_and_explicit_lines() {
    let mut s = fixture(|files| {
        files.insert(
            "/b/graphics-edits.json".into(),
            serde_json::to_vec(&json!({"overlays":[
                {"id":"narrow","element":"title_card","start":0,"end":6,"footprint":"lecture-rail",
                 "content":{"title":"Barter vs Money","body":"A longer explanation.\nAnother explicit line.\nAnd one more.","image":"video.camera"}}
            ]}))
            .unwrap(),
        );
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    s.execute("podcast.episode.applyEdits", json!({})).unwrap();
    let g = s.project.podcast_graphics.values().next().unwrap();
    let ec = assembly_motion_engine::project::Project::from_json(&g.project).unwrap();
    let comp = ec.comp(assembly_motion_engine::project::ItemId(g.comp)).unwrap();
    let mut count = 0;
    for layer in &comp.layers {
        if let Some(doc) = layer.props.prop("text/sourceText").and_then(|p| p.value.as_text()) {
            let bounds = assembly_motion_engine::text::layout_doc(doc).bounds;
            let size = doc.box_size.unwrap();
            assert!(bounds[2] <= doc.box_pos[0] + size[0] + 0.01, "{} must not overflow horizontally", layer.name);
            assert!(bounds[3] <= doc.box_pos[1] + size[1] + 0.01, "{} must not overlap the next text area", layer.name);
            count += 1;
        }
    }
    assert_eq!(count, 2);
}

#[test]
fn speaker_punch_in_only_changes_the_matching_crop_of_a_shared_camera() {
    let mut s = fixture(|files| {
        let mut sheet: Value = serde_json::from_slice(&files["/b/edits.json"]).unwrap();
        sheet["feeds"] = json!([
            {"id":"wide","kind":"camera","track":0,"people":[7,8]},
            {"id":"left","kind":"crop","parent":"wide","people":[7],"region":{"x":0,"y":0,"w":0.5,"h":1}},
            {"id":"right","kind":"crop","parent":"wide","people":[8],"region":{"x":0.5,"y":0,"w":0.5,"h":1}}
        ]);
        sheet["shotPlan"] = json!([{"start":0,"end":6,"feeds":["left","right"]}]);
        sheet["edits"].as_array_mut().unwrap().push(json!({"id":"zoom","kind":"punch_in","speaker":7,"start":3,"end":5,"scale":120,"status":"approved"}));
        files.insert("/b/edits.json".into(), serde_json::to_vec(&sheet).unwrap());
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    s.execute("podcast.episode.applyEdits", json!({})).unwrap();
    let q = s.active_sequence().unwrap();
    for (name, scale) in [("Podcast camera 1", 120.0), ("Podcast camera 2", 100.0)] {
        let track = q.video_tracks.iter().find(|t| t.name == name).unwrap();
        let c = track.items.iter().find(|c| c.start == Tick::from_seconds_f64(2.0)).unwrap();
        let motion = c.effects.iter().find(|e| e.effect == "motion").unwrap();
        assert_eq!(motion.params["scale"].value, assembly_project::ParamValue::Float(scale));
    }
}

#[test]
fn saved_browser_choices_import_apply_undo_and_reopen_without_source_writes() {
    let choices = json!({"version":1,"episodeId":"/b","activeComp":"layout","shotMode":"grid",
        "layout":{"speakers":1,"order":[0],"sidebar":false,"bg":"#112233"},
        "cameraSwitch":{"preset":"dynamic","custom":true,"monoMin":7,"backchannelMax":2,"minSeg":0.6},
        "sidebarStyle":{"width":0.3},"brollChosen":{"selected":0},"brollAdded":{"previous":1},
        "brollStatus":{"skipped":"skipped"},"hostBrollOverride":{},"censorStyle":"mute","censorAssets":{},
        "graphicsTriage":{"status":{"card":"approved","unused":"dismissed"},"style":{"card":"compact"},"placed":{"card":true},"promoted":{"card":true},"brollForced":{"selected":true},"hostPlaced":{},"removedWithCut":{"gfx":{},"broll":{},"host":{}}},
        "censorDictionary":{"add":["customword"],"remove":["removedword"]}});
    let raw = serde_json::to_string_pretty(&choices).unwrap();
    let mut s = fixture(|files| {
        files.insert("/b/choices.json".into(), raw.as_bytes().to_vec());
        files.insert(
            "/b/broll-suggestions.json".into(),
            serde_json::to_vec(&json!({"suggestions":[
                {"id":"selected","start":0,"end":1,"candidates":[{"assetPath":"video.camera"}]},
                {"id":"skipped","start":4,"end":5,"candidates":[{"assetPath":"missing.camera"}]}
            ]}))
            .unwrap(),
        );
    });
    let imported = s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let source_id = ItemId(imported["sequence"].as_u64().unwrap());
    let original = s.project.clone();
    s.execute("podcast.episode.importOverrides", json!({"path":"/b/choices.json"})).unwrap();
    assert_eq!(s.project.podcast_episodes[&source_id].documents["premiere-overrides.json"].as_ref(), raw.as_str());
    let with_choices = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, original, "importing browser choices is one undo step");
    s.redo().unwrap();
    assert_eq!(s.project, with_choices);
    let result = s.execute("podcast.episode.applyEdits", json!({})).unwrap();
    assert!(result["appliedDecisions"].as_array().unwrap().contains(&json!("B-roll selected")));
    assert!(!result["appliedDecisions"].as_array().unwrap().contains(&json!("B-roll skipped")));
    assert_eq!(s.project.sequence(source_id), original.sequence(source_id));
    let applied = s.project.clone();
    assert!(s.execute("podcast.episode.importOverrides", json!({"path":"/b/choices.json"})).is_err());
    assert_eq!(s.project, applied, "edited versions reject override replacement atomically");
    s.undo().unwrap();
    assert_eq!(s.project, with_choices, "all applied choices undo together");
    s.redo().unwrap();
    assert_eq!(s.project, applied);
    let reopened = assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project;
    assert_eq!(reopened, *s.project);
    assert_eq!(reopened.podcast_episodes[&source_id].documents["premiere-overrides.json"].as_ref(), raw.as_str());
}

#[test]
fn malformed_premiere_choices_leave_project_and_history_unchanged() {
    let base = json!({"version":1,"episodeId":"/b"});
    let mut cases = vec![Value::Null, json!([]), json!({"version":1,"episodeId":"wrong"})];
    for (key, value) in [
        ("episodeId", json!("")),
        ("version", json!(2)),
        ("cameraSwitch", json!([])),
        ("graphicsTriage", json!({"status":{"card":"skipped"}})),
        ("graphicsTriage", json!({"style":[]})),
        ("brollChosen", json!({"ai":-1})),
        ("brollAdded", json!({"ai":1.5})),
        ("censorAssets", json!({"custom":42})),
        ("censorAssets", json!({"custom":"bad\0path"})),
        ("censorStyle", json!([])),
        ("feeds", json!({})),
        ("shotMode", json!("unknown")),
    ] {
        let mut value_case = base.clone();
        value_case[key] = value;
        cases.push(value_case);
    }
    let mut nested = json!({});
    for _ in 0..33 {
        nested = json!({"nested":nested});
    }
    let mut deep = base.clone();
    deep["nested"] = nested;
    cases.push(deep);
    let mut many = base.clone();
    many["feeds"] = json!(vec![Value::Null; 50_001]);
    cases.push(many);
    let mut files: Vec<Vec<u8>> = cases.iter().map(|v| serde_json::to_vec(v).unwrap()).collect();
    files.push(b"{bad".to_vec());
    files.push(vec![b' '; 16 * 1024 * 1024 + 1]);
    for (case, bytes) in files.into_iter().enumerate() {
        let mut s = fixture(|files| {
            files.insert("/b/choices.json".into(), bytes);
        });
        s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
        let before = s.project.clone();
        let sequence = s.state.active_sequence;
        assert!(s.execute("podcast.episode.importOverrides", json!({"path":"/b/choices.json"})).is_err(), "case {case} must fail");
        assert_eq!(s.project, before, "case {case} must leave project unchanged");
        assert_eq!(s.state.active_sequence, sequence);
        s.undo().unwrap();
        assert_eq!(s.project.podcast_episodes.len(), 0, "case {case} must add no undo step");
    }
}

#[test]
fn native_canvas_and_framing_keep_audio_timing_and_are_atomic() {
    let mut s = fixture(|_| {});
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let original = s.project.clone();
    let q = s.active_sequence().unwrap();
    let clip = q.video_tracks[0].items[0].id;
    let audio = q.audio_tracks.clone();
    let duration = q.duration();
    s.state.selection = vec![clip];
    s.execute("podcast.frame.canvas", json!({"width":360,"height":640})).unwrap();
    assert_eq!((s.active_sequence().unwrap().settings.width, s.active_sequence().unwrap().settings.height), (360, 640));
    let n = s.history.undo.len();
    let canvas = s.project.clone();
    s.execute("podcast.frame.clip", json!({"clip":clip.0,"fit":"cover","x":45,"y":50,"zoom":1.1})).unwrap();
    assert_eq!(s.history.undo.len(), n + 1);
    assert_eq!(s.state.selection, vec![clip]);
    assert_eq!(s.active_sequence().unwrap().audio_tracks, audio);
    assert_eq!(s.active_sequence().unwrap().duration(), duration);
    let framed = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, canvas);
    s.undo().unwrap();
    assert_eq!(s.project, original);
    s.redo().unwrap();
    s.redo().unwrap();
    assert_eq!(s.project, framed);
    assert_eq!(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project, *framed);
    for p in [json!({"width":0,"height":1080}), json!({"width":1081,"height":1920}), json!({"width":999999,"height":1080})] {
        assert!(s.execute("podcast.frame.canvas", p).is_err());
        assert_eq!(s.project, framed);
    }
    // the named clip is reframed without being selected (scripts and the CLI select nothing); the
    // selection stays as it was
    s.state.selection.clear();
    s.execute("podcast.frame.clip", json!({"clip":clip.0,"fit":"cover"})).unwrap();
    assert!(s.state.selection.is_empty());
    assert_ne!(s.project, framed);
    s.undo().unwrap();
    assert_eq!(s.project, framed);
    // a clip that is not on the open sequence is refused, nothing changes
    assert!(s.execute("podcast.frame.clip", json!({"clip":999_999,"fit":"cover"})).is_err());
    assert_eq!(s.project, framed);
}

#[test]
fn ordered_panel_clip_repeats_source_ranges_with_fresh_linked_ids() {
    let mut s = fixture(|_| {});
    let src = s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap()["sequence"].as_u64().unwrap();
    let original = s.project.clone();
    let history = s.history.undo.len();
    let result = s
        .execute(
            "podcast.episode.buildClip",
            json!({"name":"Reordered repeated","segments":[
        {"start":4,"end":5},{"start":1,"end":2},{"start":4,"end":5}]}),
        )
        .unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.duration(), Tick::from_seconds_f64(3.0));
    let mut ids = std::collections::BTreeSet::new();
    let mut links = std::collections::BTreeSet::new();
    for (i, (v, a)) in q.video_tracks[0].items.iter().zip(&q.audio_tracks[0].items).enumerate() {
        assert_eq!(v.start, Tick::from_seconds_f64(i as f64));
        assert_eq!(v.source_in, Tick::from_seconds_f64(if i == 1 { 1.0 } else { 4.0 }));
        assert_eq!((v.start, v.source_in, v.duration, v.link), (a.start, a.source_in, a.duration, a.link));
        assert!(ids.insert(v.id));
        assert!(ids.insert(a.id));
        assert!(links.insert(v.link));
    }
    assert_eq!(assembly_engine::transcript::sequence_words(&s).len(), 3);
    assert_eq!(s.project.sequence(ItemId(src)), original.sequence(ItemId(src)));
    assert_eq!(s.history.undo.len(), history + 1);
    assert_eq!(result["duration"], 3.0);
    let saved = s.project.clone();
    assert_eq!(*saved, assembly_format::decode(&assembly_format::encode(&saved, true).unwrap()).unwrap().project);
    s.undo().unwrap();
    assert_eq!(s.project, original);
    s.redo().unwrap();
    assert_eq!(s.project, saved);
}

#[test]
fn original_picture_specs_apply_without_audio_changes_and_reapply_replaces_tracks() {
    let mut s = fixture(|_| {});
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    let audio = s.active_sequence().unwrap().audio_tracks.clone();
    let p = json!({"layers":[{"srcTrack":0,"spec":{"scale":75,"x":0.25,"y":0.5,"cropL":10,"cropR":10},"on":[[0,2],[4,6]]}]});
    let result = s.execute("podcast.episode.applyPanelPicture", p.clone()).unwrap();
    assert_eq!(result["framed"], 2);
    let q = s.active_sequence().unwrap();
    assert_eq!(q.audio_tracks, audio);
    assert!(!q.video_tracks[0].enabled);
    let track = q.video_tracks.last().unwrap();
    assert_eq!(track.items.len(), 2);
    assert_eq!(track.items[1].source_in, Tick::from_seconds_f64(4.0));
    let params = &track.items[0].effects.iter().find(|e| e.effect == "motion").unwrap().params;
    assert_eq!(params["scale"].value, assembly_project::ParamValue::Float(75.0));
    let n = q.video_tracks.len();
    assert_eq!(s.history.undo.len(), history + 1);
    s.execute("podcast.episode.applyPanelPicture", p).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks.len(), n);
    let good = s.project.clone();
    assert!(s.execute("podcast.episode.applyPanelPicture", json!({"layers":[{"srcTrack":0,"spec":{"cropL":70,"cropR":40},"on":[[0,2]]}]})).is_err());
    assert_eq!(s.project, good);
    assert_eq!(*good, assembly_format::decode(&assembly_format::encode(&good, true).unwrap()).unwrap().project);
    s.undo().unwrap();
    s.undo().unwrap();
    assert_eq!(s.project, before);
}

#[test]
fn picture_reapply_keeps_manual_camera_track_names() {
    let mut s = fixture(|_| {});
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let picture = json!({"layers":[{"srcTrack":0,"spec":{},"on":[[0,6]]}]});
    s.execute("podcast.episode.applyPanelPicture", picture.clone()).unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.video_tracks[0].name, "Camera — original backup");
    assert_eq!(q.video_tracks[1].name, "Camera — edited");
    let source = q.video_tracks[0].id;
    let edited = q.video_tracks[1].id;
    s.execute("timeline.setTrack", json!({"track":source.0,"name":"Wide camera archive"})).unwrap();
    s.execute("timeline.setTrack", json!({"track":edited.0,"name":"Favorite angle"})).unwrap();
    s.execute("podcast.episode.applyPanelPicture", picture).unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.video_tracks[0].name, "Wide camera archive");
    assert_eq!(q.video_tracks[1].name, "Favorite angle");
}

#[test]
fn original_panel_media_rejects_stale_render_before_placement() {
    let mut s = fixture(|_| {});
    let seq = s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap()["sequence"].as_u64().unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    let payload = json!({"group":"broll","overlays":[{"id":"host-1","start":1,"end":2,"assetPath":"/b/video.camera"}],
        "expectedSequence":seq,"expectedRevision":s.revision});
    for (sequence, revision) in [(seq + 1, s.revision), (seq, s.revision + 1)] {
        let mut stale = payload.clone();
        stale["expectedSequence"] = json!(sequence);
        stale["expectedRevision"] = json!(revision);
        assert!(s.execute("podcast.episode.placePanelMedia", stale).is_err());
        assert_eq!(s.project, before);
        assert_eq!(s.history.undo.len(), history);
    }
    s.execute("podcast.episode.placePanelMedia", payload).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    s.undo().unwrap();
    assert_eq!(s.project, before);
}

#[test]
fn original_animated_graphic_occurrences_keep_source_frame_and_one_undo() {
    let mut s = fixture(|files| {
        for (index, color) in [(0, [255, 0, 0, 255]), (100, [0, 0, 255, 255]), (124, [0, 0, 255, 255])] {
            let img = image::RgbaImage::from_pixel(32, 18, image::Rgba(color));
            let mut bytes = std::io::Cursor::new(Vec::new());
            img.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
            files.insert(format!("/animation/frame-{index:07}.png"), bytes.into_inner());
        }
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    let media = json!({"assetPath":"/animation/frame-0000000.png","imageSequence":true,"fps":25});
    let payload = json!({"group":"gfx","overlays":[
        {"id":"chart@0","sourceId":"chart","start":1,"end":3,"sourceIn":0,"assetPath":media["assetPath"],"imageSequence":true,"fps":25},
        {"id":"chart@1","sourceId":"chart","start":4,"end":5,"sourceIn":4,"assetPath":media["assetPath"],"imageSequence":true,"fps":25}
    ]});
    s.execute("podcast.episode.placePanelMedia", payload.clone()).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    let record = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
    let receipts = record["documents"]["native-panel-media.json"]["gfx"].as_array().unwrap();
    assert_eq!(receipts.len(), 2);
    let clips: Vec<_> = receipts
        .iter()
        .map(|r| {
            let id = assembly_project::ClipId(r["clip"].as_u64().unwrap());
            s.active_sequence().unwrap().find_item(id).unwrap().1.clone()
        })
        .collect();
    assert_eq!(clips[0].source_in, Tick::ZERO);
    assert_eq!(clips[1].source_in, Tick::from_seconds_f64(4.0));
    let src = s.media.source_for(&s.project, clips[1].item, &*s.services).unwrap();
    assert_eq!(
        src.video_frame(assembly_media::FrameRequest::full(clips[1].source_time_at(Tick::from_seconds_f64(4.1)))).unwrap().to_rgba8()[..4],
        [0, 0, 255, 255]
    );
    let after = s.project.clone();
    assert_eq!(*after, assembly_format::decode(&assembly_format::encode(&after, true).unwrap()).unwrap().project);
    for offset in [-1.0, 5.5] {
        let mut invalid = payload.clone();
        invalid["overlays"][1]["sourceIn"] = json!(offset);
        assert!(s.execute("podcast.episode.placePanelMedia", invalid).is_err());
        assert_eq!(s.project, after);
        assert_eq!(s.history.undo.len(), history + 1);
    }
    let mut still = payload;
    still["overlays"][1]["imageSequence"] = json!(false);
    assert!(s.execute("podcast.episode.placePanelMedia", still).is_err());
    assert_eq!(s.project, after);
    assert_eq!(s.history.undo.len(), history + 1);
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, after);
}

#[test]
fn original_raster_media_preserves_pixels_recipe_replacement_undo_and_reopen() {
    let mut s = fixture(|files| {
        for (index, color) in [(0, [255, 0, 0, 128]), (1, [0, 255, 0, 128]), (24, [0, 255, 0, 128])] {
            let img = image::RgbaImage::from_pixel(32, 18, image::Rgba(color));
            let mut bytes = std::io::Cursor::new(Vec::new());
            img.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
            files.insert(format!("/raster/frame-{index:07}.png"), bytes.into_inner());
        }
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    let payload = json!({"group":"gfx","overlays":[{"id":"one","start":0,"end":1,"assetPath":"/raster/frame-0000000.png","imageSequence":true,"fps":25,"recipe":{"text":"Editable recipe","original":true}}]});
    let out = s.execute("podcast.episode.placePanelMedia", payload.clone()).unwrap();
    assert_eq!(out["placed"], 1);
    assert_eq!(s.history.undo.len(), history + 1);
    let record = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
    let receipt = &record["documents"]["native-panel-media.json"]["gfx"][0];
    assert_eq!(receipt["recipe"]["text"], "Editable recipe");
    let item = ItemId(receipt["item"].as_u64().unwrap());
    let src = s.media.source_for(&s.project, item, &*s.services).unwrap();
    assert_eq!(src.video_frame(assembly_media::FrameRequest::full(Tick::ZERO)).unwrap().to_rgba8()[..4], [255, 0, 0, 128]);
    assert_eq!(src.video_frame(assembly_media::FrameRequest::full(Tick::from_seconds_f64(0.8))).unwrap().to_rgba8()[..4], [0, 255, 0, 128]);
    s.execute("podcast.episode.placePanelMedia", payload).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).filter(|c| c.item == item).count(), 0);
    let good = s.project.clone();
    assert!(
        s.execute("podcast.episode.placePanelMedia", json!({"group":"gfx","overlays":[{"id":"broken","start":0,"end":1,"assetPath":"/missing.png"}]})).is_err()
    );
    assert_eq!(s.project, good);
    let saved = assembly_format::decode(&assembly_format::encode(&good, true).unwrap()).unwrap().project;
    assert_eq!(*good, saved);
    let mut reopened = Session::new(s.services.clone());
    reopened.project = Arc::new(saved);
    reopened.state = s.state.clone();
    let receipt = reopened.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"]["gfx"][0].clone();
    let item = ItemId(receipt["item"].as_u64().unwrap());
    let source = reopened.media.source_for(&reopened.project, item, &*reopened.services).unwrap();
    assert_eq!(source.video_frame(assembly_media::FrameRequest::full(Tick::from_seconds_f64(0.8))).unwrap().to_rgba8()[..4], [0, 255, 0, 128]);
    s.undo().unwrap();
    s.undo().unwrap();
    assert_eq!(s.project, before);
}

#[test]
fn original_picture_backdrop_resolves_auto_points_before_save() {
    let mut s = fixture(|files| {
        let img = image::RgbaImage::from_pixel(32, 18, image::Rgba([30, 60, 80, 255]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        img.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        files.insert("/b/bg.png".into(), bytes.into_inner());
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    s.execute("podcast.episode.applyPanelPicture", json!({"layers":[{"srcTrack":0,"spec":{},"on":[[0,6]],"background":"/b/bg.png"}]})).unwrap();
    let encoded = assembly_format::encode(&s.project, true).unwrap();
    let reopened = assembly_format::decode(&encoded).unwrap().project;
    assert_eq!(*s.project, reopened);
}

#[test]
fn clip_preferences_follow_versions_and_rebuild_uses_unique_names() {
    let mut s = fixture(|_| {});
    let src = s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap()["sequence"].as_u64().unwrap();
    let clip = s.execute("podcast.episode.buildClip", json!({"name":"Moment","segments":[{"start":1,"end":5}]})).unwrap();
    s.execute("podcast.episode.savePanelState", json!({"panelState":{"clips":"inventory"}})).unwrap();
    assert_eq!(
        s.project.podcast_episodes[&ItemId(src)].documents["panel-state.json"],
        s.project.podcast_episodes[&ItemId(clip["sequenceId"].as_u64().unwrap())].documents["panel-state.json"]
    );
    s.execute("sequence.open", json!({"item":src})).unwrap();
    let rebuilt = s.execute("podcast.episode.buildClip", json!({"name":"Moment","segments":[{"start":1,"end":5}]})).unwrap();
    assert_eq!(rebuilt["sequence"], "Moment 2");
    assert!(s.project.sequence(ItemId(clip["sequenceId"].as_u64().unwrap())).is_some());
}

#[test]
fn camera_spans_preserve_audio_exclude_overlays_and_rollback_invalid_inputs() {
    let mut s = fixture(|_| {});
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let before = s.project.clone();
    let audio = s.active_sequence().unwrap().audio_tracks.clone();
    let r = s.execute("podcast.episode.reframePanelSpans", json!({"segments":[{"start":1,"end":2,"scale":75,"x":0.25,"y":0.5}]})).unwrap();
    assert_eq!(r["posed"], 1);
    let q = s.active_sequence().unwrap();
    assert_eq!(q.audio_tracks, audio);
    assert_eq!(q.video_tracks[0].items.len(), 3);
    let c = &q.video_tracks[0].items[1];
    assert_eq!(c.source_in, Tick::from_seconds_f64(1.0));
    assert_eq!(c.effect("motion").unwrap().param("scale").unwrap().value, assembly_project::ParamValue::Float(75.0));
    s.execute("podcast.episode.reframePanelSpans", json!({"segments":[{"start":1,"end":2,"scale":110}],"multiply":true})).unwrap();
    assert_eq!(
        s.active_sequence().unwrap().video_tracks[0].items[1].effect("motion").unwrap().param("scale").unwrap().value,
        assembly_project::ParamValue::Float(82.5)
    );
    let good = s.project.clone();
    assert!(s.execute("podcast.episode.reframePanelSpans", json!({"segments":[{"start":1,"end":3},{"start":2,"end":4}]})).is_err());
    assert_eq!(s.project, good);
    assert_eq!(*good, assembly_format::decode(&assembly_format::encode(&good, true).unwrap()).unwrap().project);
    s.undo().unwrap();
    s.undo().unwrap();
    assert_eq!(s.project, before);
}

#[test]
fn editable_panel_recipe_replacement_protects_manual_layers_atomically() {
    let mut s = fixture(|_| {});
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    let payload = json!({"group":"gfx","overlays":[{"id":"editable","start":0,"end":2,"recipe":{"original":true},"scene":{"version":1,"width":640,"height":360,"fps":25,"duration":2,"source":{"overlay":{"id":"editable"}},"layers":[{"key":"box","name":"Box","kind":"rect","rect":[100,40],"position":[150,120],"fill":[1,0,0,1]}]}}]});
    s.execute("podcast.episode.placePanelMedia", payload.clone()).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"]["gfx"][0].clone();
    let item = ItemId(receipt["item"].as_u64().unwrap());
    let project: Value = serde_json::from_str(&s.project.podcast_graphics[&item].project).unwrap();
    let layer = project["_assemblyScene"]["layers"]["box"].as_u64().unwrap();
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"commands":[{"id":"prop.set","params":{"layer":layer,"path":"transform/position","value":[200,120,0]}}]}),
    )
    .unwrap();
    let edited = s.project.clone();
    let n = s.history.undo.len();
    s.execute("podcast.episode.placePanelMedia", payload).unwrap();
    assert_eq!(s.project, edited);
    assert_eq!(s.history.undo.len(), n);
    assert!(s.execute("podcast.episode.placePanelMedia", json!({"group":"gfx","overlays":[]})).is_err());
    assert_eq!(s.project, edited);
    assert_eq!(*edited, assembly_format::decode(&assembly_format::encode(&edited, true).unwrap()).unwrap().project);
    s.undo().unwrap();
    s.undo().unwrap();
    assert_eq!(s.project, before);
}

#[test]
fn clip_raw_source_excludes_picture_and_generated_overlays_without_mutating_source() {
    let mut s = fixture(|_| {});
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    s.execute("podcast.episode.applyPanelPicture", json!({"layers":[{"srcTrack":0,"spec":{},"on":[[0,6]]}]})).unwrap();
    let source = s.state.active_sequence.unwrap();
    let before = s.project.clone();
    let original = s.active_sequence().unwrap().clone();
    assert!(!original.video_tracks[0].enabled);
    s.execute("podcast.episode.buildClip", json!({"name":"Raw camera","segments":[{"start":1,"end":4}],"rawSource":true})).unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.video_tracks.len(), original.video_tracks.len() - 1);
    assert!(q.video_tracks[0].enabled);
    assert_eq!(s.project.sequence(source).unwrap(), &original);
    assert!(!s.project.podcast_episodes[&s.state.active_sequence.unwrap()].documents.contains_key("native-panel-picture.json"));
    s.undo().unwrap();
    assert_eq!(s.project, before);
}

fn legacy_host_image_cameras(s: &mut Session, start: f64, end: f64) -> (assembly_project::TrackId, assembly_project::ClipId) {
    let seq = s.state.active_sequence.unwrap();
    let mut child = s.active_sequence().unwrap().video_tracks[0].items[0].clone();
    let p = Arc::make_mut(&mut s.project);
    let track_id = assembly_project::TrackId(p.alloc_id());
    child.id = assembly_project::ClipId(p.alloc_id());
    let child_id = child.id;
    child.start = Tick::from_seconds_f64(start);
    child.source_in = child.start;
    child.duration = Tick::from_seconds_f64(end - start);
    let mut track = assembly_project::Track::new(track_id, assembly_project::TrackKind::Video, "Host image camera".into());
    track.items.push(child);
    p.sequence_mut(seq).unwrap().video_tracks.push(track);
    let record = p.podcast_episodes.get_mut(&seq).unwrap();
    let mut receipts: Value = serde_json::from_str(&record.documents["native-panel-media.json"]).unwrap();
    let row = &mut receipts["broll"][0];
    let mut children = row["children"].as_array().cloned().unwrap_or_default();
    children.push(json!(child_id.0));
    row["children"] = json!(children);
    let mut tracks = row["childTracks"].as_array().cloned().unwrap_or_default();
    tracks.push(json!(track_id.0));
    row["childTracks"] = json!(tracks);
    row["cameraCells"] = json!([{"track":0,"x":0.7,"y":0.7,"w":0.25,"h":0.25}]);
    row["recipe"]["hostImage"] = json!({"asset":"chart.png","presentation":"focus_pip","corner":"br"});
    record.documents.insert("native-panel-media.json".into(), receipts.to_string().into());
    (track_id, child_id)
}

#[test]
fn host_image_reapply_removes_only_owned_legacy_pip_and_preserves_saved_projects() {
    let mut s = fixture(|files| {
        let img = image::RgbaImage::from_pixel(640, 360, image::Rgba([20, 40, 60, 255]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        img.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        files.insert("/b/chart.png".into(), bytes.into_inner());
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let source = s.active_sequence().unwrap().video_tracks[0].clone();
    let audio = s.active_sequence().unwrap().audio_tracks.clone();
    let payload = json!({"group":"broll","mode":"upsert","overlays":[{"id":"host-1","element":"broll_image","start":2,"end":4,"assetPath":"/b/chart.png","recipe":{"hostImage":{"asset":"chart.png","presentation":"focus_pip","corner":"br"}}}]});
    s.execute("podcast.episode.placePanelMedia", payload.clone()).unwrap();
    let (empty_owned, first_child) = legacy_host_image_cameras(&mut s, 2.0, 4.0);
    let (shared_owned, second_child) = legacy_host_image_cameras(&mut s, 2.0, 4.0);
    let seq = s.state.active_sequence.unwrap();
    let project = Arc::make_mut(&mut s.project);
    let mut manual = source.items[0].clone();
    manual.id = assembly_project::ClipId(project.alloc_id());
    manual.name = "Unrelated definition".into();
    project.sequence_mut(seq).unwrap().track_mut(shared_owned).unwrap().items.push(manual.clone());
    let legacy = s.project.clone();
    // Opening an existing authored project keeps its inset clips and receipts intact.
    let decoded = assembly_format::decode(&assembly_format::encode(&legacy, true).unwrap()).unwrap().project;
    assert_eq!(decoded, *legacy);
    assert!(decoded.sequence(seq).unwrap().find_item(first_child).is_some());
    let n = s.history.undo.len();
    s.execute("podcast.episode.placePanelMedia", payload.clone()).unwrap();
    assert_eq!(s.history.undo.len(), n + 1);
    let q = s.active_sequence().unwrap();
    assert_eq!(q.video_tracks[0], source);
    assert_eq!(q.audio_tracks, audio);
    assert!(q.find_item(first_child).is_none());
    assert!(q.find_item(second_child).is_none());
    assert!(q.track(empty_owned).is_none());
    assert_eq!(q.track(shared_owned).unwrap().items, vec![manual]);
    let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"]["broll"][0].clone();
    assert!(receipt.get("cameraCells").is_none());
    assert!(receipt.get("children").is_none());
    assert_eq!(receipt["recipe"]["hostImage"]["presentation"], "full_takeover");
    assert!(receipt["recipe"]["hostImage"].get("corner").is_none());
    let applied = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, legacy);
    s.redo().unwrap();
    assert_eq!(s.project, applied);
    let tracks = s.active_sequence().unwrap().video_tracks.len();
    s.execute("podcast.episode.placePanelMedia", payload).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks.len(), tracks);
}

#[test]
fn retired_host_camera_cells_cannot_create_new_overlays() {
    let mut s = fixture(|files| {
        let img = image::RgbaImage::from_pixel(32, 18, image::Rgba([255, 0, 0, 255]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        img.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        files.insert("/b/chart.png".into(), bytes.into_inner());
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    for cells in [json!([]), json!([{"track":999}]), json!([{"track":0,"x":0.7,"y":0.7,"w":0.25,"h":0.25}])] {
        s.execute(
            "podcast.episode.placePanelMedia",
            json!({"group":"broll","overlays":[{"id":"host","element":"broll_image","start":2,"end":4,"assetPath":"/b/chart.png","cameraCells":cells}]}),
        )
        .unwrap();
        let q = s.active_sequence().unwrap();
        assert_eq!(q.video_tracks.iter().map(|track| track.items.len()).sum::<usize>(), 2);
        assert!(!q.video_tracks.iter().any(|t| t.name == "Host image camera"));
        let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"]["broll"][0].clone();
        assert!(receipt.get("cameraCells").is_none());
        assert!(receipt.get("children").is_none());
    }
}

#[test]
fn unused_camera_audio_creates_no_lane_and_preserves_the_program_mix() {
    let mut s = fixture(|_| {});
    s.execute(
        "podcast.episode.import",
        json!({"path":"/a","sources":[
            {"id":"mix","path":"/a/voice.wav","role":"audio"},
            {"id":"camera","path":"/b/video.camera","role":"video","offsetSeconds":0}
        ]}),
    )
    .unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.audio_tracks.len(), 1);
    let sources = s.media.full_res_provider(s.project.clone(), s.services.clone());
    let actual = assembly_render::audio::mix_sequence(&s.project, q, i64::from(q.settings.sample_rate), 800, &sources);
    let mut reference = fixture(|_| {});
    reference.execute("podcast.episode.import", json!({"path":"/a","media":"/a/voice.wav"})).unwrap();
    let reference_sources = reference.media.full_res_provider(reference.project.clone(), reference.services.clone());
    let expected = assembly_render::audio::mix_sequence(
        &reference.project,
        reference.active_sequence().unwrap(),
        i64::from(q.settings.sample_rate),
        800,
        &reference_sources,
    );
    assert!(
        actual.channels.iter().flatten().zip(expected.channels.iter().flatten()).all(|(a, b)| (a - b).abs() < 0.00001),
        "camera guide leaked into the program mix"
    );
    assert!(expected.channels.iter().flatten().any(|v| v.abs() > 0.01), "the primary mix must remain audible");
}

#[test]
fn requested_camera_audio_still_creates_a_linked_audible_lane() {
    let mut s = fixture(|_| {});
    s.execute("podcast.episode.import", json!({"path":"/a"})).unwrap();
    let before = s.project.clone();
    let result = s
        .execute(
            "podcast.episode.addSource",
            json!({
                "id":"camera", "path":"/b/video.camera", "role":"video", "offsetSeconds":0, "useAudio":true
            }),
        )
        .unwrap();
    let q = s.active_sequence().unwrap();
    let audio = q.audio_tracks.iter().find(|t| Some(t.id.0) == result["audioTrack"].as_u64()).unwrap();
    let video = q.video_tracks.iter().find(|t| Some(t.id.0) == result["videoTrack"].as_u64()).unwrap();
    assert!(audio.enabled && !audio.muted);
    assert_eq!(audio.items[0].link, video.items[0].link);
    assert_eq!(audio.items[0].source_in, video.items[0].source_in);
    let after = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, after);
}

#[test]
fn panel_overlay_stays_above_camera_shots_that_start_later() {
    let mut s = fixture(|files| {
        let img = image::RgbaImage::from_pixel(640, 360, image::Rgba([255, 0, 0, 255]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        img.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        files.insert("/b/overlay.png".into(), bytes.into_inner());
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    s.execute(
        "podcast.episode.applyPanelPicture",
        json!({"layers":[
            {"srcTrack":0,"spec":{},"on":[[0,2]]},
            {"srcTrack":0,"spec":{},"on":[[4,6]]},
            {"srcTrack":0,"spec":{},"on":[[2,4]]}
        ]}),
    )
    .unwrap();
    let before = s.project.clone();
    s.execute(
        "podcast.episode.placePanelMedia",
        json!({"group":"sidebar","overlays":[
            {"id":"sidebar","start":0,"end":3.5,"assetPath":"/b/overlay.png"}
        ]}),
    )
    .unwrap();
    let provider = s.media.full_res_provider(s.project.clone(), s.services.clone());
    for seconds in [1.0, 3.0] {
        let image =
            assembly_render::render_sequence(&s.project, s.state.active_sequence.unwrap(), Tick::from_seconds_f64(seconds), Default::default(), &provider)
                .to_rgba8();
        assert!(image.chunks_exact(4).all(|p| p[0] > 250 && p[1] < 5 && p[2] < 5 && p[3] > 250), "overlay disappeared at {seconds}s");
    }
    let after = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, after);
}

#[test]
fn structure_receipts_follow_native_version_and_undo_without_changing_source_flags() {
    let mut s = fixture(|files| {
        let mut sheet: Value = serde_json::from_slice(&files["/b/edits.json"]).unwrap();
        sheet["structure"] = json!({"segments":[
            {"id":"rd_head","type":"trim_head","on":true,"start":0,"end":1,"applied":false},
            {"id":"rd_intro","type":"intro","on":true,"at":1,"durationSeconds":1,"footagePath":"/b/video.camera"},
            {"id":"rd_other","type":"outro","on":false,"at":6}
        ]});
        files.insert("/b/edits.json".into(), serde_json::to_vec(&sheet).unwrap());
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let source = s.state.active_sequence.unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    s.execute(
        "podcast.episode.applyStructure",
        json!({"trims":[{"segId":"rd_head","start":0,"end":1}],"inserts":[{"segId":"rd_intro","at":1,"path":"/b/video.camera","durationSeconds":1}]}),
    )
    .unwrap();
    let edited = s.state.active_sequence.unwrap();
    let receipt: Value = serde_json::from_str(&s.project.podcast_episodes[&edited].documents["native-panel-structure.json"]).unwrap();
    assert_eq!(receipt["segments"].as_array().unwrap().len(), 2);
    assert_eq!(receipt["segments"][0]["id"], "rd_head");
    let panel = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
    assert_eq!(
        panel["sourceSpans"],
        json!([
            {"sourceStart":0.0,"sourceEnd":1.0,"start":0.0,"end":1.0},
            {"sourceStart":1.0,"sourceEnd":6.0,"start":1.0,"end":6.0}
        ])
    );
    assert_eq!(s.active_sequence().unwrap().duration(), Tick::from_seconds_f64(6.0));
    assert_eq!(s.project.podcast_episodes[&source], before.podcast_episodes[&source]);
    assert_eq!(s.history.undo.len(), history + 1);
    let after = s.project.clone();
    assert_eq!(*after, assembly_format::decode(&assembly_format::encode(&after, true).unwrap()).unwrap().project);
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, after);
}

#[test]
fn original_panel_optional_sidecars_import_exactly_and_follow_versions() {
    let names = ["clipSuggestions.json", "delivery.json", "prosody.json", "manifest.json", "show-profile.json"];
    let raw = "{ \"future\": {\"keep\": 42}, \"suggestions\": [{\"id\":\"clip\",\"start\":0,\"end\":3}] }";
    let mut s = fixture(|files| {
        for name in names {
            files.insert(format!("/b/{name}"), raw.as_bytes().to_vec());
        }
    });
    let original = s.project.clone();
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let source = s.state.active_sequence.unwrap();
    for name in names {
        assert_eq!(&*s.project.podcast_episodes[&source].documents[name], raw);
    }
    s.execute("podcast.episode.buildClip", json!({"name":"Mined clip","segments":[{"start":0,"end":3}]})).unwrap();
    let derived = s.state.active_sequence.unwrap();
    for name in names {
        assert_eq!(&*s.project.podcast_episodes[&derived].documents[name], raw);
    }
    assert_eq!(*s.project, assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project);
    s.undo().unwrap();
    s.undo().unwrap();
    assert_eq!(s.project, original);
}

#[test]
fn clip_completion_placement_and_state_share_one_undo_and_fail_atomically() {
    for (group, parameter, field) in [("captions", "clipCaptionId", "caps"), ("clip-cards", "clipCardId", "card"), ("clip-outro", "clipOutroId", "outro")] {
        let mut s = fixture(|files| {
            let img = image::RgbaImage::from_pixel(32, 18, image::Rgba([255, 255, 255, 255]));
            let mut bytes = std::io::Cursor::new(Vec::new());
            img.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
            files.insert("/caption.png".into(), bytes.into_inner());
        });
        s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
        let original = s.state.active_sequence.unwrap();
        s.execute("podcast.episode.buildClip", json!({"name":"Caption test","segments":[{"start":0,"end":6}]})).unwrap();
        let sequence = s.state.active_sequence.unwrap();
        let name = s.project.item(sequence).unwrap().name.clone();
        let prefs = json!({"seqs":{"candidate":name},"caps":{},"unknown":{"keep":42},"card":{"other":true}});
        s.execute("podcast.episode.savePanelState", json!({"panelState":{"ct-clips:/b":prefs.to_string(),"unrelated":"preserve"}})).unwrap();
        s.execute(
            "podcast.episode.placePanelMedia",
            json!({"group":"clip-lane","overlays":[
                {"id":"lane1","start":0,"end":3,"assetPath":"/caption.png"},
                {"id":"lane2","start":3,"end":6,"assetPath":"/caption.png"}
            ]}),
        )
        .unwrap();
        let before = s.project.clone();
        let history = s.history.undo.len();
        let payload = json!({"group":group,(parameter):"candidate","overlays":[{"id":"0","start":1,"end":2,"assetPath":"/caption.png"}]});
        s.execute("podcast.episode.placePanelMedia", payload.clone()).unwrap();
        assert_eq!(s.history.undo.len(), history + 1);
        for id in [original, sequence] {
            let panel: Value = serde_json::from_str(&s.project.podcast_episodes[&id].documents["panel-state.json"]).unwrap();
            let clips: Value = serde_json::from_str(panel["ct-clips:/b"].as_str().unwrap()).unwrap();
            assert_eq!(clips[field]["candidate"], if field == "caps" { json!(1) } else { json!(true) });
            assert_eq!(clips["unknown"]["keep"], 42);
            assert_eq!(clips["card"]["other"], true);
            assert_eq!(panel["unrelated"], "preserve");
        }
        let after = s.project.clone();
        assert_eq!(*after, assembly_format::decode(&assembly_format::encode(&after, true).unwrap()).unwrap().project);
        s.undo().unwrap();
        assert_eq!(s.project, before);
        s.redo().unwrap();
        assert_eq!(s.project, after);
        for variant in ["wrong-id", "wrong-group", "missing-asset"] {
            let mut invalid = payload.clone();
            match variant {
                "wrong-id" => invalid[parameter] = json!("other-sequence"),
                "wrong-group" => invalid["group"] = json!("gfx"),
                _ => invalid["overlays"][0]["assetPath"] = json!("/missing.png"),
            }
            assert!(s.execute("podcast.episode.placePanelMedia", invalid).is_err(), "{variant}");
            assert_eq!(s.project, after, "{variant}");
            assert_eq!(s.history.undo.len(), history + 1, "{variant}");
        }
    }
}

#[test]
fn raster_caption_completion_follows_enabled_native_items_after_manual_edits() {
    let mut s = fixture(|files| {
        let image = image::RgbaImage::from_pixel(32, 18, image::Rgba([20, 40, 60, 255]));
        let mut encoded = std::io::Cursor::new(Vec::new());
        image.write_to(&mut encoded, image::ImageFormat::Png).unwrap();
        for name in ["caption1.png", "caption2.png"] {
            files.insert(format!("/b/{name}"), encoded.get_ref().clone());
        }
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let sequence = s.state.active_sequence.unwrap();
    s.execute(
        "podcast.episode.placePanelMedia",
        json!({"group":"captions","overlays":[
            {"id":"one","start":0,"end":2,"assetPath":"/b/caption1.png"},
            {"id":"two","start":3,"end":5,"assetPath":"/b/caption2.png"}
        ]}),
    )
    .unwrap();
    fn count(s: &mut Session) -> u64 {
        let project = s.project.clone();
        let history = s.history.undo.len();
        let revision = s.revision;
        let records = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
        assert_eq!(s.project, project);
        assert_eq!(s.history.undo.len(), history);
        assert_eq!(s.revision, revision);
        records["placedCaptionCount"].as_u64().unwrap()
    }
    fn remove(s: &mut Session, clip: assembly_project::ClipId) {
        s.state.selection = vec![clip];
        s.execute("edit.clear", json!({"clips":[clip.0]})).unwrap();
    }
    let records = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
    let receipts = records["documents"]["native-panel-media.json"]["captions"].clone();
    let clip1 = assembly_project::ClipId(receipts[0]["clip"].as_u64().unwrap());
    let clip2 = assembly_project::ClipId(receipts[1]["clip"].as_u64().unwrap());
    let item1 = ItemId(receipts[0]["item"].as_u64().unwrap());
    assert_eq!(count(&mut s), 2);
    remove(&mut s, clip1);
    assert_eq!(count(&mut s), 1);
    remove(&mut s, clip2);
    assert_eq!(count(&mut s), 0);
    assert!(s.project.item(item1).is_some(), "Project-bin-only media does not count");
    assert_eq!(s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"]["captions"], receipts);
    s.undo().unwrap();
    assert_eq!(count(&mut s), 1);
    s.redo().unwrap();
    assert_eq!(count(&mut s), 0);
    s.undo().unwrap();
    s.undo().unwrap();
    assert_eq!(count(&mut s), 2);
    s.execute("timeline.razor", json!({"clip":clip1.0,"seconds":1})).unwrap();
    let halves: Vec<_> =
        s.active_sequence().unwrap().video_tracks.iter().flat_map(|track| &track.items).filter(|clip| clip.item == item1).map(|clip| clip.id).collect();
    assert_eq!(halves.len(), 2);
    remove(&mut s, halves[0]);
    assert_eq!(count(&mut s), 2, "Surviving half retains caption item identity");
    remove(&mut s, halves[1]);
    assert_eq!(count(&mut s), 1);
    s.undo().unwrap();
    s.undo().unwrap();
    s.undo().unwrap();
    s.state.selection = vec![clip1];
    s.execute("clip.enable", json!({"clips":[clip1.0]})).unwrap();
    assert_eq!(count(&mut s), 1);
    s.execute("clip.enable", json!({"clips":[clip1.0]})).unwrap();
    assert_eq!(count(&mut s), 2);
    let track = s.active_sequence().unwrap().find_item(clip1).unwrap().0;
    s.execute("timeline.setTrack", json!({"track":track.0,"enabled":false})).unwrap();
    let expected = u64::from(s.active_sequence().unwrap().find_item(clip2).unwrap().0 != track);
    assert_eq!(count(&mut s), expected);
    s.execute("timeline.setTrack", json!({"track":track.0,"enabled":true})).unwrap();
    assert_eq!(count(&mut s), 2);
    s.execute("podcast.episode.import", json!({"path":"/a"})).unwrap();
    assert_eq!(count(&mut s), 0, "Other episode does not count captions in a different sequence");
    s.execute("sequence.open", json!({"item":sequence.0})).unwrap();
    assert_eq!(count(&mut s), 2);
    let saved = assembly_format::encode(&s.project, true).unwrap();
    let mut reopened = Session::new(s.services.clone());
    reopened.project = Arc::new(assembly_format::decode(&saved).unwrap().project);
    reopened.state.active_sequence = Some(sequence);
    assert_eq!(count(&mut reopened), 2);
    remove(&mut reopened, clip1);
    remove(&mut reopened, clip2);
    let saved = assembly_format::encode(&reopened.project, true).unwrap();
    reopened.project = Arc::new(assembly_format::decode(&saved).unwrap().project);
    assert_eq!(count(&mut reopened), 0, "Stale receipts remain harmless after reopen");
    let camera = reopened.active_sequence().unwrap().video_tracks.iter().flat_map(|track| &track.items).next().unwrap();
    let child = camera.id.0;
    let nested_item = camera.item.0;
    reopened
        .edit("Receipt observation fixture", |project, _| {
            let record = project.podcast_episodes.get_mut(&sequence).unwrap();
            let mut document: Value = serde_json::from_str(&record.documents["native-panel-media.json"]).unwrap();
            document["captions"].as_array_mut().unwrap().push(json!({"id":"child-only","children":[child],"childTracks":[1],"recipe":{"item":nested_item}}));
            record.documents.insert("native-panel-media.json".into(), document.to_string().into());
            Ok(())
        })
        .unwrap();
    assert_eq!(count(&mut reopened), 0, "Child camera and nested recipe references never count as raster captions");
}

#[test]
fn original_panel_raster_clear_removes_native_razor_fragments() {
    for group in ["captions", "sidebar"] {
        let mut s = fixture(|files| {
            let image = image::RgbaImage::from_pixel(640, 360, image::Rgba([220, 30, 20, 255]));
            let mut bytes = std::io::Cursor::new(Vec::new());
            image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
            files.insert("/b/overlay.png".into(), bytes.into_inner());
        });
        s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
        s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":[{"id":"one","start":2,"end":8,"assetPath":"/b/overlay.png"}]})).unwrap();
        let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"][group][0].clone();
        let item = ItemId(receipt["item"].as_u64().unwrap());
        s.execute("timeline.razor", json!({"clip":receipt["clip"],"time":Tick::from_seconds_f64(5.0).0})).unwrap();
        assert_eq!(s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).filter(|c| c.item == item).count(), 2);
        s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":[]})).unwrap();
        assert_eq!(
            s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).filter(|c| c.item == item).count(),
            0,
            "{group}: Clear must remove both native razor fragments"
        );
    }
}

fn panel_razor_fixture() -> Session {
    let mut s = fixture(|files| {
        for (name, color) in [("old", [220, 30, 20, 255]), ("new", [20, 220, 30, 255])] {
            let image = image::RgbaImage::from_pixel(640, 360, image::Rgba(color));
            let mut bytes = std::io::Cursor::new(Vec::new());
            image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
            files.insert(format!("/b/{name}.png"), bytes.into_inner());
        }
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    s
}

#[test]
fn original_panel_raster_repeated_split_replacement_preserves_manual_clip_and_history() {
    for group in ["captions", "sidebar"] {
        for replace in [false, true] {
            let mut s = panel_razor_fixture();
            let render = |s: &Session, time| {
                let provider = s.media.full_res_provider(s.project.clone(), s.services.clone());
                assembly_render::render_sequence(&s.project, s.state.active_sequence.unwrap(), Tick::from_seconds_f64(time), Default::default(), &provider)
                    .to_rgba8()
            };
            let clean = render(&s, 5.5);
            s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":[{"id":"one","start":2,"end":8,"assetPath":"/b/old.png"}]})).unwrap();
            let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"][group][0].clone();
            let clip = assembly_project::ClipId(receipt["clip"].as_u64().unwrap());
            let item = ItemId(receipt["item"].as_u64().unwrap());
            let before_razor = s.project.clone();
            let history = s.history.undo.len();
            assert_eq!(s.execute("timeline.razor", json!({"clip":clip.0,"time":Tick::from_seconds_f64(5.0).0})).unwrap()["cuts"], 1);
            assert_eq!(s.history.undo.len(), history + 1, "Razor and receipt lineage share one Undo");
            let after_razor = s.project.clone();
            s.undo().unwrap();
            assert_eq!(s.project, before_razor);
            s.redo().unwrap();
            assert_eq!(s.project, after_razor);
            let right = s
                .active_sequence()
                .unwrap()
                .video_tracks
                .iter()
                .flat_map(|t| &t.items)
                .find(|c| c.item == item && c.start == Tick::from_seconds_f64(5.0))
                .unwrap()
                .id;
            s.execute("timeline.razor", json!({"clip":right.0,"time":Tick::from_seconds_f64(6.0).0})).unwrap();
            let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"][group][0].clone();
            assert_eq!(receipt["children"].as_array().unwrap().len(), 2, "Repeated split keeps both descendants");
            let seq = s.state.active_sequence.unwrap();
            let manual = s
                .edit("Place unrelated same-media clip", |project, _| {
                    let id = assembly_project::ClipId(project.alloc_id());
                    let q = project.sequence_mut(seq).unwrap();
                    let (track, source) = q.find_item(clip).unwrap();
                    let mut manual = source.clone();
                    manual.id = id;
                    manual.start = Tick::from_seconds_f64(9.0);
                    manual.duration = Tick::from_seconds_f64(1.0);
                    q.track_mut(track).unwrap().items.push(manual);
                    Ok(id)
                })
                .unwrap();
            let before = s.project.clone();
            let history = s.history.undo.len();
            let overlays = if replace { json!([{"id":"one","start":2,"end":8,"assetPath":"/b/new.png"}]) } else { json!([]) };
            s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":overlays})).unwrap();
            assert_eq!(s.history.undo.len(), history + 1);
            let same_media: Vec<_> = s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).filter(|c| c.item == item).map(|c| c.id).collect();
            assert_eq!(same_media, vec![manual], "{group}: no panel fragment remains; unrelated same-media placement survives");
            let after = s.project.clone();
            let pixels = render(&s, 5.5);
            if replace {
                assert!(pixels.chunks_exact(4).all(|p| p == [20, 220, 30, 255]));
            } else {
                assert_eq!(pixels, clean);
            }
            s.undo().unwrap();
            assert_eq!(s.project, before, "Undo restores exact split clips and receipts");
            s.redo().unwrap();
            assert_eq!(s.project, after);
            s.project = Arc::new(assembly_format::decode(&assembly_format::encode(&after, true).unwrap()).unwrap().project);
            assert_eq!(s.project, after);
            assert_eq!(render(&s, 5.5), pixels, "Reopened export frame renderer matches");
        }
    }
}

#[test]
fn original_panel_raster_split_on_menu_commands_and_locked_right_fragment_are_atomic() {
    for command in ["timeline.razor", "sequence.addEdit", "sequence.addEditAllTracks"] {
        let mut s = panel_razor_fixture();
        s.execute("podcast.episode.placePanelMedia", json!({"group":"sidebar","overlays":[{"id":"one","start":2,"end":8,"assetPath":"/b/old.png"}]})).unwrap();
        s.execute("captions.add", json!({"seconds":2,"durationSeconds":6,"text":"Native text caption"})).unwrap();
        let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"]["sidebar"][0].clone();
        let item = ItemId(receipt["item"].as_u64().unwrap());
        let (track, _) = s.active_sequence().unwrap().find_item(assembly_project::ClipId(receipt["clip"].as_u64().unwrap())).unwrap();
        // Add Edit follows targeted tracks, while the other entrypoints cut all unlocked tracks.
        let mut targeting = s.targeting();
        targeting.targeted = vec![track];
        s.state.targeting.insert(s.state.active_sequence.unwrap(), targeting);
        let result = s.execute(command, json!({"time":Tick::from_seconds_f64(5.0).0})).unwrap();
        assert!(result["cuts"].as_u64().unwrap() >= 1);
        let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"]["sidebar"][0].clone();
        assert_eq!(receipt["children"].as_array().unwrap().len(), 1, "Native text captions never enter media receipts");
        let right = assembly_project::ClipId(receipt["children"][0].as_u64().unwrap());
        let seq = s.state.active_sequence.unwrap();
        s.edit("Lock only the right fragment", |project, _| {
            let id = assembly_project::TrackId(project.alloc_id());
            let q = project.sequence_mut(seq).unwrap();
            let (track, _) = q.find_item(right).unwrap();
            let old = q.track_mut(track).unwrap();
            let index = old.items.iter().position(|c| c.id == right).unwrap();
            let clip = old.items.remove(index);
            let mut locked = assembly_project::Track::new(id, assembly_project::TrackKind::Video, "Locked right fragment".into());
            locked.locked = true;
            locked.items.push(clip);
            q.video_tracks.push(locked);
            Ok(())
        })
        .unwrap();
        let before = s.project.clone();
        let history = s.history.undo.len();
        for overlays in [json!([]), json!([{"id":"one","start":2,"end":8,"assetPath":"/b/new.png"}])] {
            assert!(
                s.execute("podcast.episode.placePanelMedia", json!({"group":"sidebar","overlays":overlays})).is_err(),
                "{command}: locked descendant rejects Clear/reapply"
            );
            assert_eq!(s.project, before);
            assert_eq!(s.history.undo.len(), history);
        }
        assert_eq!(s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).filter(|c| c.item == item).count(), 2);
    }
}

#[test]
fn original_panel_raster_extract_clear_and_reapply_preserve_exact_lineage_and_history() {
    for group in ["captions", "sidebar"] {
        for replace in [false, true] {
            let mut s = panel_razor_fixture();
            s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":[{"id":"one","start":2,"end":8,"assetPath":"/b/old.png"}]})).unwrap();
            s.execute("captions.add", json!({"seconds":2,"durationSeconds":6,"text":"Native text caption"})).unwrap();
            let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"][group][0].clone();
            let clip = assembly_project::ClipId(receipt["clip"].as_u64().unwrap());
            let item = ItemId(receipt["item"].as_u64().unwrap());
            let seq = s.state.active_sequence.unwrap();
            let manual = s
                .edit("Place unrelated same-media clip", |project, _| {
                    let id = assembly_project::ClipId(project.alloc_id());
                    let q = project.sequence_mut(seq).unwrap();
                    let (track, source) = q.find_item(clip).unwrap();
                    let mut manual = source.clone();
                    manual.id = id;
                    manual.start = Tick::from_seconds_f64(9.0);
                    manual.duration = Tick::from_seconds_f64(1.0);
                    q.track_mut(track).unwrap().items.push(manual);
                    Ok(id)
                })
                .unwrap();
            s.edit("Sync-lock panel track", |project, _| {
                let q = project.sequence_mut(seq).unwrap();
                let (track, _) = q.find_item(clip).unwrap();
                q.track_mut(track).unwrap().sync_lock = true;
                Ok(())
            })
            .unwrap();
            // Extract includes the panel track through sync lock, independently of targeting.
            let mut targeting = s.targeting();
            targeting.targeted.clear();
            s.state.targeting.insert(seq, targeting);
            s.execute("markers.markIn", json!({"time":Tick::from_seconds_f64(3.0).0})).unwrap();
            s.execute("markers.markOut", json!({"time":(Tick::from_seconds_f64(4.0) - s.active_sequence().unwrap().settings.frame_rate.frame_duration()).0}))
                .unwrap();
            s.state.ripple_sequence_markers = true;
            s.execute("markers.add", json!({"time":Tick::from_seconds_f64(6.0).0,"name":"Keep marker"})).unwrap();
            let before = s.project.clone();
            let history = s.history.undo.len();
            s.execute("sequence.extract", json!({})).unwrap();
            assert_eq!(s.history.undo.len(), history + 1, "Extract and receipt lineage share one Undo");
            let extracted = s.project.clone();
            let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"][group][0].clone();
            let children = receipt["children"].as_array().unwrap();
            assert_eq!(children.len(), 1, "Only the surviving raster fragment belongs to the receipt");
            let right = assembly_project::ClipId(children[0].as_u64().unwrap());
            let (_, fragment) = s.active_sequence().unwrap().find_item(right).unwrap();
            assert_eq!(fragment.start, Tick::from_seconds_f64(3.0));
            assert_eq!(fragment.duration, Tick::from_seconds_f64(4.0));
            assert_eq!(fragment.source_in, Tick::from_seconds_f64(2.0));
            assert_eq!(s.active_sequence().unwrap().markers.iter().find(|marker| marker.name == "Keep marker").unwrap().start, Tick::from_seconds_f64(5.0));
            assert_eq!(s.active_sequence().unwrap().find_item(manual).unwrap().1.start, Tick::from_seconds_f64(8.0));
            assert!(s.active_sequence().unwrap().caption_tracks.iter().any(|track| !track.captions.is_empty()));
            let text_captions = s.active_sequence().unwrap().caption_tracks.clone();
            s.undo().unwrap();
            assert_eq!(s.project, before);
            s.redo().unwrap();
            assert_eq!(s.project, extracted);
            let overlays = if replace { json!([{"id":"one","start":2,"end":8,"assetPath":"/b/new.png"}]) } else { json!([]) };
            s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":overlays})).unwrap();
            let same_media: Vec<_> = s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).filter(|c| c.item == item).map(|c| c.id).collect();
            assert_eq!(same_media, vec![manual], "Clear/reapply removes every old panel fragment and preserves the manual same-media clip");
            assert_eq!(s.active_sequence().unwrap().caption_tracks, text_captions);
            let replaced = s.project.clone();
            s.undo().unwrap();
            assert_eq!(s.project, extracted);
            s.redo().unwrap();
            assert_eq!(s.project, replaced);
        }
    }
}

#[test]
fn original_panel_raster_extract_respects_targeting_sync_lock_and_locked_tracks() {
    for (targeted, sync_lock, locked) in [(true, false, false), (false, true, false), (false, false, false), (true, true, true)] {
        let mut s = panel_razor_fixture();
        s.execute("podcast.episode.placePanelMedia", json!({"group":"sidebar","overlays":[{"id":"one","start":2,"end":8,"assetPath":"/b/old.png"}]})).unwrap();
        let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"]["sidebar"][0].clone();
        let clip = assembly_project::ClipId(receipt["clip"].as_u64().unwrap());
        let seq = s.state.active_sequence.unwrap();
        let track = s.active_sequence().unwrap().find_item(clip).unwrap().0;
        s.edit("Set panel track edit participation", |project, _| {
            let tr = project.sequence_mut(seq).unwrap().track_mut(track).unwrap();
            tr.sync_lock = sync_lock;
            tr.locked = locked;
            Ok(())
        })
        .unwrap();
        let mut targeting = s.targeting();
        targeting.targeted = if targeted { vec![track] } else { vec![] };
        s.state.targeting.insert(seq, targeting);
        s.execute("markers.markIn", json!({"time":Tick::from_seconds_f64(3.0).0})).unwrap();
        s.execute("markers.markOut", json!({"time":(Tick::from_seconds_f64(4.0) - s.active_sequence().unwrap().settings.frame_rate.frame_duration()).0}))
            .unwrap();
        s.execute("sequence.extract", json!({})).unwrap();
        let expected = !locked && (targeted || sync_lock);
        let items = &s.active_sequence().unwrap().track(track).unwrap().items;
        assert_eq!(items.len(), if expected { 2 } else { 1 });
        let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"]["sidebar"][0].clone();
        assert_eq!(receipt["children"].as_array().map_or(0, Vec::len), usize::from(expected));
        assert_eq!(s.active_sequence().unwrap().find_item(clip).unwrap().1.duration, Tick::from_seconds_f64(if expected { 1.0 } else { 6.0 }));
    }
}

#[test]
fn original_panel_raster_lift_clear_and_reapply_preserve_exact_lineage_and_history() {
    for group in ["captions", "sidebar"] {
        for replace in [false, true] {
            let mut s = panel_razor_fixture();
            s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":[{"id":"one","start":2,"end":8,"assetPath":"/b/old.png"}]})).unwrap();
            s.execute("captions.add", json!({"seconds":2,"durationSeconds":6,"text":"Native text caption"})).unwrap();
            let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"][group][0].clone();
            let clip = assembly_project::ClipId(receipt["clip"].as_u64().unwrap());
            let item = ItemId(receipt["item"].as_u64().unwrap());
            let seq = s.state.active_sequence.unwrap();
            let manual = s
                .edit("Place unrelated same-media clip", |project, _| {
                    let id = assembly_project::ClipId(project.alloc_id());
                    let q = project.sequence_mut(seq).unwrap();
                    let (track, source) = q.find_item(clip).unwrap();
                    let mut manual = source.clone();
                    manual.id = id;
                    manual.start = Tick::from_seconds_f64(9.0);
                    manual.duration = Tick::from_seconds_f64(1.0);
                    q.track_mut(track).unwrap().items.push(manual);
                    Ok(id)
                })
                .unwrap();
            s.edit("Sync-lock panel track", |project, _| {
                let q = project.sequence_mut(seq).unwrap();
                let (track, _) = q.find_item(clip).unwrap();
                q.track_mut(track).unwrap().sync_lock = true;
                Ok(())
            })
            .unwrap();
            // Lift affects only targeted, unlocked tracks.
            let mut targeting = s.targeting();
            targeting.targeted = vec![s.active_sequence().unwrap().find_item(clip).unwrap().0];
            s.state.targeting.insert(seq, targeting);
            s.execute("markers.markIn", json!({"time":Tick::from_seconds_f64(3.0).0})).unwrap();
            s.execute("markers.markOut", json!({"time":(Tick::from_seconds_f64(4.0) - s.active_sequence().unwrap().settings.frame_rate.frame_duration()).0}))
                .unwrap();
            s.state.ripple_sequence_markers = true;
            s.execute("markers.add", json!({"time":Tick::from_seconds_f64(6.0).0,"name":"Keep marker"})).unwrap();
            let before = s.project.clone();
            let history = s.history.undo.len();
            s.execute("sequence.lift", json!({})).unwrap();
            assert_eq!(s.history.undo.len(), history + 1, "Lift and receipt lineage share one Undo");
            let lifted = s.project.clone();
            let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"][group][0].clone();
            let children = receipt["children"].as_array().unwrap();
            assert_eq!(children.len(), 1, "Only the surviving raster fragment belongs to the receipt");
            let left = s.active_sequence().unwrap().find_item(clip).unwrap().1;
            assert_eq!(left.start, Tick::from_seconds_f64(2.0));
            assert_eq!(left.duration, Tick::from_seconds_f64(1.0));
            assert_eq!(left.source_in, Tick::ZERO);
            let right = assembly_project::ClipId(children[0].as_u64().unwrap());
            let (_, fragment) = s.active_sequence().unwrap().find_item(right).unwrap();
            assert_eq!(fragment.start, Tick::from_seconds_f64(4.0));
            assert_eq!(fragment.duration, Tick::from_seconds_f64(4.0));
            assert_eq!(fragment.source_in, Tick::from_seconds_f64(2.0));
            assert_eq!(s.active_sequence().unwrap().markers.iter().find(|marker| marker.name == "Keep marker").unwrap().start, Tick::from_seconds_f64(6.0));
            assert_eq!(s.active_sequence().unwrap().find_item(manual).unwrap().1.start, Tick::from_seconds_f64(9.0));
            assert!(s.active_sequence().unwrap().caption_tracks.iter().any(|track| !track.captions.is_empty()));
            let text_captions = s.active_sequence().unwrap().caption_tracks.clone();
            s.undo().unwrap();
            assert_eq!(s.project, before);
            s.redo().unwrap();
            assert_eq!(s.project, lifted);
            s.project = Arc::new(assembly_format::decode(&assembly_format::encode(&lifted, true).unwrap()).unwrap().project);
            assert_eq!(s.project, lifted);
            let overlays = if replace { json!([{"id":"one","start":2,"end":8,"assetPath":"/b/new.png"}]) } else { json!([]) };
            s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":overlays})).unwrap();
            let same_media: Vec<_> = s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).filter(|c| c.item == item).map(|c| c.id).collect();
            assert_eq!(same_media, vec![manual], "Clear/reapply removes every old panel fragment and preserves the manual same-media clip");
            assert_eq!(s.active_sequence().unwrap().caption_tracks, text_captions);
            let replaced = s.project.clone();
            s.project = Arc::new(assembly_format::decode(&assembly_format::encode(&replaced, true).unwrap()).unwrap().project);
            assert_eq!(s.project, replaced);
            s.undo().unwrap();
            assert_eq!(s.project, lifted);
            s.redo().unwrap();
            assert_eq!(s.project, replaced);
        }
    }
}

#[test]
fn original_panel_raster_lift_respects_targeting_sync_lock_and_locked_tracks() {
    for (targeted, sync_lock, locked) in [(true, false, false), (false, true, false), (false, false, false), (true, true, true)] {
        let mut s = panel_razor_fixture();
        s.execute("podcast.episode.placePanelMedia", json!({"group":"sidebar","overlays":[{"id":"one","start":2,"end":8,"assetPath":"/b/old.png"}]})).unwrap();
        let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"]["sidebar"][0].clone();
        let clip = assembly_project::ClipId(receipt["clip"].as_u64().unwrap());
        let seq = s.state.active_sequence.unwrap();
        let track = s.active_sequence().unwrap().find_item(clip).unwrap().0;
        s.edit("Set panel track edit participation", |project, _| {
            let tr = project.sequence_mut(seq).unwrap().track_mut(track).unwrap();
            tr.sync_lock = sync_lock;
            tr.locked = locked;
            Ok(())
        })
        .unwrap();
        let mut targeting = s.targeting();
        targeting.targeted = if targeted { vec![track] } else { vec![] };
        s.state.targeting.insert(seq, targeting);
        s.execute("markers.markIn", json!({"time":Tick::from_seconds_f64(3.0).0})).unwrap();
        s.execute("markers.markOut", json!({"time":(Tick::from_seconds_f64(4.0) - s.active_sequence().unwrap().settings.frame_rate.frame_duration()).0}))
            .unwrap();
        s.execute("sequence.lift", json!({})).unwrap();
        let expected = !locked && targeted;
        let items = &s.active_sequence().unwrap().track(track).unwrap().items;
        assert_eq!(items.len(), if expected { 2 } else { 1 });
        let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"]["sidebar"][0].clone();
        assert_eq!(receipt["children"].as_array().map_or(0, Vec::len), usize::from(expected));
        assert_eq!(s.active_sequence().unwrap().find_item(clip).unwrap().1.duration, Tick::from_seconds_f64(if expected { 1.0 } else { 6.0 }));
    }
}

#[test]
fn speed_duration_maintain_audio_pitch_on_a_podcast_episode() {
    let mut s = panel_razor_fixture();
    let a = s.active_sequence().unwrap().audio_tracks.iter().find_map(|t| t.items.first().cloned()).expect("episode audio");
    s.execute("timeline.select", json!({"clips":[a.id.0]})).unwrap();
    let history = s.history.undo.len();
    s.execute("clip.speedDuration", json!({"speed":150.0,"maintainPitch":true})).unwrap();
    let got = s.active_sequence().unwrap().find_item(a.id).unwrap().1.clone();
    assert_eq!((got.speed, got.maintain_pitch), (1.5, true));
    assert_eq!(s.history.undo.len(), history + 1);
    s.execute("edit.undo", json!({})).unwrap();
    let got = s.active_sequence().unwrap().find_item(a.id).unwrap().1.clone();
    assert_eq!((got.speed, got.maintain_pitch), (1.0, false));
}

#[test]
fn original_panel_reports_mixed_primary_source_timing_without_changing_existing_captions() {
    let mut s = panel_razor_fixture();
    s.execute(
        "podcast.episode.placePanelMedia",
        json!({"group":"captions","overlays":[
            {"id":"normal","start":0,"end":2,"assetPath":"/b/old.png"},
            {"id":"stretched","start":3,"end":5,"assetPath":"/b/old.png"}
        ]}),
    )
    .unwrap();
    let original = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
    let captions = original["documents"]["native-panel-media.json"]["captions"].clone();
    assert_eq!(original["sourceTimingSupported"], true);
    let seq = s.state.active_sequence.unwrap();
    let primary = s.active_sequence().unwrap().video_tracks[0].items[0].id;
    s.execute("timeline.razor", json!({"clip":primary.0,"time":Tick::from_seconds_f64(3.0).0})).unwrap();
    let right = s.active_sequence().unwrap().video_tracks[0].items.iter().find(|c| c.start == Tick::from_seconds_f64(3.0)).unwrap().id;
    let speed = s.execute("timeline.rateStretch", json!({"clip":right.0,"edge":"out","delta":Tick::from_seconds_f64(3.0).0})).unwrap();
    assert_eq!(speed["speed"], 0.5);
    let before = s.project.clone();
    let history = s.history.undo.len();
    let revision = s.revision;
    let records = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
    assert_eq!(records["sourceSpans"].as_array().unwrap().len(), 1, "Normal span remains, while retimed primary span cannot be mapped yet");
    assert_eq!(records["sourceTimingSupported"], false, "A partial source-span list must explicitly block Apply");
    assert!(records["sourceTimingError"].as_str().unwrap().contains("Retimed, reversed or held"));
    assert_eq!(records["documents"]["native-panel-media.json"]["captions"], captions);
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), history);
    assert_eq!(s.revision, revision);
    s.undo().unwrap();
    assert_eq!(s.execute("podcast.episode.panelInspect", json!({})).unwrap()["sourceTimingSupported"], true);
    for held in [false, true] {
        s.edit("Change source playback timing", |project, _| {
            let clip = project.sequence_mut(seq).unwrap().find_item_mut(right).unwrap().1;
            clip.reverse = !held;
            clip.frame_hold = held.then_some(Tick::ZERO);
            Ok(())
        })
        .unwrap();
        let records = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
        assert_eq!(records["sourceTimingSupported"], false);
        assert_eq!(records["documents"]["native-panel-media.json"]["captions"], captions);
        s.undo().unwrap();
        assert_eq!(s.execute("podcast.episode.panelInspect", json!({})).unwrap()["sourceTimingSupported"], true);
    }
}

#[test]
fn original_panel_raster_lift_malformed_receipt_rolls_back_project_and_history() {
    for document in ["{", "[]"] {
        let mut s = panel_razor_fixture();
        s.execute("podcast.episode.placePanelMedia", json!({"group":"sidebar","overlays":[{"id":"one","start":2,"end":8,"assetPath":"/b/old.png"}]})).unwrap();
        let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"]["sidebar"][0].clone();
        let clip = assembly_project::ClipId(receipt["clip"].as_u64().unwrap());
        let seq = s.state.active_sequence.unwrap();
        let mut targeting = s.targeting();
        targeting.targeted = vec![s.active_sequence().unwrap().find_item(clip).unwrap().0];
        s.state.targeting.insert(seq, targeting);
        s.edit("Corrupt panel receipt", |project, _| {
            project.podcast_episodes.get_mut(&seq).unwrap().documents.insert("native-panel-media.json".into(), document.into());
            Ok(())
        })
        .unwrap();
        s.execute("markers.markIn", json!({"time":Tick::from_seconds_f64(3.0).0})).unwrap();
        s.execute("markers.markOut", json!({"time":(Tick::from_seconds_f64(4.0) - s.active_sequence().unwrap().settings.frame_rate.frame_duration()).0}))
            .unwrap();
        let before = s.project.clone();
        let history = s.history.undo.len();
        let revision = s.revision;
        assert!(s.execute("sequence.lift", json!({})).is_err());
        assert_eq!(s.project, before);
        assert_eq!(s.history.undo.len(), history);
        assert_eq!(s.revision, revision);
    }
}

#[test]
fn original_panel_raster_overwrite_insert_clear_reapply_lineage() {
    for group in ["captions", "sidebar"] {
        for command in ["timeline.place", "edit.paste", "edit.pasteInsert", "source.overwrite", "source.insert"] {
            for replace in [false, true] {
                let mut s = panel_razor_fixture();
                s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":[{"id":"one","start":2,"end":8,"assetPath":"/b/old.png"}]}))
                    .unwrap();
                let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"][group][0].clone();
                let clip = assembly_project::ClipId(receipt["clip"].as_u64().unwrap());
                let owned = ItemId(receipt["item"].as_u64().unwrap());
                let seq = s.state.active_sequence.unwrap();
                let track = s.active_sequence().unwrap().find_item(clip).unwrap().0;
                let primary = s.active_sequence().unwrap().video_tracks[0].items[0].clone();
                let manual = s
                    .edit("Unrelated same-media clip", |p, _| {
                        let id = assembly_project::ClipId(p.alloc_id());
                        let q = p.sequence_mut(seq).unwrap();
                        let mut item = q.find_item(clip).unwrap().1.clone();
                        item.id = id;
                        item.start = Tick::from_seconds_f64(9.0);
                        item.duration = Tick::from_seconds_f64(1.0);
                        q.track_mut(track).unwrap().items.push(item);
                        q.track_mut(track).unwrap().sync_lock = true;
                        Ok(id)
                    })
                    .unwrap();
                let mut targeting = s.targeting();
                targeting.video_dest = Some(track);
                targeting.audio_dest = None;
                s.state.targeting.insert(seq, targeting);
                s.set_playhead(Tick::from_seconds_f64(3.0));
                s.state.source_item = Some(primary.item);
                s.edit("Source marks", |p, _| {
                    let media = p.item_mut(primary.item).unwrap().as_media_mut().unwrap();
                    media.mark_in = Some(Tick::ZERO);
                    media.mark_out = Some(Tick::from_seconds_f64(1.0) - assembly_time::FrameRate::FPS_25.frame_duration());
                    Ok(())
                })
                .unwrap();
                let mut copied = primary.clone();
                copied.start = Tick::ZERO;
                copied.duration = Tick::from_seconds_f64(1.0);
                let ti = s.active_sequence().unwrap().video_tracks.iter().position(|t| t.id == track).unwrap();
                s.state.clipboard = vec![(assembly_project::TrackKind::Video, ti, copied)];
                let before = s.project.clone();
                let history = s.history.undo.len();
                s.execute(command, json!({"item":primary.item.0,"track":track.0,"seconds":3,"duration":Tick::from_seconds_f64(1.0).0})).unwrap();
                let edited = s.project.clone();
                assert_eq!(s.history.undo.len(), history + 1);
                s.undo().unwrap();
                assert_eq!(s.project, before);
                s.redo().unwrap();
                assert_eq!(s.project, edited);
                s.project = Arc::new(assembly_format::decode(&assembly_format::encode(&edited, true).unwrap()).unwrap().project);
                let overlays = if replace { json!([{"id":"one","start":2,"end":8,"assetPath":"/b/new.png"}]) } else { json!([]) };
                s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":overlays})).unwrap();
                let remaining: Vec<_> =
                    s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).filter(|i| i.item == owned).map(|i| i.id).collect();
                assert_eq!(remaining, vec![manual], "{command}: Clear/reapply must remove exact split descendants");
                let cleared = s.project.clone();
                s.undo().unwrap();
                assert_eq!(s.project, edited);
                s.redo().unwrap();
                assert_eq!(s.project, cleared);
            }
        }
    }
}

#[test]
fn original_panel_raster_overwrite_insert_malformed_receipt_rolls_back() {
    for command in ["timeline.place", "edit.paste", "edit.pasteInsert"] {
        for document in ["{", "[]"] {
            let mut s = panel_razor_fixture();
            s.execute("podcast.episode.placePanelMedia", json!({"group":"sidebar","overlays":[{"id":"one","start":2,"end":8,"assetPath":"/b/old.png"}]}))
                .unwrap();
            let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"]["sidebar"][0].clone();
            let clip = assembly_project::ClipId(receipt["clip"].as_u64().unwrap());
            let track = s.active_sequence().unwrap().find_item(clip).unwrap().0;
            let mut primary = s.active_sequence().unwrap().video_tracks[0].items[0].clone();
            let item = primary.item;
            primary.start = Tick::ZERO;
            primary.duration = Tick::from_seconds_f64(1.0);
            let ti = s.active_sequence().unwrap().video_tracks.iter().position(|t| t.id == track).unwrap();
            s.state.clipboard = vec![(assembly_project::TrackKind::Video, ti, primary)];
            s.set_playhead(Tick::from_seconds_f64(3.0));
            let seq = s.state.active_sequence.unwrap();
            s.edit("Malformed receipt", |p, _| {
                p.podcast_episodes.get_mut(&seq).unwrap().documents.insert("native-panel-media.json".into(), document.into());
                Ok(())
            })
            .unwrap();
            let before = s.project.clone();
            let state = serde_json::to_value(&s.state).unwrap();
            let revision = s.revision;
            let history = s.history.undo.len();
            assert!(s.execute(command, json!({"item":item.0,"track":track.0,"seconds":3,"duration":Tick::from_seconds_f64(1.0).0})).is_err());
            assert_eq!(s.project, before);
            assert_eq!(serde_json::to_value(&s.state).unwrap(), state);
            assert_eq!(s.revision, revision);
            assert_eq!(s.history.undo.len(), history);
        }
    }
}

#[test]
fn original_panel_raster_move_clear_reapply_lineage() {
    for group in ["captions", "sidebar"] {
        for insert in [false, true] {
            let command = "timeline.move";
            for replace in [false, true] {
                let mut s = panel_razor_fixture();
                s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":[{"id":"one","start":2,"end":8,"assetPath":"/b/old.png"}]}))
                    .unwrap();
                let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"][group][0].clone();
                let clip = assembly_project::ClipId(receipt["clip"].as_u64().unwrap());
                let owned = ItemId(receipt["item"].as_u64().unwrap());
                let seq = s.state.active_sequence.unwrap();
                let track = s.active_sequence().unwrap().find_item(clip).unwrap().0;
                let manual = s
                    .edit("Unrelated same-media clip", |p, _| {
                        let id = assembly_project::ClipId(p.alloc_id());
                        let q = p.sequence_mut(seq).unwrap();
                        let mut item = q.find_item(clip).unwrap().1.clone();
                        item.id = id;
                        item.start = Tick::from_seconds_f64(9.0);
                        item.duration = Tick::from_seconds_f64(1.0);
                        q.track_mut(track).unwrap().items.push(item);
                        q.track_mut(track).unwrap().sync_lock = true;
                        Ok(id)
                    })
                    .unwrap();
                let before = s.project.clone();
                let history = s.history.undo.len();
                s.state.selection = vec![manual];
                s.execute(command, json!({"moves":[{"clip":manual.0,"track":track.0,"time":Tick::from_seconds_f64(3.0).0}],"insert":insert})).unwrap();
                assert_eq!(s.state.selection, vec![manual]);
                assert!(s.active_sequence().unwrap().find_item(manual).is_some());
                let edited = s.project.clone();
                assert_eq!(s.history.undo.len(), history + 1);
                s.undo().unwrap();
                assert_eq!(s.project, before);
                s.redo().unwrap();
                assert_eq!(s.project, edited);
                s.project = Arc::new(assembly_format::decode(&assembly_format::encode(&edited, true).unwrap()).unwrap().project);
                let overlays = if replace { json!([{"id":"one","start":2,"end":8,"assetPath":"/b/new.png"}]) } else { json!([]) };
                s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":overlays})).unwrap();
                let remaining: Vec<_> =
                    s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).filter(|i| i.item == owned).map(|i| i.id).collect();
                assert_eq!(remaining, vec![manual], "{command}: Clear/reapply must remove exact split descendants");
                let cleared = s.project.clone();
                s.undo().unwrap();
                assert_eq!(s.project, edited);
                s.redo().unwrap();
                assert_eq!(s.project, cleared);
            }
        }
    }
}

#[test]
fn original_panel_raster_move_malformed_receipt_rolls_back() {
    for insert in [false, true] {
        let command = "timeline.move";
        for document in ["{", "[]"] {
            let mut s = panel_razor_fixture();
            s.execute("podcast.episode.placePanelMedia", json!({"group":"sidebar","overlays":[{"id":"one","start":2,"end":8,"assetPath":"/b/old.png"}]}))
                .unwrap();
            let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"]["sidebar"][0].clone();
            let clip = assembly_project::ClipId(receipt["clip"].as_u64().unwrap());
            let track = s.active_sequence().unwrap().find_item(clip).unwrap().0;
            let seq = s.state.active_sequence.unwrap();
            s.edit("Malformed receipt", |p, _| {
                let q = p.sequence_mut(seq).unwrap();
                q.video_tracks[0].items[0].duration = Tick::from_seconds_f64(1.0);
                p.podcast_episodes.get_mut(&seq).unwrap().documents.insert("native-panel-media.json".into(), document.into());
                Ok(())
            })
            .unwrap();
            let before = s.project.clone();
            let state = serde_json::to_value(&s.state).unwrap();
            let revision = s.revision;
            let history = s.history.undo.len();
            assert!(s.execute(command, json!({"moves":[{"clip":s.active_sequence().unwrap().video_tracks[0].items[0].id.0,"track":track.0,"time":Tick::from_seconds_f64(3.0).0}],"insert":insert})).is_err());
            assert_eq!(s.project, before);
            assert_eq!(serde_json::to_value(&s.state).unwrap(), state);
            assert_eq!(s.revision, revision);
            assert_eq!(s.history.undo.len(), history);
        }
    }
}

#[test]
fn original_picture_completion_follows_enabled_native_composition_and_history() {
    let mut s = fixture(|_| {});
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let sequence = s.state.active_sequence.unwrap();
    let recipe = json!({"layout":{"speakers":1},"shotPlan":[],"sidebarStyle":{"width":0.2},"feeds":[{"id":"main","file":"video.camera"}],"shotBackgrounds":{"main":{"kind":"solid","a":"#123456"}}});
    fn inspect(s: &mut Session) -> Value {
        let before = (s.project.clone(), s.history.undo.len(), s.revision);
        let value = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
        assert_eq!((s.project.clone(), s.history.undo.len(), s.revision), before, "Completion inspection never edits the project or history");
        value
    }
    assert_eq!(inspect(&mut s)["placedPictureCount"], 0);
    s.execute("podcast.episode.applyPanelPicture", json!({"layers":[{"srcTrack":0,"spec":{"scale":75},"on":[[0,6]]}],"recipe":recipe})).unwrap();
    let records = inspect(&mut s);
    assert_eq!(records["placedPictureCount"], 1);
    let receipt = records["documents"]["native-panel-picture.json"].clone();
    assert_eq!(receipt["recipe"]["recipe"], recipe);
    let clip = assembly_project::ClipId(receipt["clipIds"][0].as_u64().unwrap());
    let track = s.active_sequence().unwrap().find_item(clip).unwrap().0;
    s.state.selection = vec![clip];
    s.execute("clip.enable", json!({"clips":[clip.0]})).unwrap();
    assert_eq!(inspect(&mut s)["placedPictureCount"], 0);
    s.undo().unwrap();
    assert_eq!(inspect(&mut s)["placedPictureCount"], 1);
    s.redo().unwrap();
    assert_eq!(inspect(&mut s)["placedPictureCount"], 0);
    s.undo().unwrap();
    s.execute("timeline.setTrack", json!({"track":track.0,"enabled":false})).unwrap();
    assert_eq!(inspect(&mut s)["placedPictureCount"], 0);
    s.undo().unwrap();
    s.execute("podcast.episode.savePanelState", json!({"overrides":{"layout":{"speakers":2}}})).unwrap();
    let changed = inspect(&mut s);
    assert_eq!(changed["overrides"]["layout"]["speakers"], 2);
    assert_eq!(changed["documents"]["native-panel-picture.json"], receipt, "Saved settings do not rewrite the applied recipe");
    s.undo().unwrap();
    s.state.selection = vec![clip];
    s.execute("edit.clear", json!({"clips":[clip.0]})).unwrap();
    assert_eq!(inspect(&mut s)["placedPictureCount"], 0, "Disabled original camera does not establish completion");
    assert_eq!(inspect(&mut s)["documents"]["native-panel-picture.json"], receipt);
    s.undo().unwrap();
    assert_eq!(inspect(&mut s)["placedPictureCount"], 1);
    s.redo().unwrap();
    assert_eq!(inspect(&mut s)["placedPictureCount"], 0);
    let saved = assembly_format::encode(&s.project, true).unwrap();
    let mut reopened = Session::new(s.services.clone());
    reopened.project = Arc::new(assembly_format::decode(&saved).unwrap().project);
    reopened.state.active_sequence = Some(sequence);
    assert_eq!(inspect(&mut reopened)["placedPictureCount"], 0, "Stale receipt is harmless after reopen");
    s.undo().unwrap();
    reopened.project = Arc::new(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project);
    assert_eq!(inspect(&mut reopened)["placedPictureCount"], 1);
    reopened.execute("podcast.episode.import", json!({"path":"/a"})).unwrap();
    assert_eq!(inspect(&mut reopened)["placedPictureCount"], 0);
}

#[test]
fn original_graphics_completion_follows_enabled_receipt_descendants_and_history() {
    let mut s = fixture(|files| {
        let image = image::RgbaImage::from_pixel(32, 18, image::Rgba([20, 40, 60, 255]));
        let mut encoded = std::io::Cursor::new(Vec::new());
        image.write_to(&mut encoded, image::ImageFormat::Png).unwrap();
        files.insert("/b/graphic.png".into(), encoded.into_inner());
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let sequence = s.state.active_sequence.unwrap();
    fn placed(s: &mut Session) -> Vec<Value> {
        let before = (s.project.clone(), s.history.undo.len(), s.revision);
        let records = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
        assert_eq!((s.project.clone(), s.history.undo.len(), s.revision), before);
        records["placedGraphics"].as_array().unwrap().clone()
    }
    assert!(placed(&mut s).is_empty());
    let recipe = json!({"overlay":{"id":"chart","content":{"style":"compact"}},"sidebarStyle":{},"brand":{},"source":"original-canvas-v1"});
    s.execute(
        "podcast.episode.placePanelMedia",
        json!({"group":"gfx","overlays":[{"id":"chart@0","sourceId":"chart","start":0,"end":5,"assetPath":"/b/graphic.png","recipe":recipe}]}),
    )
    .unwrap();
    let receipt = placed(&mut s)[0].clone();
    assert_eq!(receipt["recipe"], recipe);
    let clip = assembly_project::ClipId(receipt["clip"].as_u64().unwrap());
    let track = s.active_sequence().unwrap().find_item(clip).unwrap().0;
    s.undo().unwrap();
    assert!(placed(&mut s).is_empty());
    s.redo().unwrap();
    assert_eq!(placed(&mut s).len(), 1);
    s.state.selection = vec![clip];
    s.execute("clip.enable", json!({"clips":[clip.0]})).unwrap();
    assert!(placed(&mut s).is_empty());
    s.undo().unwrap();
    s.execute("timeline.setTrack", json!({"track":track.0,"enabled":false})).unwrap();
    assert!(placed(&mut s).is_empty());
    s.undo().unwrap();
    s.execute("timeline.razor", json!({"clip":clip.0,"seconds":2})).unwrap();
    let fragments: Vec<_> = s
        .active_sequence()
        .unwrap()
        .video_tracks
        .iter()
        .flat_map(|t| &t.items)
        .filter(|c| c.item.0 == receipt["item"].as_u64().unwrap())
        .map(|c| c.id)
        .collect();
    assert_eq!(fragments.len(), 2);
    for (index, fragment) in fragments.iter().enumerate() {
        s.state.selection = vec![*fragment];
        s.execute("edit.clear", json!({"clips":[fragment.0]})).unwrap();
        assert_eq!(placed(&mut s).len(), usize::from(index == 0), "Surviving registered fragments count as placed");
    }
    s.undo().unwrap();
    assert_eq!(placed(&mut s).len(), 1);
    s.redo().unwrap();
    assert!(placed(&mut s).is_empty());
    let saved = assembly_format::encode(&s.project, true).unwrap();
    let mut reopened = Session::new(s.services.clone());
    reopened.project = Arc::new(assembly_format::decode(&saved).unwrap().project);
    reopened.state.active_sequence = Some(sequence);
    assert!(placed(&mut reopened).is_empty());
    s.undo().unwrap();
    reopened.project = Arc::new(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project);
    assert_eq!(placed(&mut reopened).len(), 1);
    reopened.execute("podcast.episode.import", json!({"path":"/a"})).unwrap();
    assert!(placed(&mut reopened).is_empty());
    s.execute("podcast.episode.savePanelState", json!({"overrides":{"graphicsTriage":{"style":{"chart":"editorial"}}}})).unwrap();
    assert_eq!(placed(&mut s)[0]["recipe"], recipe, "Changing settings preserves the placed painter recipe");
    s.state.selection = vec![fragments[1]];
    s.execute("edit.clear", json!({"clips":[fragments[1].0]})).unwrap();
    let camera = s.active_sequence().unwrap().video_tracks[0].items[0].clone();
    s.edit("Receipt fixture without primary graphic", |project, _| {
        let record = project.podcast_episodes.get_mut(&sequence).unwrap();
        record.documents.insert(
            "native-panel-media.json".into(),
            json!({"gfx":[{"id":"camera-only","children":[camera.id.0],"recipe":{"item":camera.item.0}}]}).to_string().into(),
        );
        Ok(())
    })
    .unwrap();
    assert!(placed(&mut s).is_empty(), "Camera child or nested recipe item is not a placed graphic");
}

#[test]
fn original_picture_completion_follows_exact_razor_descendants() {
    let mut s = fixture(|_| {});
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    s.execute("podcast.episode.applyPanelPicture", json!({"layers":[{"srcTrack":0,"spec":{"scale":75},"on":[[0,6]]}]})).unwrap();
    let sequence = s.state.active_sequence.unwrap();
    fn inspect(s: &mut Session) -> Value {
        let before = (s.project.clone(), s.history.undo.len(), s.revision);
        let result = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
        assert_eq!((s.project.clone(), s.history.undo.len(), s.revision), before);
        result
    }
    let receipt = inspect(&mut s)["documents"]["native-panel-picture.json"].clone();
    let left = assembly_project::ClipId(receipt["clipIds"][0].as_u64().unwrap());
    let track = s.active_sequence().unwrap().find_item(left).unwrap().0;
    let before = s.project.clone();
    let history = s.history.undo.len();
    s.execute("timeline.razor", json!({"clip":left.0,"seconds":2})).unwrap();
    assert_eq!(s.history.undo.len(), history + 1, "Razor and Picture lineage share one Undo");
    let right = s.active_sequence().unwrap().track(track).unwrap().items.iter().find(|c| c.id != left).unwrap().id;
    assert_eq!(inspect(&mut s)["placedPictureCount"], 2);
    let split = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, split);
    s.state.selection = vec![left];
    s.execute("edit.clear", json!({"clips":[left.0]})).unwrap();
    assert_eq!(inspect(&mut s)["placedPictureCount"], 1, "Only the registered right fragment remains");
    s.execute("timeline.razor", json!({"clip":right.0,"seconds":4})).unwrap();
    assert_eq!(inspect(&mut s)["placedPictureCount"], 2, "A descendant can itself be split");
    let last = s.active_sequence().unwrap().track(track).unwrap().items.iter().find(|c| c.id != right).unwrap().id;
    s.state.selection = vec![right];
    s.execute("edit.clear", json!({"clips":[right.0]})).unwrap();
    assert_eq!(inspect(&mut s)["placedPictureCount"], 1);
    s.state.selection = vec![last];
    s.execute("clip.enable", json!({"clips":[last.0]})).unwrap();
    assert_eq!(inspect(&mut s)["placedPictureCount"], 0);
    s.undo().unwrap();
    s.execute("timeline.setTrack", json!({"track":track.0,"enabled":false})).unwrap();
    assert_eq!(inspect(&mut s)["placedPictureCount"], 0);
    s.undo().unwrap();
    let mut reopened = Session::new(s.services.clone());
    reopened.project = Arc::new(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project);
    reopened.state.active_sequence = Some(sequence);
    assert_eq!(inspect(&mut reopened)["placedPictureCount"], 1, "Descendant ownership survives save/reopen");
    let mut arbitrary = s.active_sequence().unwrap().find_item(last).unwrap().1.clone();
    s.edit_sequence("Unregistered copy on Picture camera track", |q, ctx, _| {
        arbitrary.id = assembly_project::ClipId(ctx.alloc());
        arbitrary.start = Tick::from_seconds_f64(6.0);
        q.track_mut(track).unwrap().items.push(arbitrary);
        Ok(())
    })
    .unwrap();
    assert_eq!(inspect(&mut s)["placedPictureCount"], 1, "Same media and camera track do not establish ownership");
    s.execute("timeline.razor", json!({"track":track.0,"seconds":7})).unwrap();
    assert_eq!(inspect(&mut s)["placedPictureCount"], 1, "Splitting an unregistered camera clip does not register its children");
    s.state.selection = vec![last];
    s.execute("edit.clear", json!({"clips":[last.0]})).unwrap();
    assert_eq!(inspect(&mut s)["placedPictureCount"], 0, "Unregistered camera clip cannot replace the deleted descendant");
    s.undo().unwrap();
    assert_eq!(inspect(&mut s)["placedPictureCount"], 1);
    s.redo().unwrap();
    assert_eq!(inspect(&mut s)["placedPictureCount"], 0);
    reopened.project = Arc::new(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project);
    assert_eq!(inspect(&mut reopened)["placedPictureCount"], 0);
}

#[test]
fn malformed_project_show_snapshot_rejects_local_edits_without_panicking() {
    for malformed in [json!("scalar"), json!([]), Value::Null] {
        let mut s = fixture(|_| {});
        s.execute("podcast.episode.import", json!({"path":"/a/edits.json"})).unwrap();
        let sequence = s.state.active_sequence.unwrap();
        s.edit("Stored malformed snapshot", |project, _| {
            project.podcast_episodes.get_mut(&sequence).unwrap().documents.insert("native-show-profile.json".into(), malformed.to_string().into());
            Ok(())
        })
        .unwrap();
        let before = s.project.clone();
        let history = s.history.undo.len();
        assert!(s.execute("podcast.episode.savePanelState", json!({"showProfile":{"brand":{"accent":"#123456"}}})).is_err());
        assert_eq!(s.project, before);
        assert_eq!(s.history.undo.len(), history);
    }
}

#[test]
fn assistant_preview_is_read_only_and_uses_real_edit_validation() {
    let mut s = fixture(|_| {});
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    let revision = s.revision;
    let context = s.execute("podcast.assistant.context", json!({})).unwrap();
    let mut request = json!({"revision":context["revision"],"sequence":context["sequence"],"state":context["state"],"commands":[{"id":"timeline.setTrack","params":{"track":"A1","muted":true}}]});
    let preview = assembly_engine::podcast_assistant::preview_batch(&mut s, &request).unwrap();
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["validatedCommands"], 1);
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), history);
    assert_eq!(s.revision, revision);
    request["commands"][0]["id"] = json!("file.new");
    assert!(assembly_engine::podcast_assistant::preview_batch(&mut s, &request).is_err());
    request["commands"] = json!([]);
    request["revision"] = json!(revision + 1);
    assert!(assembly_engine::podcast_assistant::preview_batch(&mut s, &request).is_err());
    assert_eq!(s.project, before);
}

fn dedicated_caption_fixture(animated: bool) -> Session {
    let mut s = fixture(|files| {
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(64, 36, image::Rgba([230, 20, 70, 255])))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        if animated {
            for i in 1..=150 {
                files.insert(format!("/b/captions/frame{i:04}.png"), png.get_ref().clone());
            }
        } else {
            files.insert("/b/caption.png".into(), png.into_inner());
        }
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    s
}

fn dedicated_caption_payload(animated: bool) -> Value {
    json!({"group":"captions","captionTrack":true,"overlays":[{
        "id":"styled-one","element":"caption","label":"Original styled words","start":1,"end":5,
        "assetPath":if animated { "/b/captions/frame0001.png" } else { "/b/caption.png" },
        "imageSequence":animated,"fps":25,"recipe":{"motion":"pop","block":{"text":"Original styled words"}}
    }]})
}

#[test]
fn dedicated_caption_preserves_art_rendering_save_history_output_and_collection() {
    let mut s = dedicated_caption_fixture(false);
    let before = s.project.clone();
    let tracks = s.active_sequence().unwrap().video_tracks.clone();
    let history = s.history.undo.len();
    let placement = s.execute("podcast.episode.placePanelMedia", dedicated_caption_payload(false)).unwrap();
    assert_eq!(placement["trackKind"], "caption");
    assert!(placement.get("trackIndex").is_none());
    assert_eq!(s.history.undo.len(), history + 1);
    let q = s.active_sequence().unwrap();
    assert_eq!(q.video_tracks, tracks, "Styled captions never allocate ordinary video tracks");
    assert_eq!(q.caption_tracks.len(), 1);
    let track = q.caption_tracks[0].id;
    let caption = q.caption_tracks[0].captions[0].clone();
    assert_eq!(caption.text, "Original styled words");
    assert_eq!(caption.media.len(), 1);
    let media = caption.media[0].item;
    let sequence = s.state.active_sequence.unwrap();
    let (used, items) = assembly_engine::project_manager::used_ranges(&s.project, &[sequence]);
    assert!(items.contains(&media) && used.contains_key(&media), "Collect must retain styled caption source media");
    assert!(assembly_engine::project_tools::closure(&s.project, &[sequence]).contains(&media), "Sequence export must retain styled caption media");
    assert_eq!(s.execute("podcast.episode.panelInspect", json!({})).unwrap()["placedCaptionCount"], 1);
    let list = s.execute("captions.list", json!({})).unwrap();
    assert!(list.to_string().contains("generated"));
    let (_, export) = assembly_engine::export_tools::settings_from_params(&s, &json!({}), "test").unwrap();
    assert!(export.burn_captions, "Generated caption export preserves the previous burned-in default");
    let (_, export) = assembly_engine::export_tools::settings_from_params(&s, &json!({"burnCaptions":false}), "test").unwrap();
    assert!(!export.burn_captions);
    s.set_playhead(Tick::from_seconds_f64(2.0));
    let rendered = s.render_program(0.25).unwrap();
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let opts = assembly_render::RenderOptions { scale: 0.25, captions: true, ..Default::default() };
    let plan = assembly_render::plan::plan_frame(&s.project, sequence, s.playhead(), opts, &provider);
    assert!(matches!(plan, assembly_render::plan::FramePlan::Layers { ref layers, .. } if layers.len() >= 2));
    let planned = assembly_render::plan::execute_cpu(&plan);
    assert!(planned.px.iter().zip(&rendered.px).all(|(a, b)| (a - b).abs() < 0.02), "GPU plan must match original styled artwork");
    let mut legacy = dedicated_caption_fixture(false);
    let mut legacy_payload = dedicated_caption_payload(false);
    legacy_payload.as_object_mut().unwrap().remove("captionTrack");
    legacy.execute("podcast.episode.placePanelMedia", legacy_payload).unwrap();
    legacy.set_playhead(Tick::from_seconds_f64(2.0));
    assert_eq!(rendered.px, legacy.render_program(0.25).unwrap().px, "Moving from video to caption media must preserve the exact original artwork");
    let output = Arc::new(std::sync::Mutex::new(Vec::new()));
    let capture = output.clone();
    let settings = assembly_export::ExportSettings {
        format: assembly_export::Format::PngSequence,
        path: "caption-export.png".into(),
        include_audio: false,
        scale: 0.25,
        burn_captions: true,
        range: Some(assembly_time::TimeRange::new(Tick::from_seconds_f64(2.0), Tick::from_seconds_f64(0.04))),
        sink: Some(assembly_export::OutputSink(Arc::new(move |_, bytes| {
            *capture.lock().unwrap() = bytes;
            Ok(())
        }))),
        ..Default::default()
    };
    let report = assembly_export::export(&s.project, sequence, &settings, &provider, &Default::default()).unwrap();
    assert_eq!(report.frames, 1);
    let exported = image::load_from_memory(&output.lock().unwrap()).unwrap().into_rgba8();
    assert_eq!(exported.as_raw(), &rendered.to_rgba8(), "Native PNG export must contain the same styled caption artwork");
    let saved = s.project.clone();
    let reopened = assembly_format::decode(&assembly_format::encode(&saved, true).unwrap()).unwrap().project;
    assert_eq!(*saved, reopened);
    s.execute("captions.setTrack", json!({"track":track.0,"enabled":false})).unwrap();
    assert_ne!(rendered.px, s.render_program(0.25).unwrap().px);
    assert_eq!(s.execute("podcast.episode.panelInspect", json!({})).unwrap()["placedCaptionCount"], 0);
    s.undo().unwrap();
    assert_eq!(rendered.px, s.render_program(0.25).unwrap().px);
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, saved);
}

#[test]
fn dedicated_caption_edits_keep_animation_source_time_and_original_recipe() {
    let mut s = dedicated_caption_fixture(true);
    s.execute("podcast.episode.placePanelMedia", dedicated_caption_payload(true)).unwrap();
    let first = s.active_sequence().unwrap().caption_tracks[0].captions[0].id;
    let recipe = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"].clone();
    let sec = |s| Tick::from_seconds_f64(s);
    s.execute("captions.move", json!({"captions":[first.0],"delta":sec(1.0).0})).unwrap();
    let c = s.active_sequence().unwrap().find_caption(first).unwrap().1;
    assert_eq!(c.media_at(sec(3.0)).unwrap().source_time_at(sec(3.0)), sec(1.0));
    s.execute("captions.trim", json!({"caption":first.0,"edge":"in","delta":sec(0.5).0})).unwrap();
    let c = s.active_sequence().unwrap().find_caption(first).unwrap().1;
    assert_eq!(c.media_at(sec(3.0)).unwrap().source_time_at(sec(3.0)), sec(1.0));
    s.execute("captions.split", json!({"caption":first.0,"time":sec(4.0).0})).unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.caption_tracks[0].captions.len(), 2);
    let right = q.caption_tracks[0].captions[1].id;
    assert_eq!(q.find_caption(right).unwrap().1.media_at(sec(4.5)).unwrap().source_time_at(sec(4.5)), sec(2.5));
    let sequence = s.state.active_sequence.unwrap();
    s.edit("Extract inside generated caption", |project, _| {
        let q = project.sequence_mut(sequence).unwrap();
        assembly_edit::captions::extract_range(&mut q.caption_tracks[0], assembly_time::TimeRange::new(sec(4.5), sec(0.5)));
        q.check().map_err(assembly_engine::EngineError::Other)
    })
    .unwrap();
    let c = s.active_sequence().unwrap().find_caption(right).unwrap().1;
    assert_eq!(c.media_at(sec(4.6)).unwrap().source_time_at(sec(4.6)), sec(3.1));
    assert_eq!(s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"], recipe);
    let before = s.project.clone();
    assert!(s.execute("captions.setText", json!({"caption":right.0,"text":"Silent downgrade"})).is_err());
    assert!(s.execute("captions.setStyle", json!({"track":"C1","size":12})).is_err());
    assert!(s.execute("captions.merge", json!({"captions":[first.0,right.0]})).is_err());
    assert_eq!(s.project, before);
    s.execute("podcast.episode.placePanelMedia", json!({"group":"captions","captionTrack":true,"overlays":[]})).unwrap();
    assert!(s.active_sequence().unwrap().caption_tracks.is_empty(), "Replacement clears split native descendants");
    s.undo().unwrap();
    assert_eq!(s.project, before);
}

#[test]
fn dedicated_caption_overlaps_use_caption_lanes_and_locked_replacement_is_atomic() {
    let mut s = dedicated_caption_fixture(false);
    let mut payload = dedicated_caption_payload(false);
    let mut second = payload["overlays"][0].clone();
    second["id"] = json!("second-speaker");
    second["start"] = json!(2);
    payload["overlays"].as_array_mut().unwrap().push(second);
    let mut short = dedicated_caption_payload(false);
    short["overlays"][0]["end"] = json!(1.001);
    let intact = s.project.clone();
    assert!(s.execute("podcast.episode.placePanelMedia", short).is_err());
    assert_eq!(s.project, intact);
    let video = s.active_sequence().unwrap().video_tracks.clone();
    s.execute("podcast.episode.placePanelMedia", payload.clone()).unwrap();
    assert_eq!(s.active_sequence().unwrap().caption_tracks.len(), 2);
    assert_eq!(s.active_sequence().unwrap().video_tracks, video);
    s.execute("captions.setTrack", json!({"track":"C1","locked":true})).unwrap();
    let before = s.project.clone();
    assert!(s.execute("podcast.episode.placePanelMedia", payload.clone()).is_err());
    assert_eq!(s.project, before);
    payload["captionTrack"] = json!("yes");
    assert!(s.execute("podcast.episode.placePanelMedia", payload).is_err());
    assert_eq!(s.project, before);
}

#[test]
fn dedicated_caption_teaser_uses_native_caption_track_without_affecting_other_graphics() {
    let mut s = dedicated_caption_fixture(false);
    let video = s.active_sequence().unwrap().video_tracks.clone();
    let mut payload = dedicated_caption_payload(false);
    payload["group"] = json!("teaser");
    let placed = s.execute("podcast.episode.placePanelMedia", payload.clone()).unwrap();
    assert_eq!(placed["trackKind"], "caption");
    assert_eq!(s.active_sequence().unwrap().video_tracks, video);
    let before = s.project.clone();
    payload["group"] = json!("gfx");
    assert!(s.execute("podcast.episode.placePanelMedia", payload).is_err());
    assert_eq!(s.project, before, "A purple graphic is not automatically a caption");
}

#[test]
fn panel_caption_reapply_removes_old_lanes_and_tiny_floating_seams() {
    let mut s = dedicated_caption_fixture(false);
    let mut payload = dedicated_caption_payload(false);
    let mut second = payload["overlays"][0].clone();
    second["id"] = json!("second-source");
    second["start"] = json!(2.0);
    payload["overlays"].as_array_mut().unwrap().push(second);
    s.execute("podcast.episode.placePanelMedia", payload.clone()).unwrap();
    assert_eq!(s.active_sequence().unwrap().caption_tracks.len(), 2);
    payload["overlays"][0]["end"] = json!(2.0);
    payload["overlays"][1]["start"] = json!(2.0 - 0.000000001);
    s.execute("podcast.episode.placePanelMedia", payload.clone()).unwrap();
    assert_eq!(s.active_sequence().unwrap().caption_tracks.len(), 1);
    assert_eq!(s.active_sequence().unwrap().caption_tracks[0].captions.len(), 2);
    s.execute("podcast.episode.placePanelMedia", payload).unwrap();
    assert_eq!(s.active_sequence().unwrap().caption_tracks.len(), 1);
}

#[test]
fn persistent_chrome_reapply_stays_on_its_lane_below_graphics() {
    let mut s = fixture(|files| {
        let image = image::RgbaImage::from_pixel(32, 18, image::Rgba([20, 40, 60, 255]));
        let mut png = std::io::Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).unwrap();
        files.insert("/b/band-hold.png".into(), png.into_inner());
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let seq = s.state.active_sequence.unwrap();
    s.edit("Match real band frame rate", |project, _| {
        project.sequence_mut(seq).unwrap().settings.frame_rate = FrameRate::FPS_30;
        Ok(())
    })
    .unwrap();
    let frame = json!({"group":"frame","overlays":[
        {"id":"intro","start":0,"end":39.666666666666664,"assetPath":"/b/band-hold.png"},
        {"id":"transition","start":39.666666666666664,"end":40.46666666666667,"assetPath":"/b/video.camera"},
        {"id":"chapter","start":40.46666666666667,"end":60,"assetPath":"/b/band-hold.png"}
    ]});
    let placed = s.execute("podcast.episode.placePanelMedia", frame.clone()).unwrap();
    let index = placed["trackIndex"].as_u64().unwrap() as usize;
    let lane = s.active_sequence().unwrap().video_tracks[index].id;
    assert_eq!(s.active_sequence().unwrap().video_tracks[index].name, "Lecture band");
    assert_eq!(s.active_sequence().unwrap().video_tracks[index].items.len(), 3);
    assert!(s.active_sequence().unwrap().stacks.is_empty());
    let initial = s.active_sequence().unwrap().video_tracks.clone();
    let intro = initial[index].items[0].clone();
    assert_eq!((intro.start, intro.duration, intro.source_in), (Tick::ZERO, Tick(10075968000000), Tick::ZERO));
    assert_eq!(intro.end(), initial[index].items[1].start);
    assert_eq!(initial[index].items[1].end(), initial[index].items[2].start);
    let band: Vec<_> = initial[index].items.iter().map(|clip| clip.id.0).collect();
    s.execute("stack.create", json!({"clips":band,"name":"Lecture band"})).unwrap();
    let stack = s.active_sequence().unwrap().stacks[0].id;
    s.execute("stack.unstack", json!({"stack":stack})).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks, initial, "unstack cannot trim the first chapter hold");
    s.execute("timeline.trim", json!({"clip":intro.id.0,"edge":"in","mode":"regular","delta":10067500800000i64})).unwrap();
    let trimmed = s.project.clone();
    let live = s.active_sequence().unwrap().find_item(intro.id).unwrap().1;
    assert_eq!((live.start, live.duration, live.source_in), (Tick(10067500800000), Tick(8467200000), Tick(10067500800000)));
    s.execute("timeline.trim", json!({"clip":intro.id.0,"edge":"in","mode":"regular","delta":-10067500800000i64})).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks, initial, "exact inverse trim restores only the original hold");
    s.undo().unwrap();
    assert_eq!(s.project, trimmed, "Undo restores the deliberate trim exactly");
    s.execute("podcast.episode.placePanelMedia", frame.clone()).unwrap();
    let restored = &s.active_sequence().unwrap().video_tracks[index].items[0];
    assert_eq!(
        (restored.start, restored.duration, restored.source_in),
        (Tick::ZERO, Tick(10075968000000), Tick::ZERO),
        "only explicit generated-frame Apply restores authored duration"
    );
    s.undo().unwrap();
    assert_eq!(s.project, trimmed, "Undo explicit Apply preserves the prior manual trim");
    s.undo().unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks, initial);

    s.execute(
        "podcast.episode.placePanelMedia",
        json!({"group":"gfx","overlays":[
            {"id":"foreground","start":1,"end":5,"assetPath":"/b/video.camera"}
        ]}),
    )
    .unwrap();
    s.execute("timeline.setTrack", json!({"track":lane.0,"name":"My lecture band"})).unwrap();
    // Simulate the previous automatic band Stack, alongside a user-owned Stack.
    let band_clips: Vec<_> = s.active_sequence().unwrap().video_tracks[index].items.iter().map(|c| c.id.0).collect();
    s.execute("stack.create", json!({"clips":band_clips,"name":"Lecture band"})).unwrap();
    let foreground = s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).find(|c| !band_clips.contains(&c.id.0)).unwrap().id.0;
    s.execute("stack.create", json!({"clips":[foreground],"name":"User Stack"})).unwrap();
    let user_stack = s.active_sequence().unwrap().stacks.iter().find(|stack| stack.name == "User Stack").unwrap().clone();
    let before = s.project.clone();
    let before_tracks = s.active_sequence().unwrap().video_tracks.clone();
    let result = s.execute("podcast.episode.placePanelMedia", frame.clone()).unwrap();
    assert_eq!(result["placed"], 3);
    assert_eq!(result["trackIndex"], index);
    let after_tracks = &s.active_sequence().unwrap().video_tracks;
    assert_eq!(before_tracks.len(), after_tracks.len());
    assert_eq!(after_tracks[index].id, lane);
    assert_eq!(after_tracks[index].name, "My lecture band");
    assert_eq!(after_tracks[index].items.len(), 3);
    for (a, b) in before_tracks.iter().zip(after_tracks) {
        if a.id != lane {
            assert_eq!(a, b);
        }
    }
    let q = s.active_sequence().unwrap();
    assert_eq!(q.stacks, vec![user_stack]);
    assert!(q.video_tracks[index].items.iter().all(|clip| q.stack_member_parent(assembly_project::StackMember::Clip(clip.id)).is_none()));
    let after = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, after);
    assert_eq!(*after, assembly_format::decode(&assembly_format::encode(&after, true).unwrap()).unwrap().project);
    s.execute("timeline.setTrack", json!({"track":lane.0,"locked":true})).unwrap();
    let locked = s.project.clone();
    assert!(s.execute("podcast.episode.placePanelMedia", frame).is_err());
    assert_eq!(s.project, locked);
}

#[test]
fn persistent_chrome_placement_rounds_shared_boundaries_to_the_same_frame() {
    let mut s = fixture(|_| {});
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let out = s
        .execute(
            "podcast.episode.placePanelMedia",
            json!({"group":"sidebar","overlays":[
                {"id":"a","start":0,"end":2.123456789,"assetPath":"/b/video.camera"},
                {"id":"b","start":2.123456789,"end":6,"assetPath":"/b/video.camera"}
            ]}),
        )
        .unwrap();
    let q = s.active_sequence().unwrap();
    let track = &q.video_tracks[out["trackIndex"].as_u64().unwrap() as usize];
    assert_eq!(track.name, "Topic sidebar");
    assert_eq!(track.items.len(), 2);
    assert_eq!(track.items[0].end(), track.items[1].start);
}

#[test]
fn continuous_host_illustration_reapply_keeps_foreground_order() {
    let mut s = fixture(|files| {
        let img = image::RgbaImage::from_pixel(32, 18, image::Rgba([255, 0, 0, 255]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        img.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        files.insert("/b/chart.png".into(), bytes.into_inner());
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let source = s.active_sequence().unwrap().video_tracks[0].id;
    let payload = json!({"group":"broll","overlays":[{"id":"host","start":0,"end":6,"assetPath":"/b/chart.png",
        "recipe":{"hostImage":{"asset":"chart.png","presentation":"full_takeover"}}}]});
    s.execute("podcast.episode.placePanelMedia", payload.clone()).unwrap();
    s.execute("podcast.episode.placePanelMedia", json!({"group":"gfx","overlays":[{"id":"front","start":1,"end":5,"assetPath":"/b/chart.png"}]})).unwrap();
    let old = s.active_sequence().unwrap().video_tracks.clone();
    let foreground = old.last().unwrap().clone();
    s.execute("podcast.episode.placePanelMedia", payload).unwrap();
    let tracks = &s.active_sequence().unwrap().video_tracks;
    assert_eq!(tracks.len(), old.len());
    assert_eq!(tracks.last().unwrap(), &foreground);
    assert_eq!(tracks[0].id, source);
    let image_index = tracks.iter().position(|t| t.name == "Host illustration").unwrap();
    assert_eq!(tracks[image_index].items.len(), 1);
    assert_eq!(tracks[image_index + 1], foreground);
    assert!(!tracks.iter().any(|t| t.name == "Host image camera"));
}

#[test]
fn suspended_workflow_markers_preserve_edit_decisions() {
    let mut s = fixture(|_| {});
    s.markers_enabled = false;
    s.execute(
        "podcast.episode.import",
        json!({"path":"/a","sources":[
            {"id":"mix","path":"/a/voice.wav","role":"audio"},
            {"id":"camera","path":"/b/video.camera","role":"video","offsetSeconds":0}
        ]}),
    )
    .unwrap();
    assert!(s.active_sequence().unwrap().markers.is_empty());
    assert!(!s.markers_enabled);
    let id = s.state.active_sequence.unwrap();
    assert!(!s.project.podcast_episodes[&id].documents["edits.json"].is_empty());
    s.execute("podcast.episode.applyCuts", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().duration(), Tick::from_seconds_f64(5.0));
}

/// TL-006 on a podcast-episode sequence: moving onto a track past the top adds it, one undo.
#[test]
fn episode_move_onto_a_new_top_track_is_one_undo_step() {
    let mut s = panel_razor_fixture();
    let q = s.active_sequence().unwrap();
    let n = q.video_tracks.len();
    let clip = q.video_tracks[0].items[0].clone();
    let before = s.project.clone();
    let history = s.history.undo.len();
    let moves = json!([{"clip": clip.id.0, "track": format!("V{}", n + 1), "time": clip.start.0}]);
    s.execute("timeline.move", json!({"moves": moves, "addTracks": true})).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    let q = s.active_sequence().unwrap();
    assert_eq!(q.video_tracks.len(), n + 1);
    assert!(q.video_tracks[n].item(clip.id).is_some());
    let edited = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, edited);
}

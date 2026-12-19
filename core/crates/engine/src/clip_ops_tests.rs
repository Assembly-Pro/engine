//! Tests of the M3.10 Edit / Clip / File menu commands (`clip_ops`): each one executes, checks the
//! result, undoes / redoes where it edits, and checks its disabled state.

use assembly_project::{AudioChannels, FieldProcessing, ItemId, ItemKind, Label, TimeInterpolation, TrackItem};
use assembly_time::{TICKS_PER_SECOND, Tick};
use serde_json::json;

use crate::Session;
use crate::media_test_util::tmp_dir;

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

fn item_named(s: &Session, name: &str) -> ItemId {
    s.project.items.values().find(|i| i.name == name).map(|i| i.id).unwrap_or_else(|| panic!("no item {name}"))
}

fn v1(s: &Session) -> Vec<TrackItem> {
    s.active_sequence().unwrap().video_tracks[0].items.clone()
}

fn clip(s: &Session, id: u64) -> TrackItem {
    s.active_sequence().unwrap().find_item(assembly_project::ClipId(id)).unwrap().1.clone()
}

fn select(s: &mut Session, clips: &[u64]) {
    s.execute("timeline.select", json!({"clips": clips})).unwrap();
}

fn menu_of(id: &str) -> Vec<&'static str> {
    crate::commands::find(id).unwrap_or_else(|| panic!("no command {id}")).menu.to_vec()
}

fn f64_param(it: &TrackItem, effect: &str, param: &str) -> f64 {
    it.effect(effect).unwrap().param(param).unwrap().value.as_f64().unwrap()
}

#[test]
fn menus_and_shortcuts_follow_premiere() {
    let ids: Vec<&str> = crate::commands::command_specs().iter().map(|c| c.id).collect();
    let pos = |id: &str| ids.iter().position(|x| *x == id).unwrap_or_else(|| panic!("{id} missing"));
    // Edit ▸ Label: Select Label Group, then the 16 colours in the reference editor's order
    let label: Vec<&str> = crate::commands::command_specs().iter().filter(|c| c.menu == ["Edit", "Label"]).map(|c| c.label).collect();
    assert_eq!(label[0], "Select Label Group");
    assert_eq!(&label[1..], Label::ALL.iter().map(|l| l.name()).collect::<Vec<_>>().as_slice());
    assert!(crate::commands::find("edit.label").unwrap().menu.is_empty(), "the parameterised label command is for agents only");
    assert_eq!(pos("edit.pasteAttributes"), pos("edit.pasteInsert") + 1);
    assert_eq!(pos("edit.removeAttributes"), pos("edit.pasteAttributes") + 1);
    assert_eq!(pos("edit.selectAllMatching"), pos("edit.selectAll") + 1);
    assert!(pos("edit.removeUnused") > pos("edit.label.yellow") && pos("edit.consolidateDuplicates") == pos("edit.removeUnused") + 1);
    assert_eq!(pos("file.newSequenceFromClip"), pos("file.newSequence") + 1);
    assert_eq!(pos("file.newBinFromSelection"), pos("file.newBin") + 1);
    // Close Project, Close All Projects, Close All Other Projects (M3.11), Save
    assert_eq!(pos("file.closeProject") + 3, pos("file.save"));
    assert_eq!(pos("file.saveAll"), pos("file.saveCopy") + 2, "Save a Copy, Save as Template (M3.11), Save All");
    assert_eq!(menu_of("clip.timeInterpolation.opticalFlow"), ["Clip", "Video Options", "Time Interpolation"]);
    assert_eq!(menu_of("clip.audioGain"), ["Clip", "Audio Options"]);
    assert_eq!(menu_of("clip.replaceFromSourceMatchFrame"), ["Clip", "Replace With Clip"]);
    // Video Options in the reference editor's order
    let vo: Vec<&str> = crate::commands::command_specs().iter().filter(|c| c.menu.get(1) == Some(&"Video Options")).map(|c| c.label).collect();
    assert_eq!(
        vo,
        [
            "Frame Hold Options…",
            "Add Frame Hold",
            "Insert Frame Hold Segment",
            "Field Options…",
            "Frame Sampling",
            "Frame Blending",
            "Optical Flow",
            "Scale to Frame Size",
            "Set to Frame Size",
            "Fill frame"
        ]
    );
    let sc = |id: &str| crate::commands::find(id).unwrap().shortcut;
    assert_eq!(sc("edit.pasteAttributes"), Some("Cmd+Alt+V"));
    assert_eq!(sc("clip.makeSubclip"), Some("Cmd+U"));
    assert_eq!(sc("clip.audioChannels"), Some("Shift+G"));
    assert_eq!(sc("file.newBinFromSelection"), Some("Shift+B"));
    assert_eq!(sc("file.closeProject"), Some("Cmd+Shift+W"));
    // every id is unique
    let mut sorted = ids.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), ids.len());
}

#[test]
fn label_commands_and_select_label_group() {
    let mut s = demo();
    assert!(s.execute("edit.label.rose", json!({})).is_err(), "disabled with nothing selected");
    let c = v1(&s)[0].id.0;
    select(&mut s, &[c]);
    s.execute("edit.label.rose", json!({})).unwrap();
    assert_eq!(clip(&s, c).label, Label::Rose);
    assert_eq!(s.history.undo.last().unwrap().0, "Label Rose");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(clip(&s, c).label, Label::Iris);
    s.execute("edit.redo", json!({})).unwrap();
    assert_eq!(clip(&s, c).label, Label::Rose);
    // project items too
    let item = item_named(&s, "Ocean_Sunset.mp4");
    s.state.selection.clear();
    s.execute("project.select", json!({"items": [item.0]})).unwrap();
    s.execute("edit.label.teal", json!({})).unwrap();
    assert_eq!(s.project.item(item).unwrap().label, Label::Teal);
    // Select Label Group (project): every Iris item comes along with the Teal one? No: only Teal.
    s.execute("edit.selectLabelGroup", json!({})).unwrap();
    assert_eq!(s.state.project_selection, vec![item]);
    s.execute("project.select", json!({"items": [item_named(&s, "Aurora_Timelapse.mp4").0]})).unwrap();
    let r = s.execute("edit.selectLabelGroup", json!({})).unwrap();
    assert_eq!(r["items"].as_array().unwrap().len(), 5, "the other five Iris footage items: {r}");
    // Select Label Group (timeline): the Mango overlay alone, the Iris clips together
    s.state.project_selection.clear();
    let ov = s.active_sequence().unwrap().video_tracks[1].items[0].id.0;
    s.state.selection = vec![assembly_project::ClipId(ov)];
    s.execute("edit.selectLabelGroup", json!({})).unwrap();
    assert_eq!(s.state.selection.len(), 1);
}

#[test]
fn select_all_matching_selects_every_use_of_the_source() {
    let mut s = demo();
    let c = v1(&s)[4].clone();
    select(&mut s, &[c.id.0]);
    s.execute("edit.selectAllMatching", json!({})).unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(s.state.selection.len(), 3, "V1 clip, its audio and the V2 overlay of the same source");
    assert!(s.state.selection.iter().all(|x| q.find_item(*x).unwrap().1.item == c.item));
    s.state.selection.clear();
    assert!(s.execute("edit.selectAllMatching", json!({})).is_err());
}

#[test]
fn paste_attributes_with_scaled_keyframes_and_remove_attributes() {
    let mut s = demo();
    let (a, b) = (v1(&s)[0].clone(), v1(&s)[2].clone());
    s.execute("effects.setParam", json!({"clip": a.id.0, "effect": "motion", "param": "rotation", "value": 30.0})).unwrap();
    s.execute("effects.setParam", json!({"clip": a.id.0, "effect": "opacity", "param": "opacity", "value": 40.0})).unwrap();
    s.execute("timeline.select", json!({"clips": [a.id.0]})).unwrap();
    s.execute("effects.apply", json!({"clips": [a.id.0], "effect": "gaussian_blur"})).unwrap();
    // animate scale over the whole of clip A (media time keyframes)
    let a_now = clip(&s, a.id.0);
    {
        let mut p = (*s.project).clone();
        let seq = s.state.active_sequence.unwrap();
        let it = p.sequence_mut(seq).unwrap().find_item_mut(a.id).unwrap().1;
        let sc = it.effect_mut("motion").unwrap().param_mut("scale").unwrap();
        sc.put_keyframe(a_now.source_in, assembly_project::ParamValue::Float(100.0));
        sc.put_keyframe(a_now.source_out(), assembly_project::ParamValue::Float(200.0));
        s.project = std::sync::Arc::new(p);
    }
    select(&mut s, &[a.id.0]);
    s.execute("edit.copy", json!({})).unwrap();
    s.state.selection.clear();
    assert!(s.execute("edit.pasteAttributes", json!({})).is_err(), "nothing selected");
    select(&mut s, &[b.id.0]);
    let r = s.execute("edit.pasteAttributes", json!({"opacity": false})).unwrap();
    assert_eq!(r["clips"], 1, "video only; the audio partner has nothing different to paste: {r}");
    let got = clip(&s, b.id.0);
    assert_eq!(f64_param(&got, "motion", "rotation"), 30.0);
    assert_eq!(f64_param(&got, "opacity", "opacity"), 100.0, "opacity left alone");
    assert!(got.effect("gaussian_blur").is_some());
    let kf: Vec<Tick> = got.effect("motion").unwrap().param("scale").unwrap().keyframes.iter().map(|k| k.time).collect();
    assert_eq!(kf, vec![got.source_in, got.source_out()], "Scale Attribute Times fits A's keyframes to B");
    // without scaling, keyframes keep their distance from the clip start
    s.execute("edit.undo", json!({})).unwrap();
    assert!(clip(&s, b.id.0).effect("gaussian_blur").is_none(), "one undo step");
    s.execute("edit.pasteAttributes", json!({"scaleTimes": false, "effects": false})).unwrap();
    let got = clip(&s, b.id.0);
    let kf: Vec<Tick> = got.effect("motion").unwrap().param("scale").unwrap().keyframes.iter().map(|k| k.time).collect();
    assert_eq!(kf, vec![got.source_in, got.source_in + (a_now.source_out() - a_now.source_in)]);
    assert!(got.effect("gaussian_blur").is_none(), "effects unticked");
    assert_eq!(f64_param(&got, "opacity", "opacity"), 40.0);
    // Remove Attributes: Motion back to defaults, effects gone, opacity kept when unticked
    s.execute("edit.pasteAttributes", json!({})).unwrap();
    s.execute("edit.removeAttributes", json!({"opacity": false})).unwrap();
    let got = clip(&s, b.id.0);
    assert_eq!(f64_param(&got, "motion", "rotation"), 0.0);
    assert_eq!(f64_param(&got, "motion", "scale"), 100.0);
    assert!(got.effect("motion").unwrap().param("scale").unwrap().keyframes.is_empty());
    assert_eq!(got.effect("motion").unwrap().param("position").unwrap().value.as_vec2().unwrap(), assembly_geom::Vec2::new(960.0, 540.0));
    assert!(got.effect("gaussian_blur").is_none());
    assert_eq!(f64_param(&got, "opacity", "opacity"), 40.0);
    // audio: volume pasted onto another audio clip
    let aud = s.active_sequence().unwrap().audio_tracks[0].items.clone();
    s.execute("timeline.select", json!({"clips": [aud[0].id.0]})).unwrap();
    s.execute("effects.setParam", json!({"clip": aud[0].id.0, "effect": "volume", "param": "level", "value": -3.0})).unwrap();
    s.execute("sequence.linkedSelection", json!({"on": false})).unwrap();
    select(&mut s, &[aud[0].id.0]);
    s.execute("edit.copy", json!({})).unwrap();
    select(&mut s, &[aud[3].id.0]);
    s.execute("edit.pasteAttributes", json!({})).unwrap();
    assert_eq!(f64_param(&clip(&s, aud[3].id.0), "volume", "level"), -3.0);
}

#[test]
fn remove_unused_and_consolidate_duplicates() {
    let mut s = demo();
    let n = s.project.items.len();
    let bars = item_named(&s, "Bars and Tone");
    let r = s.execute("edit.removeUnused", json!({})).unwrap();
    let removed: Vec<u64> = r["removed"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).collect();
    assert!(removed.contains(&bars.0));
    assert_eq!(removed.len(), 3, "bars, leader and colour matte: {r}");
    assert!(s.project.items.values().filter(|i| matches!(i.kind, ItemKind::Sequence(_))).count() == 2, "sequences are kept");
    assert_eq!(s.project.items.len(), n - 3);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project.items.len(), n);
    // a subclip of an unused clip keeps its parent; removing an unused subclip too
    // duplicates: Duplicate makes a copy of the same media; use it on the timeline then consolidate
    let ocean = item_named(&s, "Ocean_Sunset.mp4");
    s.execute("project.select", json!({"items": [ocean.0]})).unwrap();
    let dup = ItemId(s.execute("edit.duplicate", json!({})).unwrap()["items"][0].as_u64().unwrap());
    s.execute("timeline.place", json!({"item": dup.0, "track": "V3", "audioTrack": "A3", "seconds": 1.0})).unwrap();
    let r = s.execute("edit.consolidateDuplicates", json!({})).unwrap();
    assert_eq!(r["removed"], json!([dup.0]));
    assert!(s.project.item(dup).is_none());
    let q = s.active_sequence().unwrap();
    assert!(q.all_tracks().flat_map(|t| t.items.iter()).all(|i| i.item != dup), "clips now use the kept item");
    assert_eq!(q.video_tracks[2].items[0].item, ocean);
    assert_eq!(s.execute("edit.consolidateDuplicates", json!({})).unwrap()["removed"], json!([]));
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.project.item(dup).is_some());
}

#[test]
fn new_sequence_from_clip_bin_from_selection_and_offline_file() {
    let mut s = demo();
    assert!(s.execute("file.newSequenceFromClip", json!({})).is_err(), "nothing selected in the Project panel");
    let a = item_named(&s, "Desert_Dunes.mp4");
    let b = item_named(&s, "Misty_Forest.mp4");
    s.execute("project.select", json!({"items": [a.0, b.0]})).unwrap();
    let undo0 = s.history.undo.len();
    let r = s.execute("file.newSequenceFromClip", json!({})).unwrap();
    let seq = ItemId(r["sequence"].as_u64().unwrap());
    assert_eq!(s.state.active_sequence, Some(seq));
    assert_eq!(s.project.item(seq).unwrap().name, "Desert_Dunes.mp4");
    let q = s.project.sequence(seq).unwrap();
    assert_eq!(q.video_tracks[0].items.len(), 2, "both clips, one after the other");
    assert_eq!(q.video_tracks[0].items[1].start, q.video_tracks[0].items[0].end());
    assert_eq!(q.audio_tracks[0].items.len(), 2);
    assert_eq!(s.history.undo.len(), undo0 + 1, "one undo step");
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.project.item(seq).is_none());
    // Bin From Selection
    s.execute("project.select", json!({"items": [a.0, b.0]})).unwrap();
    let r = s.execute("file.newBinFromSelection", json!({})).unwrap();
    let bin = assembly_project::BinId(r["bin"].as_u64().unwrap());
    let found = s.project.root.find_bin(bin).unwrap();
    assert_eq!(found.name, "Bin 01");
    assert_eq!(s.project.root.parent_of(a), Some(bin));
    assert_eq!(s.project.root.parent_of(b), Some(bin));
    // Offline File
    let r = s
        .execute("file.newOfflineFile", json!({"fileName": "A001C003.mov", "tapeName": "A001", "timecode": "01:00:00:00", "seconds": 4.0, "audio": false}))
        .unwrap();
    let it = s.project.item(ItemId(r["item"].as_u64().unwrap())).unwrap();
    let m = it.as_media().unwrap();
    assert!(m.offline && m.info.audio.is_none() && m.info.video.is_some());
    assert_eq!(m.info.duration, s.sequence_rate().snap_nearest(Tick(4 * TICKS_PER_SECOND)));
    assert_eq!(m.info.start_timecode, Some(3600 * 24));
    assert_eq!(it.metadata["Tape Name"], "A001");
    assert!(s.execute("file.newOfflineFile", json!({"video": false, "audio": false})).is_err());
}

#[test]
fn close_project_and_save_all() {
    let mut s = demo();
    assert!(s.execute("file.saveAll", json!({})).is_err(), "never saved: use Save As");
    let dir = tmp_dir("close-project");
    let path = dir.join("p.assembly").to_string_lossy().into_owned();
    s.execute("file.saveAs", json!({"path": path})).unwrap();
    s.execute("project.select", json!({"items": [item_named(&s, "Ocean_Sunset.mp4").0]})).unwrap();
    s.execute("edit.label.rose", json!({})).unwrap();
    assert!(s.is_dirty());
    s.execute("file.saveAll", json!({})).unwrap();
    assert!(!s.is_dirty());
    s.execute("edit.label.tan", json!({})).unwrap();
    assert!(s.execute("file.closeProject", json!({})).is_err(), "unsaved changes");
    s.execute("file.closeProject", json!({"force": true})).unwrap();
    assert!(s.project.items.is_empty() && s.path.is_none() && s.state.active_sequence.is_none());
    assert!(!s.history.can_undo());
}

#[test]
fn make_and_edit_subclips() {
    let mut s = demo();
    let ocean = item_named(&s, "Ocean_Sunset.mp4");
    let r24 = assembly_time::FrameRate::FPS_23_976;
    s.execute("source.open", json!({"item": ocean.0})).unwrap();
    s.execute("project.setMarks", json!({"item": ocean.0, "in": r24.tick_of(24).0, "out": r24.tick_of(71).0})).unwrap();
    let r = s.execute("clip.makeSubclip", json!({})).unwrap();
    let sub = ItemId(r["item"].as_u64().unwrap());
    let it = s.project.item(sub).unwrap();
    assert_eq!(it.name, "Ocean_Sunset.mp4.Subclip");
    let ItemKind::Subclip { parent, range, restrict_trims } = it.kind.clone() else { panic!() };
    assert_eq!((parent, range.start, range.end(), restrict_trims), (ocean, r24.tick_of(24), r24.tick_of(72), true));
    assert_eq!(s.project.root.parent_of(sub), s.project.root.parent_of(ocean), "made in the parent's bin");
    // edit it in: the clip shows the subclip's media
    s.execute("source.open", json!({"item": sub.0})).unwrap();
    s.execute("playhead.set", json!({"frame": 0})).unwrap();
    let r = s.execute("source.overwrite", json!({})).unwrap();
    let c = clip(&s, r["clips"][0].as_u64().unwrap());
    assert_eq!((c.source_in, c.duration), (r24.tick_of(24), r24.tick_of(48)));
    assert_eq!(crate::media_duration(&s.project, &s.media, sub), Some(r24.tick_of(72)), "trims stop at the subclip's end");
    // Edit Subclip: new range, then no restriction
    s.execute("project.select", json!({"items": [sub.0]})).unwrap();
    s.execute("clip.editSubclip", json!({"startFrame": 10, "endFrame": 20, "restrictTrims": false})).unwrap();
    let ItemKind::Subclip { range, restrict_trims, .. } = s.project.item(sub).unwrap().kind.clone() else { panic!() };
    assert_eq!((range.start, range.end(), restrict_trims), (r24.tick_of(10), r24.tick_of(20), false));
    assert_eq!(crate::media_duration(&s.project, &s.media, sub), crate::media_duration(&s.project, &s.media, ocean));
    assert!(s.execute("clip.editSubclip", json!({"startFrame": 20, "endFrame": 10})).is_err());
    s.execute("clip.editSubclip", json!({"convertToMaster": true})).unwrap();
    assert!(s.project.item(sub).unwrap().as_media().is_some(), "now a master clip of the same media");
    s.execute("edit.undo", json!({})).unwrap();
    assert!(matches!(s.project.item(sub).unwrap().kind, ItemKind::Subclip { .. }));
    // from a timeline clip (nothing in the Source monitor)
    s.state.source_item = None;
    s.state.project_selection.clear();
    let tl = v1(&s)[1].clone();
    select(&mut s, &[tl.id.0]);
    let r = s.execute("clip.makeSubclip", json!({"name": "Shot 2", "restrictTrims": false})).unwrap();
    let ItemKind::Subclip { parent, range, .. } = s.project.item(ItemId(r["item"].as_u64().unwrap())).unwrap().kind.clone() else { panic!() };
    assert_eq!((parent, range.start, range.end()), (tl.item, tl.source_in, tl.source_out()));
}

#[test]
fn modify_audio_channels_and_breakout_to_mono() {
    let mut s = demo();
    let ocean = item_named(&s, "Ocean_Sunset.mp4");
    s.execute("project.select", json!({"items": [ocean.0]})).unwrap();
    let r = s.execute("clip.audioChannels", json!({"format": "mono"})).unwrap();
    assert_eq!(r["items"][0]["clips"], json!([[0], [1]]));
    let map = s.project.item(ocean).unwrap().as_media().unwrap().interpret.audio_channels.clone().unwrap();
    assert_eq!(map.format, AudioChannels::Mono);
    // editing it in makes one mono clip per channel on A1 and A2
    s.execute("sequence.addTracks", json!({"video": 0, "audio": 1})).unwrap();
    let r = s.execute("timeline.place", json!({"item": ocean.0, "track": "V3", "audioTrack": "A3", "seconds": 40.0})).unwrap();
    let ids: Vec<u64> = r["clips"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).collect();
    let q = s.active_sequence().unwrap();
    let a3 = q.audio_tracks[2].items.iter().find(|i| ids.contains(&i.id.0)).unwrap();
    let a4 = q.audio_tracks[3].items.iter().find(|i| ids.contains(&i.id.0)).unwrap();
    assert_eq!((a3.source_channels.clone(), a4.source_channels.clone()), (vec![0], vec![1]));
    assert_eq!(a3.link, a4.link);
    // bad channel lists are refused; custom map with two channels in one clip
    assert!(s.execute("clip.audioChannels", json!({"format": "stereo", "clips": [[0, 5]]})).is_err());
    s.execute("clip.audioChannels", json!({"format": "stereo", "clips": [[1, 0]]})).unwrap();
    assert_eq!(s.project.item(ocean).unwrap().as_media().unwrap().interpret.audio_channels.as_ref().unwrap().clips, vec![vec![1, 0]]);
    s.execute("clip.audioChannels", json!({"format": "stereo"})).unwrap();
    assert!(s.project.item(ocean).unwrap().as_media().unwrap().interpret.audio_channels.is_none(), "plain stereo is the default");
    // timeline clips: pick the channel a clip plays
    s.state.project_selection.clear();
    let a1 = s.active_sequence().unwrap().audio_tracks[0].items[0].id;
    s.state.selection = vec![a1];
    s.execute("clip.audioChannels", json!({"channels": [1]})).unwrap();
    assert_eq!(clip(&s, a1.0).source_channels, vec![1]);
    // Breakout to Mono
    s.execute("project.select", json!({"items": [ocean.0]})).unwrap();
    let r = s.execute("clip.breakoutToMono", json!({})).unwrap();
    let made: Vec<ItemId> = r["items"].as_array().unwrap().iter().map(|v| ItemId(v.as_u64().unwrap())).collect();
    assert_eq!(made.len(), 2);
    let names: Vec<&str> = made.iter().map(|i| s.project.item(*i).unwrap().name.as_str()).collect();
    assert_eq!(names, ["Ocean_Sunset.mp4 Left", "Ocean_Sunset.mp4 Right"]);
    let right = s.project.item(made[1]).unwrap().as_media().unwrap().interpret.audio_channels.clone().unwrap();
    assert_eq!(right.clips, vec![vec![1]]);
    s.state.project_selection = vec![item_named(&s, "Bars and Tone")];
    s.project = std::sync::Arc::new({
        let mut p = (*s.project).clone();
        if let Some(m) = p.item_mut(item_named(&s, "Bars and Tone")).and_then(|i| i.as_media_mut()) {
            m.info.audio = None;
        }
        p
    });
    assert!(s.execute("clip.breakoutToMono", json!({})).is_err(), "no audio");
}

#[test]
fn modify_timecode_and_reset() {
    let mut s = demo();
    let ocean = item_named(&s, "Ocean_Sunset.mp4");
    s.execute("project.select", json!({"items": [ocean.0]})).unwrap();
    let r = s.execute("clip.modifyTimecode", json!({"timecode": "01:00:00:00", "tapeName": "Reel 1"})).unwrap();
    let m = s.project.item(ocean).unwrap();
    let rate = m.as_media().unwrap().frame_rate();
    assert_eq!(r["startTimecode"], 3600 * rate.timecode_base());
    assert_eq!(m.metadata["Tape Name"], "Reel 1");
    s.execute("clip.modifyTimecode", json!({"reset": true})).unwrap();
    assert_eq!(s.project.item(ocean).unwrap().as_media().unwrap().info.start_timecode, None);
    assert!(s.execute("clip.modifyTimecode", json!({})).is_err());
}

#[test]
fn frame_hold_options_add_frame_hold_and_hold_segment() {
    let mut s = demo();
    let rate = s.sequence_rate();
    let c = v1(&s)[1].clone();
    select(&mut s, &[c.id.0]);
    // Hold on In point
    s.execute("clip.frameHoldOptions", json!({"holdOn": "in"})).unwrap();
    assert_eq!(clip(&s, c.id.0).frame_hold, Some(c.source_in));
    // Out point / playhead / source timecode / sequence time
    s.execute("clip.frameHoldOptions", json!({"holdOn": "out", "holdFilters": true})).unwrap();
    let got = clip(&s, c.id.0);
    assert_eq!(got.frame_hold, Some(rate.snap(c.source_out() - Tick(1))));
    assert!(got.hold_filters);
    s.execute("playhead.set", json!({"time": (c.start + rate.tick_of(10)).0})).unwrap();
    s.execute("clip.frameHoldOptions", json!({"holdOn": "playhead"})).unwrap();
    assert_eq!(clip(&s, c.id.0).frame_hold, Some(rate.snap(c.source_in + rate.tick_of(10))));
    s.execute("clip.frameHoldOptions", json!({"holdOn": "sourceTimecode", "timecode": "00:00:03:00"})).unwrap();
    assert_eq!(clip(&s, c.id.0).frame_hold, Some(rate.tick_of(72)));
    s.execute("clip.frameHoldOptions", json!({"holdOn": "sequenceTime", "time": (c.start + rate.tick_of(5)).0})).unwrap();
    assert_eq!(clip(&s, c.id.0).frame_hold, Some(rate.snap(c.source_in + rate.tick_of(5))));
    assert!(s.execute("clip.frameHoldOptions", json!({"holdOn": "nowhere"})).is_err());
    s.execute("clip.frameHoldOptions", json!({"enabled": false})).unwrap();
    assert_eq!(clip(&s, c.id.0).frame_hold, None);
    // Hold Filters: effects animate through a hold unless it is on
    let mut held = clip(&s, c.id.0);
    held.frame_hold = Some(held.source_in);
    let late = held.start + rate.tick_of(20);
    assert_eq!(held.source_time_at(late), held.source_in);
    assert_eq!(held.effect_time_at(late), held.moving_source_time_at(late));
    held.hold_filters = true;
    assert_eq!(held.effect_time_at(late), held.source_in);

    // Add Frame Hold splits at the playhead and holds the rest of the clip
    let n = v1(&s).len();
    let t = c.start + rate.tick_of(12);
    s.execute("playhead.set", json!({"time": t.0})).unwrap();
    select(&mut s, &[c.id.0]);
    let r = s.execute("clip.frameHold", json!({})).unwrap();
    assert_eq!(v1(&s).len(), n + 1);
    let right = clip(&s, r["clips"][0].as_u64().unwrap());
    assert_eq!((right.start, right.frame_hold), (t, Some(c.source_in + rate.tick_of(12))));
    assert_eq!(clip(&s, c.id.0).frame_hold, None, "the left part plays normally");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(v1(&s).len(), n);
    // Insert Frame Hold Segment: a 2 s hold inserted at the playhead, rippling the sequence
    let dur0 = s.active_sequence().unwrap().duration();
    let r = s.execute("clip.insertFrameHoldSegment", json!({})).unwrap();
    let seg = clip(&s, r["clip"].as_u64().unwrap());
    assert_eq!((seg.start, seg.duration, seg.frame_hold), (t, rate.snap_nearest(Tick(2 * TICKS_PER_SECOND)), Some(c.source_in + rate.tick_of(12))));
    assert_eq!(s.active_sequence().unwrap().duration(), dur0 + seg.duration);
    assert_eq!(v1(&s).len(), n + 2, "split + segment");
    s.active_sequence().unwrap().check().unwrap();
    s.execute("playhead.set", json!({"seconds": 999.0})).unwrap();
    s.state.selection.clear();
    assert!(s.execute("clip.insertFrameHoldSegment", json!({})).is_err(), "no clip under the playhead");
}

#[test]
fn field_options_and_time_interpolation_are_stored() {
    let mut s = demo();
    let c = v1(&s)[0].id.0;
    select(&mut s, &[c]);
    s.execute("clip.fieldOptions", json!({"reverseFieldDominance": true, "processing": "flickerRemoval"})).unwrap();
    let fo = clip(&s, c).field_options.unwrap();
    assert!(fo.reverse_field_dominance && fo.processing == FieldProcessing::FlickerRemoval);
    assert!(s.execute("clip.fieldOptions", json!({"processing": "wobble"})).is_err());
    s.execute("clip.timeInterpolation.frameBlending", json!({})).unwrap();
    assert_eq!(clip(&s, c).time_interpolation, TimeInterpolation::FrameBlending);
    s.execute("clip.setTimeInterpolation", json!({"mode": "opticalFlow"})).unwrap();
    assert_eq!(clip(&s, c).time_interpolation, TimeInterpolation::OpticalFlow);
    s.execute("clip.speedDuration", json!({"speed": 50.0, "interpolation": "frameSampling"})).unwrap();
    assert_eq!(clip(&s, c).time_interpolation, TimeInterpolation::FrameSampling);
    // survives a save / load
    let bytes = assembly_format::encode(&s.project, true).unwrap();
    let back = assembly_format::decode(&bytes).unwrap().project;
    let seq = s.state.active_sequence.unwrap();
    assert_eq!(back.sequence(seq).unwrap().find_item(assembly_project::ClipId(c)).unwrap().1, &clip(&s, c));
}

fn mean_abs_diff(a: &assembly_render::Image, b: &assembly_render::Image) -> f32 {
    a.px.iter().zip(&b.px).map(|(x, y)| (x - y).abs()).sum::<f32>() / a.px.len() as f32
}

#[test]
fn frame_blending_renders_in_between_frames() {
    let mut s = demo();
    let c = v1(&s)[2].clone();
    select(&mut s, &[c.id.0]);
    s.execute("sequence.linkedSelection", json!({"on": false})).unwrap();
    select(&mut s, &[c.id.0]);
    s.execute("clip.speedDuration", json!({"speed": 50.0})).unwrap();
    let rate = s.sequence_rate();
    // an odd frame at 50 % lands half-way between two source frames
    let t = c.start + rate.tick_of(31);
    s.execute("playhead.set", json!({"time": t.0})).unwrap();
    let it = clip(&s, c.id.0);
    let src_rate = assembly_time::FrameRate::FPS_23_976;
    assert!(assembly_render::interpolation_blend(&it, t, src_rate).is_none(), "frame sampling");
    let sampled = s.render_program(0.125).unwrap();
    s.execute("clip.timeInterpolation.frameBlending", json!({})).unwrap();
    let it = clip(&s, c.id.0);
    let (next, w) = assembly_render::interpolation_blend(&it, t, src_rate).unwrap();
    assert!((w - 0.5).abs() < 0.01, "half-way: {w}");
    assert_eq!(next, src_rate.tick_of(src_rate.frame_at(it.source_time_at(t)) + 1));
    let blended = s.render_program(0.125).unwrap();
    assert!(mean_abs_diff(&sampled, &blended) > 1e-4, "blending changes the frame");
    // the blend is the average of the two source frames: the next timeline frame samples the later one
    s.execute("clip.timeInterpolation.frameSampling", json!({})).unwrap();
    s.execute("playhead.set", json!({"time": (t + rate.frame_duration()).0})).unwrap();
    let later = s.render_program(0.125).unwrap();
    let mut avg = sampled.clone();
    for (a, b) in avg.px.iter_mut().zip(&later.px) {
        *a = (*a + b) * 0.5;
    }
    assert!(mean_abs_diff(&avg, &blended) < mean_abs_diff(&sampled, &blended), "closer to the average than to either frame");
    // optical flow falls back to blending
    s.execute("clip.timeInterpolation.opticalFlow", json!({})).unwrap();
    s.execute("playhead.set", json!({"time": t.0})).unwrap();
    assert!(mean_abs_diff(&s.render_program(0.125).unwrap(), &blended) < 1e-6);
    // at 100 % nothing is blended
    s.execute("clip.speedDuration", json!({"speed": 100.0})).unwrap();
    assert!(assembly_render::interpolation_blend(&clip(&s, c.id.0), t, src_rate).is_none());
}

#[test]
fn fit_and_fill_frame() {
    let mut s = demo();
    let r = s.execute("file.newColorMatte", json!({"width": 960, "height": 1080, "color": "#ff0000"})).unwrap();
    let matte = r["item"].as_u64().unwrap();
    let r = s.execute("timeline.place", json!({"item": matte, "track": "V3", "seconds": 0.0})).unwrap();
    let c = r["clips"][0].as_u64().unwrap();
    select(&mut s, &[c]);
    s.execute("clip.fillFrame", json!({})).unwrap();
    assert!((f64_param(&clip(&s, c), "motion", "scale") - 200.0).abs() < 1e-9);
    s.execute("clip.fitToFrame", json!({})).unwrap();
    let got = clip(&s, c);
    assert!((f64_param(&got, "motion", "scale") - 100.0).abs() < 1e-9);
    assert_eq!(got.effect("motion").unwrap().param("anchor").unwrap().value.as_vec2().unwrap(), assembly_geom::Vec2::new(480.0, 540.0));
    s.execute("edit.undo", json!({})).unwrap();
    assert!((f64_param(&clip(&s, c), "motion", "scale") - 200.0).abs() < 1e-9);
    s.state.selection.clear();
    assert!(s.execute("clip.fitToFrame", json!({})).is_err());
}

#[test]
fn extract_audio_writes_a_wav_and_imports_it() {
    let mut s = demo();
    let dir = tmp_dir("extract-audio");
    let forest = item_named(&s, "Misty_Forest.mp4");
    s.execute("project.select", json!({"items": [forest.0]})).unwrap();
    // unsaved project, generator media: there is nowhere to put the file
    assert!(s.execute("clip.extractAudio", json!({})).is_err());
    s.execute("file.saveAs", json!({"path": dir.join("x.assembly").to_string_lossy()})).unwrap();
    let n0 = s.history.undo.len();
    let r = s.execute("clip.extractAudio", json!({})).unwrap();
    let e = &r["extracted"][0];
    let path = e["path"].as_str().unwrap();
    assert!(path.ends_with("Misty_Forest Audio Extracted.wav"), "{path}");
    assert!(std::path::Path::new(path).exists());
    let item = s.project.item(ItemId(e["item"].as_u64().unwrap())).unwrap();
    let m = item.as_media().unwrap();
    assert!(m.info.video.is_none());
    assert_eq!(m.info.audio.as_ref().unwrap().channels, 2);
    let src_dur = s.project.item(forest).unwrap().duration();
    assert!((m.info.duration - src_dur).0.abs() < TICKS_PER_SECOND / 100, "same length");
    assert_eq!(s.project.root.parent_of(item.id), s.project.root.parent_of(forest));
    assert_eq!(s.history.undo.len(), n0 + 1);
    // again: a new name, not an overwrite
    let r = s.execute("clip.extractAudio", json!({"items": [forest.0]})).unwrap();
    assert!(r["extracted"][0]["path"].as_str().unwrap().ends_with("Audio Extracted 2.wav"));
}

#[test]
fn replace_with_clip_from_source_match_frame_and_bin() {
    let mut s = demo();
    let rate = s.sequence_rate();
    let c = v1(&s)[3].clone();
    let forest = item_named(&s, "Misty_Forest.mp4");
    s.execute("sequence.linkedSelection", json!({"on": false})).unwrap();
    select(&mut s, &[c.id.0]);
    assert!(s.execute("clip.replaceFromSource", json!({})).is_err(), "nothing in the Source monitor");
    s.execute("source.open", json!({"item": forest.0})).unwrap();
    s.execute("project.setMarks", json!({"item": forest.0, "in": rate.tick_of(10).0})).unwrap();
    s.execute("clip.replaceFromSource", json!({})).unwrap();
    let got = clip(&s, c.id.0);
    assert_eq!((got.item, got.name.as_str(), got.source_in, got.duration), (forest, "Misty_Forest.mp4", rate.tick_of(10), c.duration));
    assert_eq!(got.effects, c.effects, "effects stay with the timeline clip");
    s.execute("edit.undo", json!({})).unwrap();
    // Match Frame: the Source monitor frame lands on the sequence playhead
    s.execute("playhead.set", json!({"time": (c.start + rate.tick_of(6)).0})).unwrap();
    s.execute("source.setPlayhead", json!({"frame": 50})).unwrap();
    s.execute("clip.replaceFromSourceMatchFrame", json!({})).unwrap();
    let got = clip(&s, c.id.0);
    assert_eq!(got.source_in, rate.tick_of(44));
    assert_eq!(got.source_time_at(c.start + rate.tick_of(6)), rate.tick_of(50));
    s.execute("source.setPlayhead", json!({"frame": 2})).unwrap();
    assert!(s.execute("clip.replaceFromSourceMatchFrame", json!({})).is_err(), "not enough media before the frame");
    // From Bin: the Project panel selection
    let dunes = item_named(&s, "Desert_Dunes.mp4");
    s.execute("project.select", json!({"items": [dunes.0]})).unwrap();
    s.execute("clip.replaceFromBin", json!({})).unwrap();
    assert_eq!((clip(&s, c.id.0).item, clip(&s, c.id.0).source_in), (dunes, Tick::ZERO));
    // an audio-only item can't replace a video clip
    let music = item_named(&s, "Ambient_Score.wav");
    assert!(s.execute("clip.replaceFromBin", json!({"item": music.0})).is_err());
}

#[test]
fn audio_source_channels_pick_what_a_clip_plays() {
    let mut it = v1(&demo())[0].clone();
    assert_eq!(assembly_render::audio::source_pair(&it, 2), (0, 1));
    assert_eq!(assembly_render::audio::source_pair(&it, 1), (0, 0));
    it.source_channels = vec![1];
    assert_eq!(assembly_render::audio::source_pair(&it, 2), (1, 1));
    it.source_channels = vec![1, 0];
    assert_eq!(assembly_render::audio::source_pair(&it, 2), (1, 0));
    it.source_channels = vec![5];
    assert_eq!(assembly_render::audio::source_pair(&it, 2), (0, 0), "missing channels fall back to the first");
}

#[test]
fn subclip_source_monitor_trims_and_markers() {
    let mut s = demo();
    let ocean = item_named(&s, "Ocean_Sunset.mp4");
    let r24 = assembly_time::FrameRate::FPS_23_976;
    let f = |n: i64| r24.tick_of(n);
    // clip markers on the master clip at frames 10, 30, 60 and 90
    let mut p = (*s.project).clone();
    if let Some(ItemKind::Media(m)) = p.item_mut(ocean).map(|i| &mut i.kind) {
        for (k, n) in [10, 30, 60, 90].into_iter().enumerate() {
            m.markers.push(assembly_project::Marker {
                id: assembly_project::MarkerId(9000 + k as u64),
                start: f(n),
                duration: Tick::ZERO,
                name: format!("m{n}"),
                comment: String::new(),
                kind: assembly_project::MarkerKind::Comment,
                color: Label::Green,
            });
        }
    }
    s.project = std::sync::Arc::new(p);
    s.execute("project.setMarks", json!({"item": ocean.0, "in": f(24).0, "out": f(71).0})).unwrap();
    s.execute("project.select", json!({"items": [ocean.0]})).unwrap();
    s.state.source_item = None;
    let sub = ItemId(s.execute("clip.makeSubclip", json!({})).unwrap()["item"].as_u64().unwrap());
    // the Source monitor shows the subclip's range, opens at its In and keeps the playhead inside
    s.execute("source.open", json!({"item": sub.0})).unwrap();
    let v = s.execute("source.inspect", json!({})).unwrap();
    assert_eq!((v["start"].as_i64(), v["end"].as_i64(), v["playhead"].as_i64()), (Some(f(24).0), Some(f(72).0), Some(f(24).0)));
    assert_eq!(v["media"], ocean.0);
    // inherited markers: the master clip's markers inside the range
    let names: Vec<&str> = v["markers"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["m30", "m60"]);
    assert_eq!(s.execute("source.setPlayhead", json!({"frame": 0})).unwrap()["time"], f(24).0);
    assert_eq!(s.execute("source.setPlayhead", json!({"frame": 500})).unwrap()["time"], f(71).0);
    // edited in on V3 at 100 s: In 24, 48 frames
    let r = s.execute("timeline.place", json!({"item": sub.0, "track": "V3", "seconds": 100.0})).unwrap();
    let c = r["clips"][0].as_u64().unwrap();
    let start = clip(&s, c).start;
    assert_eq!((clip(&s, c).source_in, clip(&s, c).duration), (f(24), f(48)));
    // restricted trims: no handles beyond the subclip on either side
    let trim = |s: &mut Session, edge: &str, d: i64| {
        s.execute("timeline.trim", json!({"clip": c, "edge": edge, "deltaFrames": d})).unwrap();
        let it = clip(s, c);
        (r24.frame_at(it.start - start), r24.frame_at(it.source_in), r24.frame_at(it.duration))
    };
    assert_eq!(trim(&mut s, "in", -10), (0, 24, 48), "head stops at the subclip's In");
    assert_eq!(trim(&mut s, "out", 10), (0, 24, 48), "tail stops at the subclip's Out");
    assert_eq!(trim(&mut s, "in", 6), (6, 30, 42));
    assert_eq!(trim(&mut s, "in", -10), (0, 24, 48), "only back to the subclip's In");
    // slip stays inside the subclip too
    trim(&mut s, "out", -8);
    s.execute("timeline.slip", json!({"clip": c, "deltaFrames": -20})).unwrap();
    assert_eq!(r24.frame_at(clip(&s, c).source_in), 24);
    s.execute("timeline.slip", json!({"clip": c, "deltaFrames": 20})).unwrap();
    assert_eq!(r24.frame_at(clip(&s, c).source_in), 32, "In + 40 frames used = the subclip's Out");
    // without the restriction the master clip's media is the limit (and the monitor shows it all,
    // with the subclip's range as In / Out)
    s.execute("project.select", json!({"items": [sub.0]})).unwrap();
    s.execute("clip.editSubclip", json!({"restrictTrims": false})).unwrap();
    s.execute("timeline.slip", json!({"clip": c, "deltaFrames": -20})).unwrap();
    assert_eq!(r24.frame_at(clip(&s, c).source_in), 12);
    let v = s.execute("source.inspect", json!({})).unwrap();
    assert_eq!((v["start"].as_i64(), v["markIn"].as_i64(), v["markOut"].as_i64()), (Some(0), Some(f(24).0), Some(f(71).0)));
    assert_eq!(v["subclip"]["restrictTrims"], false);
    // Convert to Master Clip: the whole media, marked with the range, keeping the inherited markers
    s.execute("clip.editSubclip", json!({"convertToMaster": true})).unwrap();
    let m = s.project.item(sub).unwrap().as_media().unwrap().clone();
    assert_eq!((m.mark_in, m.mark_out), (Some(f(24)), Some(f(71))));
    assert_eq!(m.markers.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(), ["m30", "m60"]);
    s.execute("edit.undo", json!({})).unwrap();
    assert!(matches!(s.project.item(sub).unwrap().kind, ItemKind::Subclip { restrict_trims: false, .. }));
}

#[test]
fn linked_slip_uses_common_source_handles_and_one_undo_step() {
    for (video_speed, audio_speed, reverse) in [(1, 1, false), (2, 1, false), (1, 2, true)] {
        for direction in [-1, 1] {
            let mut s = Session::default();
            let item = s.execute("file.newBarsAndTone", json!({"seconds":6})).unwrap()["item"].as_u64().unwrap();
            s.execute("file.newSequenceFromClip", json!({"items":[item]})).unwrap();
            let rate = s.sequence_rate();
            let source_duration = s.active_sequence().unwrap().video_tracks[0].items[0].duration;
            s.execute("source.open", json!({"item":item})).unwrap();
            let restricted =
                ItemId(s.execute("clip.makeSubclip", json!({"start":0,"end":source_duration.0,"restrictTrims":true})).unwrap()["item"].as_u64().unwrap());
            assert_eq!(
                crate::media_duration(&s.project, &s.media, restricted),
                Some(source_duration),
                "fixture must have a finite source Out despite the unlimited synthetic parent"
            );
            let sequence = s.state.active_sequence.unwrap();
            let seq = std::sync::Arc::make_mut(&mut s.project).sequence_mut(sequence).unwrap();
            let video = seq.video_tracks[0].items[0].id;
            let audio = seq.audio_tracks[0].items[0].id;
            for (id, speed, head) in [(video, video_speed, 10), (audio, audio_speed, 2)] {
                let clip = seq.find_item_mut(id).unwrap().1;
                clip.item = restricted;
                clip.duration = rate.tick_of(20);
                clip.speed = speed as f64;
                clip.reverse = reverse;
                clip.source_in = if direction < 0 { rate.tick_of(head) } else { source_duration - rate.tick_of(20 * speed + if id == video { 2 } else { 10 }) };
            }
            seq.check().unwrap();
            let sources: Vec<_> = [video, audio].into_iter().map(|id| seq.find_item(id).unwrap().1.source_in).collect();
            let neighbor = s.execute("timeline.place", json!({"item":item,"track":"V1","time":rate.tick_of(20).0})).unwrap()["clips"][0].as_u64().unwrap();
            let neighbor_before = serde_json::to_value(s.active_sequence().unwrap().find_item(assembly_project::ClipId(neighbor)).unwrap().1).unwrap();
            let before = serde_json::to_value(&s.project).unwrap();
            let history = s.history.undo.len();
            s.execute("timeline.slip", json!({"clip":video.0,"deltaFrames":direction * 8})).unwrap();
            let seq = s.active_sequence().unwrap();
            for (id, source) in [video, audio].into_iter().zip(sources) {
                let clip = seq.find_item(id).unwrap().1;
                assert_eq!(clip.source_in - source, rate.tick_of(direction * 2), "linked partners must stop together at the shortest head/tail handle");
                assert_eq!(clip.start, Tick::ZERO);
                assert_eq!(clip.duration, rate.tick_of(20));
                assert_eq!(clip.reverse, reverse);
                assert_eq!(clip.speed, if id == video { video_speed as f64 } else { audio_speed as f64 });
            }
            assert_eq!(
                serde_json::to_value(seq.find_item(assembly_project::ClipId(neighbor)).unwrap().1).unwrap(),
                neighbor_before,
                "adjacent clip timing and source range must remain unchanged"
            );
            assert_eq!(s.history.undo.len(), history + 1);
            let after = serde_json::to_value(&s.project).unwrap();
            s.execute("edit.undo", json!({})).unwrap();
            assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
            s.execute("edit.redo", json!({})).unwrap();
            assert_eq!(serde_json::to_value(&s.project).unwrap(), after);
        }
    }
}

#[test]
fn linked_slip_rejects_locked_members_without_partial_edits() {
    for track in ["V1", "A1"] {
        let mut s = Session::default();
        let item = s.execute("file.newBarsAndTone", json!({"seconds":6})).unwrap()["item"].as_u64().unwrap();
        s.execute("file.newSequenceFromClip", json!({"items":[item]})).unwrap();
        let video = s.active_sequence().unwrap().video_tracks[0].items[0].id;
        s.execute("timeline.trim", json!({"clip":video.0,"edge":"out","deltaFrames":-12})).unwrap();
        s.execute("timeline.setTrack", json!({"track":track,"locked":true})).unwrap();
        let before = serde_json::to_value(&s.project).unwrap();
        let history = (s.history.undo.len(), s.history.redo.len());
        assert!(s.execute("timeline.slip", json!({"clip":video.0,"deltaFrames":4})).is_err(), "locked chosen or linked track must prevent a partial slip");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
        assert_eq!((s.history.undo.len(), s.history.redo.len()), history);
    }
}

/// Agents write times in seconds: `timeline.trim deltaSeconds` (the param check already took it as a `delta`
/// alias, then the trim ignored it), `timeline.move` `seconds` per move and `timeline.razor seconds`.
#[test]
fn trim_move_and_razor_take_seconds() {
    let mut s = Session::default();
    let item = s.execute("file.newBarsAndTone", json!({"seconds":6})).unwrap()["item"].as_u64().unwrap();
    s.execute("file.newSequenceFromClip", json!({"items":[item]})).unwrap();
    let video = s.active_sequence().unwrap().video_tracks[0].items[0].id;
    let end = |s: &Session| s.active_sequence().unwrap().find_item(video).unwrap().1.range().end();
    let before = end(&s);
    s.execute("timeline.trim", json!({"clip":video.0,"edge":"out","deltaSeconds":-0.5})).unwrap();
    let r = s.sequence_rate();
    assert_eq!(before - end(&s), r.tick_of((0.5 * r.as_f64()).round() as i64), "half a second (whole frames) off the end");
    s.execute("timeline.move", json!({"moves":[{"clip":video.0,"track":"V1","seconds":2.0}]})).unwrap();
    assert_eq!(s.active_sequence().unwrap().find_item(video).unwrap().1.start, Tick(TICKS_PER_SECOND * 2));
    s.execute("timeline.razor", json!({"seconds":3.0})).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks[0].items.len(), 2, "split at 3 s");
}

#[test]
fn slip_with_linked_selection_disabled_only_changes_the_requested_clip() {
    let mut s = Session::default();
    let item = s.execute("file.newBarsAndTone", json!({"seconds":6})).unwrap()["item"].as_u64().unwrap();
    s.execute("file.newSequenceFromClip", json!({"items":[item]})).unwrap();
    let video = s.active_sequence().unwrap().video_tracks[0].items[0].id;
    let audio = s.active_sequence().unwrap().audio_tracks[0].items[0].id;
    s.execute("timeline.trim", json!({"clip":video.0,"edge":"out","deltaFrames":-12})).unwrap();
    s.state.linked_selection = false;
    s.execute("timeline.setTrack", json!({"track":"A1","locked":true})).unwrap();
    let audio_before = s.active_sequence().unwrap().find_item(audio).unwrap().1.clone();
    let source = s.active_sequence().unwrap().find_item(video).unwrap().1.source_in;
    s.execute("timeline.slip", json!({"clip":video.0,"deltaFrames":4})).unwrap();
    assert_eq!(s.active_sequence().unwrap().find_item(video).unwrap().1.source_in - source, s.sequence_rate().tick_of(4));
    assert_eq!(serde_json::to_value(s.active_sequence().unwrap().find_item(audio).unwrap().1).unwrap(), serde_json::to_value(audio_before).unwrap());
}

#[test]
fn linked_timeline_edits_reject_locked_members_atomically_and_work_after_unlock() {
    for operation in ["trim", "ripple", "slide", "stretch", "speed"] {
        for locked in ["V1", "A1"] {
            let mut s = Session::default();
            let item = s.execute("file.newBarsAndTone", json!({"seconds":6})).unwrap()["item"].as_u64().unwrap();
            s.execute("file.newSequenceFromClip", json!({"items":[item]})).unwrap();
            let rate = s.sequence_rate();
            for frame in [24, 48] {
                s.execute("timeline.razor", json!({"time":rate.tick_of(frame).0})).unwrap();
            }
            let seq = s.active_sequence().unwrap();
            let clip = seq.video_tracks[0].items[1].id;
            let audio = seq.audio_tracks[0].items[1].id;
            assert_eq!(seq.find_item(clip).unwrap().1.link, seq.find_item(audio).unwrap().1.link);
            assert!(seq.find_item(clip).unwrap().1.link.is_some(), "fixture must exercise linked audio/video");
            s.execute("timeline.select", json!({"clips":[clip.0]})).unwrap();
            s.execute("timeline.setTrack", json!({"track":locked,"locked":true})).unwrap();
            let (command, params) = match operation {
                "trim" => ("timeline.trim", json!({"clip":clip.0,"edge":"out","deltaFrames":-4})),
                "ripple" => ("timeline.trim", json!({"clip":clip.0,"edge":"out","mode":"ripple","deltaFrames":-4})),
                "slide" => ("timeline.slide", json!({"clip":clip.0,"deltaFrames":-4})),
                "stretch" => ("timeline.rateStretch", json!({"clip":clip.0,"edge":"out","deltaFrames":-4})),
                "speed" => ("clip.speedDuration", json!({"speed":200})),
                _ => unreachable!(),
            };
            let before = serde_json::to_value(&s.project).unwrap();
            let selection = s.state.selection.clone();
            let history = (s.history.undo.len(), s.history.redo.len());
            assert!(s.execute(command, params.clone()).is_err(), "{operation} must reject locked {locked}");
            assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "locked {locked} must prevent partial linked {operation}");
            assert_eq!(s.state.selection, selection);
            assert_eq!((s.history.undo.len(), s.history.redo.len()), history);
            s.execute("timeline.setTrack", json!({"track":locked,"locked":false})).unwrap();
            let unlocked = serde_json::to_value(&s.project).unwrap();
            let undo = s.history.undo.len();
            s.execute(command, params).unwrap();
            assert_ne!(serde_json::to_value(&s.project).unwrap(), unlocked, "unlocked control must perform {operation}");
            assert_eq!(s.history.undo.len(), undo + 1);
            s.execute("edit.undo", json!({})).unwrap();
            assert_eq!(serde_json::to_value(&s.project).unwrap(), unlocked);
        }
    }
}

#[test]
fn linked_rate_stretch_uses_common_neighbor_bounds_and_preserves_source_windows() {
    for (video_speed, audio_speed) in [(1, 1), (2, 1), (1, 2)] {
        for edge in ["in", "out"] {
            for extends in [false, true] {
                for audio_gap in [0, 4] {
                    let mut s = Session::default();
                    let item = s.execute("file.newBarsAndTone", json!({"seconds":6})).unwrap()["item"].as_u64().unwrap();
                    s.execute("file.newSequenceFromClip", json!({"items":[item]})).unwrap();
                    let rate = s.sequence_rate();
                    let source_duration = s.active_sequence().unwrap().video_tracks[0].items[0].duration;
                    s.execute("source.open", json!({"item":item})).unwrap();
                    let restricted = ItemId(
                        s.execute("clip.makeSubclip", json!({"start":0,"end":source_duration.0,"restrictTrims":true})).unwrap()["item"].as_u64().unwrap(),
                    );
                    assert_eq!(crate::media_duration(&s.project, &s.media, restricted), Some(source_duration));
                    let sequence = s.state.active_sequence.unwrap();
                    let project = std::sync::Arc::make_mut(&mut s.project);
                    let mut next = project.next_id;
                    let seq = project.sequence_mut(sequence).unwrap();
                    let video = seq.video_tracks[0].items[0].id;
                    let audio = seq.audio_tracks[0].items[0].id;
                    for (track, speed, gap) in [(&mut seq.video_tracks[0], video_speed, 12), (&mut seq.audio_tracks[0], audio_speed, audio_gap)] {
                        let mut clip = track.items[0].clone();
                        clip.item = restricted;
                        clip.start = rate.tick_of(48);
                        clip.duration = rate.tick_of(48);
                        clip.source_in = rate.tick_of(24);
                        clip.speed = speed as f64;
                        let mut previous = clip.clone();
                        previous.id = assembly_project::ClipId(next);
                        next += 1;
                        previous.link = None;
                        previous.start = Tick::ZERO;
                        previous.duration = rate.tick_of(48 - gap);
                        previous.source_in = Tick::ZERO;
                        previous.speed = 1.0;
                        let mut following = previous.clone();
                        following.id = assembly_project::ClipId(next);
                        next += 1;
                        following.start = rate.tick_of(96 + gap);
                        following.duration = rate.tick_of(12);
                        track.items = vec![previous, clip, following];
                    }
                    seq.check().unwrap();
                    project.next_id = next;
                    let originals: Vec<_> = [video, audio].into_iter().map(|id| s.active_sequence().unwrap().find_item(id).unwrap().1.clone()).collect();
                    let neighbors: Vec<_> = s
                        .active_sequence()
                        .unwrap()
                        .all_tracks()
                        .flat_map(|track| track.items.iter().filter(|clip| ![video, audio].contains(&clip.id)).cloned())
                        .collect();
                    let before = serde_json::to_value(&s.project).unwrap();
                    let undo = s.history.undo.len();
                    let requested = if (edge == "out") == extends { 8 } else { -8 };
                    let expected = if extends { audio_gap * if edge == "out" { 1 } else { -1 } } else { requested };
                    s.execute("timeline.rateStretch", json!({"clip":video.0,"edge":edge,"deltaFrames":requested})).unwrap();
                    let seq = s.active_sequence().unwrap();
                    for original in originals {
                        let clip = seq.find_item(original.id).unwrap().1;
                        let applied = if edge == "in" { clip.start - original.start } else { clip.end() - original.end() };
                        assert_eq!(
                            applied,
                            rate.tick_of(expected),
                            "{edge}, extends={extends}, audio gap={audio_gap}: linked partners must use the same legal delta"
                        );
                        assert_eq!(clip.source_in, original.source_in);
                        assert_eq!(clip.source_out(), original.source_out(), "stretch must keep each partner's entire source window");
                    }
                    for neighbor in neighbors {
                        assert_eq!(serde_json::to_value(seq.find_item(neighbor.id).unwrap().1).unwrap(), serde_json::to_value(neighbor).unwrap());
                    }
                    let after = serde_json::to_value(&s.project).unwrap();
                    if extends && audio_gap == 0 {
                        assert_eq!(after, before, "an adjacent partner blocks the whole linked stretch");
                        // a clamped-zero edit changes nothing, so it leaves no undo step
                        assert_eq!(s.history.undo.len(), undo, "no empty undo step");
                        continue;
                    }
                    assert_eq!(s.history.undo.len(), undo + 1, "one Session edit");
                    s.execute("edit.undo", json!({})).unwrap();
                    assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
                    s.execute("edit.redo", json!({})).unwrap();
                    assert_eq!(serde_json::to_value(&s.project).unwrap(), after);
                }
            }
        }
    }
}

#[test]
fn linked_reverse_edits_respect_restricted_source_handles_and_undo_exactly() {
    for operation in ["trimIn", "trimOut", "roll", "slide"] {
        for speed in [1, 2] {
            let mut s = Session::default();
            let item = s.execute("file.newBarsAndTone", json!({"seconds":6})).unwrap()["item"].as_u64().unwrap();
            s.execute("file.newSequenceFromClip", json!({"items":[item]})).unwrap();
            let rate = s.sequence_rate();
            s.execute("source.open", json!({"item":item})).unwrap();
            let restricted = ItemId(
                s.execute("clip.makeSubclip", json!({"start":rate.tick_of(20).0,"end":rate.tick_of(140).0,"restrictTrims":true})).unwrap()["item"]
                    .as_u64()
                    .unwrap(),
            );
            assert_eq!(crate::media_start(&s.project, restricted), rate.tick_of(20));
            assert_eq!(crate::media_duration(&s.project, &s.media, restricted), Some(rate.tick_of(140)));
            let sequence = s.state.active_sequence.unwrap();
            let project = std::sync::Arc::make_mut(&mut s.project);
            let mut next = project.next_id;
            let seq = project.sequence_mut(sequence).unwrap();
            let video = seq.video_tracks[0].items[0].id;
            let audio = seq.audio_tracks[0].items[0].id;
            let neighbor_link = next;
            next += 1;
            let mut right_video = video;
            for track in [&mut seq.video_tracks[0], &mut seq.audio_tracks[0]] {
                let mut main = track.items[0].clone();
                main.item = restricted;
                main.start = rate.tick_of(48);
                main.duration = rate.tick_of(24);
                main.speed = speed as f64;
                main.reverse = true;
                main.source_in = rate.tick_of(match operation {
                    "trimIn" => 140 - 26 * speed,
                    "trimOut" | "roll" => 20 + 3 * speed,
                    _ => 80,
                });
                let mut previous = main.clone();
                previous.id = assembly_project::ClipId(next);
                next += 1;
                previous.link = None;
                previous.start = rate.tick_of(if operation == "slide" { 24 } else { 0 });
                previous.source_in = rate.tick_of(20 + 3 * speed);
                let mut following = main.clone();
                following.id = assembly_project::ClipId(next);
                next += 1;
                if main.id == video {
                    right_video = following.id;
                }
                following.link = Some(neighbor_link);
                following.start = rate.tick_of(if matches!(operation, "roll" | "slide") { 72 } else { 96 });
                following.source_in = rate.tick_of(140 - 26 * speed);
                track.items = vec![previous, main, following];
            }
            seq.check().unwrap();
            project.next_id = next;
            let before = serde_json::to_value(&s.project).unwrap();
            let originals: Vec<_> = [video, audio].into_iter().map(|id| s.active_sequence().unwrap().find_item(id).unwrap().1.clone()).collect();
            let history = s.history.undo.len();
            let (command, params) = match operation {
                "trimIn" => ("timeline.trim", json!({"clip":video.0,"edge":"in","deltaFrames":-8})),
                "trimOut" => ("timeline.trim", json!({"clip":video.0,"edge":"out","deltaFrames":8})),
                "roll" => ("timeline.roll", json!({"left":video.0,"right":right_video.0,"deltaFrames":8})),
                _ => ("timeline.slide", json!({"clip":video.0,"deltaFrames":8})),
            };
            s.execute(command, params).unwrap();
            let seq = s.active_sequence().unwrap();
            for original in originals {
                let edited = seq.find_item(original.id).unwrap().1;
                let applied = if matches!(operation, "trimIn" | "slide") { edited.start - original.start } else { edited.end() - original.end() };
                assert_eq!(
                    applied,
                    rate.tick_of(if operation == "trimIn" { -2 } else { 3 }),
                    "{operation} must share the reverse source boundary across linked A/V"
                );
            }
            for track in seq.all_tracks() {
                for clip in &track.items {
                    assert!(clip.source_in >= rate.tick_of(20) && clip.source_out() <= rate.tick_of(140));
                }
            }
            assert_eq!(s.history.undo.len(), history + 1);
            let after = serde_json::to_value(&s.project).unwrap();
            s.execute("edit.undo", json!({})).unwrap();
            assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
            s.execute("edit.redo", json!({})).unwrap();
            assert_eq!(serde_json::to_value(&s.project).unwrap(), after);
        }
    }
}

#[test]
fn close_gap_updates_native_captions_in_one_undo_and_rejects_locked_targets() {
    let mut s = Session::default();
    let item = s.execute("file.newBarsAndTone", json!({"seconds":6})).unwrap()["item"].as_u64().unwrap();
    s.execute("file.newSequenceFromClip", json!({"items":[item]})).unwrap();
    let rate = s.sequence_rate();
    for frame in [24, 48] {
        s.execute("timeline.razor", json!({"time":rate.tick_of(frame).0})).unwrap();
    }
    let middle = s.active_sequence().unwrap().video_tracks[0].items[1].id;
    s.execute("timeline.select", json!({"clips":[middle.0]})).unwrap();
    s.execute("edit.clear", json!({})).unwrap();
    let mut caption_tracks = Vec::new();
    for (index, start, duration) in [(1, 72, 24), (2, 12, 48), (3, 30, 12)] {
        let track = s.execute("captions.newTrack", json!({"name":format!("Captions {index}")})).unwrap()["track"].as_u64().unwrap();
        assert!(!caption_tracks.contains(&track), "fixture must create distinct caption tracks");
        caption_tracks.push(track);
        s.execute(
            "captions.add",
            json!({"track":track,"text":"Native caption","time":rate.tick_of(start).0,"durationSeconds":rate.tick_of(duration).seconds()}),
        )
        .unwrap();
    }
    s.execute("captions.setTrack", json!({"track":caption_tracks[0],"enabled":false})).unwrap();
    s.execute("timeline.setTrack", json!({"track":"V1","locked":true})).unwrap();
    let locked_project = serde_json::to_value(&s.project).unwrap();
    let history = (s.history.undo.len(), s.history.redo.len());
    assert!(s.execute("sequence.closeGap", json!({"track":"V1","time":rate.tick_of(36).0})).is_err());
    assert_eq!(serde_json::to_value(&s.project).unwrap(), locked_project);
    assert_eq!((s.history.undo.len(), s.history.redo.len()), history);
    s.execute("timeline.setTrack", json!({"track":"V1","locked":false,"syncLock":false})).unwrap();
    let before = serde_json::to_value(&s.project).unwrap();
    let undo = s.history.undo.len();
    s.execute("sequence.closeGap", json!({"track":"V1","time":rate.tick_of(36).0})).unwrap();
    let seq = s.active_sequence().unwrap();
    assert_eq!(seq.video_tracks[0].items[1].start, rate.tick_of(24));
    assert_eq!(seq.audio_tracks[0].items[1].start, rate.tick_of(24));
    let downstream = seq.caption_track(assembly_project::TrackId(caption_tracks[0])).unwrap();
    let crossing = seq.caption_track(assembly_project::TrackId(caption_tracks[1])).unwrap();
    let contained = seq.caption_track(assembly_project::TrackId(caption_tracks[2])).unwrap();
    assert_eq!(downstream.captions[0].start, rate.tick_of(48));
    assert_eq!((crossing.captions[0].start, crossing.captions[0].duration), (rate.tick_of(12), rate.tick_of(24)));
    assert!(contained.captions.is_empty());
    assert_eq!(s.history.undo.len(), undo + 1);
    let after = serde_json::to_value(&s.project).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
    s.execute("edit.redo", json!({})).unwrap();
    assert_eq!(serde_json::to_value(&s.project).unwrap(), after);
}

fn ripple_speed_group_fixture() -> (Session, Vec<assembly_project::ClipId>, Vec<assembly_project::ClipId>, Vec<u64>) {
    let mut s = Session::default();
    let item = s.execute("file.newBarsAndTone", json!({"seconds":6})).unwrap()["item"].as_u64().unwrap();
    s.execute("file.newSequenceFromClip", json!({"items":[item]})).unwrap();
    let rate = s.sequence_rate();
    s.execute("source.open", json!({"item":item})).unwrap();
    let restricted =
        ItemId(s.execute("clip.makeSubclip", json!({"start":0,"end":rate.tick_of(120).0,"restrictTrims":true})).unwrap()["item"].as_u64().unwrap());
    assert_eq!(crate::media_duration(&s.project, &s.media, restricted), Some(rate.tick_of(120)));
    let sequence = s.state.active_sequence.unwrap();
    let project = std::sync::Arc::make_mut(&mut s.project);
    let mut next = project.next_id;
    let links = [next, next + 1, next + 2];
    next += 3;
    let seq = project.sequence_mut(sequence).unwrap();
    let mut ids = Vec::new();
    for track in [&mut seq.video_tracks[0], &mut seq.audio_tracks[0]] {
        let seed = track.items[0].clone();
        track.sync_lock = false;
        track.items.clear();
        let mut track_ids = Vec::new();
        for (index, start) in [0, 48, 96].into_iter().enumerate() {
            let mut clip = seed.clone();
            clip.id = assembly_project::ClipId(next);
            next += 1;
            clip.item = restricted;
            clip.start = rate.tick_of(start);
            clip.duration = rate.tick_of(24);
            clip.source_in = rate.tick_of(24);
            clip.link = Some(links[index]);
            track_ids.push(clip.id);
            track.items.push(clip);
        }
        ids.push(track_ids);
    }
    for (locked, synced) in [(true, true), (false, false), (false, true)] {
        let mut track = seq.video_tracks[0].clone();
        track.id = assembly_project::TrackId(next);
        next += 1;
        track.locked = locked;
        track.sync_lock = synced;
        track.items.retain(|clip| clip.start == rate.tick_of(96));
        for clip in &mut track.items {
            clip.id = assembly_project::ClipId(next);
            next += 1;
            clip.link = None;
        }
        seq.video_tracks.push(track);
    }
    seq.check().unwrap();
    project.next_id = next;
    let mut captions = Vec::new();
    for (locked, synced, enabled) in [(false, true, false), (true, true, true), (false, false, true)] {
        let track = s.execute("captions.newTrack", json!({})).unwrap()["track"].as_u64().unwrap();
        s.execute("captions.add", json!({"track":track,"text":"Later words","time":rate.tick_of(96).0,"durationSeconds":rate.tick_of(12).seconds()})).unwrap();
        s.execute("captions.setTrack", json!({"track":track,"locked":locked,"syncLock":synced,"enabled":enabled})).unwrap();
        captions.push(track);
    }
    (s, ids.remove(0), ids.remove(0), captions)
}

#[test]
fn ripple_speed_groups_shared_boundaries_once_and_keeps_independent_intervals_order_independent() {
    for linked in [false, true] {
        for reverse_order in [false, true] {
            for percent in [50, 200] {
                let (mut s, video, audio, captions) = ripple_speed_group_fixture();
                let rate = s.sequence_rate();
                if !linked {
                    let seq = std::sync::Arc::make_mut(&mut s.project).sequence_mut(s.state.active_sequence.unwrap()).unwrap();
                    for id in video.iter().chain(&audio).take(6) {
                        seq.find_item_mut(*id).unwrap().1.link = None;
                    }
                }
                let mut selected = if linked { vec![video[0].0, video[1].0] } else { vec![video[0].0, audio[0].0, video[1].0, audio[1].0] };
                if reverse_order {
                    selected.reverse();
                }
                s.execute("timeline.select", json!({"clips":selected})).unwrap();
                let before = serde_json::to_value(&s.project).unwrap();
                let undo = s.history.undo.len();
                let sources: Vec<_> = video
                    .iter()
                    .chain(&audio)
                    .map(|id| {
                        let clip = s.active_sequence().unwrap().find_item(*id).unwrap().1;
                        (*id, clip.source_in, clip.source_out())
                    })
                    .collect();
                s.execute("clip.speedDuration", json!({"speed":percent,"ripple":true})).unwrap();
                let delta = if percent == 50 { 24 } else { -12 };
                let duration = 24 + delta;
                let seq = s.active_sequence().unwrap();
                for track_ids in [&video, &audio] {
                    assert_eq!(seq.find_item(track_ids[0]).unwrap().1.duration, rate.tick_of(duration));
                    assert_eq!(seq.find_item(track_ids[1]).unwrap().1.start, rate.tick_of(48 + delta));
                    assert_eq!(seq.find_item(track_ids[1]).unwrap().1.duration, rate.tick_of(duration));
                    assert_eq!(
                        seq.find_item(track_ids[2]).unwrap().1.start,
                        rate.tick_of(96 + 2 * delta),
                        "each independent boundary shifts later material once, independent of selection order"
                    );
                }
                assert_eq!(seq.video_tracks[1].items[0].start, rate.tick_of(96), "locked track stays put");
                assert_eq!(seq.video_tracks[2].items[0].start, rate.tick_of(96), "unsynced unrelated track stays put");
                assert_eq!(seq.video_tracks[3].items[0].start, rate.tick_of(96 + 2 * delta));
                assert_eq!(seq.caption_track(assembly_project::TrackId(captions[0])).unwrap().captions[0].start, rate.tick_of(96 + 2 * delta));
                for id in &captions[1..] {
                    assert_eq!(seq.caption_track(assembly_project::TrackId(*id)).unwrap().captions[0].start, rate.tick_of(96));
                }
                for (id, source_in, source_out) in sources {
                    let clip = seq.find_item(id).unwrap().1;
                    assert_eq!((clip.source_in, clip.source_out()), (source_in, source_out));
                }
                assert_eq!(s.history.undo.len(), undo + 1);
                let after = serde_json::to_value(&s.project).unwrap();
                s.execute("edit.undo", json!({})).unwrap();
                assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
                s.execute("edit.redo", json!({})).unwrap();
                assert_eq!(serde_json::to_value(&s.project).unwrap(), after);
            }
        }
    }
}

#[test]
fn ripple_speed_accepts_different_duration_and_rate_when_boundary_deltas_agree() {
    let (mut s, video, audio, _) = ripple_speed_group_fixture();
    let rate = s.sequence_rate();
    let seq = std::sync::Arc::make_mut(&mut s.project).sequence_mut(s.state.active_sequence.unwrap()).unwrap();
    let v = seq.find_item_mut(video[0]).unwrap().1;
    v.start = rate.tick_of(24);
    v.duration = rate.tick_of(24);
    v.speed = 2.0;
    let a = seq.find_item_mut(audio[0]).unwrap().1;
    a.start = Tick::ZERO;
    a.duration = rate.tick_of(48);
    a.speed = 1.5;
    seq.check().unwrap();
    s.execute("timeline.select", json!({"clips":[video[0].0]})).unwrap();
    s.execute("clip.speedDuration", json!({"speed":100,"ripple":true})).unwrap();
    let seq = s.active_sequence().unwrap();
    assert_eq!(seq.find_item(video[0]).unwrap().1.duration, rate.tick_of(48));
    assert_eq!(seq.find_item(audio[0]).unwrap().1.duration, rate.tick_of(72));
    for ids in [&video, &audio] {
        assert_eq!(seq.find_item(ids[1]).unwrap().1.start, rate.tick_of(72));
        assert_eq!(seq.find_item(ids[2]).unwrap().1.start, rate.tick_of(120));
    }
}

#[test]
fn ripple_speed_conflicting_boundaries_and_locked_members_are_atomic_errors() {
    for locked in [false, true] {
        let (mut s, video, audio, _) = ripple_speed_group_fixture();
        let rate = s.sequence_rate();
        if locked {
            s.execute("timeline.setTrack", json!({"track":"A1","locked":true})).unwrap();
        } else {
            let seq = std::sync::Arc::make_mut(&mut s.project).sequence_mut(s.state.active_sequence.unwrap()).unwrap();
            seq.find_item_mut(video[0]).unwrap().1.start = rate.tick_of(24);
            seq.find_item_mut(audio[0]).unwrap().1.duration = rate.tick_of(48);
            seq.check().unwrap();
        }
        s.execute("timeline.select", json!({"clips":[video[0].0]})).unwrap();
        let before = serde_json::to_value(&s.project).unwrap();
        let history = (s.history.undo.len(), s.history.redo.len());
        let result = s.execute("clip.speedDuration", json!({"speed":50,"ripple":true}));
        assert!(result.is_err(), "contradictory ripple clocks or a locked member must reject the whole edit");
        if !locked {
            assert!(result.unwrap_err().to_string().contains("disable Ripple"));
        }
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
        assert_eq!((s.history.undo.len(), s.history.redo.len()), history);
    }
}

#[test]
fn ripple_speed_rejects_overlapping_removal_intervals_but_allows_touching_intervals() {
    for overlaps in [false, true] {
        let (mut s, video, audio, _) = ripple_speed_group_fixture();
        let rate = s.sequence_rate();
        let seq = std::sync::Arc::make_mut(&mut s.project).sequence_mut(s.state.active_sequence.unwrap()).unwrap();
        let a = seq.find_item_mut(video[0]).unwrap().1;
        a.start = Tick::ZERO;
        a.duration = rate.tick_of(24);
        a.link = None;
        let b = seq.find_item_mut(audio[0]).unwrap().1;
        b.start = rate.tick_of(if overlaps { 0 } else { 12 });
        b.duration = rate.tick_of(if overlaps { 36 } else { 24 });
        b.link = None;
        seq.find_item_mut(audio[1]).unwrap().1.start = rate.tick_of(36);
        seq.check().unwrap();
        s.execute("timeline.select", json!({"clips":[video[0].0,audio[0].0],"linked":false})).unwrap();
        let before = serde_json::to_value(&s.project).unwrap();
        let history = (s.history.undo.len(), s.history.redo.len());
        let result = s.execute("clip.speedDuration", json!({"speed":200,"ripple":true}));
        if overlaps {
            assert!(result.is_err(), "overlapping original removal spans cannot be rippled twice");
            assert!(result.unwrap_err().to_string().contains("disable Ripple"));
            assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
            assert_eq!((s.history.undo.len(), s.history.redo.len()), history);
        } else {
            result.unwrap();
            assert_eq!(
                s.active_sequence().unwrap().find_item(audio[1]).unwrap().1.start,
                rate.tick_of(24),
                "the directly edited unsynced track follows its own boundary"
            );
            assert_eq!(
                s.active_sequence().unwrap().video_tracks[3].items[0].start,
                rate.tick_of(72),
                "touching removal spans shift other synced tracks once per boundary"
            );
        }
    }
}

#[test]
fn ripple_speed_rejects_touching_removals_when_synced_target_geometry_would_overlap() {
    let (mut s, video, audio, _) = ripple_speed_group_fixture();
    let rate = s.sequence_rate();
    let seq = std::sync::Arc::make_mut(&mut s.project).sequence_mut(s.state.active_sequence.unwrap()).unwrap();
    seq.find_item_mut(video[0]).unwrap().1.link = None;
    let b = seq.find_item_mut(audio[0]).unwrap().1;
    b.start = rate.tick_of(12);
    b.duration = rate.tick_of(24);
    b.link = None;
    seq.find_item_mut(audio[1]).unwrap().1.start = rate.tick_of(36);
    seq.audio_tracks[0].sync_lock = true;
    seq.check().unwrap();
    s.execute("timeline.select", json!({"clips":[video[0].0,audio[0].0],"linked":false})).unwrap();
    let before = serde_json::to_value(&s.project).unwrap();
    let history = (s.history.undo.len(), s.history.redo.len());
    let result = s.execute("clip.speedDuration", json!({"speed":200,"ripple":true}));
    assert!(result.is_err(), "touching removal ranges are invalid when shared track motion would overlap selected content");
    assert!(result.unwrap_err().to_string().contains("disable Ripple"), "geometry rejection must explain how to proceed");
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
    assert_eq!((s.history.undo.len(), s.history.redo.len()), history);
}

#[test]
fn timeline_move_rejects_mixed_locked_source_or_destination_atomically() {
    for locked in ["V1", "V3"] {
        for insert in [false, true] {
            let mut s = Session::default();
            let item = s.execute("file.newColorMatte", json!({"seconds":2})).unwrap()["item"].as_u64().unwrap();
            let first = s.execute("file.newSequenceFromClip", json!({"items":[item]})).unwrap()["clips"][0].as_u64().unwrap();
            s.execute("sequence.addTracks", json!({"video":2})).unwrap();
            let rate = s.sequence_rate();
            let second = s.execute("timeline.place", json!({"item":item,"track":"V2","time":rate.tick_of(48).0})).unwrap()["clips"][0].as_u64().unwrap();
            s.execute("timeline.setTrack", json!({"track":locked,"locked":true})).unwrap();
            let before = serde_json::to_value(&s.project).unwrap();
            let history = (s.history.undo.len(), s.history.redo.len());
            let selection = s.state.selection.clone();
            let result = s.execute("timeline.move",json!({"insert":insert,"moves":[{"clip":second,"track":"V3","time":rate.tick_of(240).0},{"clip":first,"track":"V3","time":rate.tick_of(120).0}]}));
            assert!(result.is_err(), "moving a locked source must not clone its ClipId onto an unlocked destination");
            assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
            assert_eq!((s.history.undo.len(), s.history.redo.len()), history);
            assert_eq!(s.state.selection, selection);
        }
    }
}

#[test]
fn speed_duration_unlinked_duration_trims_the_out_point_in_one_undo_step() {
    let mut s = demo();
    let c = v1(&s)[0].clone();
    s.execute("sequence.linkedSelection", json!({"on": false})).unwrap();
    select(&mut s, &[c.id.0]);
    let half = Tick(c.duration.0 / 2);
    s.execute("clip.speedDuration", json!({"speed": 200.0, "duration": half.0})).unwrap();
    let got = clip(&s, c.id.0);
    assert_eq!(got.speed, 2.0);
    assert_eq!(got.duration, half, "duration as typed, not source/2");
    assert_eq!(got.start, c.start);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(clip(&s, c.id.0), c, "one undo restores speed and duration");
    // a longer duration than the media allows stops at the media end instead of failing
    s.execute("clip.speedDuration", json!({"speed": 100.0, "duration": i64::MAX})).unwrap();
    assert!(clip(&s, c.id.0).source_out() <= s.project.item(c.item).unwrap().duration());
    assert!(s.execute("clip.speedDuration", json!({"speed": -5.0})).is_err());
}

#[test]
fn speed_duration_maintain_audio_pitch_is_one_undo_step() {
    let mut s = demo();
    let c = v1(&s)[0].clone();
    select(&mut s, &[c.id.0]);
    let partner =
        |s: &Session| s.active_sequence().unwrap().audio_tracks.iter().flat_map(|t| t.items.clone()).find(|i| i.link.is_some() && i.link == c.link).unwrap();
    s.execute("clip.speedDuration", json!({"speed": 150.0, "maintainPitch": true})).unwrap();
    assert!(clip(&s, c.id.0).maintain_pitch && partner(&s).maintain_pitch, "linked partner too");
    assert_eq!(partner(&s).speed, 1.5);
    // leaving the param out keeps the flag
    s.execute("clip.speedDuration", json!({"speed": 120.0})).unwrap();
    assert!(partner(&s).maintain_pitch);
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert!(!partner(&s).maintain_pitch && partner(&s).speed == 1.0, "one undo per OK");
    s.execute("clip.speedDuration", json!({"maintainPitch": "yes"})).unwrap();
    assert!(!partner(&s).maintain_pitch, "a non-bool is ignored");
}

#[test]
fn add_tracks_placement_and_count_cap() {
    let mut s = demo();
    let names = |s: &Session| s.active_sequence().unwrap().video_tracks.iter().map(|t| t.id.0).collect::<Vec<_>>();
    let before = names(&s);
    let r = s.execute("sequence.addTracks", json!({"video": 1, "audio": 0, "videoPlacement": "V1"})).unwrap();
    let new = r["tracks"][0].as_u64().unwrap();
    let after = names(&s);
    assert_eq!(after.len(), before.len() + 1);
    assert_eq!((after[0], after[1]), (before[0], new), "inserted right after V1");
    s.execute("sequence.addTracks", json!({"video": 1, "videoPlacement": "first"})).unwrap();
    assert_eq!(names(&s)[1], before[0], "\"first\" goes before V1");
    let n = names(&s).len();
    s.execute("sequence.addTracks", json!({"video": u64::MAX, "audio": -3})).unwrap();
    assert_eq!(names(&s).len(), n + 99, "hostile count capped");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(names(&s).len(), n);
}

/// A workflow step names the tracks it adds by role; existing tracks keep their names.
#[test]
fn add_tracks_takes_a_role_name() {
    let mut s = demo();
    let r = s.execute("sequence.addTracks", json!({"video": 1, "audio": 0, "name": "Background"})).unwrap();
    let id = r["tracks"][0].as_u64().unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.video_tracks.iter().find(|t| t.id.0 == id).unwrap().name, "Background");
    let (nv, na) = (q.video_tracks.len(), q.audio_tracks.len());
    let v1_name = q.video_tracks[0].name.clone();
    let item = v1(&s)[0].item;
    let track = format!("A{}", na + 1);
    s.execute("timeline.place", json!({"item": item.0, "track": "V1", "audioTrack": track, "time": 0, "addTracks": true, "trackName": "Music"})).unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.audio_tracks.last().unwrap().name, "Music");
    assert_eq!((q.video_tracks.len(), q.video_tracks[0].name.clone()), (nv, v1_name), "a reused track keeps its name");
}

#[test]
fn add_tracks_submix_placement() {
    // TL-033: submixes go before the first, after a given one ("S1" or its id), or last
    let mut s = demo();
    let ids = |s: &Session| s.active_sequence().unwrap().submix_tracks.iter().map(|t| t.id.0).collect::<Vec<_>>();
    let add = |s: &mut Session, place: serde_json::Value| {
        s.execute("sequence.addTracks", json!({"video": 0, "audio": 0, "submix": 1, "submixPlacement": place})).unwrap()["tracks"][0].as_u64().unwrap()
    };
    let a = add(&mut s, json!("last"));
    let b = add(&mut s, json!("last"));
    let c = add(&mut s, json!("first"));
    assert_eq!(ids(&s), vec![c, a, b]);
    let d = add(&mut s, json!("S1"));
    assert_eq!(ids(&s), vec![c, d, a, b], "after S1");
    let e = add(&mut s, json!(a));
    assert_eq!(ids(&s), vec![c, d, a, e, b], "after a submix id");
    let f = add(&mut s, json!("S9"));
    assert_eq!(ids(&s).last(), Some(&f), "an unknown submix: last");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(ids(&s), vec![c, d, a, e, b]);
}

#[test]
fn add_tracks_audio_track_type() {
    let mut s = demo();
    let r = s.execute("sequence.addTracks", json!({"video": 0, "audio": 2, "audioType": "5.1"})).unwrap();
    let ids: Vec<u64> = r["tracks"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).collect();
    let q = s.active_sequence().unwrap();
    assert!(ids.iter().all(|id| q.audio_tracks.iter().any(|t| t.id.0 == *id && t.channels == assembly_project::AudioChannels::Surround51)));
    s.execute("sequence.addTracks", json!({"video": 0, "audio": 1, "audioType": "mono"})).unwrap();
    assert_eq!(s.active_sequence().unwrap().audio_tracks.last().unwrap().channels, assembly_project::AudioChannels::Mono);
    let before = s.project.clone();
    assert!(s.execute("sequence.addTracks", json!({"audio": 1, "audioType": "7.1"})).is_err());
    assert_eq!(s.project, before, "an unknown type adds nothing");
    // submix tracks: count and type, in the same undo step
    s.execute("sequence.addTracks", json!({"video": 0, "audio": 0, "submix": 2, "submixType": "Mono"})).unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.submix_tracks.len(), 2);
    assert!(q.submix_tracks.iter().all(|t| t.channels == assembly_project::AudioChannels::Mono));
    assert_eq!(q.submix_tracks[1].name, "Submix 2");
    assert!(s.execute("sequence.addTracks", json!({"submix": 1, "submixType": "7.1"})).is_err());
    s.undo().unwrap();
    assert_eq!(s.project, before);
}

#[test]
fn paste_lands_on_the_lowest_targeted_tracks() {
    for insert in [false, true] {
        let mut s = demo();
        s.execute("sequence.linkedSelection", json!({"on": false})).unwrap();
        let item = v1(&s)[0].item;
        let r = s.execute("timeline.place", json!({"item": item.0, "track": "V2", "seconds": 0.0})).unwrap();
        let c = r["clips"][0].as_u64().unwrap();
        select(&mut s, &[c]);
        s.execute("edit.copy", json!({})).unwrap();
        let end = s.active_sequence().unwrap().duration();
        let tracks = |s: &Session| s.active_sequence().unwrap().video_tracks.iter().map(|t| t.id).collect::<Vec<_>>();
        let on = |s: &Session, i: usize| s.active_sequence().unwrap().video_tracks[i].items.iter().filter(|it| it.start >= end).count();
        let cmd = if insert { "edit.pasteInsert" } else { "edit.paste" };
        // every track targeted (the default): V1 is the lowest targeted, so the V2 clip lands on V1
        s.execute("playhead.set", json!({"time": end.0})).unwrap();
        s.execute(cmd, json!({})).unwrap();
        assert_eq!((on(&s, 0), on(&s, 1)), (1, 0), "{cmd}: lowest targeted = V1");
        s.execute("edit.undo", json!({})).unwrap();
        // only V3 targeted: lands on V3
        let ts = tracks(&s);
        for (i, t) in ts.iter().enumerate() {
            s.execute("timeline.setTargeting", json!({"track": t.0, "targeted": i == 2})).unwrap();
        }
        s.execute("playhead.set", json!({"time": end.0})).unwrap();
        s.execute(cmd, json!({})).unwrap();
        assert_eq!((on(&s, 0), on(&s, 1), on(&s, 2)), (0, 0, 1), "{cmd}: lowest targeted = V3");
    }
}

#[test]
fn move_with_copy_duplicates_linked_clips_and_keeps_the_originals() {
    let mut s = demo();
    let v = v1(&s)[0].clone();
    let a = s.active_sequence().unwrap().audio_tracks[0].items.iter().find(|i| i.link.is_some() && i.link == v.link).cloned().unwrap();
    let end = s.active_sequence().unwrap().duration();
    let (vt, at) = {
        let q = s.active_sequence().unwrap();
        (q.video_tracks[0].id.0, q.audio_tracks[0].id.0)
    };
    let undo0 = s.history.undo.len();
    let moves = json!([{"clip": v.id.0, "track": vt, "time": end.0}, {"clip": a.id.0, "track": at, "time": end.0}]);
    s.execute("timeline.move", json!({"moves": moves, "copy": true})).unwrap();
    assert_eq!(s.history.undo.len(), undo0 + 1);
    assert_eq!(clip(&s, v.id.0), v, "original video stays");
    assert_eq!(clip(&s, a.id.0), a, "original audio stays");
    let q = s.active_sequence().unwrap();
    let nv = q.video_tracks[0].items.iter().find(|i| i.start == end).cloned().expect("video copy");
    let na = q.audio_tracks[0].items.iter().find(|i| i.start == end).cloned().expect("audio copy");
    assert!(nv.id != v.id && nv.item == v.item && nv.duration == v.duration);
    assert!(nv.link.is_some() && nv.link == na.link && nv.link != v.link, "copies linked to each other, not to the originals");
    assert_eq!(s.state.selection.len(), 2, "the duplicates are selected");
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.active_sequence().unwrap().find_item(nv.id).is_none());
    // AUD-027: copying only the audio side gives an unlinked audio clip
    s.execute("timeline.move", json!({"moves": [{"clip": a.id.0, "track": at, "time": end.0}], "copy": true})).unwrap();
    let na = s.active_sequence().unwrap().audio_tracks[0].items.iter().find(|i| i.start == end).cloned().expect("audio copy");
    assert_eq!((na.item, na.link), (a.item, None), "audio-only copy is unlinked");
    assert_eq!(clip(&s, a.id.0), a, "original pair untouched");
}

/// PLY-016/017, SRC-041: the Source playhead takes typed timecode, absolute or +/- relative.
#[test]
fn source_set_playhead_accepts_typed_timecode() {
    let mut s = demo();
    let ocean = item_named(&s, "Ocean_Sunset.mp4");
    s.execute("source.open", json!({"item": ocean.0})).unwrap();
    let r = crate::clip_ops::source_view(&s, ocean).unwrap().rate;
    let at = |s: &mut Session, tc: &str| s.execute("source.setPlayhead", json!({"timecode": tc})).map(|v| r.frame_at(Tick(v["time"].as_i64().unwrap())));
    let base = r.timecode_base();
    assert_eq!(at(&mut s, "00:00:02:00").unwrap(), 2 * base);
    assert_eq!(at(&mut s, "+10").unwrap(), 2 * base + 10);
    assert_eq!(at(&mut s, "-1.00").unwrap(), base + 10);
    assert_eq!(at(&mut s, "100").unwrap(), base, "bare digits read right-aligned (01:00)");
    assert!(at(&mut s, "abc").is_err(), "garbage is an error, not a jump to zero");
    assert_eq!(r.frame_at(s.state.source_playhead), base);
}

#[test]
fn place_video_only_or_audio_only() {
    let mut s = demo();
    let ocean = item_named(&s, "Ocean_Sunset.mp4");
    let placed = |s: &mut Session, p: serde_json::Value| -> (usize, usize) {
        let ids: Vec<u64> = s.execute("timeline.place", p).unwrap()["clips"].as_array().unwrap().iter().filter_map(serde_json::Value::as_u64).collect();
        let q = s.active_sequence().unwrap();
        let count = |tracks: &[assembly_project::Track]| tracks.iter().flat_map(|t| &t.items).filter(|i| ids.contains(&i.id.0)).count();
        (count(&q.video_tracks), count(&q.audio_tracks))
    };
    let (v, a) = placed(&mut s, json!({"item": ocean.0, "track": "V2", "audioTrack": "A2", "seconds": 60.0}));
    assert!(v == 1 && a >= 1, "both: {v} {a}");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(placed(&mut s, json!({"item": ocean.0, "track": "V2", "audioTrack": "A2", "seconds": 60.0, "audio": false})), (1, 0), "Drag Video Only");
    s.execute("edit.undo", json!({})).unwrap();
    let (v, a) = placed(&mut s, json!({"item": ocean.0, "track": "V2", "audioTrack": "A2", "seconds": 60.0, "video": false}));
    assert!(v == 0 && a >= 1, "Drag Audio Only: {v} {a}");
    assert!(s.execute("timeline.place", json!({"item": ocean.0, "seconds": 60.0, "video": false, "audio": false})).is_err(), "nothing to place");
}

/// TL-006: a move or place onto "V<n+1>" / "A<n+1>" with `addTracks` creates the track, one undo.
#[test]
fn move_and_place_onto_a_new_track_create_it_in_one_undo_step() {
    let mut s = demo();
    let v = v1(&s)[0].clone();
    let (nv, na) = {
        let q = s.active_sequence().unwrap();
        (q.video_tracks.len(), q.audio_tracks.len())
    };
    let above = format!("V{}", nv + 1);
    let moves = json!([{"clip": v.id.0, "track": above, "time": v.start.0}]);
    assert!(s.execute("timeline.move", json!({"moves": moves})).is_err(), "without addTracks a missing track is refused");
    let before = s.project.clone();
    let undo0 = s.history.undo.len();
    s.execute("timeline.move", json!({"moves": moves, "addTracks": true})).unwrap();
    assert_eq!(s.history.undo.len(), undo0 + 1, "new track + move = one undo step");
    let q = s.active_sequence().unwrap();
    assert_eq!(q.video_tracks.len(), nv + 1);
    assert!(q.video_tracks[nv].item(v.id).is_some(), "the clip lands on the new top track");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project, before);
    // an existing track name never adds anything
    s.execute("timeline.move", json!({"moves": [{"clip": v.id.0, "track": "V1", "time": v.start.0 + 1}], "addTracks": true})).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks.len(), nv);
    // Project drop below the last audio track
    let item = v.item;
    let undo1 = s.history.undo.len();
    let below = format!("A{}", na + 1);
    s.execute("timeline.place", json!({"item": item.0, "track": "V1", "audioTrack": below, "time": 0, "addTracks": true})).unwrap();
    assert_eq!(s.history.undo.len(), undo1 + 1);
    let q = s.active_sequence().unwrap();
    assert_eq!((q.video_tracks.len(), q.audio_tracks.len()), (nv, na + 1));
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().audio_tracks.len(), na);
}

/// TL-074: `all` applies a track toggle or targeting to every track of that kind, one undo.
#[test]
fn set_track_all_applies_to_every_track_of_the_kind() {
    let mut s = demo();
    let undo0 = s.history.undo.len();
    s.execute("timeline.setTrack", json!({"track": "A1", "muted": true, "all": true})).unwrap();
    assert_eq!(s.history.undo.len(), undo0 + 1);
    let q = s.active_sequence().unwrap().clone();
    assert!(q.audio_tracks.len() > 1 && q.audio_tracks.iter().all(|t| t.muted));
    assert!(q.video_tracks.iter().all(|t| !t.locked));
    s.execute("timeline.setTargeting", json!({"track": "V1", "targeted": false, "all": true})).unwrap();
    let tg = s.targeting();
    assert!(q.video_tracks.iter().all(|t| !tg.targeted.contains(&t.id)));
    assert!(q.audio_tracks.iter().all(|t| tg.targeted.contains(&t.id)));
    assert!(s.execute("timeline.setTrack", json!({"track": "A1", "muted": true, "all": 3})).is_err(), "hostile `all`");
}

#[test]
fn time_remapping_speed_changes_the_clip_length_and_frame_hold_follows() {
    let mut s = demo();
    let q = s.active_sequence().unwrap();
    let rate = q.settings.frame_rate;
    let tr = &q.video_tracks[0];
    // the last clip on V1 (no clip after it), and one with a neighbour
    let last = tr.items.iter().max_by_key(|i| i.start).unwrap().clone();
    let first = tr.items.iter().min_by_key(|i| i.start).unwrap().clone();
    let next_start = tr.items.iter().map(|i| i.start).filter(|t| *t > first.start).min().unwrap();
    let audio_before: Vec<_> = q.audio_tracks.iter().flat_map(|t| t.items.iter().map(|i| (i.id, i.start, i.duration))).collect();
    let speed = |s: &mut Session, c: &TrackItem, v: f64| {
        s.execute("effects.setParam", json!({"clip": c.id.0, "effect": "time_remap", "param": "speed", "value": v})).unwrap();
    };
    let frames = |d: Tick| d.0 / rate.frame_duration().0;
    // 200 % halves the length; the media shown is the same
    let undo = s.history.undo.len();
    speed(&mut s, &last, 200.0);
    let now = clip(&s, last.id.0);
    assert!((frames(now.duration) - frames(last.duration) / 2).abs() <= 1, "{} -> {}", frames(last.duration), frames(now.duration));
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
    // back to 100 % restores it; 50 % doubles it
    speed(&mut s, &last, 100.0);
    assert!((frames(clip(&s, last.id.0).duration) - frames(last.duration)).abs() <= 1);
    speed(&mut s, &last, 50.0);
    // (each separate edit rounds the length to whole frames)
    assert!(
        (frames(clip(&s, last.id.0).duration) - frames(last.duration) * 2).abs() <= 2,
        "{} -> {}",
        frames(last.duration),
        frames(clip(&s, last.id.0).duration)
    );
    // DECISIONS (the reference editor): slowing a clip with a neighbour pushes the later clips on its track
    // along (ripple); before, it stopped at the neighbour
    let later: Vec<_> = s.active_sequence().unwrap().video_tracks[0].items.iter().filter(|i| i.start >= next_start).map(|i| (i.id, i.start)).collect();
    speed(&mut s, &first, 25.0);
    let grown = clip(&s, first.id.0);
    assert!(grown.end() > next_start, "the slowed clip got longer than its slot");
    let push = grown.end() - first.end();
    for (id, start) in &later {
        assert_eq!(clip(&s, id.0).start, *start + push, "later V1 clips move by the growth");
    }
    // linked audio keeps its length (Time Remapping is video-only)
    let q = s.active_sequence().unwrap();
    let audio_now: Vec<_> = q.audio_tracks.iter().flat_map(|t| t.items.iter().map(|i| (i.id, i.start, i.duration))).collect();
    assert_eq!(audio_before, audio_now);
    // undo walks it back to the original length
    s.undo().unwrap();
    s.undo().unwrap();
    s.undo().unwrap();
    s.undo().unwrap();
    assert_eq!(clip(&s, last.id.0).duration, last.duration);
    // Add Frame Hold on a remapped clip holds the remapped frame under the playhead
    speed(&mut s, &last, 200.0);
    let c = clip(&s, last.id.0);
    let t = c.start + rate.tick_of(10);
    let shown = c.frame_time_at(t);
    assert_ne!(shown, c.moving_source_time_at(t));
    s.execute("playhead.set", json!({"time": t.0})).unwrap();
    select(&mut s, &[c.id.0]);
    let held = s.execute("clip.frameHold", json!({})).unwrap()["clips"][0].as_u64().unwrap();
    assert_eq!(clip(&s, held).frame_hold, Some(shown));
}

/// Razoring a remapped clip: both pieces show exactly the frames the uncut clip showed (both
/// razor ids), and undo restores the uncut clip.
pub(crate) fn assert_razor_keeps_remapped_frames(s: &mut Session, c: assembly_project::ClipId) {
    s.execute("effects.setParam", json!({"clip": c.0, "effect": "time_remap", "param": "speed", "value": 200.0})).unwrap();
    let uncut = s.active_sequence().unwrap().find_item(c).unwrap().1.clone();
    let rate = s.active_sequence().unwrap().settings.frame_rate;
    let fd = rate.frame_duration();
    let frames = uncut.duration.0 / fd.0;
    assert!(frames >= 4, "{frames}");
    let before = s.project.clone();
    for (id, p) in [
        ("timeline.razor", json!({"clip": c.0, "time": (uncut.start + rate.tick_of(frames / 2)).0})),
        ("sequence.addEditAllTracks", json!({"time": (uncut.start + rate.tick_of(frames / 3)).0})),
    ] {
        s.execute(id, p).unwrap();
        let q = s.active_sequence().unwrap();
        let track = q.video_tracks.iter().find(|t| t.items.iter().any(|i| i.start == uncut.start && i.item == uncut.item)).unwrap();
        let pieces: Vec<_> = track.items.iter().filter(|i| i.item == uncut.item && i.start >= uncut.start && i.end() <= uncut.end()).collect();
        assert!(pieces.len() >= 2, "{id} cut the clip");
        for f in 0..frames {
            let t = uncut.start + rate.tick_of(f);
            let p = pieces.iter().find(|i| i.start <= t && t < i.end()).unwrap();
            assert_eq!(rate.frame_at(p.frame_time_at(t)), rate.frame_at(uncut.frame_time_at(t)), "{id} frame {f}");
        }
        s.undo().unwrap();
        assert_eq!(s.project, before);
    }
}

/// A head trim (`timeline.trim` In) of a time-remapped clip keeps every remaining frame.
pub(crate) fn assert_head_trim_keeps_remapped_frames(s: &mut Session, c: assembly_project::ClipId) {
    s.execute("effects.setParam", json!({"clip": c.0, "effect": "time_remap", "param": "speed", "value": 200.0})).unwrap();
    let uncut = s.active_sequence().unwrap().find_item(c).unwrap().1.clone();
    let rate = s.active_sequence().unwrap().settings.frame_rate;
    let frames = uncut.duration.0 / rate.frame_duration().0;
    assert!(frames >= 4, "{frames}");
    let before = s.project.clone();
    s.execute("timeline.trim", json!({"clip": c.0, "edge": "in", "delta": rate.tick_of(2).0})).unwrap();
    let now = s.active_sequence().unwrap().find_item(c).unwrap().1.clone();
    assert_eq!(now.start, uncut.start + rate.tick_of(2), "regular trim moved the head");
    for f in 2..frames {
        let t = uncut.start + rate.tick_of(f);
        assert_eq!(rate.frame_at(now.frame_time_at(t)), rate.frame_at(uncut.frame_time_at(t)), "frame {f}");
    }
    s.undo().unwrap();
    assert_eq!(s.project, before);
}

#[test]
fn head_trim_keeps_the_frames_of_a_time_remapped_clip() {
    let mut s = demo();
    let c = s.active_sequence().unwrap().video_tracks[0].items.iter().max_by_key(|i| i.start).unwrap().id;
    assert_head_trim_keeps_remapped_frames(&mut s, c);
}

#[test]
fn razor_keeps_the_frames_of_a_time_remapped_clip() {
    let mut s = demo();
    let c = s.active_sequence().unwrap().video_tracks[0].items.iter().max_by_key(|i| i.start).unwrap().id;
    assert_razor_keeps_remapped_frames(&mut s, c);
}

/// TL-028: clips on a locked track can't be selected by click, Select All, the linked partner of
/// an unlocked clip, or Select Clip at Playhead.
#[test]
fn clips_on_locked_tracks_are_never_selected() {
    let mut s = Session::default();
    let item = s.execute("file.newBarsAndTone", json!({"seconds": 2})).unwrap()["item"].as_u64().unwrap();
    s.execute("file.newSequenceFromClip", json!({"items": [item]})).unwrap();
    let q = s.active_sequence().unwrap().clone();
    let (video, audio) = (q.video_tracks[0].items[0].id, q.audio_tracks[0].items[0].id);
    s.execute("timeline.setTrack", json!({"track": q.audio_tracks[0].id.0, "locked": true})).unwrap();
    select(&mut s, &[audio.0]);
    assert!(s.state.selection.is_empty(), "a locked clip can't be clicked into the selection");
    select(&mut s, &[video.0]);
    assert_eq!(s.state.selection, vec![video], "the linked partner on a locked track stays out");
    s.execute("edit.selectAll", json!({})).unwrap();
    assert_eq!(s.state.selection, vec![video]);
    s.execute("timeline.setTrack", json!({"track": q.audio_tracks[0].id.0, "locked": false})).unwrap();
    s.execute("edit.selectAll", json!({})).unwrap();
    assert_eq!(s.state.selection.len(), 2, "unlocking makes it selectable again");
}

/// SRC-019: Match Frame takes a selected clip under the playhead first, then the topmost
/// targeted track, and marks the clip's used range in the Source (or only the In at the matched
/// frame with Settings ▸ Timeline ▸ Match frame sets in point).
#[test]
fn match_frame_follows_selection_and_targeting_and_marks_the_clip_range() {
    let mut s = Session::default();
    let a = s.execute("file.newBarsAndTone", json!({"seconds": 4})).unwrap()["item"].as_u64().unwrap();
    let b = s.execute("file.newBarsAndTone", json!({"seconds": 4})).unwrap()["item"].as_u64().unwrap();
    s.execute("file.newSequenceFromClip", json!({"items": [a]})).unwrap();
    s.execute("sequence.addTracks", json!({"video": 1, "audio": 0})).unwrap();
    s.execute("timeline.place", json!({"item": b, "track": "V2", "audioTrack": null, "seconds": 0})).unwrap();
    let half = s.sequence_rate().snap_nearest(Tick::from_seconds_f64(0.5));
    let lower = v1(&s)[0].id;
    s.execute("timeline.trim", json!({"clip": lower.0, "edge": "in", "delta": half.0})).unwrap();
    s.set_playhead(Tick::from_seconds_f64(1.0));
    let matched = |s: &mut Session| s.execute("sequence.matchFrame", json!({})).unwrap()["item"].as_u64().unwrap();
    s.state.selection.clear();
    assert_eq!(matched(&mut s), b, "topmost targeted track (V2)");
    select(&mut s, &[lower.0]);
    assert_eq!(matched(&mut s), a, "a selected clip under the playhead wins");
    let m = s.project.item(ItemId(a)).unwrap().as_media().unwrap().clone();
    assert_eq!(m.mark_in, Some(half), "Source In = the clip's In");
    let fd = s.project.item(ItemId(a)).unwrap().frame_rate().frame_duration();
    let c = v1(&s)[0].clone();
    assert_eq!(m.mark_out, Some(c.source_in + c.duration - fd), "Source Out = the clip's last frame");
    s.state.selection.clear();
    let v2 = s.active_sequence().unwrap().video_tracks[1].id.0;
    s.execute("timeline.setTargeting", json!({"track": v2, "targeted": false})).unwrap();
    assert_eq!(matched(&mut s), a, "an untargeted track is skipped");
    s.prefs.timeline.match_frame_sets_in = true;
    matched(&mut s);
    let m = s.project.item(ItemId(a)).unwrap().as_media().unwrap().clone();
    assert_eq!((m.mark_in, m.mark_out), (Some(s.state.source_playhead), None));
}

/// PRJ-037: Make Subclip with `bin` puts the subclip (Source In/Out) into that bin; null = the
/// top level; an unknown bin is refused.
#[test]
fn make_subclip_into_a_bin() {
    let mut s = demo();
    let ocean = item_named(&s, "Ocean_Sunset.mp4");
    let r24 = assembly_time::FrameRate::FPS_23_976;
    s.execute("source.open", json!({"item": ocean.0})).unwrap();
    s.execute("project.setMarks", json!({"item": ocean.0, "in": r24.tick_of(24).0, "out": r24.tick_of(71).0})).unwrap();
    let bin = s.execute("file.newBin", json!({"name": "Selects"})).unwrap()["bin"].as_u64().unwrap();
    let sub = ItemId(s.execute("clip.makeSubclip", json!({"item": ocean.0, "bin": bin})).unwrap()["item"].as_u64().unwrap());
    assert_eq!(s.project.root.parent_of(sub).map(|b| b.0), Some(bin));
    let Some(ItemKind::Subclip { range, .. }) = s.project.item(sub).map(|i| i.kind.clone()) else { panic!("subclip") };
    assert_eq!((range.start, range.end()), (r24.tick_of(24), r24.tick_of(72)));
    let top = ItemId(s.execute("clip.makeSubclip", json!({"item": ocean.0, "bin": null})).unwrap()["item"].as_u64().unwrap());
    assert_eq!(s.project.root.parent_of(top), Some(s.project.root.id));
    assert!(s.execute("clip.makeSubclip", json!({"item": ocean.0, "bin": u64::MAX})).is_err());
    assert!(s.execute("clip.makeSubclip", json!({"item": ocean.0, "bin": "x"})).is_err());
}

/// TL-061: `timeline.move` with `rearrange` (Cmd+Option drag) pulls a V1 clip out (no gap) and
/// inserts it after the next clip in one undo step; plain and podcast-episode sequences.
#[test]
fn timeline_move_rearrange_extracts_and_inserts_in_one_undo_step() {
    for podcast in [false, true] {
        let mut s = Session::default();
        let item = s.execute("file.newColorMatte", json!({"seconds":2})).unwrap()["item"].as_u64().unwrap();
        s.execute("file.newSequenceFromClip", json!({"items":[item, item, item]})).unwrap();
        if podcast {
            let seq = s.state.active_sequence.unwrap();
            let mut p = (*s.project).clone();
            p.podcast_episodes.insert(
                seq,
                assembly_project::PodcastEpisode {
                    package_path: String::new(),
                    media_path: String::new(),
                    documents: [("native-panel-media.json".into(), "{}".into())].into(),
                    warnings: vec![],
                    cut_review: Default::default(),
                    source_sequence: None,
                    applied_cuts: vec![],
                    sources: vec![],
                    applied_decisions: vec![],
                },
            );
            s.project = std::sync::Arc::new(p);
        }
        let c = v1(&s);
        assert_eq!(c.len(), 3, "{c:?}");
        let before = s.project.clone();
        let undo0 = s.history.undo.len();
        // drop the first clip at the end of the second (the timeline as it looked before the drag)
        s.execute("timeline.move", json!({"rearrange": true, "insert": true, "moves": [{"clip": c[0].id.0, "track": "V1", "time": c[1].end().0}]})).unwrap();
        let ids: Vec<(u64, Tick)> = v1(&s).iter().map(|i| (i.id.0, i.start)).collect();
        assert_eq!(ids, vec![(c[1].id.0, Tick::ZERO), (c[0].id.0, c[1].duration), (c[2].id.0, c[2].start)], "podcast {podcast}");
        assert_eq!(s.history.undo.len(), undo0 + 1);
        assert_eq!(s.history.undo.last().unwrap().0, "Rearrange");
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(s.project, before, "undo restores (podcast {podcast})");
    }
}

/// SRC-042: the Source monitor history: newest first, reopening from it returns to the playhead
/// the clip was left at; Close opens the next one; Close All empties the monitor.
#[test]
fn source_history_reopen_close_and_close_all() {
    let mut s = demo();
    assert!(s.execute("source.close", json!({})).is_err(), "nothing open");
    let (a, b, c) = (item_named(&s, "Ocean_Sunset.mp4"), item_named(&s, "Misty_Forest.mp4"), item_named(&s, "Desert_Dunes.mp4"));
    let hist = |s: &Session| s.state.source_history.iter().map(|(i, _)| *i).collect::<Vec<_>>();
    s.execute("source.open", json!({"item": a.0})).unwrap();
    s.execute("source.setPlayhead", json!({"frame": 30})).unwrap();
    let at_a = s.state.source_playhead;
    s.execute("source.open", json!({"item": b.0})).unwrap();
    s.execute("source.open", json!({"item": c.0})).unwrap();
    assert_eq!(hist(&s), [c, b, a]);
    // reopened from the drop-down: back at frame 30; a plain open starts at the beginning
    s.execute("source.open", json!({"item": a.0, "recent": true})).unwrap();
    assert_eq!((s.state.source_item, s.state.source_playhead), (Some(a), at_a));
    assert_eq!(hist(&s), [a, c, b]);
    s.execute("source.open", json!({"item": c.0})).unwrap();
    s.execute("source.open", json!({"item": a.0})).unwrap();
    assert_eq!(s.state.source_playhead, Tick::ZERO);
    // Close: the next most recent opens (at its position)
    s.execute("source.close", json!({})).unwrap();
    assert_eq!((s.state.source_item, hist(&s)), (Some(c), vec![c, b]));
    s.execute("source.closeAll", json!({})).unwrap();
    assert_eq!((s.state.source_item, hist(&s).len()), (None, 0));
    assert!(s.execute("source.closeAll", json!({})).is_err(), "disabled when empty");
    // saved with the editor state (old projects without it load empty)
    s.execute("source.open", json!({"item": b.0})).unwrap();
    let mut v = serde_json::to_value(&s.state).unwrap();
    assert!(v.as_object_mut().unwrap().remove("source_history").is_some());
    let st: crate::EditorState = serde_json::from_value(v).unwrap();
    assert!(st.source_history.is_empty());
}

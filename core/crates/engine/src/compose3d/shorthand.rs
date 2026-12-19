//! A timeline 3D scene clip is shorthand for "a composition with one 3D Scene layer"
//! (lane: shorthand). Convert to Composition swaps the clip for a motion graphic holding that
//! layer, in place, one undo step; the scene data moves unchanged.
//!
//! The composition is the scene's own frame (size, rate, length), so composition time = scene
//! time and the clip keeps its track, start, duration, in point, speed, Motion and effects: the
//! picture is the one the 3D clip drew. Undo is the way back.

use assembly_motion_engine as ec;
use assembly_project::{ClipId, Label, PodcastGraphic};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, has_seq};
use crate::{EngineError, Result, Session};

pub(crate) const CONVERT: &str = "compose3d.convertClip";

/// The motion graphic for `scene`: one composition the scene's size, rate and length holding one
/// comp-sized 3D Scene layer (the scene document is the editing engine `Scene3d` JSON). Returns the
/// graphic and the layer id.
fn graphic_of(scene: &assembly_project::Scene3d, name: &str) -> Result<(PodcastGraphic, u64)> {
    let err = |e: ec::EngineError| bad(CONVERT, e.to_string());
    let mut work = ec::Session::new();
    let fps = scene.rate.num as f64 / scene.rate.den.max(1) as f64;
    let duration = scene.duration();
    let made = work
        .execute("comp.new", json!({"name": name, "width": scene.width, "height": scene.height, "frameRate": fps, "duration": duration.seconds()}))
        .map_err(err)?;
    let comp = made["comp"].as_u64().ok_or_else(|| bad(CONVERT, "composition creation failed"))?;
    // Exact rate and length (comp.new takes them as floats); before the layer, which spans the comp.
    let c = std::sync::Arc::make_mut(&mut work.project).comp_mut(ec::project::ItemId(comp)).ok_or_else(|| bad(CONVERT, "missing composition"))?;
    c.frame_rate = ec::time::FrameRate { num: scene.rate.num, den: scene.rate.den };
    c.duration = ec::time::Tick(duration.0);
    let doc = serde_json::to_value(scene).map_err(|e| EngineError::Other(e.to_string()))?;
    let made = work.execute("layer.newScene3d", json!({"scene": doc, "name": name, "comp": comp})).map_err(err)?;
    let layer = made["layer"].as_u64().ok_or_else(|| bad(CONVERT, "no 3D Scene layer made"))?;
    let mut graphic = PodcastGraphic { project: "".into(), comp, title: 0, subtitle: 0 };
    crate::podcast_graphics::save(&mut graphic, &work)?;
    Ok((graphic, layer))
}

fn convert(s: &mut Session, p: &Value) -> Result<Value> {
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    // Strict: a `clip` that is present must be a clip id (no fallback to the selection).
    let clip = match p.get("clip") {
        None => s.state.selection.first().copied().ok_or_else(|| bad(CONVERT, "select a 3D scene clip"))?,
        Some(v) => ClipId(v.as_u64().ok_or_else(|| bad(CONVERT, format!("clip must be a clip id, got {v}")))?),
    };
    let (_, it) = seq.find_item(clip).ok_or_else(|| bad(CONVERT, format!("clip {} is not in the active sequence", clip.0)))?;
    let scene = crate::scene3d::scene_of(&s.project, it.item).ok_or_else(|| bad(CONVERT, format!("clip {} is not a 3D scene clip", clip.0)))?.clone();
    let name = it.name.clone();
    let (graphic, layer) = graphic_of(&scene, &name)?;
    let kind = crate::podcast_graphics::convert::native_kind((scene.width, scene.height), scene.rate, scene.duration());
    // ponytail: the scene item stays in the bin (other clips may use it); Remove Unused clears it.
    let item = s.edit("Convert to Composition", move |pr, st| {
        // Its own bin name, so it doesn't look like a second copy of the scene item.
        let item = pr.add_item(&format!("{name} Comp"), Label::Rose, kind, None);
        pr.podcast_graphics.insert(item, graphic);
        let (_, ti) = pr.sequence_mut(seq_id).and_then(|q| q.find_item_mut(clip)).ok_or_else(|| bad(CONVERT, "no such clip"))?;
        ti.item = item;
        st.selection = vec![clip];
        Ok(item)
    })?;
    Ok(json!({"item": item.0, "clip": clip.0, "layer": layer}))
}

/// Enabled when the active sequence holds a 3D scene clip (the one to convert is picked at run).
fn has_scene_clip(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    let seq = s.active_sequence().ok_or("no sequence is open")?;
    let any = seq.video_tracks.iter().flat_map(|t| &t.items).any(|it| crate::scene3d::scene_of(&s.project, it.item).is_some());
    if any { Ok(()) } else { Err("no 3D scene clip in this sequence".into()) }
}

pub(super) fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CONVERT,
        label: "Convert to Composition",
        menu: &["Clip"],
        shortcut: None,
        params: "{clip? 3D scene clip (default selected)} replaces the 3D clip with a motion graphic composition holding one 3D Scene layer (same scene, timing and position); returns item, clip, layer",
        enabled: has_scene_clip,
        run: convert,
        journal: true,
    }]
}

#[cfg(test)]
mod tests {
    use super::*;
    use assembly_project::{ItemId, ItemKind, Scene3d};
    use assembly_time::FrameRate;

    /// A 3D clip on a 30 fps sequence, trimmed and moved so the timing is not the default.
    fn scene_clip() -> (Session, ClipId, ItemId) {
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"name": "Seq", "fps": 30.0})).unwrap();
        let r = s.execute("scene3d.add", json!({"place": true, "frames": 90, "name": "Logo"})).unwrap();
        let clip = ClipId(r["clip"].as_u64().unwrap());
        s.execute("timeline.trim", json!({"clip": clip.0, "edge": "in", "mode": "regular", "deltaFrames": 12})).unwrap();
        s.execute("timeline.move", json!({"moves": [{"clip": clip.0, "track": "V1", "time": FrameRate::FPS_30.tick_of(40).0}]})).unwrap();
        (s, clip, ItemId(r["item"].as_u64().unwrap()))
    }

    fn scene(s: &Session, item: ItemId) -> Scene3d {
        crate::scene3d::scene_of(&s.project, item).unwrap().clone()
    }

    /// The clip keeps every timeline setting; only its item changes, to a graphic whose one comp is
    /// the scene's frame holding the scene unchanged. One undo restores the 3D clip.
    #[test]
    fn convert_swaps_the_clip_for_a_comp_with_one_scene_layer() {
        let (mut s, clip, scene_item) = scene_clip();
        let before = (*s.project).clone();
        let old = s.active_sequence().unwrap().find_item(clip).unwrap().1.clone();
        let r = s.execute(CONVERT, json!({"clip": clip.0})).unwrap();
        let item = ItemId(r["item"].as_u64().unwrap());
        let new = s.active_sequence().unwrap().find_item(clip).unwrap().1.clone();
        assert_eq!(new.item, item);
        assert_eq!(s.project.item(item).unwrap().name, format!("{} Comp", s.project.item(scene_item).unwrap().name), "bin names differ");
        assert_eq!(assembly_project::TrackItem { item: old.item, ..new.clone() }, old, "only the item changes");
        s.active_sequence().unwrap().check().unwrap();
        // The graphic item is a transparent generator the scene's size and length.
        let sc = scene(&s, scene_item);
        match &s.project.item(item).unwrap().kind {
            ItemKind::Media(m) => {
                assert_eq!(m.info.video.as_ref().map(|v| (v.width, v.height)), Some((sc.width, sc.height)));
                assert_eq!(m.info.duration, sc.duration());
            }
            k => panic!("not a graphic item: {k:?}"),
        }
        let g = s.project.podcast_graphics.get(&item).unwrap().clone();
        let ecp = crate::podcast_composition::decode(&g.project, g.comp).unwrap();
        let c = ecp.comp(ec::project::ItemId(g.comp)).unwrap();
        assert_eq!((c.width, c.height, c.frame_rate.num, c.frame_rate.den, c.duration.0), (sc.width, sc.height, 30, 1, sc.duration().0));
        assert_eq!(c.layers.len(), 1);
        let l = &c.layers[0];
        assert_eq!(l.id.0, r["layer"].as_u64().unwrap());
        assert_eq!((l.start_time.0, l.in_point.0, l.out_point.0), (0, 0, sc.duration().0), "layer time = scene time, whole length");
        match &l.source {
            ec::project::LayerSource::Scene3d(sl) => {
                assert_eq!(serde_json::from_value::<Scene3d>((*sl.scene).clone()).unwrap(), sc, "the scene moves unchanged");
                assert!(!sl.use_comp_camera);
            }
            other => panic!("not a 3D Scene layer: {other:?}"),
        }
        // One undo step back to the 3D clip; redo converts again.
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(*s.project, before);
        s.execute("edit.redo", json!({})).unwrap();
        assert_eq!(s.active_sequence().unwrap().find_item(clip).unwrap().1.item, item);
    }

    #[test]
    fn convert_refuses_what_is_not_a_3d_clip() {
        let (mut s, clip, _) = scene_clip();
        assert!(s.execute(CONVERT, json!({"clip": 999_999})).is_err());
        // a second 3D clip keeps the command enabled, so the refusal below is the clip check
        s.execute("scene3d.add", json!({"place": true, "frames": 30})).unwrap();
        s.execute(CONVERT, json!({"clip": clip.0})).unwrap();
        let before = (*s.project).clone();
        // now a graphic, not a 3D clip
        assert!(s.execute(CONVERT, json!({"clip": clip.0})).unwrap_err().to_string().contains("not a 3D scene clip"));
        assert_eq!(*s.project, before);
        s.state.selection.clear();
        assert!(s.execute(CONVERT, json!({})).is_err());
    }

    /// Disabled without a 3D clip in the sequence; enabled with one.
    #[test]
    fn convert_is_enabled_only_with_a_3d_clip() {
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"name": "Seq", "fps": 30.0})).unwrap();
        assert!(!s.is_enabled(CONVERT));
        s.execute("scene3d.add", json!({"place": true, "frames": 30})).unwrap();
        assert!(s.is_enabled(CONVERT));
    }

    /// A present but malformed `clip` is refused, never replaced by the selected clip.
    #[test]
    fn convert_refuses_malformed_clip_params() {
        let (mut s, clip, _) = scene_clip();
        s.execute("timeline.select", json!({"clips": [clip.0]})).unwrap();
        let before = (*s.project).clone();
        for bad in [json!("abc"), json!([9]), Value::Null, json!(-1), json!(1.5)] {
            assert!(s.execute(CONVERT, json!({"clip": bad})).is_err(), "{bad}");
            assert_eq!(*s.project, before, "{bad}");
        }
    }

    /// The selected clip is the default; the converted graphic saves and reopens.
    #[test]
    fn convert_takes_the_selection_and_round_trips_through_a_project_file() {
        let (mut s, clip, _) = scene_clip();
        s.execute("timeline.select", json!({"clips": [clip.0]})).unwrap();
        let r = s.execute(CONVERT, json!({})).unwrap();
        assert_eq!(r["clip"], clip.0);
        let bytes = assembly_format::encode(&s.project, false).unwrap();
        let back = assembly_format::decode(&bytes).unwrap();
        assert!(!back.migrated());
        assert_eq!(back.project, *s.project);
    }

    /// Pixel check against the real helper: the full-resolution program frame is byte-identical
    /// before and after converting (3 frames of a moving example scene). Needs `APPA_SCENE_HELPER`
    /// (skips without); writes `shorthand-{before,after}-N.png` to `$APPA_STILLS_DIR` when set.
    /// Full resolution only: at a draft scale the clip decimates a full-size frame while the
    /// layer asks the helper for the small size, so antialiased edges differ slightly.
    #[test]
    #[ignore = "needs the render-bridge lane (3D Scene layers draw empty until it lands) and a real helper"]
    fn converted_clip_renders_the_same_picture() {
        if std::env::var_os("APPA_SCENE_HELPER").is_none() {
            return;
        }
        let (mut s, clip, _) = scene_clip();
        let start = s.active_sequence().unwrap().find_item(clip).unwrap().1.start;
        let frames = |s: &mut Session| -> Vec<Vec<u8>> {
            [0, 20, 45]
                .iter()
                .map(|f| {
                    s.set_playhead(start + FrameRate::FPS_30.tick_of(*f));
                    s.render_program(1.0).unwrap().over_black_rgba8()
                })
                .collect()
        };
        let before = frames(&mut s);
        assert!(before.iter().any(|f| f.chunks(4).any(|p| p[..3] != [0, 0, 0])), "the scene draws something");
        s.execute(CONVERT, json!({"clip": clip.0})).unwrap();
        let after = frames(&mut s);
        if let Some(dir) = std::env::var_os("APPA_STILLS_DIR") {
            let (w, h) = (s.active_sequence().unwrap().settings.width, s.active_sequence().unwrap().settings.height);
            for (i, (b, a)) in before.iter().zip(&after).enumerate() {
                for (tag, px) in [("before", b), ("after", a)] {
                    let png = assembly_export::encode_png(px.clone(), w, h).unwrap();
                    std::fs::write(std::path::Path::new(&dir).join(format!("shorthand-{tag}-{i}.png")), png).unwrap();
                }
            }
        }
        assert!(before == after, "the converted clip draws a different picture");
    }

    /// A real v19 project (the keyboard short, five file-based 3D clips, Step 1 scenes) opens
    /// unchanged: same scenes and clips after the v19 → v21 upgrade, and every clip converts.
    #[test]
    fn keyboard_short_v19_opens_unchanged_and_converts() {
        let raw = include_bytes!("../../tests/fixtures/keyboard-short-v19.assembly");
        let v: Value = serde_json::from_slice(raw).unwrap();
        assert_eq!(v["schema_version"], 19);
        let mut s = Session::default();
        crate::commands::open_project_bytes(&mut s, "keyboard-short.assembly", raw).unwrap();
        let p = s.project.clone();
        let scenes: Vec<(ItemId, Scene3d)> = p
            .items
            .iter()
            .filter_map(|(id, it)| match &it.kind {
                ItemKind::Scene3d(sc) => Some((*id, (**sc).clone())),
                _ => None,
            })
            .collect();
        assert_eq!(scenes.len(), 5);
        for (id, sc) in &scenes {
            // v1 → v2 is the only scene change (format v20); everything else is the file's.
            let mut want = v["project"]["items"][id.0.to_string()]["kind"]["Scene3d"].clone();
            assembly_project::migrate_scene3d_v1_to_v2(&mut want);
            assert_eq!(serde_json::to_value(sc).unwrap(), want, "scene {} changed on open", id.0);
            assert_eq!((sc.width, sc.height, sc.rate), (1080, 1920, FrameRate::FPS_30));
        }
        let seq = s.active_sequence().unwrap().clone();
        seq.check().unwrap();
        let clips: Vec<ClipId> =
            seq.video_tracks.iter().flat_map(|t| &t.items).filter(|it| scenes.iter().any(|(id, _)| *id == it.item)).map(|it| it.id).collect();
        assert_eq!(clips.len(), 5, "five 3D clips on the timeline");
        for c in clips {
            s.execute(CONVERT, json!({"clip": c.0})).unwrap();
        }
        s.active_sequence().unwrap().check().unwrap();
        assert!(s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).all(|it| crate::scene3d::scene_of(&s.project, it.item).is_none()));
    }
}

use super::*;
use crate::media_test_util::{make_movie, tmp_dir};
use assembly_project::ParamValue;
use assembly_time::FrameRate;

const B: FaceBox = FaceBox { x: 0.6, y: 0.2, w: 0.1, h: 0.2 };

#[test]
fn framing_centres_the_face_with_headroom_and_never_shows_an_edge() {
    let none = Reserve::default();
    // Same shape, zoom 2: the face (centre x 0.65 of 64, top 0.2 of 36) lands centred with its top at 10% height.
    let (scale, [x, y]) = framing(B, (64.0, 36.0), (64.0, 36.0), 1.0, 0.1, 2.0, none, 0.0, &[], false);
    assert_eq!(scale, 200.0);
    assert!((x + 2.0 * (0.65 * 64.0 - 32.0) - 32.0).abs() < 1e-9 && (y - (3.6 - 2.0 * (7.2 - 18.0))).abs() < 1e-9, "{x} {y}");
    // Zoom 1 on the same shape: panning to centre would show the right edge, so it zooms just enough,
    // 32 / (64 - 41.6) = 1.4286, and the face centre lands on the frame centre.
    let (scale, [x, _]) = framing(B, (64.0, 36.0), (64.0, 36.0), 1.0, 0.1, 1.0, none, 0.0, &[], false);
    let k = 32.0 / 22.4;
    assert!((scale - 100.0 * k).abs() < 1e-9 && (x + k * (41.6 - 32.0) - 32.0).abs() < 1e-9, "{scale} {x}");
    // Vertical 9:16 from 16:9, face at the far right: centring needs more than the cap, so it stops there with the
    // source's right edge on the frame's right edge.
    let (scale, [x, y]) = framing(FaceBox { x: 0.9, ..B }, (1920.0, 1080.0), (1080.0, 1920.0), 1.0, 0.1, 1.0, none, 0.0, &[], false);
    let k = 1920.0 / 1080.0 * MAX_RESERVE_ZOOM;
    assert!((scale - 100.0 * k).abs() < 1e-9 && (y - (192.0 - k * (216.0 - 540.0))).abs() < 1e-9, "{scale} {y}");
    assert!((x - (1080.0 - k * 960.0)).abs() < 1e-9, "right edge of the picture stays on the frame's right edge: {x}");
    // Scale to frame on: the Motion value is relative to the fitted size.
    assert_eq!(framing(FaceBox { x: 0.45, ..B }, (128.0, 72.0), (64.0, 36.0), 0.5, 0.1, 1.0, none, 0.0, &[], false).0, 100.0);
}

/// Where the face centre lands across the frame for a framing result.
fn face_centre(bx: FaceBox, src: (f64, f64), (scale, [x, _]): (f64, [f64; 2])) -> f64 {
    x + scale / 100.0 * ((bx.x + bx.w / 2.0) * src.0 - src.0 / 2.0)
}

#[test]
fn solo_faces_are_centred_in_the_visible_area() {
    let hd = (1920.0, 1080.0);
    let sidebar = Reserve { right: 480.0, ..Reserve::default() };
    let medium = face_share("medium").unwrap();
    // ep12 Bob (median face box): with the 480 px sidebar his face centre lands on (1920 - 480) / 2 = 720 by panning
    // alone, at 100 % (head and shoulders: his webcam is already that close).
    let bob = FaceBox { x: 0.45, y: 0.189, w: 0.197, h: 0.475 };
    let f = framing(bob, hd, hd, 1.0, 0.14, 1.0, sidebar, medium, &[], false);
    assert_eq!(f.0, 100.0);
    assert!((face_centre(bob, hd, f) - 720.0).abs() < 2.0, "{f:?}");
    // No sidebar: centring at 960 would show the picture's right edge, so it zooms just enough (960 / 866.9).
    let f = framing(bob, hd, hd, 1.0, 0.14, 1.0, Reserve::default(), medium, &[], false);
    assert!((f.0 - 100.0 * 960.0 / (1920.0 - 0.5485 * 1920.0)).abs() < 1e-6, "{f:?}");
    assert!((face_centre(bob, hd, f) - 960.0).abs() < 2.0, "{f:?}");
    // A face far right: centring needs more than the cap, so it stops at the cap with no picture edge in the visible
    // area.
    let far = FaceBox { x: 0.8, y: 0.2, w: 0.1, h: 0.2 };
    let (scale, [x, _]) = framing(far, hd, hd, 1.0, 0.08, 1.0, sidebar, 0.0, &[], false);
    assert_eq!(scale, 100.0 * MAX_RESERVE_ZOOM);
    assert!(x + 1.5 * 960.0 >= 1440.0 - 1e-9 && x - 1.5 * 960.0 <= 0.0, "{x}");
    // The same face on a keyed camera pans freely (the background fills the frame): centred, no zoom.
    let f = framing(far, hd, hd, 1.0, 0.08, 1.0, sidebar, 0.0, &[], true);
    assert_eq!(f.0, 100.0);
    assert!((face_centre(far, hd, f) - 720.0).abs() < 1e-6, "{f:?}");
    assert_eq!(Reserve::from_json(&json!({"right_px": 480})), Some(sidebar));
    assert_eq!(Reserve::from_json(&json!({"right_px": -5, "left_px": "x"})), Some(Reserve::default()));
}

#[test]
fn framing_tightness_sets_the_face_size_and_keeps_it_clear_of_the_caption_box() {
    let hd = (1920.0, 1080.0);
    // A face 324 px tall (30 % of the height) in a wide shot.
    let face = FaceBox { x: 0.45, y: 0.1, w: 0.1, h: 0.3 };
    let scale = |t: &str, clear: &[Rect]| framing(face, hd, hd, 1.0, 0.08, 1.0, Reserve::default(), face_share(t).unwrap(), clear, false);
    assert_eq!(scale("wide", &[]).0, 100.0, "already 30 %");
    assert!((scale("medium", &[]).0 - 100.0 * 0.4 / 0.3).abs() < 1e-9, "40 % of the height");
    assert_eq!(scale("tight", &[]).0, 100.0 * MAX_RESERVE_ZOOM, "50 % is past the cap");
    assert_eq!(face_share("huge"), None);
    // A caption box from y 500 down: medium puts the chin at 518; the framing steps back until it clears.
    let caption = [480.0, 500.0, 960.0, 400.0];
    let (s, [_, y]) = scale("medium", &[caption]);
    let k = s / 100.0;
    let chin = y + k * (0.4 * 1080.0 - 540.0);
    assert!((100.0..100.0 * 0.4 / 0.3).contains(&s) && chin <= 500.0, "{s} {chin}");
    // Never smaller than the fill: a box it cannot clear keeps the full framing.
    assert!((scale("medium", &[[0.0, 0.0, 1920.0, 1080.0]]).0 - 100.0 * 0.4 / 0.3).abs() < 1e-9);
}

#[test]
fn composed_two_up_sizes_faces_like_the_solo_shots() {
    let hd = (1920.0, 1080.0);
    let sidebar = Reserve { right: 480.0, ..Reserve::default() };
    let medium = face_share("medium").unwrap();
    // Host face 432 px tall (40 %), guest 324 px (30 %) and a little lower.
    let (host_box, guest_box) = (FaceBox { x: 0.45, y: 0.2, w: 0.1, h: 0.4 }, FaceBox { x: 0.45, y: 0.25, w: 0.1, h: 0.3 });
    let [l, r] = compose_two_up([(host_box, hd, 1.0), (guest_box, hd, 1.0)], hd, 0.08, 1.0, sidebar, medium);
    // Visible width 1440 splits at 720: host centred at 360, guest at 1080; both faces 40 % of the height.
    assert_eq!((l.scale, l.position[0]), (100.0, 360.0));
    assert_eq!((r.scale, r.position[0]), (133.333, 1080.0));
    assert_eq!(l.crop, [31.25, 0.0, 31.25, 0.0], "picture -600..1320 cropped to 0..720");
    // Each person's face is the same height in their solo shot and their half (within 5 %).
    for (bx, half) in [(host_box, &l), (guest_box, &r)] {
        let solo = framing(bx, hd, hd, 1.0, 0.08, 1.0, sidebar, medium, &[], false).0;
        assert!((half.scale / solo - 1.0).abs() < 0.05, "solo {solo} vs half {}", half.scale);
    }
    // No size rule: both just fill.
    let [_, r] = compose_two_up([(host_box, hd, 1.0), (guest_box, hd, 1.0)], hd, 0.08, 1.0, sidebar, 0.0);
    assert_eq!(r.scale, 100.0);
    // A face that would need more than the size to centre in its half is cropped, never enlarged.
    let side = FaceBox { x: 0.85, ..host_box };
    let [l, _] = compose_two_up([(side, hd, 1.0), (host_box, hd, 1.0)], hd, 0.08, 1.0, sidebar, medium);
    assert_eq!((l.scale, l.position[0]), (100.0, -240.0), "right edge of the picture on the split");
    // No reserve: split at 960, halves centred at 480 and 1440.
    let [l, r] = compose_two_up([(host_box, hd, 1.0), (host_box, hd, 1.0)], hd, 0.08, 1.0, Reserve::default(), medium);
    assert_eq!((l.position[0], r.position[0]), (480.0, 1440.0));
}

#[test]
fn gentle_auto_correct_caps_exposure_protects_highlights_and_skips_good_footage() {
    // ep12 Robert webcam (dark bookshelf): median 0.051, brightest 0.5 % at 0.50. The old auto pushed +2 stops and
    // crushed whites to -100; gentle takes half the way, capped at half a stop.
    assert_eq!(gentle_tone(0.0006, 0.0513, 0.50, 0.5, 0.5), Some((0.5, 25.0, -4.0)));
    // Highlights near clipping: no brightening at all, however dark the median.
    let (ev, ..) = gentle_tone(0.001, 0.03, 0.95, 0.5, 0.5).unwrap();
    assert_eq!(ev, 0.0);
    // Overexposed: brought down, at most the cap.
    let (ev, ..) = gentle_tone(0.05, 0.9, 1.0, 1.0, 0.5).unwrap();
    assert_eq!(ev, -0.5);
    // Already in range (median near mid grey, whites 0.8..0.98 encoded, blacks down): left as recorded.
    assert_eq!(gentle_tone(0.002, 0.16, 0.75, 0.5, 0.5), None);
    // Strength 0 changes nothing.
    assert_eq!(gentle_tone(0.0006, 0.0513, 0.50, 0.0, 0.5), Some((0.0, 0.0, 0.0)));
}

#[test]
fn two_shots_frame_the_pair_and_singles_the_main_face() {
    let f = |track: &str, start, end, x| Face { track: track.into(), start, end, bx: FaceBox { x, ..B } };
    let pair = [f("a", 0.0, 10.0, 0.1), f("b", 0.0, 8.0, 0.7), f("c", 0.0, 1.0, 0.4)];
    assert_eq!(subjects(&pair, 0.0, 10.0), ["a", "b"]);
    let both = box_in(&pair, &subjects(&pair, 0.0, 10.0), 0.0, 10.0).unwrap();
    assert!((both.x - 0.1).abs() < 1e-9 && (both.w - 0.7).abs() < 1e-9, "{both:?}");
    let single = [f("a", 0.0, 3.0, 0.1), f("b", 3.0, 10.0, 0.7)];
    assert_eq!(subjects(&single, 0.0, 10.0), ["b"]);
    assert!(subjects(&single, 20.0, 30.0).is_empty());
}

#[test]
fn punch_ins_respect_the_per_minute_limit_and_gaps() {
    let p = |start: f64| Punch { start, end: start + 1.0, reason: "energy peak".into() };
    let kept = limit_punches(vec![p(50.0), p(1.0), p(1.5), p(5.0), p(20.0), p(62.0), p(70.0)], 2, 2.0);
    let starts: Vec<f64> = kept.iter().map(|p| p.start).collect();
    // 1.5 overlaps, 20 and 50 would be the third within 60 s of 1, 62 is 61 s after 1, 70 is 65 s after 5.
    assert_eq!(starts, [1.0, 5.0, 62.0, 70.0]);
    assert!(limit_punches(vec![p(1.0)], 0, 0.0).is_empty(), "0 per minute = none");
}

/// A saved 64x36 project with one 4 s camera clip "cam" on V1 (split at 2 s when `split`), and an analysis folder.
fn fixture(name: &str, split: bool) -> (Session, PathBuf, Value) {
    let dir = tmp_dir(name);
    let movie = dir.join("cam.mov");
    make_movie(&movie, assembly_media::DemoScene::CityNight, 64, 36, 96);
    let mut s = Session::default();
    let item = s.execute("file.import", json!({"paths": [movie.to_string_lossy()]})).unwrap()["items"][0].as_u64().unwrap();
    s.execute("file.newSequence", json!({"name": "S", "fps": 24.0, "width": 64, "height": 36})).unwrap();
    s.execute("timeline.place", json!({"item": item, "track": "V1", "time": 0, "audio": false})).unwrap();
    if split {
        s.execute("timeline.razor", json!({"time": FrameRate::FPS_24.tick_of(48).0})).unwrap();
    }
    s.path = Some(dir.join("p.assembly").to_string_lossy().into_owned());
    let binding = json!({"project_path": s.path, "sequence": s.state.active_sequence.unwrap().0});
    (s, dir, binding)
}
fn v1(s: &Session) -> Vec<TrackItem> {
    s.active_sequence().unwrap().video_tracks[0].items.clone()
}
fn write_tags(dir: &Path, plugin: &str, lines: &[Value]) {
    let d = dir.join("tags").join(plugin);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("cam.jsonl"), lines.iter().map(Value::to_string).collect::<Vec<_>>().join("\n")).unwrap();
}
fn motion(s: &Session, clip: ClipId, param: &str) -> assembly_project::Param {
    s.active_sequence().unwrap().find_item(clip).unwrap().1.effect("motion").unwrap().param(param).unwrap().clone()
}

#[test]
fn frame_shots_reads_face_tags_and_applies_framing_and_punch_ins() {
    let (mut s, dir, binding) = fixture("picture-frame", false);
    let log = json!({"analysis_dir": dir});
    // No face analysis yet: a clear message, nothing planned.
    assert!(plan_frame(&s, &binding, &log, &json!({})).unwrap_err().contains("Analyze faces"));
    write_tags(
        &dir,
        "faces",
        &[json!({"clip":"cam","start":0.0,"end":4.0,"kind":"face","label":"t1","confidence":0.9,"source":"test","box":[0.6,0.2,0.1,0.2]})],
    );
    write_tags(
        &dir,
        "energy",
        &[
            json!({"clip":"cam","start":1.0,"end":1.5,"kind":"energy_peak","label":"","confidence":0.9,"source":"test"}),
            json!({"clip":"cam","start":1.6,"end":2.0,"kind":"laughter","label":"","confidence":0.9,"source":"test"}),
        ],
    );
    let plan = plan_frame(&s, &binding, &log, &json!({"zoom": 2.0, "headroom": 0.1})).unwrap();
    assert_eq!(plan["shots"].as_array().unwrap().len(), 1, "{plan}");
    assert_eq!(plan["shots"][0]["punch_ins"], json!([]), "punch-ins are off unless the show turns them on");
    let clip = v1(&s)[0].id;
    apply(&mut s, &plan).unwrap();
    assert_eq!(motion(&s, clip, "scale").value.as_f64(), Some(200.0));
    assert!(motion(&s, clip, "scale").keyframes.is_empty(), "static framing");
    // Punch-ins on: one kept (the laughter is too close), keyframed in and out.
    let plan = plan_frame(&s, &binding, &log, &json!({"zoom": 2.0, "punch_ins": "on", "punch_in_scale": 1.5})).unwrap();
    assert_eq!(plan["shots"][0]["punch_ins"].as_array().unwrap().len(), 1, "{plan}");
    apply(&mut s, &plan).unwrap();
    let keys: Vec<f64> = motion(&s, clip, "scale").keyframes.iter().map(|k| k.value.as_f64().unwrap()).collect();
    assert_eq!(keys, [200.0, 200.0, 300.0, 300.0, 200.0], "rerun replaced the static framing");
    // Scope like the analysis step: other camera files or stretches leave this shot out.
    assert!(plan_frame(&s, &binding, &log, &json!({"clips": ["other.mov"]})).is_err());
    assert!(plan_frame(&s, &binding, &log, &json!({"ranges": [{"clip": "cam.mov", "start": 10.0, "end": 20.0}]})).is_err());
    assert!(plan_frame(&s, &binding, &log, &json!({"ranges": [{"clip": "cam.mov", "start": 1.0, "end": 2.0}]})).is_ok());
    // Exception by words needs a transcript; without one it says which reference failed instead of guessing.
    let ex = json!({"exceptions":[{"action":"skip","at":{"quote":"hello there"}}]});
    assert!(plan_frame(&s, &binding, &log, &ex).unwrap_err().contains("hello there"));
}

#[test]
fn every_shot_of_a_camera_gets_the_same_framing() {
    let (s, dir, binding) = fixture("picture-steady", true);
    let log = json!({"analysis_dir": dir});
    let tags = |second: [f64; 4]| {
        write_tags(
            &dir,
            "faces",
            &[
                json!({"clip":"cam","start":0.0,"end":2.0,"kind":"face","label":"t1","confidence":0.9,"source":"t","box":[0.5,0.2,0.1,0.2]}),
                json!({"clip":"cam","start":2.0,"end":4.0,"kind":"face","label":"t1","confidence":0.9,"source":"t","box":second}),
            ],
        )
    };
    // The face drifts a little between the two cuts: one framing for both.
    tags([0.52, 0.22, 0.1, 0.21]);
    for reframe in [false, true] {
        let plan = plan_frame(&s, &binding, &log, &json!({"zoom": 2.0, "reframe_on_move": reframe})).unwrap();
        assert_eq!(plan["shots"][0]["keys"], plan["shots"][1]["keys"], "{plan}");
    }
    // The person clearly moves: one framing unless the show asks to reframe.
    tags([0.2, 0.2, 0.1, 0.2]);
    let plan = plan_frame(&s, &binding, &log, &json!({"zoom": 2.0})).unwrap();
    assert_eq!(plan["shots"][0]["keys"], plan["shots"][1]["keys"], "{plan}");
    let plan = plan_frame(&s, &binding, &log, &json!({"zoom": 2.0, "reframe_on_move": true})).unwrap();
    assert_ne!(plan["shots"][0]["keys"], plan["shots"][1]["keys"], "{plan}");
}

#[test]
fn frame_shots_refuses_a_timeline_that_moved() {
    let (mut s, dir, binding) = fixture("picture-moved", false);
    write_tags(&dir, "faces", &[json!({"clip":"cam","start":0.0,"end":4.0,"kind":"face","label":"t1","confidence":0.9,"source":"t","box":[0.6,0.2,0.1,0.2]})]);
    let plan = plan_frame(&s, &binding, &json!({"analysis_dir": dir}), &json!({})).unwrap();
    s.execute("timeline.razor", json!({"time": FrameRate::FPS_24.tick_of(10).0})).unwrap();
    assert!(apply(&mut s, &plan).unwrap_err().contains("run it again"));
}

#[test]
fn color_auto_corrects_per_camera_matches_and_applies_the_look() {
    let (mut s, dir, binding) = fixture("picture-color", true);
    // Nothing chosen is refused; an unknown camera is named.
    assert!(plan_color(&s, &binding, &json!({"auto_correct": false})).is_err());
    assert!(plan_color(&s, &binding, &json!({"match_to": "Wide"})).unwrap_err().contains("Wide"));
    let kit = dir.join("kit.json");
    std::fs::write(&kit, json!({"look": "builtin:look-monochrome"}).to_string()).unwrap();
    let plan = plan_color(&s, &binding, &json!({"style_kit": kit, "strength": 0.5})).unwrap();
    assert_eq!(plan["cameras"].as_array().unwrap().len(), 1, "both pieces are one camera: {plan}");
    apply(&mut s, &plan).unwrap();
    let pieces = v1(&s);
    let lumetri = |i: usize| pieces[i].effects.iter().find(|e| e.effect == "color_grade").unwrap().clone();
    for i in 0..2 {
        assert!(!has_look(&pieces[i]), "the look is not copied onto the clips");
    }
    assert_eq!(lumetri(0).param("exposure").unwrap().value.as_f64(), lumetri(1).param("exposure").unwrap().value.as_f64(), "one correction per camera");
    let layer = look_track(&s, 1);
    let l = layer.effects.iter().find(|e| e.effect == "color_grade").unwrap();
    assert_eq!(l.param("look_intensity").unwrap().value.as_f64(), Some(50.0));
    assert!(has_look(&layer));
}

fn has_look(i: &TrackItem) -> bool {
    i.effects
        .iter()
        .filter(|e| e.effect == "color_grade")
        .any(|e| matches!(&e.param("look_lut").map(|p| &p.value), Some(ParamValue::Text(t)) if t == "builtin:look-monochrome"))
}
/// The one "Look" layer: on the "Look" track, which must be video track `index` (zero-based) and the only one so named.
fn look_track(s: &Session, index: usize) -> TrackItem {
    let q = s.active_sequence().unwrap();
    let named: Vec<usize> = q.video_tracks.iter().enumerate().filter(|(_, t)| t.name == LOOK).map(|(k, _)| k).collect();
    assert_eq!(named, [index], "one Look track, right above the cameras");
    let items = &q.video_tracks[index].items;
    assert_eq!(items.len(), 1, "one Look layer");
    assert_eq!((items[0].name.as_str(), items[0].start, items[0].end()), (LOOK, Tick::ZERO, q.video_tracks[..index].iter().map(|t| t.end()).max().unwrap()));
    assert!(matches!(s.project.item(items[0].item).unwrap().kind, assembly_project::ItemKind::AdjustmentLayer { .. }));
    items[0].clone()
}

#[test]
fn the_look_is_one_adjustment_layer_over_the_camera_stack_and_a_rerun_replaces_it() {
    let dir = tmp_dir("picture-look-stack");
    let mut s = Session::default();
    let items: Vec<u64> = [("host.mov", assembly_media::DemoScene::CityNight), ("guest.mov", assembly_media::DemoScene::OceanSunset)]
        .iter()
        .map(|(n, scene)| {
            let movie = dir.join(n);
            make_movie(&movie, *scene, 64, 36, 96);
            s.execute("file.import", json!({"paths": [movie.to_string_lossy()]})).unwrap()["items"][0].as_u64().unwrap()
        })
        .collect();
    s.state.project_selection = items.iter().map(|i| ItemId(*i)).collect();
    let mc = s.execute("clip.createMulticam", json!({"items":items,"method":"in","cameraNames":"clip"})).unwrap()["sequence"].as_u64().unwrap();
    s.execute("file.newSequenceFromClip", json!({"items":[mc]})).unwrap();
    // The stacked layout: A, B, AB, AB; B and the lower AB on, the rest turned off.
    s.edit_sequence("stack", |q, ctx, _| {
        q.video_tracks.truncate(1);
        let piece = q.video_tracks[0].items[0].clone();
        for (k, angle) in [(1, 1), (2, 0), (3, 1)] {
            let mut t = assembly_project::Track::new(assembly_project::TrackId(ctx.alloc()), assembly_project::TrackKind::Video, String::new());
            let mut copy = piece.clone();
            copy.id = ClipId(ctx.alloc());
            copy.multicam = Some(assembly_project::MulticamSel { enabled: true, angle });
            copy.enabled = k < 3;
            t.items.push(copy);
            q.video_tracks.push(t);
        }
        q.video_tracks[0].items[0].multicam = Some(assembly_project::MulticamSel { enabled: true, angle: 0 });
        q.video_tracks[0].items[0].enabled = false;
        Ok(())
    })
    .unwrap();
    s.path = Some(dir.join("p.assembly").to_string_lossy().into_owned());
    let binding = json!({"project_path": s.path, "sequence": s.state.active_sequence.unwrap().0});
    s.set_playhead(FrameRate::FPS_24.tick_of(24));
    let chroma = |s: &Session| {
        let img = s.render_program(1.0).unwrap();
        img.px.chunks(4).map(|p| (p[0] - p[1]).abs().max((p[1] - p[2]).abs())).fold(0.0f32, f32::max)
    };
    assert!(chroma(&s) > 0.05, "the footage has color before");
    let plan = plan_color(&s, &binding, &json!({"look": "builtin:look-monochrome"})).unwrap();
    assert_eq!(plan["cameras"].as_array().unwrap().len(), 2, "{plan}");
    for _ in 0..2 {
        apply(&mut s, &plan).unwrap();
        let q = s.active_sequence().unwrap();
        assert_eq!(q.video_tracks.len(), 5, "four camera tracks and the Look track");
        look_track(&s, 4);
        // Per-camera correction on every clip of that camera, turned off or not; never the look.
        let exposure = |angle: u32| -> Vec<Option<f64>> {
            q.video_tracks[..4]
                .iter()
                .flat_map(|t| &t.items)
                .filter(|i| i.multicam.map(|m| m.angle) == Some(angle))
                .map(|i| {
                    assert!(!has_look(i), "the look is not copied onto the clips");
                    i.effects.iter().find(|e| e.effect == "color_grade").unwrap().param("exposure").unwrap().value.as_f64()
                })
                .collect()
        };
        for angle in [0, 1] {
            let e = exposure(angle);
            assert_eq!(e.len(), 2);
            assert_eq!(e[0], e[1], "one correction per camera");
        }
    }
    // The program shows the look: a full-strength monochrome look drains the color.
    assert!(chroma(&s) < 0.03, "the look renders over the cameras: {}", chroma(&s));
}

#[test]
fn stabilize_adds_the_stabilizer_with_its_settings() {
    let (mut s, dir, binding) = fixture("picture-stabilize", true);
    let pieces = v1(&s);
    assert!(plan_stabilize(&s, &binding, None, &json!({})).unwrap_err().contains("footage log"));
    // Handheld analysis on the second half only.
    write_tags(&dir, "motion", &[json!({"clip":"cam","start":2.5,"end":3.0,"kind":"handheld","label":"","confidence":0.9,"source":"t"})]);
    let plan = plan_stabilize(&s, &binding, Some(&json!({"analysis_dir": dir})), &json!({"smoothness": 20.0, "method": "perspective"})).unwrap();
    assert_eq!(plan["clips"][0]["clip"], pieces[1].id.0, "{plan}");
    assert_eq!(plan["clips"].as_array().unwrap().len(), 1);
    apply(&mut s, &plan).unwrap();
    let it = &v1(&s)[1];
    let e = it.effects.iter().find(|e| e.effect == "stabilizer").unwrap();
    assert_eq!(e.param("smoothness").unwrap().value.as_f64(), Some(20.0));
    assert!(matches!(e.param("method").unwrap().value, ParamValue::Choice(2)));
    assert!(v1(&s)[0].effects.iter().all(|e| e.effect != "stabilizer"));
}

/// A stub helper standing in for the model: copies the frames through, or fails like a broken install.
fn stub(dir: &Path, ok: bool) -> CutoutEnvironment {
    let helper = dir.join("stub.sh");
    let body = if ok {
        "while [ $# -gt 0 ]; do case $1 in --input) i=$2;; --output) o=$2;; esac; shift 2; done; mkdir -p \"$o\" && cp \"$i\"/*.png \"$o\"/"
    } else {
        "echo '{\"status\":\"error\",\"message\":\"The cutout Python is missing onnxruntime\"}' >&2; exit 1"
    };
    std::fs::write(&helper, body).unwrap();
    CutoutEnvironment { python: "/bin/sh".into(), helper, model: dir.join("model.onnx") }
}

#[test]
fn cutout_prepares_cached_frames_and_places_them_above_the_shot() {
    let (mut s, dir, binding) = fixture("picture-cutout", false);
    let clip = v1(&s)[0].id.0;
    let root = dir.join("p.assembly.cutouts");
    let settings = json!({"clips": [clip], "end_seconds": 0.5, "background": "remove"});
    let cancel = AtomicBool::new(false);
    let broken = prepare_cutout(&s, &binding, &settings, &root, &stub(&dir, false), &cancel).unwrap_err();
    assert!(broken.contains("missing onnxruntime"), "{broken}");
    let plan = prepare_cutout(&s, &binding, &settings, &root, &stub(&dir, true), &cancel).unwrap();
    assert_eq!(plan["pieces"][0]["frames"], 12, "{plan}");
    // Cached: a failing helper is never called again for the same frames.
    assert_eq!(prepare_cutout(&s, &binding, &settings, &root, &stub(&dir, false), &cancel).unwrap(), plan);
    // Nothing selected, as in the app after a run: the cutout still lands.
    s.state.project_selection.clear();
    s.state.selection.clear();
    apply(&mut s, &plan).unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.video_tracks[1].items.len(), 1, "on the first free track above the shot");
    let layer = &q.video_tracks[1].items[0];
    assert_eq!((layer.start, layer.duration), (Tick::ZERO, FrameRate::FPS_24.tick_of(12)));
    let original = &q.video_tracks[0].items[0];
    assert!(!original.enabled, "background removed by turning the shot off, never deleting it");
    // Only for the cutout's time: the rest of the 4 s shot is cut off at 0.5 s and still plays.
    assert_eq!(original.duration, FrameRate::FPS_24.tick_of(12));
    let rest = &q.video_tracks[0].items[1];
    assert!(rest.enabled && rest.start == FrameRate::FPS_24.tick_of(12) && rest.end() == FrameRate::FPS_24.tick_of(96), "{rest:?}");
    // A rerun leaves the shot off (clip.enable toggles).
    let plan = prepare_cutout(&s, &binding, &json!({"clips": [clip], "end_seconds": 0.5, "background": "remove"}), &root, &stub(&dir, true), &cancel).unwrap();
    apply(&mut s, &plan).unwrap();
    assert!(!s.active_sequence().unwrap().video_tracks[0].items[0].enabled);
    // Too long or no clips: refused before any work.
    assert!(prepare_cutout(&s, &binding, &json!({"clips": []}), &root, &stub(&dir, true), &cancel).is_err());
}

/// A replaced background covers the shot while the cutout is up: the shot is neither turned off nor cut, so the rest
/// of it plays as before.
#[test]
fn a_replaced_background_leaves_the_shot_playing() {
    let (mut s, dir, binding) = fixture("picture-cutout-replace", false);
    let clip = v1(&s)[0].id.0;
    let still = dir.join("still.png");
    image::RgbaImage::from_pixel(16, 9, image::Rgba([0, 120, 255, 255])).save(&still).unwrap();
    let bg = s.execute("file.import", json!({"paths": [still.to_string_lossy()]})).unwrap()["items"][0].as_u64().unwrap();
    let root = dir.join("p.assembly.cutouts");
    let settings = json!({"clips": [clip], "start_seconds": 1.0, "end_seconds": 1.5, "background": "replace", "background_item": bg});
    let plan = prepare_cutout(&s, &binding, &settings, &root, &stub(&dir, true), &AtomicBool::new(false)).unwrap();
    apply(&mut s, &plan).unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.video_tracks[0].items.len(), 1, "the shot is not cut");
    assert!(q.video_tracks[0].items[0].enabled, "the shot keeps playing outside the cutout");
    assert_eq!(q.video_tracks[1].items[0].item.0, bg, "the replacement sits over the shot");
}

/// At the words: the cutout covers the shot playing while they are said, from the first word to the end of the
/// `until` words (a workflow that builds the sequence cannot know its clip ids beforehand).
#[test]
fn cutout_at_the_words_finds_the_shot_and_its_range() {
    let (s0, dir, binding) = fixture("picture-cutout-words", true);
    let mut s = s0;
    let clip = v1(&s)[1].id.0;
    let item = v1(&s)[0].item;
    let mut tr = assembly_project::Transcript::default();
    for (w, a, b) in [("Robert", 2.25, 2.5), ("over", 2.5, 2.75), ("the", 2.75, 3.0), ("strait", 3.0, 3.5)] {
        tr.words.push(assembly_project::transcript::Word::new(w, Tick::from_seconds_f64(a), Tick::from_seconds_f64(b)));
    }
    s.edit("Words", |p, st| {
        p.transcripts.insert(item, std::sync::Arc::new(tr));
        let q = p.sequence_mut(st.active_sequence.unwrap()).unwrap();
        let mut sound = q.video_tracks[0].items[0].clone();
        sound.id = ClipId(p.alloc_id());
        sound.duration = FrameRate::FPS_24.tick_of(96);
        sound.effects = assembly_project::effect::intrinsic_audio();
        p.sequence_mut(st.active_sequence.unwrap()).unwrap().audio_tracks[0].items.push(sound);
        Ok(())
    })
    .unwrap();
    let root = dir.join("p.assembly.cutouts");
    let cancel = AtomicBool::new(false);
    let settings = json!({"when": {"quote": "Robert over"}, "until": {"quote": "the strait"}, "background": "remove"});
    let plan = prepare_cutout(&s, &binding, &settings, &root, &stub(&dir, true), &cancel).unwrap();
    let pieces = plan["pieces"].as_array().unwrap();
    assert_eq!(pieces.len(), 1, "{plan}");
    assert_eq!(pieces[0]["clip"], clip, "the second shot plays from 2 s");
    // 2.25 s to 3.5 s at 24 fps, plus the two frames of handle a word reference keeps on each side.
    assert_eq!(pieces[0]["frames"], 34, "{plan}");
    let bad = json!({"when": {"quote": "the strait"}, "until": {"quote": "Robert over"}});
    assert!(prepare_cutout(&s, &binding, &bad, &root, &stub(&dir, true), &cancel).unwrap_err().contains("ends before"));
    assert!(prepare_cutout(&s, &binding, &json!({"when": {"quote": "never said"}}), &root, &stub(&dir, true), &cancel).is_err());
}

#[test]
fn a_new_two_up_track_is_named_for_its_role() {
    let (mut s, _dir, _) = fixture("picture-two-up-track", false);
    let cam = v1(&s)[0].clone();
    s.execute("timeline.place", json!({"item": cam.item.0, "track": "V2", "time": 0, "audio": false})).unwrap();
    let two_ups = [json!({"upper": null, "piece": {"clip": cam.id.0, "start": cam.start.0, "duration": cam.duration.0}})];
    assert_eq!(guest_track(&mut s, &two_ups).unwrap(), Some(2));
    let q = s.active_sequence().unwrap();
    assert_eq!((q.video_tracks[1].name.as_str(), q.video_tracks[1].items.len()), ("Two-up", 0), "inserted above the camera, under V2's clip");
}

#[test]
fn key_out_screen_keys_one_camera_and_lays_the_background_under_it() {
    let (mut s, _dir, binding) = fixture("picture-key", true);
    assert!(plan_key(&s, &binding, None, &json!({})).unwrap_err().contains("camera"));
    assert!(plan_key(&s, &binding, None, &json!({"camera": "Wide"})).unwrap_err().contains("Wide"));
    assert!(plan_key(&s, &binding, None, &json!({"camera": "cam", "key_color": "green"})).is_err());
    assert!(plan_key(&s, &binding, None, &json!({"camera": "cam", "background": {"type": "gradient", "colors": ["#0A1722"]}})).is_err());
    // No background: keyed, nothing added under it.
    let plan = plan_key(&s, &binding, None, &json!({"camera": "cam.mov", "background": {"type": "none"}, "spill": 60.0})).unwrap();
    assert_eq!(plan["clips"].as_array().unwrap().len(), 2, "both pieces of the camera: {plan}");
    apply(&mut s, &plan).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks.iter().filter(|t| !t.items.is_empty()).count(), 1);
    for it in v1(&s) {
        let key = it.effects.iter().find(|e| e.effect == "chroma_key").unwrap();
        assert_eq!(key.param("spill").unwrap().value.as_f64(), Some(60.0));
        assert_eq!(key.param("soften").unwrap().value.as_f64(), Some(12.5));
        assert!(matches!(key.param("key_color").unwrap().value, ParamValue::Color(c) if c[1] > c[0] && c[1] > c[2]));
    }
    // Gradient: a bottom track with one background clip under the whole sequence; a rerun replaces it, never stacks.
    let settings = json!({"camera": "cam", "background": {"type": "gradient", "colors": ["#0A1722", "#A3E5B5"], "angle": 0}});
    let tracks = s.active_sequence().unwrap().video_tracks.len();
    for _ in 0..2 {
        let plan = plan_key(&s, &binding, None, &settings).unwrap();
        apply(&mut s, &plan).unwrap();
    }
    let q = s.active_sequence().unwrap();
    assert_eq!(q.video_tracks.len(), tracks + 1, "one background track");
    assert_eq!(q.video_tracks[0].name, "Background");
    let bg = &q.video_tracks[0].items;
    assert_eq!(bg.len(), 1);
    assert_eq!((bg[0].name.as_str(), bg[0].start, bg[0].duration), (KEY_BACKGROUND, Tick::ZERO, q.duration()));
    let g = bg[0].effects.iter().find(|e| e.effect == "gradient").unwrap();
    assert_eq!(g.param("start").unwrap().value.as_vec2().map(|v| (v.x, v.y)), Some((0.0, 18.0)));
    assert_eq!(g.param("end").unwrap().value.as_vec2().map(|v| (v.x, v.y)), Some((64.0, 18.0)));
    assert!(q.video_tracks[1].items.iter().all(|i| i.effects.iter().filter(|e| e.effect == "chroma_key").count() == 1), "one key per shot");
    assert_eq!(gradient_points(90.0, 1920.0, 1080.0), ([960.0, 0.0], [960.0, 1080.0]));
}

#[test]
fn the_show_style_kit_supplies_the_reserve_and_the_key_background() {
    let (mut s, dir, binding) = fixture("picture-kit", false);
    s.persistence = Some(
        crate::autosave::Persistence::start(&crate::autosave::AutosaveConfig::new(dir.join("appdata")), crate::autosave::AutoSavePrefs::default()).unwrap(),
    );
    crate::workflow::show_library::show_set(&mut s, &json!({"show": "northwind"})).unwrap();
    let kit = |k: Value| json!({"expected_revision": 0, "style_kit": k});
    for bad in [
        json!({"background": {"type": "gradient", "colors": ["#0A1722"]}}),
        json!({"reserve": {"right_px": -1}}),
        json!({"reserve": {"right": 480}}),
        json!({"framing": {"tightness": "close"}}),
    ] {
        assert!(crate::workflow::show_library::kit_set(&mut s, &kit(bad.clone())).is_err(), "{bad}");
    }
    let good = json!({"background": {"type": "gradient", "colors": ["#1B4F8C", "#A3E5B5"], "angle": 135}, "reserve": {"right_px": 480}, "framing": {"tightness": "wide"}});
    crate::workflow::show_library::kit_set(&mut s, &kit(good)).unwrap();
    write_tags(&dir, "faces", &[json!({"clip":"cam","start":0.0,"end":4.0,"kind":"face","label":"t1","confidence":0.9,"source":"t","box":[0.45,0.2,0.1,0.2]})]);
    let plan = plan_frame(&s, &binding, &json!({"analysis_dir": dir}), &json!({})).unwrap();
    // The screen layout's visible area: 480 px reserved on a 64x36 frame still leaves 20 % visible (51.2 px covered).
    assert_eq!(plan["reserve"]["right_px"], 51.2, "{plan}");
    assert_eq!(plan["framing"], "wide", "the show's framing");
    // Framing still never shows an edge (capped zoom).
    assert_eq!(plan["shots"][0]["keys"][0]["scale"], 150.0);
    // The workflow setting wins over the show's framing.
    assert_eq!(plan_frame(&s, &binding, &json!({"analysis_dir": dir}), &json!({"framing": "tight"})).unwrap()["framing"], "tight");
    // An explicit setting wins over the kit.
    let plan = plan_frame(&s, &binding, &json!({"analysis_dir": dir}), &json!({"reserve": {"right_px": 16}})).unwrap();
    assert_eq!(plan["reserve"]["right_px"], 16.0);
    let key = plan_key(&s, &binding, None, &json!({"camera": "cam"})).unwrap();
    assert_eq!(key["background"], json!({"type":"gradient","colors":["#1B4F8C","#A3E5B5"],"angle":135.0}));
}

/// The stacked camera layout (four copies of each piece, A / B / AB / AB, some turned off): the two-up is the top
/// pair, the lower two are single shots, and clips turned off are still found.
#[test]
fn the_stacked_layout_composes_its_top_pair_and_keeps_clips_turned_off() {
    let mut s = Session::default();
    let items: Vec<u64> = ["Host", "Guest"]
        .iter()
        .map(|n| s.execute("file.newColorMatte", json!({"name":n,"width":64,"height":36,"seconds":4})).unwrap()["item"].as_u64().unwrap())
        .collect();
    let mc = s.execute("clip.createMulticam", json!({"items":items,"method":"in","cameraNames":"clip"})).unwrap()["sequence"].as_u64().unwrap();
    s.execute("file.newSequenceFromClip", json!({"items":[mc]})).unwrap();
    s.edit_sequence("stack", |q, ctx, _| {
        let piece = q.video_tracks[0].items[0].clone();
        for (k, angle) in [(1, 1), (2, 0), (3, 1)] {
            let mut t = assembly_project::Track::new(assembly_project::TrackId(ctx.alloc()), assembly_project::TrackKind::Video, String::new());
            let mut copy = piece.clone();
            copy.id = ClipId(ctx.alloc());
            copy.multicam = Some(assembly_project::MulticamSel { enabled: true, angle });
            copy.enabled = k == 1;
            t.items.push(copy);
            q.video_tracks.push(t);
        }
        q.video_tracks[0].items[0].enabled = false;
        Ok(())
    })
    .unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(video_clips(q).len(), 4, "clips turned off count");
    let pairs = two_up_pieces(&s, q, &json!({"mode":"composed"})).unwrap();
    assert_eq!(pairs.len(), 1);
    assert_eq!((pairs[0].0.id, pairs[0].1.as_ref().map(|u| u.id)), (q.video_tracks[2].items[0].id, Some(q.video_tracks[3].items[0].id)));
}

/// The stacked layout as Switch cameras cuts it: A and B are cut at a camera switch (their two pieces line up with each
/// other) while the AB pair stays one piece. A and B are single shots, never a composed pair; only the AB pair is.
#[test]
fn stacked_single_shots_that_line_up_are_not_composed_as_a_two_up() {
    let mut s = Session::default();
    let items: Vec<u64> = ["Host", "Guest"]
        .iter()
        .map(|n| s.execute("file.newColorMatte", json!({"name":n,"width":64,"height":36,"seconds":4})).unwrap()["item"].as_u64().unwrap())
        .collect();
    let mc = s.execute("clip.createMulticam", json!({"items":items,"method":"in","cameraNames":"clip"})).unwrap()["sequence"].as_u64().unwrap();
    s.execute("file.newSequenceFromClip", json!({"items":[mc]})).unwrap();
    s.edit_sequence("stack", |q, ctx, _| {
        let piece = q.video_tracks[0].items[0].clone();
        let half = assembly_time::Tick(piece.duration.0 / 2);
        let cut = |p: &TrackItem, ids: (u64, u64)| {
            let mut a = p.clone();
            let mut b = p.clone();
            (a.id, a.duration) = (ClipId(ids.0), half);
            (b.id, b.start, b.source_in, b.duration) = (ClipId(ids.1), p.start + half, p.source_in + half, p.duration - half);
            vec![a, b]
        };
        q.video_tracks[0].items = cut(&piece, (ctx.alloc(), ctx.alloc()));
        for (k, angle) in [(1, 1), (2, 0), (3, 1)] {
            let mut t = assembly_project::Track::new(assembly_project::TrackId(ctx.alloc()), assembly_project::TrackKind::Video, String::new());
            let mut copy = piece.clone();
            copy.multicam = Some(assembly_project::MulticamSel { enabled: true, angle });
            t.items = if k == 1 { cut(&copy, (ctx.alloc(), ctx.alloc())) } else { vec![TrackItem { id: ClipId(ctx.alloc()), ..copy }] };
            q.video_tracks.push(t);
        }
        Ok(())
    })
    .unwrap();
    let q = s.active_sequence().unwrap();
    let pairs = two_up_pieces(&s, q, &json!({"mode":"composed"})).unwrap();
    assert_eq!(pairs.len(), 1, "{:?}", pairs.iter().map(|p| p.0.id).collect::<Vec<_>>());
    assert_eq!((pairs[0].0.id, pairs[0].1.as_ref().map(|u| u.id)), (q.video_tracks[2].items[0].id, Some(q.video_tracks[3].items[0].id)));
}

#[test]
fn no_punch_in_while_a_popup_is_on_screen() {
    let (mut s, dir, binding) = fixture("picture-popup-punch", false);
    let log = json!({"analysis_dir": dir});
    write_tags(&dir, "faces", &[json!({"clip":"cam","start":0.0,"end":4.0,"kind":"face","label":"t1","confidence":0.9,"source":"t","box":[0.6,0.2,0.1,0.2]})]);
    write_tags(&dir, "energy", &[json!({"clip":"cam","start":1.0,"end":1.5,"kind":"energy_peak","label":"","confidence":0.9,"source":"t"})]);
    let settings = json!({"punch_ins": "on"});
    assert_eq!(plan_frame(&s, &binding, &log, &settings).unwrap()["shots"][0]["punch_ins"].as_array().unwrap().len(), 1);
    // A sidebar-like graphic (no layout, outside the corner card region) is not a popup.
    let place = |s: &mut Session, source: Value, rect: [f64; 4]| {
        let scene = json!({"version":1,"width":1920,"height":1080,"fps":30,"duration":3.0,"source":source,"layers":[
            {"key":"box","name":"Box","kind":"rect","rect":[rect[2],rect[3]],"position":[rect[0],rect[1]],"fill":[1,1,1,1]}]});
        s.execute("podcast.graphic.importScene", json!({"scene":scene,"name":"Graphic","time":Tick::from_seconds_f64(0.5).0})).unwrap();
    };
    place(&mut s, json!({}), [1680.0, 540.0, 480.0, 1080.0]);
    assert_eq!(plan_frame(&s, &binding, &log, &settings).unwrap()["shots"][0]["punch_ins"].as_array().unwrap().len(), 1);
    // A lower third (inside the corner card region) over the moment: no punch-in.
    place(&mut s, json!({}), [472.0, 765.0, 760.0, 150.0]);
    assert_eq!(plan_frame(&s, &binding, &log, &settings).unwrap()["shots"][0]["punch_ins"].as_array().unwrap().len(), 0);
}

/// A 192x108 green screen frame: a strip of room `strip` px wide on the right edge, a figure in the middle.
fn screen_frame(strip: u32) -> image::RgbaImage {
    image::RgbaImage::from_fn(192, 108, |x, y| {
        if x >= 192 - strip {
            image::Rgba([200, 190, 170, 255])
        } else if (70..122).contains(&x) && y >= 20 {
            image::Rgba([190, 140, 110, 255])
        } else {
            // The screen, a little darker toward the bottom (light falls off): still the screen.
            let k = 1.0 - f64::from(y) / 400.0;
            image::Rgba([(31.0 * k) as u8, (122.0 * k) as u8, (51.0 * k) as u8, 255])
        }
    })
}

#[test]
fn unkeyed_edges_finds_the_strip_the_screen_does_not_reach() {
    let img = screen_frame(10);
    let [l, t, r] = unkeyed_edges(img.as_raw(), 192, 108, [0x1F, 0x7A, 0x33]);
    assert_eq!((l, t), (0.0, 0.0));
    assert!((r - 10.0 / 192.0).abs() < 1e-9, "{r}");
    // Not a screen shot (another color): nothing.
    assert_eq!(unkeyed_edges(img.as_raw(), 192, 108, [0x00, 0x47, 0xBB]), [0.0; 3]);
    // Hostile sizes never index past the pixels.
    assert_eq!(unkeyed_edges(&[0, 0], 192, 108, [0x1F, 0x7A, 0x33]), [0.0; 3]);
}

/// A screen hung at a slant (ep12 Bob): room shows in a wedge in the lower left corner, 2 px wide at the top and
/// 14 px at the bottom; the crop takes the whole wedge. A mic arm across the bottom to the right edge is not room.
#[test]
fn unkeyed_edges_takes_the_wedge_a_slanted_screen_leaves() {
    let mut img = screen_frame(0);
    for (x, y, p) in img.enumerate_pixels_mut() {
        let wedge = f64::from(x) < 2.0 + 10.0 * f64::from(y) / 86.0;
        if wedge || (y >= 90 && x >= 130) {
            *p = image::Rgba([60, 50, 45, 255]);
        }
    }
    let [l, t, r] = unkeyed_edges(img.as_raw(), 192, 108, [0x1F, 0x7A, 0x33]);
    assert_eq!((t, r), (0.0, 0.0));
    assert!((14.0 / 192.0..=15.0 / 192.0).contains(&l), "{l}");
}

#[test]
fn key_crops_the_edge_the_screen_does_not_reach_never_into_the_person() {
    let dir = tmp_dir("picture-key-crop");
    let still = dir.join("cam.png");
    screen_frame(10).save(&still).unwrap();
    let mut s = Session::default();
    let item = s.execute("file.import", json!({"paths": [still.to_string_lossy()]})).unwrap()["items"][0].as_u64().unwrap();
    s.execute("file.newSequence", json!({"name": "S", "fps": 24.0, "width": 192, "height": 108})).unwrap();
    s.execute("timeline.place", json!({"item": item, "track": "V1", "time": 0, "duration": FrameRate::FPS_24.tick_of(48).0, "audio": false})).unwrap();
    s.path = Some(dir.join("p.assembly").to_string_lossy().into_owned());
    let binding = json!({"project_path": s.path, "sequence": s.state.active_sequence.unwrap().0});
    let settings = json!({"camera": "cam", "key_color": "#1F7A33", "background": {"type": "none"}});
    let plan = plan_key(&s, &binding, None, &settings).unwrap();
    let crop: Vec<f64> = plan["crop"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert_eq!(crop, [0.0, 0.0, round3(1000.0 / 192.0), 0.0], "{plan}");
    assert!(plan["summary"].as_str().unwrap().contains("off the right edge"), "{plan}");
    apply(&mut s, &plan).unwrap();
    let it = &v1(&s)[0];
    let c = it.effects.iter().find(|e| e.effect == "crop").unwrap();
    // the auto key already cropped this edge with its own 0.5 % margin; the larger crop per edge is kept
    let right = c.param("right").unwrap().value.as_f64().unwrap();
    assert!(right >= round3(1000.0 / 192.0) && right < round3(1000.0 / 192.0) + 1.0, "{right}");
    assert_eq!(c.param("bottom").unwrap().value.as_f64(), Some(0.0), "never through the shoulders");
    // The person reaches close to that edge (face 0.75..0.85, shoulders to 0.95): the crop stops at 5 %.
    write_tags(&dir, "faces", &[json!({"clip":"cam","start":0.0,"end":4.0,"kind":"face","label":"t1","confidence":0.9,"source":"t","box":[0.75,0.2,0.1,0.2]})]);
    let plan = plan_key(&s, &binding, Some(&json!({"analysis_dir": dir})), &settings).unwrap();
    assert_eq!(plan["crop"][2], 5.0, "{plan}");
    // A smaller limit, and off.
    let mut capped = settings.clone();
    capped["edge_crop_max"] = json!(3.0);
    assert_eq!(plan_key(&s, &binding, None, &capped).unwrap()["crop"][2], 3.0);
    capped["edge_crop_max"] = json!(0.0);
    assert_eq!(plan_key(&s, &binding, None, &capped).unwrap()["crop"], json!([0.0, 0.0, 0.0, 0.0]));
}

/// Lecture boards: the shot eases 480 px left over 0.6 s at a board's start, back over its last 0.6 s, and stays left
/// between boards closer than the hold gap (the windows join).
#[test]
fn half_right_moves_ease_left_and_back_and_hold_between_close_boards() {
    let m = Moves { shift: 480.0, secs: 0.6, windows: vec![(10.0, 20.0), (40.0, 41.0)] };
    assert_eq!(m.offset(9.99), 0.0);
    assert_eq!(m.offset(10.0), 0.0);
    assert!((m.offset(10.3) + 240.0).abs() < 1.0, "half way at half time on the symmetric curve: {}", m.offset(10.3));
    assert!(m.offset(10.1) > -40.0, "eases in slowly: {}", m.offset(10.1));
    assert_eq!(m.offset(15.0), -480.0);
    assert!((m.offset(19.7) + 240.0).abs() < 1.0);
    assert_eq!(m.offset(20.0), 0.0);
    // A one-second board moves half a second each way.
    assert_eq!(m.offset(40.5), -480.0);
    // A piece cut inside the move keys its own start on the curve; one outside every window gets no keys.
    let t = m.times(10.2, 30.0);
    assert!(t.contains(&10.2) && t.contains(&10.6) && t.contains(&19.4) && t.contains(&20.0) && !t.contains(&10.0), "{t:?}");
    assert!(m.times(25.0, 30.0).is_empty() && !m.touches(25.0, 30.0));
}

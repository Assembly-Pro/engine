use serde_json::json;

use crate::Session;
use assembly_project::{ClipId, ItemId};
use assembly_time::Tick;

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

#[test]
fn new_layer_menu_has_the_creation_entries() {
    // the menu has the New Layer entries and no generic "Shape"
    let ids: Vec<&str> = crate::command_specs().iter().filter(|c| c.menu == ["Graphics and Titles", "New Layer"]).map(|c| c.id).collect();
    assert_eq!(
        ids,
        ["graphics.newText", "graphics.newVerticalText", "graphics.newRectangle", "graphics.newEllipse", "graphics.newPolygon", "graphics.newFromFile"]
    );
}

fn bmp(path: &std::path::Path, (w, h): (u32, u32), bgr: [u8; 3]) {
    let row = (w * 3).div_ceil(4) * 4;
    let size = 54 + row * h;
    let mut b = Vec::new();
    b.extend(b"BM");
    b.extend(size.to_le_bytes());
    b.extend([0u8; 4]);
    b.extend(54u32.to_le_bytes());
    b.extend(40u32.to_le_bytes());
    b.extend((w as i32).to_le_bytes());
    b.extend((h as i32).to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(24u16.to_le_bytes());
    b.extend([0u8; 24]);
    for _ in 0..h {
        for _ in 0..w {
            b.extend(bgr);
        }
        b.resize(b.len() + (row - w * 3) as usize, 0);
    }
    std::fs::write(path, &b).unwrap();
}

#[test]
fn new_layer_from_file_adds_a_footage_layer_inside_the_motion_graphic() {
    // From File: a footage layer in a new motion graphic above the clips when no graphic is
    // selected, on top of the selected motion graphic otherwise (one undo step after the import)
    let mut s = demo();
    s.state.selection.clear();
    let dir = crate::media_test_util::tmp_dir("gfx-file");
    let path = dir.join("logo.bmp");
    bmp(&path, (40, 20), [0, 0, 255]);
    let t = s.playhead();
    let r = s.execute("graphics.newFromFile", json!({"path": path.to_string_lossy()})).unwrap();
    let clip = ClipId(r["clip"].as_u64().unwrap());
    let item = ItemId(r["item"].as_u64().unwrap());
    let footage = |s: &Session| {
        let g = s.project.podcast_graphics.get(&item).unwrap();
        let w = crate::podcast_graphics::load(g).unwrap();
        let c = w.project.comp(assembly_motion_engine::project::ItemId(g.comp)).unwrap();
        c.layers.iter().map(|l| (l.name.clone(), matches!(l.source, assembly_motion_engine::project::LayerSource::Footage { .. }))).collect::<Vec<_>>()
    };
    assert_eq!(footage(&s), [("logo.bmp".to_string(), true)]);
    let q = s.active_sequence().unwrap();
    let (tid, it) = q.find_item(clip).unwrap();
    assert_eq!(it.name, "logo.bmp");
    assert_eq!(it.start, q.settings.frame_rate.snap(t));
    assert_eq!(it.duration, q.settings.frame_rate.snap_nearest(Tick::from_seconds_f64(5.0)), "a still: the default graphic duration");
    let ti = q.video_tracks.iter().position(|tr| tr.id == tid).unwrap();
    assert!(q.video_tracks[..ti].iter().any(|tr| tr.item_at(t).is_some()), "above the footage");
    assert_eq!(s.state.selection, vec![clip]);
    // the Program monitor shows the picture at its own size, centred
    let (cw, ch) = (q.settings.width as usize, q.settings.height as usize);
    let img = s.render_program(1.0).unwrap();
    let px = img.get(cw / 2, ch / 2);
    assert!(px[0] > 0.9 && px[1] < 0.05 && px[2] < 0.05 && px[3] > 0.99, "red picture at the centre: {px:?}");
    assert!(img.get(cw / 2 + 25, ch / 2)[0] < 0.9 || img.get(cw / 2 + 25, ch / 2)[1] > 0.05, "40 px wide, not stretched");
    // with the graphic selected, From File adds a second layer on top of it (one undo step)
    let path2 = dir.join("blue.bmp");
    bmp(&path2, (10, 10), [255, 0, 0]);
    let n_clips = |s: &Session| s.active_sequence().unwrap().video_tracks.iter().map(|tr| tr.items.len()).sum::<usize>();
    let before = n_clips(&s);
    let r = s.execute("graphics.newFromFile", json!({"path": path2.to_string_lossy()})).unwrap();
    assert_eq!((r["clip"].as_u64(), r["item"].as_u64()), (Some(clip.0), Some(item.0)));
    assert_eq!(n_clips(&s), before, "no new clip");
    assert_eq!(footage(&s).len(), 2);
    let img = s.render_program(1.0).unwrap();
    let px = img.get(cw / 2, ch / 2);
    assert!(px[2] > 0.9 && px[0] < 0.05, "the blue layer is in front: {px:?}");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(footage(&s).len(), 1);
    assert!(s.execute("graphics.newFromFile", json!({})).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A graphic placed on an empty track that only has its default name names it "Graphics"; a track named for other
/// material ("Cutout") is not used for graphics and keeps its name.
#[test]
fn an_empty_default_named_track_used_for_a_graphic_is_named_graphics() {
    for (name, lands) in [("Video 1", true), ("Cutout", false)] {
        let mut s = demo();
        s.edit("Empty", |p, st| {
            let q = p.sequence_mut(st.active_sequence.unwrap()).unwrap();
            for t in q.video_tracks.iter_mut().chain(q.audio_tracks.iter_mut()) {
                t.items.clear();
            }
            q.video_tracks[0].name = name.into();
            Ok(())
        })
        .unwrap();
        s.execute("graphics.newText", json!({"time": 0, "newClip": true, "text": "Title"})).unwrap();
        let q = s.active_sequence().unwrap();
        assert_eq!(q.video_tracks[0].items.len(), usize::from(lands), "{name}");
        assert_eq!(q.video_tracks[0].name, if lands { "Graphics" } else { name });
    }
}

/// The same when the track is given (the stacking order picked it): the ep12 v4 sidebar kept "Video 2". A named
/// track keeps its name.
#[test]
fn an_empty_default_named_track_picked_for_a_graphic_is_named_graphics() {
    for (name, want) in [("Video 2", "Graphics"), ("Sidebar", "Sidebar")] {
        let mut s = demo();
        s.edit("Empty", |p, st| {
            let q = p.sequence_mut(st.active_sequence.unwrap()).unwrap();
            for t in q.video_tracks.iter_mut().chain(q.audio_tracks.iter_mut()) {
                t.items.clear();
            }
            q.video_tracks[0].name = name.into();
            Ok(())
        })
        .unwrap();
        super::place_video_clip(&mut s, "Sidebar", &json!({"time": 0, "track": 0}), "Place", vec![], |p, (w, h, rate)| {
            (super::graphic_source(p, w, h, rate), Tick::from_seconds_f64(2.0))
        })
        .unwrap();
        let q = s.active_sequence().unwrap();
        assert_eq!(q.video_tracks[0].items.len(), 1, "{name}");
        assert_eq!(q.video_tracks[0].name, want);
    }
}

/// Full-screen charts and maps a step places at different times share one "Graphics" track (ep12 v4
/// put each of eleven parts on its own new track).
#[test]
fn full_screen_graphics_share_one_track_named_for_them() {
    let mut s = demo();
    // One camera track (named, so nothing but people goes on it).
    s.edit("One camera", |p, st| {
        let q = p.sequence_mut(st.active_sequence.unwrap()).unwrap();
        q.video_tracks.truncate(1);
        q.video_tracks[0].name = "A: Camera".into();
        Ok(())
    })
    .unwrap();
    for at in [0.5, 4.0] {
        let scene = json!({"version":1,"width":1920,"height":1080,"fps":30,"duration":2.0,"source":{"layout":"full_screen"},"layers":[
            {"key":"bg","name":"Background","kind":"rect","rect":[1920,1080],"position":[960,540],"fill":[0,0,0,1]}]});
        s.execute("podcast.graphic.importScene", json!({"scene":scene,"name":"Chart","time":Tick::from_seconds_f64(at).0})).unwrap();
    }
    let q = s.active_sequence().unwrap();
    let named: Vec<_> = q.video_tracks.iter().filter(|t| t.name == "Graphics").collect();
    assert_eq!(named.len(), 1, "{:?}", q.video_tracks.iter().map(|t| &t.name).collect::<Vec<_>>());
    assert_eq!(named[0].items.len(), 2);
    assert_eq!(q.video_tracks.len(), 2);
}

/// A graphic that finds no free track gets a new one named "Graphics", not "Video N".
#[test]
fn a_new_graphics_track_is_named_graphics() {
    let mut s = demo();
    let n = s.active_sequence().unwrap().video_tracks.len();
    for _ in 0..=n {
        s.execute("graphics.newText", json!({"time": 0, "newClip": true, "text": "Title"})).unwrap();
    }
    let q = s.active_sequence().unwrap();
    assert!(q.video_tracks.len() > n);
    assert!(q.video_tracks[n..].iter().all(|t| t.name == "Graphics"));
}

/// fonts.list marks the bundled library, and motion graphics (the motion engine's font database) resolve
/// a bundled family among the bundled faces even when an installed copy claims a style.
#[test]
fn bundled_fonts_are_listed_and_win_in_motion_graphics() {
    use assembly_motion_engine::text::fonts as ec;
    let mut s = Session::default();
    let list = s.execute("fonts.list", json!({"system": false})).unwrap();
    let entry = |f: &str| list.as_array().unwrap().iter().find(|e| e["family"] == f).cloned().unwrap_or_else(|| panic!("{f} listed: {list}"));
    for f in ["Inter", "Montserrat", "Anton", "Noto Sans Arabic", "Caveat"] {
        assert_eq!(entry(f)["bundled"], true, "{f}");
    }
    assert!(entry("Montserrat")["styles"].as_array().unwrap().iter().any(|st| st == "Black"));

    struct Installed;
    impl ec::FontSource for Installed {
        fn faces(&self) -> Vec<ec::FaceInfo> {
            vec![ec::FaceInfo {
                family: "Montserrat".into(),
                style: "Black".into(),
                weight: 900,
                italic: false,
                index: 0,
                data: ec::FaceData::Static(assembly_text::fonts::INTER_BOLD),
                origin: "system",
                native_family: None,
                full_name: "Montserrat Black".into(),
                postscript: None,
                coords: Vec::new(),
            }]
        }
    }
    ec::add_source(&Installed);
    let r = ec::resolve("Montserrat", "Black");
    let face = ec::face(r.face);
    assert_eq!((face.info.family.as_str(), face.info.style.as_str(), face.info.origin), ("Montserrat", "Black", "user"));
    assert!(!r.missing && !r.synth_bold);
}

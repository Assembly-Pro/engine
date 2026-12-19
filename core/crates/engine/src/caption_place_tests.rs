//! Automatic caption placement: clear of faces, inside the safe zone, checked.
use std::sync::atomic::{AtomicU8, Ordering};

use serde_json::{Value, json};

use super::{FaceSample, face_area, page_spots, spot};
use crate::Session;
use assembly_time::Tick;

const T: f64 = 254016000000.0;

#[test]
fn the_spot_is_below_the_face_then_above_it_then_nowhere() {
    let zone = [60.0, 220.0, 960.0, 1560.0];
    // below the face, at the usual height when there is room
    assert_eq!(spot(zone, Some([300.0, 400.0, 800.0, 1000.0]), None, 200.0, 1344.0, 12.0, false), Some(1344.0));
    // a low face pushes the block down, never past the safe zone
    assert_eq!(spot(zone, Some([300.0, 400.0, 800.0, 1290.0]), None, 200.0, 1344.0, 12.0, false), Some(1402.0));
    // no room below; above the face there is
    let face = Some([300.0, 700.0, 800.0, 1500.0]);
    assert_eq!(spot(zone, face, None, 200.0, 1344.0, 12.0, false), None);
    let up = spot(zone, face, None, 200.0, 1344.0, 12.0, true).unwrap();
    assert!(up - 100.0 >= 220.0 && up + 100.0 <= 688.0, "{up}");
    // room nowhere
    let face = Some([300.0, 300.0, 800.0, 1500.0]);
    assert_eq!(spot(zone, face, None, 200.0, 1344.0, 12.0, false).or(spot(zone, face, None, 200.0, 1344.0, 12.0, true)), None);
    // no face: the usual height inside the zone
    assert_eq!(spot(zone, None, None, 200.0, 1344.0, 12.0, false), Some(1344.0));
}

#[test]
fn the_spot_keeps_off_an_object_in_front_of_the_person() {
    // wide frame: face up top, a mic from 745 px to the bottom; the usual height (929) is on the mic
    let zone = [96.0, 54.0, 1824.0, 1026.0];
    let face = Some([760.0, 60.0, 1240.0, 650.0]);
    let mic = Some([900.0, 745.0, 1580.0, 1080.0]);
    let y = spot(zone, face, mic, 60.0, 929.0, 12.0, false).unwrap();
    assert!(y - 30.0 >= 662.0 && y + 30.0 <= 733.0, "between the chin and the mic: {y}");
    // no room between: nothing below the face
    assert_eq!(spot(zone, face, mic, 80.0, 929.0, 12.0, false), None);
    // a mic off to the side of the block's rows is not in the way
    assert_eq!(spot(zone, face, Some([900.0, 1020.0, 1580.0, 1080.0]), 80.0, 929.0, 12.0, false), Some(929.0));
}

#[test]
fn each_page_keeps_the_shared_height_unless_its_own_shot_has_a_face_there() {
    let zone = [60.0, 220.0, 960.0, 1560.0];
    let low = Some([300.0, 900.0, 800.0, 1450.0]);
    let pages = [(200.0, Some([300.0, 300.0, 800.0, 800.0]), None), (200.0, low, None), (220.0, low, None), (200.0, None, None)];
    let y = page_spots(&pages, &[None, Some(1), Some(1), None], zone, 1344.0, 12.0);
    assert_eq!(y[0], Some(1344.0), "clear: the shared height");
    let up = y[1].unwrap();
    assert!(up + 100.0 <= 888.0 && up - 100.0 >= 232.0, "above the low face: {up}");
    assert_eq!(y[2], Some(up), "the same shot keeps the moved height");
    assert_eq!(y[3], Some(1344.0), "back to the shared height");
    // a face filling the zone: no room for that page
    assert_eq!(page_spots(&[(200.0, Some([0.0, 200.0, 1080.0, 1600.0]), None)], &[None], zone, 1344.0, 12.0), vec![None]);
}

#[test]
fn the_face_area_is_the_spread_of_the_boxes_with_room_for_chin_and_hair() {
    let s = |y0: f32, y1: f32| FaceSample { t: Tick(0), boxes: vec![[300.0, y0, 700.0, y1]], front: None };
    assert_eq!(face_area(&[FaceSample { t: Tick(0), boxes: vec![], front: None }]), None);
    let a = face_area(&[s(400.0, 1000.0), s(420.0, 1020.0), s(410.0, 1010.0)]).unwrap();
    // 600 px tall: the rest of the head 300 above the top, chin 72 below the bottom
    assert!((a[1] - 100.0).abs() < 25.0 && (a[3] - 1092.0).abs() < 25.0, "{a:?}");
}

/// Where the fake face finder says the face is: 0 = upper middle, 1 = filling most of the frame, 2 = high on the
/// first frames looked at (one shot), low after them (the next shot), 3 = in the middle of the frame.
static FACE: AtomicU8 = AtomicU8::new(0);
static CALLS: AtomicU8 = AtomicU8::new(0);
/// The fake face finder is set on each test's own thread (other tests never see it); its state above is shared: one
/// test at a time uses it.
static FINDER: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn fake_faces(_: &[u8], _: u32, _: u32) -> Vec<[f32; 4]> {
    match FACE.load(Ordering::SeqCst) {
        0 => vec![[0.3, 0.2, 0.4, 0.35], [0.0, 0.0, 0.02, 0.01]],
        2 if CALLS.fetch_add(1, Ordering::SeqCst) < 4 => vec![[0.3, 0.08, 0.4, 0.2]],
        2 | 3 => vec![[0.3, 0.45, 0.4, 0.2]],
        _ => vec![[0.1, 0.1, 0.8, 0.75]],
    }
}

fn session() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let item = s.active_sequence().unwrap().video_tracks[0].items[0].item.0;
    let words: Vec<Value> = "so here is the one big idea that we started with and it worked out well for us"
        .split(' ')
        .enumerate()
        .map(|(i, w)| json!({"text": w, "start": ((0.5 + i as f64 * 0.4) * T) as i64, "end": ((0.8 + i as f64 * 0.4) * T) as i64}))
        .collect();
    s.execute("transcript.set", json!({"item": item, "transcript": {"language": "en", "words": words}})).unwrap();
    s.execute("sequence.makeShort", json!({"item": item, "start": 0.4, "end": 8.0, "sentenceStart": false})).unwrap();
    s
}

#[test]
fn auto_places_captions_clear_of_the_face_inside_the_safe_zone_and_checks_them() {
    let _one = FINDER.lock().unwrap_or_else(|e| e.into_inner());
    assembly_media::faces::set_thread_face_finder(Some(fake_faces));
    FACE.store(0, Ordering::SeqCst);
    let mut s = session();
    let (w, h) = (s.active_sequence().unwrap().settings.width, s.active_sequence().unwrap().settings.height);
    assert!(h > w, "a tall short");
    let safe = json!({"top": 220, "bottom": 360, "left": 60, "right": 120});
    let k = h as f64 / 1920.0;
    let r = s
        .execute("transcript.createCaptions", json!({"preset": "vertical", "maxWords": 4, "position": "auto", "safe": safe, "style": {"key": {"scale": 1.3}}}))
        .unwrap();
    let p = &r["placed"];
    assert_eq!(p["onFace"], 0, "{r}");
    assert_eq!(p["outsideSafe"], 0, "{r}");
    // the tiny face (a photo on the wall) is not avoided; the real one ends at 0.55 of the height
    let face_box = p["face"].as_array().unwrap_or_else(|| panic!("{r}"));
    assert!(face_box[3].as_f64().unwrap() >= 0.55 * h as f64, "{r}");
    let block = p["block"].as_array().unwrap();
    assert!(block[0].as_f64().unwrap() > 0.55 * h as f64 && block[1].as_f64().unwrap() <= 1560.0 * k + 1.0, "{r}");
    assert!(p["qc"].get("safeZone").is_none(), "qc checks the track's own zone: {r}");
    let st = s.active_sequence().unwrap().caption_tracks[0].style.clone();
    assert!(st.platform.is_none() && (st.reserve.bottom_px - 360.0 * 1080.0 / h as f32).abs() < 0.5, "safe is kept as the reserve");

    // again after a look change, from captions.position: the same safe zone is kept
    s.execute("captions.setLook", json!({"size": 60})).unwrap();
    let r = s.execute("captions.position", json!({"at": "auto"})).unwrap();
    assert_eq!((r["onFace"].as_u64(), r["outsideSafe"].as_u64()), (Some(0), Some(0)), "{r}");

    // a face filling the frame: no room anywhere, so the look shrinks or the report says what is on the face
    FACE.store(1, Ordering::SeqCst);
    let r = s.execute("captions.position", json!({"at": "auto"})).unwrap();
    assert!(r["fixes"].as_array().is_some_and(|f| !f.is_empty()), "{r}");
    assert_eq!(r["outsideSafe"], 0, "{r}");
    assert!(s.execute("captions.position", json!({"at": "auto", "safe": {"middle": 3}})).is_err());
    assert!(s.execute("transcript.createCaptions", json!({"position": "low"})).is_err());
    FACE.store(0, Ordering::SeqCst);
}

#[test]
fn an_asked_size_is_kept_and_pages_move_clear_of_the_face_in_their_own_shot() {
    let _one = FINDER.lock().unwrap_or_else(|e| e.into_inner());
    assembly_media::faces::set_thread_face_finder(Some(fake_faces));
    let mut s = session();
    let h = s.active_sequence().unwrap().settings.height as f32;
    FACE.store(2, Ordering::SeqCst);
    CALLS.store(0, Ordering::SeqCst);
    let r = s.execute("transcript.createCaptions", json!({"preset": "vertical", "maxWords": 2, "position": "auto", "style": {"size": 84}})).unwrap();
    FACE.store(0, Ordering::SeqCst);
    let p = &r["placed"];
    let fixes = p["fixes"].to_string();
    assert!(fixes.contains("size 84 kept") && !fixes.contains("->"), "{r}");
    assert_eq!(p["onFace"], 0, "{r}");
    let t = &s.active_sequence().unwrap().caption_tracks[0];
    assert_eq!(t.style.size, 84.0, "the asked size");
    // the first shot's pages at the track's height; the next shot's moved above its low face
    let moved: Vec<f32> = t.captions.iter().filter_map(|c| c.style.y).collect();
    assert!(!moved.is_empty() && moved.len() < t.captions.len(), "{r}");
    assert!(moved.iter().all(|y| y * h < 0.4 * h), "{moved:?}");
    // a fixed spot puts every caption back on the track's height
    s.execute("captions.position", json!({"at": 0.7})).unwrap();
    assert!(s.active_sequence().unwrap().caption_tracks[0].captions.iter().all(|c| c.style.y.is_none()));
}

#[test]
fn a_shot_keeps_one_height_nearest_the_asked_one() {
    let zone = [60.0, 269.0, 960.0, 1440.0];
    // one shot: the first page is clear at the asked height (400), the second has a head there
    let pages = [(150.0, Some([300.0, 700.0, 800.0, 1100.0]), None), (150.0, Some([300.0, 380.0, 800.0, 1100.0]), None)];
    let y = page_spots(&pages, &[Some(7), Some(7)], zone, 400.0, 12.0);
    assert_eq!(y[0], y[1], "one height for the shot: {y:?}");
    // the nearest clear height is below the heads (1100 + 12 + 75), not above them (no room)
    assert_eq!(y[0], Some(1187.0));
    // two shots: each its own height, the clear one stays at the asked height
    let y = page_spots(&pages, &[Some(1), Some(2)], zone, 400.0, 12.0);
    assert_eq!((y[0], y[1]), (Some(400.0), Some(1187.0)));
}

#[test]
fn an_asked_size_and_height_stay_out_of_the_app_bars_and_off_the_head() {
    let _one = FINDER.lock().unwrap_or_else(|e| e.into_inner());
    assembly_media::faces::set_thread_face_finder(Some(fake_faces));
    FACE.store(3, Ordering::SeqCst);
    let mut s = session();
    let h = s.active_sequence().unwrap().settings.height as f64;
    let k = h / 1920.0;
    // "move them up": asked high (into the top bar), with a safe zone that would allow it
    let r = s.execute(
        "transcript.createCaptions",
        json!({"preset": "vertical", "maxWords": 2, "position": "auto", "style": {"size": 84, "y": 0.1}, "safe": {"top": 100, "bottom": 100, "left": 60, "right": 120}}),
    );
    FACE.store(0, Ordering::SeqCst);
    let r = r.unwrap();
    let p = &r["placed"];
    assert_eq!(s.active_sequence().unwrap().caption_tracks[0].style.size, 84.0, "the asked size");
    assert_eq!(p["onFace"], 0, "no page over the head: {r}");
    let block = p["block"].as_array().unwrap_or_else(|| panic!("{r}"));
    let (top, bottom) = (block[0].as_f64().unwrap(), block[1].as_f64().unwrap());
    // never under the top bar (14% of the height, the least any platform covers), and above the whole head:
    // the face starts at 864 px, the head half a face (192 px) higher
    assert!(top >= 0.14 * h - 1.0, "{r}");
    assert!(bottom <= (864.0 - 192.0) * k, "{r}");
    // above the head, as asked ("up"), not below it
    assert!(p["y"].as_f64().unwrap() < 0.4, "{r}");
}

#[test]
fn a_bigger_size_keeps_each_page_in_its_lines_and_the_reply_says_where_in_one_line() {
    let _one = FINDER.lock().unwrap_or_else(|e| e.into_inner());
    assembly_media::faces::set_thread_face_finder(Some(fake_faces));
    FACE.store(0, Ordering::SeqCst);
    let mut s = session();
    let (w, h) = (s.active_sequence().unwrap().settings.width, s.active_sequence().unwrap().settings.height);
    // shorts n4 (12-11): "bigger" wrapped two-line pages onto three or four, too tall to fit under the faces;
    // a height in frame pixels was ignored
    let y_px = (0.6 * h as f64).round();
    let r =
        s.execute("transcript.createCaptions", json!({"preset": "vertical", "maxWords": 4, "position": "auto", "style": {"size": 150, "y": y_px}})).unwrap();
    let t = &s.active_sequence().unwrap().caption_tracks[0];
    assert_eq!(t.style.size, 150.0, "the asked size");
    for c in &t.captions {
        let drawn = assembly_captions::draw::drawn_lines(&c.text, &t.style, w as usize, h as usize);
        assert!(drawn <= c.text.lines().count().max(1), "{:?} draws in {drawn} lines", c.text);
    }
    let line = r["placed"]["line"].as_str().unwrap_or_else(|| panic!("{r}"));
    assert!(line.starts_with("150 px at ") && line.contains("pages on a face") && line.contains("outside the safe zone"), "{line}");
    // the height in pixels is that share of the frame
    s.execute("transcript.createCaptions", json!({"preset": "vertical", "position": null, "style": {"y": y_px}})).unwrap();
    let y = s.active_sequence().unwrap().caption_tracks[0].style.y.unwrap_or(0.0);
    assert!((y - 0.6).abs() < 0.01, "{y}");
}

#[test]
fn a_fixed_spot_says_where_the_block_is_drawn_and_takes_a_safe_zone() {
    let mut s = session();
    s.execute("transcript.createCaptions", json!({"preset": "vertical", "maxWords": 4, "style": {"size": 84}})).unwrap();
    let h = s.active_sequence().unwrap().settings.height as f64;
    // past the platform's zone: the look holds the block inside it, and the reply says so
    let r = s.execute("captions.position", json!({"at": 0.64})).unwrap();
    let block = r["block"].as_array().unwrap_or_else(|| panic!("{r}"));
    assert!(block[1].as_f64().unwrap() <= 0.65 * h + 1.0, "{r}");
    assert_eq!(r["clamped"], true, "{r}");
    // a safe zone of its own, lower: the block goes where it was asked
    let k = h / 1920.0;
    let r = s.execute("captions.position", json!({"at": 0.64, "safe": {"top": 220.0 * k, "bottom": 200.0 * k, "left": 60, "right": 60}})).unwrap();
    assert!(r.get("clamped").is_none(), "{r}");
    let block = r["block"].as_array().unwrap_or_else(|| panic!("{r}"));
    let mid = (block[0].as_f64().unwrap() + block[1].as_f64().unwrap()) / 2.0;
    assert!((mid - 0.64 * h).abs() < 0.03 * h, "{r}");
}

/// The placement line's band (bench 12-14 n1: "80 px at 13-90% down" read as one band over the whole frame): the
/// usual height with the pages reaching into it, then the pages placed elsewhere as a count and their own band.
#[test]
fn the_placement_band_names_the_usual_height_and_the_pages_elsewhere() {
    let fh = 1080.0;
    let low = [100.0, 880.0, 900.0, 967.0];
    let two_lines = [100.0, 820.0, 900.0, 967.0];
    let top = [100.0, 139.0, 900.0, 290.0];
    assert_eq!(super::band(&[low, low, two_lines], fh), "76-90% down (y 820-967 px)");
    assert_eq!(super::band(&[low, low, two_lines, top], fh), "76-90% down (y 820-967 px), 1 of 4 pages elsewhere at 13-27% down");
}

/// Shorts "captions bigger + move up" (bench 12-14 f2 rev4): agents tried 0.53 / 0.56 / 0.57 / 0.58 / 0.59 by hand,
/// or built their own mouth finder, because nothing said how high the captions could go.
#[test]
fn the_line_says_how_high_the_captions_can_go_and_what_clears_a_spot_too_high() {
    let fh = 1000.0;
    let zone = [0.0, 150.0, 1000.0, 650.0];
    // one page 100 px tall at the middle; a face ending at 400 px over it
    let refs = vec![([100.0, 450.0, 900.0, 550.0], vec![[300.0, 100.0, 700.0, 400.0]])];
    // at 600 (block 550-650): up to the face's chin plus the gap, rounded down the frame
    assert_eq!(super::clear_spot(&refs, zone, 600.0, fh, true).as_deref(), Some("; highest clear spot: captions.position at=0.47"));
    assert_eq!(super::clear_spot(&refs, zone, 465.0, fh, true).as_deref(), Some("; already the highest clear spot"));
    // too high (on the face): the nearest spot that clears it
    assert_eq!(super::clear_spot(&refs, zone, 420.0, fh, false).as_deref(), Some("; captions.position at=0.47 clears them"));
    // a face off to the side is no limit: the safe zone is
    let side = vec![([100.0, 450.0, 400.0, 550.0], vec![[600.0, 100.0, 900.0, 400.0]])];
    assert_eq!(super::clear_spot(&side, zone, 600.0, fh, true).as_deref(), Some("; highest clear spot: captions.position at=0.2"));
}

#[test]
fn every_caption_reply_says_how_high_they_can_go() {
    let _one = FINDER.lock().unwrap_or_else(|e| e.into_inner());
    assembly_media::faces::set_thread_face_finder(Some(fake_faces));
    FACE.store(0, Ordering::SeqCst);
    let mut s = session();
    s.caption_lines = true;
    let r =
        s.execute("transcript.createCaptions", json!({"preset": "vertical", "maxWords": 3, "lines": 1, "position": "auto", "style": {"size": 84}})).unwrap();
    // placed right under the face: as high as they go
    let line = r["placed"]["line"].as_str().unwrap_or_else(|| panic!("{r}"));
    assert!(line.ends_with("; already the highest clear spot"), "{line}");
    // lower down: the reply names how high they can go, and that spot is clear and the highest
    let r = s.execute("captions.position", json!({"at": 0.62})).unwrap();
    let line = r["line"].as_str().unwrap_or_else(|| panic!("{r}"));
    let at: f64 = line.split("highest clear spot: captions.position at=").nth(1).and_then(|v| v.parse().ok()).unwrap_or_else(|| panic!("{line}"));
    let r = s.execute("captions.position", json!({"at": at})).unwrap();
    let line = r["line"].as_str().unwrap_or_else(|| panic!("{r}"));
    assert!(line.contains(": 0 of ") && line.ends_with("; already the highest clear spot"), "{line}");
    // higher than that: the reply says so and names the spot that clears them
    let r = s.execute("captions.position", json!({"at": at - 0.06})).unwrap();
    let line = r["line"].as_str().unwrap_or_else(|| panic!("{r}"));
    assert!(!line.contains(": 0 of ") && line.ends_with(&format!("; captions.position at={at} clears them")), "{line}");
    // style.set says the same
    let r = s.execute("style.set", json!({"target": "captions", "position": at})).unwrap();
    assert!(r["report"][0].as_str().is_some_and(|l| l.ends_with("; already the highest clear spot")), "{r}");
}

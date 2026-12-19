use super::*;

/// A frame-size mask: a person (head and body) with a static object in front of the chest.
fn person(w: usize, h: usize, mic: bool) -> Vec<u8> {
    let mut a = vec![0u8; w * h];
    for y in 0..h {
        for x in 0..w {
            let head = (x as f32 - 0.5 * w as f32).abs() < 0.1 * w as f32 && y > h / 10 && y < h / 2;
            let body = (x as f32 - 0.5 * w as f32).abs() < 0.25 * w as f32 && y >= h / 2;
            let held = mic && x > w / 2 && x < 7 * w / 10 && y > 7 * h / 10;
            if (head || body) && !held {
                a[y * w + x] = 255;
            }
        }
    }
    a
}

#[test]
fn an_object_in_front_of_the_body_is_found() {
    let (w, h) = (160, 90);
    let face = Some([0.4, 0.1, 0.2, 0.4]);
    let b = front_box(&person(w, h, true), w, h, face).expect("the hole in the body");
    assert!((b[0] - 0.5).abs() < 0.02 && (b[2] - 0.7).abs() < 0.02, "{b:?}");
    assert!((b[1] - 0.71).abs() < 0.03 && (b[3] - 1.0).abs() < 0.01, "{b:?}");
    assert_eq!(front_box(&person(w, h, false), w, h, face), None, "nothing in front");
    // the background beside the body is not in front of it
    assert_eq!(front_box(&vec![0u8; w * h], w, h, face), None);
    assert_eq!(front_box(&[], w, h, face), None, "a short mask never panics");
}

#[test]
fn a_mic_split_by_a_sliver_of_shirt_is_one_object() {
    let (w, h) = (160, 90);
    let mut a = person(w, h, true);
    // a row of shirt across the object: pop filter above, stem below
    for x in 0..w {
        a[78 * w + x] = 255;
    }
    let b = front_box(&a, w, h, Some([0.4, 0.1, 0.2, 0.4])).expect("one object");
    assert!(b[1] < 0.75 && b[3] > 0.99, "both pieces: {b:?}");
}

#[test]
fn only_a_static_object_counts() {
    let b = [0.5, 0.7, 0.75, 1.0];
    let still = [Some(b), Some(b), None, Some([0.51, 0.7, 0.76, 1.0])];
    assert!(steady_box(&still).is_some());
    let moving = [Some([0.1, 0.6, 0.2, 0.8]), Some([0.7, 0.5, 0.9, 0.7]), Some([0.4, 0.8, 0.5, 1.0]), None];
    assert_eq!(steady_box(&moving), None, "an arm moving about is not an object in front");
    assert_eq!(steady_box(&[Some(b), None, None, None]), None, "seen once");
}

#[test]
fn facts_name_the_face_the_object_and_the_clear_bands() {
    let (w, h) = (160, 90);
    let alpha = person(w, h, true);
    let face = [0.42, 0.2, 0.16, 0.4];
    let fr = || Frame { faces: vec![face], cells: Some(occupied(&alpha, w, h)), front: front_box(&alpha, w, h, Some(face)) };
    let f = combine(&[fr(), fr(), fr()]);
    let t = tokens(&f);
    assert!(t[0].starts_with("face centre x.42-.58 y.10-.65"), "{t:?}");
    assert!(t[1].starts_with("in front x.5"), "{t:?}");
    assert!(t[2].starts_with("clear left 25%, right 25%"), "{t:?}");
    let l = line("talk.mp4", &t).unwrap_or_default();
    assert!(l.starts_with("source: talk.mp4 · face centre"), "{l}");
    assert!(l.len() < 200, "{l}");
}

#[test]
fn no_face_and_no_mask_say_so_briefly() {
    let f = combine(&[Frame { faces: vec![], cells: None, front: None }]);
    assert_eq!(tokens(&f), vec!["no face seen".to_string()]);
    assert_eq!(line("a.mp4", &[]), None);
}

#[test]
fn objects_seen_twice_in_an_edit_are_joined() {
    // two shots framing the mic differently, each seen twice, and an arm passing once
    let a = [860.0, 850.0, 1760.0, 1080.0];
    let b = [1050.0, 1066.0, 1740.0, 1080.0];
    let arm = [100.0, 600.0, 300.0, 800.0];
    assert_eq!(recurring(&[a, b, arm, [862.0, 852.0, 1770.0, 1080.0], b]), Some([860.0, 850.0, 1770.0, 1080.0]));
    assert_eq!(recurring(&[a, arm]), None);
}

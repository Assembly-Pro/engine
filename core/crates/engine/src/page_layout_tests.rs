//! Slot geometry and key thinning (the end-to-end page tests are in tests/page_layout.rs).
use super::*;

fn frame(w: f64, h: f64, x: f64, y: f64, fit: &str) -> SlotFrame {
    SlotFrame { w, h, m: [1.0, 0.0, 0.0, 1.0, x, y], op: 1.0, rad: [0.0; 4], fit: fit.into(), pos: "50% 50%".into(), clip: None, blur: 0.0 }
}

#[test]
fn cover_fills_the_box_and_crops_the_rest_around_the_focus() {
    // a 1920x1080 picture in a 1080x690 box: scale 690/1080, the sides cropped
    let f = framing(&frame(1080.0, 690.0, 0.0, 0.0, "cover"), (1920.0, 1080.0), None, 1.0).unwrap();
    assert!((f.scale[0] - 690.0 / 1080.0 * 100.0).abs() < 0.01, "{f:?}");
    assert_eq!(f.pos, [540.0, 345.0]);
    assert!((f.crop[0] - f.crop[2]).abs() < 0.01 && (f.crop[0] - 5.98).abs() < 0.01 && f.crop[1] == 0.0, "centred crop: {f:?}");
    // focus on a face at the left third: the crop moves left, never past the picture's edge
    let l = framing(&frame(1080.0, 690.0, 0.0, 0.0, "cover"), (1920.0, 1080.0), Some((0.2, 0.5)), 1.0).unwrap();
    assert!(l.crop[0] < f.crop[0] && l.crop[0] >= 0.0 && l.crop[2] > f.crop[2], "{l:?}");
    // the face is near the left edge: the crop stops at the picture's edge (no black shows)
    assert!(l.crop[0] == 0.0 && (l.anchor[0] - 540.0 / (690.0 / 1080.0)).abs() < 0.5, "{l:?}");
}

#[test]
fn contain_shows_the_whole_picture_and_an_overflow_clip_crops_it() {
    let f = framing(&frame(1080.0, 1080.0, 0.0, 400.0, "contain"), (1920.0, 1080.0), None, 1.0).unwrap();
    assert_eq!(f.crop, [0.0; 4]);
    assert!((f.scale[0] - 56.25).abs() < 0.01 && f.pos == [540.0, 940.0], "{f:?}");
    // the box half outside its parent's clip: the hidden half is cropped away
    let mut c = frame(1080.0, 1080.0, 0.0, 0.0, "cover");
    c.clip = Some([0.0, 540.0, 1080.0, 1080.0]);
    let g = framing(&c, (1080.0, 1080.0), None, 1.0).unwrap();
    assert!((g.crop[1] - 50.0).abs() < 0.01 && g.crop[3] == 0.0, "{g:?}");
    // a rounded box carries its corners into source pixels
    let mut r = frame(540.0, 540.0, 0.0, 0.0, "cover");
    r.rad = [27.0; 4];
    let m = framing(&r, (1080.0, 1080.0), None, 1.0).unwrap().mask.unwrap();
    assert_eq!(m.1, [54.0; 4]);
}

#[test]
fn keys_only_where_something_moves() {
    let t = |i: i64| Tick(i * 1000);
    // still: no keys
    assert!(keys_of(&[(t(0), 1.0), (t(1), 1.0), (t(2), 1.0)], f_ok(0.01)).is_empty());
    // hold, a straight move, hold: the ends of each run
    let v: Vec<(Tick, f64)> = (0..10)
        .map(|i| {
            (
                t(i),
                if i < 3 {
                    0.0
                } else if i < 7 {
                    (i - 2) as f64 * 10.0
                } else {
                    40.0
                },
            )
        })
        .collect();
    let k = keys_of(&v, f_ok(0.01));
    let times: Vec<i64> = k.iter().map(|x| x.0.0 / 1000).collect();
    assert_eq!(times, vec![0, 2, 6, 9], "{k:?}");
    // a cut from one face to another: the last frame before the jump keeps its key (no glide between them)
    let v: Vec<(Tick, [f64; 2])> = (0..8).map(|i| (t(i), if i < 5 { [1028.0, 1080.0] } else { [2811.0, 1080.0] })).collect();
    let k = keys_of(&v, v_ok(0.05));
    let times: Vec<i64> = k.iter().map(|x| x.0.0 / 1000).collect();
    assert_eq!(times, vec![0, 4, 5, 7], "{k:?}");
}

#[test]
fn a_hidden_spoken_word_colour_is_shifted_until_it_shows() {
    let green = [0x3F, 0xCF, 0x8E, 255];
    let white = [255, 255, 255, 255];
    let n = shift_to_show(green, &[green, white], 1.5).unwrap();
    assert!(shows(n, green, 1.5) && shows(n, white, 1.5), "{n:?}");
    // yellow on the green band is clearly another colour: it shows
    assert!(shows([0xFF, 0xD4, 0x00, 255], green, 1.5));
    assert!(n[1] > n[0] && n[1] > n[2], "same hue (green): {n:?}");
    assert_eq!(parse_css_color("rgb(63, 207, 142)"), Some(green));
    assert_eq!(parse_css_color("rgba(0, 0, 0, 0)"), Some([0, 0, 0, 0]));
    assert_eq!(first_family("\"SF Pro Rounded\", sans-serif"), "SF Pro Rounded");
}

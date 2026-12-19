use super::*;

/// A w x h sRGB frame filled by `f(x, y) -> [r, g, b]`.
fn frame(w: usize, h: usize, f: impl Fn(usize, usize) -> [u8; 3]) -> Vec<u8> {
    let mut v = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let [r, g, b] = f(x, y);
            v.extend([r, g, b, 255]);
        }
    }
    v
}

#[test]
fn a_strip_at_one_edge_is_found_and_a_full_picture_has_none() {
    let (w, h) = (192, 108);
    // picture with some texture, a 4% black strip on the right
    let strip = frame(w, h, |x, y| if x >= w - 8 { [1, 1, 1] } else { [40 + (x % 7) as u8, 50 + (y % 5) as u8, 45] });
    let b = edge_bands(&strip, w, h);
    assert!(b[3].0 > 0.03 && b[3].0 < 0.05 && b[3].1, "{b:?}");
    assert_eq!((b[0].0, b[1].0, b[2].0), (0.0, 0.0, 0.0), "{b:?}");
    let full = frame(w, h, |x, _| [60, 60 + (x % 3) as u8, 60]);
    assert_eq!(edge_bands(&full, w, h), [(0.0, false); 4]);
}

#[test]
fn the_dark_round_a_keyed_subject_is_not_a_strip() {
    let (w, h) = (192, 108);
    // a bright subject in the middle of a black frame: the column next to the dark is lit only where the subject is
    let keyed = frame(w, h, |x, y| {
        let (dx, dy) = (x as f32 - 96.0, y as f32 - 70.0);
        if dx * dx / 1600.0 + dy * dy / 900.0 < 1.0 { [180, 150, 140] } else { [0, 0, 0] }
    });
    let b = edge_bands(&keyed, w, h);
    assert!(!b[2].1 && !b[3].1, "{b:?}");
}

#[test]
fn letterbox_bars_show_on_both_edges() {
    let (w, h) = (192, 108);
    let bars = frame(w, h, |x, y| if !(6..h - 6).contains(&y) { [0, 0, 0] } else { [70, 60 + (x % 4) as u8, 50] });
    let b = edge_bands(&bars, w, h);
    assert!(b[0].0 > 0.05 && (b[0].0 - b[1].0).abs() < 0.01 && b[0].1, "{b:?}");
}

#[test]
fn key_colour_left_on_kept_pixels_counts_and_a_clean_key_does_not() {
    // linear premultiplied RGBA: half the frame keyed away, the kept half skin with some dark green smudge
    let lin = |c: u8| assembly_color::srgb_u8_to_linear_table()[usize::from(c)];
    let mut px = Vec::new();
    for i in 0..1000 {
        if i < 500 {
            px.extend([0.0, 0.0, 0.0, 0.0]);
        } else if i < 520 {
            px.extend([lin(3), lin(11), lin(5), 1.0]);
        } else {
            px.extend([lin(200), lin(150), lin(130), 1.0]);
        }
    }
    let (left, kept) = key_residue(&px, 122.0);
    assert!((kept - 0.5).abs() < 0.01, "{kept}");
    assert!((left - 0.04).abs() < 0.005, "{left}");
    let clean: Vec<f32> =
        px.chunks_exact(4).flat_map(|p| if p[1] > p[0] * 2.0 { [lin(90), lin(90), lin(90), 1.0] } else { [p[0], p[1], p[2], p[3]] }).collect();
    assert_eq!(key_residue(&clean, 122.0).0, 0.0);
}

#[test]
fn black_frames_are_black_and_a_dark_picture_is_not() {
    assert!(black_frame(&frame(32, 18, |_, _| [1, 1, 1])));
    assert!(!black_frame(&frame(32, 18, |x, _| if x < 4 { [120, 120, 120] } else { [2, 2, 2] })));
}

#[test]
fn the_line_is_capped_and_counts_the_rest() {
    let mut items = Vec::new();
    for i in 0..12 {
        push_warn(&mut items, f64::from(i) * 3.0, "dip to black 0.4s", "cut straight, or fade on purpose");
    }
    let l = format_line(items).unwrap_or_default();
    assert!(l.starts_with("warn: 0:00 dip to black 0.4s -> cut straight"), "{l}");
    assert!(l.chars().count() <= LINE_MAX && l.contains("more"), "{l}");
    assert_eq!(format_line(Vec::new()), None);
}

/// Graphics rendered alone, w x h linear premultiplied RGBA: `f(x, y) -> (straight linear rgb, alpha)`.
fn layer(w: usize, h: usize, f: impl Fn(usize, usize) -> ([f32; 3], f32)) -> Vec<f32> {
    (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            let (c, a) = f(x, y);
            [c[0] * a, c[1] * a, c[2] * a, a]
        })
        .collect()
}

#[test]
fn a_graphic_over_a_face_is_cover_and_even_full_frame_layers_are_not() {
    let (w, h) = (160, 90);
    let face = [0.5, 0.2, 0.2, 0.4];
    let in_face = |x: usize, y: usize| (80..112).contains(&x) && (18..54).contains(&y);
    let glow = [0.9, 0.7, 0.3];
    // a glowing oval over the face, the picture elsewhere untouched
    let oval = layer(w, h, |x, y| {
        let (dx, dy) = ((x as f32 - 96.0) / 40.0, (y as f32 - 36.0) / 30.0);
        (glow, (0.85 * (1.0 - (dx * dx + dy * dy))).max(0.0))
    });
    assert!(graphic_cover(&oval, w, h, face).unwrap() >= 0.9);
    // the same glow on a card fading in (dark, 30%): the face still shows, the glow still covers it
    let fading = layer(w, h, |x, y| {
        let (dx, dy) = ((x as f32 - 96.0) / 40.0, (y as f32 - 36.0) / 30.0);
        let g = (0.85 * (1.0 - (dx * dx + dy * dy))).max(0.0);
        if g > 0.0 { (glow, 0.3 + 0.7 * g) } else { ([0.003, 0.003, 0.003], 0.3) }
    });
    assert!(graphic_cover(&fading, w, h, face).unwrap() >= FACE_COVER);
    // a full card over the picture (the face is gone, not covered), even with its title over where the face was
    let card = layer(w, h, |x, y| if in_face(x, y) && y % 6 < 3 { ([1.0, 1.0, 1.0], 1.0) } else { ([0.01, 0.01, 0.01], 1.0) });
    assert_eq!(graphic_cover(&card, w, h, face), None);
    // a black vignette, letterbox bars, even film grain, a warm wash over everything: none
    let vignette = layer(w, h, |x, y| {
        let (dx, dy) = ((x as f32 - 80.0) / 80.0, (y as f32 - 45.0) / 45.0);
        ([0.0, 0.0, 0.0], ((dx * dx + dy * dy).sqrt() - 0.3).clamp(0.0, 1.0))
    });
    let bars = layer(w, h, |_, y| ([0.0, 0.0, 0.0], if !(12..78).contains(&y) { 1.0 } else { 0.0 }));
    let grain = layer(w, h, |x, y| ([0.8, 0.8, 0.8], if (x * 7 + y * 13) % 5 == 0 { 0.18 } else { 0.06 }));
    let wash = layer(w, h, |_, _| ([0.9, 0.5, 0.2], 0.25));
    for (name, l) in [("vignette", vignette), ("bars", bars), ("grain", grain), ("wash", wash)] {
        assert!(graphic_cover(&l, w, h, face).unwrap_or(0.0) < FACE_COVER, "{name}");
    }
    // a lower third under the face: none
    let lower = layer(w, h, |_, y| (glow, if y >= 70 { 0.9 } else { 0.0 }));
    assert!(graphic_cover(&lower, w, h, face).unwrap() < FACE_COVER);
}

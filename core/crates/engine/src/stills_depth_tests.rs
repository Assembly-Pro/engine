//! Deep stills through the engine: a 16-bit PNG / TIFF / Photoshop gradient keeps its levels from
//! import through the render (the compositor's float picture), and after a strong grade the 8-bit
//! still output steps one level at a time where the same gradient saved as 8-bit shows bands.

use serde_json::json;

use crate::Session;

/// Ramp width (pixels) and its encoded range: 0.20 to 0.22 (about 5 levels in 8 bits, 1300 in 16).
const W: usize = 1024;
fn ramp(x: usize) -> f64 {
    0.20 + 0.02 * x as f64 / (W - 1) as f64
}

/// Import `path`, place it in a W×8 sequence, and render: (distinct values of the red channel of
/// the float render along the ramp, the 8-bit output's red row after +3 stops of exposure).
fn render_graded(path: &std::path::Path) -> (usize, Vec<u8>) {
    let mut s = Session::default();
    let item = s.execute("file.import", json!({"paths": [path.to_string_lossy()]})).unwrap()["items"][0].as_u64().unwrap();
    s.execute("file.newSequence", json!({"name": "S", "fps": 24.0, "width": W, "height": 8})).unwrap();
    s.execute("timeline.place", json!({"item": item, "track": "V1", "time": 0})).unwrap();
    let row = |img: &assembly_render::Image| (0..img.w).map(|x| img.px[(4 * img.w + x) * 4]).collect::<Vec<f32>>();
    let float_row = row(&s.render_program(1.0).unwrap());
    let levels = float_row.iter().map(|v| v.to_bits()).collect::<std::collections::BTreeSet<_>>().len();
    let clip = s.active_sequence().unwrap().video_tracks[0].items[0].id;
    s.execute("effects.apply", json!({"clips": [clip.0], "effect": "color_grade"})).unwrap();
    let idx = s.active_sequence().unwrap().find_item(clip).unwrap().1.effects.iter().position(|e| e.effect == "color_grade").unwrap();
    s.execute("effects.setParam", json!({"clip": clip.0, "effect": idx, "param": "exposure", "value": 3.0})).unwrap();
    let img = s.render_program(1.0).unwrap();
    let out = img.over_black_rgba8();
    (levels, (0..img.w).map(|x| out[(4 * img.w + x) * 4]).collect())
}

/// Largest jump between neighbouring columns, and the number of distinct values.
fn steps(row: &[u8]) -> (u8, usize) {
    (row.windows(2).map(|p| p[0].abs_diff(p[1])).max().unwrap_or(0), row.iter().collect::<std::collections::BTreeSet<_>>().len())
}

#[test]
fn sixteen_bit_gradients_do_not_band_after_a_grade() {
    let dir = crate::media_test_util::tmp_dir("stills-depth");
    let rgb16: Vec<u16> = (0..8).flat_map(|_| (0..W).flat_map(|x| [(ramp(x) * 65535.0).round() as u16; 3])).collect();
    let rgb8: Vec<u8> = (0..8).flat_map(|_| (0..W).flat_map(|x| [(ramp(x) * 255.0).round() as u8; 3])).collect();
    let img16 = image::ImageBuffer::<image::Rgb<u16>, _>::from_raw(W as u32, 8, rgb16).unwrap();
    let (png16, tif16, psd16, png8) = (dir.join("ramp16.png"), dir.join("ramp16.tif"), dir.join("ramp16.psd"), dir.join("ramp8.png"));
    img16.save(&png16).unwrap();
    img16.save(&tif16).unwrap();
    image::RgbImage::from_raw(W as u32, 8, rgb8).unwrap().save(&png8).unwrap();
    let mut doc = assembly_motion_psd::write::WDoc::new(W as u32, 8);
    doc.depth = 16;
    doc.composite = Some(
        (0..8)
            .flat_map(|_| {
                (0..W).map(|x| {
                    let v = ramp(x) as f32;
                    [v, v, v, 1.0]
                })
            })
            .collect(),
    );
    std::fs::write(&psd16, assembly_motion_psd::write::write(&doc)).unwrap();

    let (levels8, out8) = render_graded(&png8);
    let (jump8, distinct8) = steps(&out8);
    eprintln!("8-bit PNG: {levels8} levels in the render; graded output: {distinct8} values, jumps up to {jump8}");
    assert!(levels8 <= 6, "the 8-bit ramp has 6 levels: {levels8}");
    assert!(jump8 >= 3, "the 8-bit ramp bands after the grade: jumps of {jump8}");
    for (label, path) in [("16-bit PNG", &png16), ("16-bit TIFF", &tif16), ("16-bit PSD", &psd16)] {
        let (levels, out) = render_graded(path);
        let (jump, distinct) = steps(&out);
        eprintln!("{label}: {levels} levels in the render; graded output: {distinct} values, jumps up to {jump}");
        assert!(levels > 900, "{label}: {levels} levels in the render");
        assert!(jump <= 1 && distinct > distinct8, "{label}: graded output jumps up to {jump}, {distinct} values (8-bit: {distinct8})");
        // the graded deep ramp runs through the 8-bit one (same picture, no shift)
        let off = out.iter().zip(&out8).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert!(off <= jump8, "{label}: off the 8-bit grade by {off}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

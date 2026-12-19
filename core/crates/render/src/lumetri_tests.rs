//! Colour grade (SDR) pixel tests.

use assembly_color::WorkingSpace;
use assembly_project::{EffectInstance, ParamValue, find_effect};
use assembly_time::Tick;

use crate::Image;
use crate::effects::{FxCtx, apply};

const F: fn(f64) -> ParamValue = ParamValue::Float;

fn cx() -> FxCtx<'static> {
    FxCtx { t: Tick::ZERO, px_scale: 1.0, seconds: 0.0, timecode: "", clip_name: "", project: None, env: None, working: WorkingSpace::Rec709, unclamped: false }
}

fn lumetri(params: &[(&str, ParamValue)]) -> EffectInstance {
    let mut e = find_effect("color_grade").unwrap().instance();
    for (k, v) in params {
        e.params.get_mut(*k).unwrap_or_else(|| panic!("no param {k}")).value = v.clone();
    }
    e
}

/// A 16:9 grey frame through colour grade; returns the green value at each (x, y).
fn grade_grey(e: &EffectInstance, at: &[(usize, usize)]) -> Vec<f32> {
    let (w, h) = (160, 90);
    let mut img = Image::new(w, h);
    for p in img.px.chunks_mut(4) {
        p.copy_from_slice(&[0.5, 0.5, 0.5, 1.0]);
    }
    apply(&mut img, e, &cx());
    at.iter().map(|&(x, y)| img.px[(y * w + x) * 4 + 1]).collect()
}

#[test]
fn vignette_roundness_changes_the_shape() {
    // left-edge middle and top-edge middle of a 16:9 frame
    let pts = [(0, 45), (80, 0)];
    let vig = |r: f64| grade_grey(&lumetri(&[("vignette_amount", F(-3.0)), ("vignette_roundness", F(r))]), &pts);
    let oval = vig(0.0);
    assert!((oval[0] - oval[1]).abs() < 0.02, "0 follows the frame: both edges equally dark {oval:?}");
    let round = vig(100.0);
    assert!(round[0] + 0.05 < round[1], "+100 is a circle: the far left is darker than the near top {round:?}");
    let square = vig(-100.0);
    assert!(square[0] + 0.05 < oval[0], "-100 is rectangular: the edge middles darken {square:?} vs {oval:?}");
}

#[test]
fn tint_balance_moves_the_split_between_shadow_and_highlight_tint() {
    // a red shadow tint on a dark-mid grey: more of it with Tint Balance −100, less with +100
    let redness = |bal: f64| {
        let e = lumetri(&[("shadow_tint", ParamValue::Color([1.0, 0.5, 0.5, 1.0])), ("tint_balance", F(bal))]);
        let mut img = Image::new(1, 1);
        img.px.copy_from_slice(&[0.2, 0.2, 0.2, 1.0]);
        apply(&mut img, &e, &cx());
        img.px[0] - img.px[1]
    };
    let (shadows, neutral, highlights) = (redness(-100.0), redness(0.0), redness(100.0));
    assert!(shadows > neutral + 0.01 && neutral > highlights + 0.01, "{shadows} {neutral} {highlights}");
}

/// Two pixels (a saturated red, a pale red) through HSL Secondary ▸ White/Black mask view.
fn hsl_mask(params: &[(&str, ParamValue)]) -> [f32; 2] {
    let mut all = vec![("hsl_on", ParamValue::Bool(true)), ("hsl_show_mask", ParamValue::Choice(3)), ("hsl_hue", F(0.0))];
    all.extend(params.iter().cloned());
    let e = lumetri(&all.iter().map(|(k, v)| (*k, v.clone())).collect::<Vec<_>>());
    let mut img = Image::new(2, 1);
    let (red, pale) = (assembly_color::srgb_to_linear(0.9), assembly_color::srgb_to_linear(0.7));
    let (dark, mid) = (assembly_color::srgb_to_linear(0.1), assembly_color::srgb_to_linear(0.5));
    img.px.copy_from_slice(&[red, dark, dark, 1.0, pale, mid, mid, 1.0]);
    apply(&mut img, &e, &cx());
    [assembly_color::linear_to_srgb(img.px[0]), assembly_color::linear_to_srgb(img.px[4])]
}

#[test]
fn hsl_key_saturation_range_axis_switches_and_invert() {
    let [sat, pale] = hsl_mask(&[]);
    assert!(sat > 0.9 && pale > 0.9, "both reds are keyed by default: {sat} {pale}");
    // Saturation Max 50: the saturated red (S ≈ 0.8) leaves the key, the pale one (S ≈ 0.25) stays
    let [sat, pale] = hsl_mask(&[("hsl_sat_max", F(50.0))]);
    assert!(sat < 0.1 && pale > 0.9, "{sat} {pale}");
    // switching the saturation axis off ignores the range
    let [sat, _] = hsl_mask(&[("hsl_sat_max", F(50.0)), ("hsl_sat_on", ParamValue::Bool(false))]);
    assert!(sat > 0.9, "{sat}");
    // Invert Mask
    let [sat, pale] = hsl_mask(&[("hsl_sat_max", F(50.0)), ("hsl_invert", ParamValue::Bool(true))]);
    assert!(sat > 0.9 && pale < 0.1, "{sat} {pale}");
}

#[test]
fn hsl_key_softness_is_per_axis() {
    // the pale red (S ≈ 0.25) just inside Saturation Max 30: only the saturation softness fades it
    let [_, pale] = hsl_mask(&[("hsl_sat_max", F(30.0))]);
    assert!(pale > 0.7, "{pale}");
    let [_, soft] = hsl_mask(&[("hsl_sat_max", F(30.0)), ("hsl_sat_soft", F(100.0))]);
    assert!(soft < 0.4, "saturation softness fades the edge: {soft}");
    let [_, hue] = hsl_mask(&[("hsl_sat_max", F(30.0)), ("hsl_hue_soft", F(100.0))]);
    assert!((hue - pale).abs() < 0.02, "hue softness leaves the saturation edge alone: {hue} vs {pale}");
}

#[test]
fn hsl_sharpen_only_sharpens_inside_the_key() {
    // top half: a red step edge (keyed by hue 0); bottom half: a grey step edge (not keyed)
    let (w, h) = (40, 20);
    let run = |sharpen: f64| {
        let e = lumetri(&[("hsl_on", ParamValue::Bool(true)), ("hsl_hue", F(0.0)), ("hsl_sharpen", F(sharpen))]);
        let mut img = Image::new(w, h);
        for (i, p) in img.px.chunks_mut(4).enumerate() {
            let (x, y) = (i % w, i / w);
            let c: [f32; 3] = match (y < h / 2, x < w / 2) {
                (true, true) => [0.5, 0.1, 0.1],
                (true, false) => [0.9, 0.2, 0.2],
                (false, true) => [0.3, 0.3, 0.3],
                (false, false) => [0.6, 0.6, 0.6],
            };
            p.copy_from_slice(&[assembly_color::srgb_to_linear(c[0]), assembly_color::srgb_to_linear(c[1]), assembly_color::srgb_to_linear(c[2]), 1.0]);
        }
        apply(&mut img, &e, &cx());
        [img.px[(2 * w + 19) * 4], img.px[(17 * w + 19) * 4]]
    };
    let ([red0, grey0], [red1, grey1]) = (run(0.0), run(100.0));
    assert!(red1 < red0 - 0.01, "the keyed red edge gets an undershoot: {red1} vs {red0}");
    assert!((grey1 - grey0).abs() < 1e-4, "the unkeyed grey edge is untouched: {grey1} vs {grey0}");
}

#[test]
fn hsl_correction_wheel_tints_only_the_keyed_colour() {
    // a red (keyed by hue 0) and a green (not keyed) pixel; the wheel pushed toward blue
    let run = |wheel: [f64; 2], light: f64| {
        let e = lumetri(&[
            ("hsl_on", ParamValue::Bool(true)),
            ("hsl_hue", F(0.0)),
            ("hsl_wheel", ParamValue::Vec2(assembly_geom::Vec2::new(wheel[0], wheel[1]))),
            ("hsl_wheel_l", F(light)),
        ]);
        let mut img = Image::new(2, 1);
        let (hi, lo) = (assembly_color::srgb_to_linear(0.8), assembly_color::srgb_to_linear(0.2));
        img.px.copy_from_slice(&[hi, lo, lo, 1.0, lo, hi, lo, 1.0]);
        apply(&mut img, &e, &cx());
        img.px
    };
    let base = run([0.0, 0.0], 0.0);
    // 240° on the wheel = blue (x = cos 240°, y = sin 240°)
    let blue = run([-0.5, -0.866], 0.0);
    assert!(blue[2] > base[2] + 0.05 && blue[0] < base[0] - 0.02, "the red pixel turns toward blue: {blue:?} vs {base:?}");
    assert!((4..8).all(|i| (blue[i] - base[i]).abs() < 1e-4), "the green pixel is untouched: {blue:?}");
    let light = run([0.0, 0.0], 50.0);
    assert!(light[0] > base[0] && light[1] > base[1], "lightness lifts the keyed pixel: {light:?}");
}

/// One pixel (display-encoded in and out) through Fast Color Corrector.
fn fcc(params: &[(&str, ParamValue)], c: [f32; 3]) -> [f32; 3] {
    legacy("fast_color_corrector", params, c)
}

fn legacy(id: &str, params: &[(&str, ParamValue)], c: [f32; 3]) -> [f32; 3] {
    let mut e = find_effect(id).unwrap().instance();
    for (k, v) in params {
        e.params.get_mut(*k).unwrap_or_else(|| panic!("no param {k}")).value = v.clone();
    }
    let mut img = Image::new(1, 1);
    img.px.copy_from_slice(&[assembly_color::srgb_to_linear(c[0]), assembly_color::srgb_to_linear(c[1]), assembly_color::srgb_to_linear(c[2]), 1.0]);
    apply(&mut img, &e, &cx());
    [0, 1, 2].map(|k| assembly_color::linear_to_srgb(img.px[k]))
}

#[test]
fn fast_color_corrector_white_balance_levels_and_hue() {
    let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.01);
    // defaults are the identity
    assert!(close(fcc(&[], [0.3, 0.5, 0.7]), [0.3, 0.5, 0.7]));
    // White Balance: the picked warm grey becomes neutral
    let warm = [0.8, 0.7, 0.6];
    let out = fcc(&[("white_balance", ParamValue::Color([0.8, 0.7, 0.6, 1.0]))], warm);
    assert!((out[0] - out[1]).abs() < 0.01 && (out[1] - out[2]).abs() < 0.01, "{out:?}");
    // Input White 128: mid grey goes to white; Output Black 64 lifts black
    assert!(fcc(&[("input_white", F(128.0))], [0.5, 0.5, 0.5])[0] > 0.99);
    assert!((fcc(&[("output_black", F(64.0))], [0.0, 0.0, 0.0])[0] - 64.0 / 255.0).abs() < 0.01);
    // Hue Angle 120°: red turns green; Saturation 0: grey
    let g = fcc(&[("hue_angle", F(120.0))], [0.8, 0.2, 0.2]);
    assert!(g[1] > 0.7 && g[0] < 0.3, "{g:?}");
    let grey = fcc(&[("saturation", F(0.0))], [0.8, 0.2, 0.2]);
    assert!((grey[0] - grey[2]).abs() < 0.01, "{grey:?}");
    // Balance toward blue (240°) on a grey
    let b = fcc(&[("balance_magnitude", F(100.0)), ("balance_angle", F(240.0))], [0.5, 0.5, 0.5]);
    assert!(b[2] > b[0] + 0.1, "{b:?}");
}

#[test]
fn fast_color_corrector_split_view_keeps_the_right_or_lower_part_uncorrected() {
    let run = |layout: u32| {
        let mut e = find_effect("fast_color_corrector").unwrap().instance();
        for (k, v) in [("saturation", F(0.0)), ("split_view", ParamValue::Bool(true)), ("split_layout", ParamValue::Choice(layout)), ("split_percent", F(25.0))]
        {
            e.params.get_mut(k).unwrap().value = v;
        }
        let mut img = Image::new(8, 8);
        for p in img.px.chunks_mut(4) {
            p.copy_from_slice(&[0.6, 0.1, 0.1, 1.0]);
        }
        apply(&mut img, &e, &cx());
        img
    };
    let grey = |img: &Image, x: usize, y: usize| (img.px[(y * 8 + x) * 4] - img.px[(y * 8 + x) * 4 + 1]).abs() < 1e-4;
    let h = run(0);
    assert!((0..8).all(|y| grey(&h, 0, y) && grey(&h, 1, y) && (2..8).all(|x| !grey(&h, x, y))), "Horizontal: the left 25% is corrected");
    let v = run(1);
    assert!((0..8).all(|x| grey(&v, x, 0) && grey(&v, x, 1) && (2..8).all(|y| !grey(&v, x, y))), "Vertical: the top 25% is corrected");
}

#[test]
fn three_way_color_corrector_wheels_and_saturation() {
    let c = [0.5, 0.5, 0.5];
    assert!(legacy("three_way_color_corrector", &[], c).iter().zip(c).all(|(a, b)| (a - b).abs() < 0.01), "identity");
    // the wheel at angle 0 pushes red (the colour grade's wheel direction)
    let red = ParamValue::Vec2(assembly_geom::Vec2::new(0.8, 0.0));
    let m = legacy("three_way_color_corrector", &[("midtones", red.clone())], c);
    assert!(m[0] > m[1] + 0.05 && m[0] > m[2] + 0.05, "{m:?}");
    // the Shadows wheel barely touches a bright pixel; Saturation 0 is grey
    let s = legacy("three_way_color_corrector", &[("shadows", red)], [0.95, 0.95, 0.95]);
    assert!((s[0] - s[1]).abs() < 0.01, "{s:?}");
    let g = legacy("three_way_color_corrector", &[("master_saturation", F(0.0))], [0.8, 0.2, 0.2]);
    assert!((g[0] - g[1]).abs() < 0.01 && (g[1] - g[2]).abs() < 0.01, "{g:?}");
}

#[test]
fn three_way_levels_tonal_range_secondary_and_output() {
    let tw = |p: &[(&str, ParamValue)], c: [f32; 3]| legacy("three_way_color_corrector", p, c);
    let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.01);
    // Master levels: Input White 128 takes mid grey to white; Output Black 64 lifts black
    assert!(tw(&[("input_white", F(128.0))], [0.5, 0.5, 0.5])[0] > 0.99);
    assert!((tw(&[("output_black", F(64.0))], [0.0, 0.0, 0.0])[0] - 64.0 / 255.0).abs() < 0.01);
    // Tonal Range Definition: with Shadow Threshold 100 a bright pixel is in the shadows
    let red = ParamValue::Vec2(assembly_geom::Vec2::new(0.8, 0.0));
    let bright = [0.8, 0.8, 0.8];
    assert!(close(tw(&[("shadows", red.clone())], bright), bright), "default: not a shadow");
    let s = tw(&[("shadows", red.clone()), ("shadow_threshold", F(100.0)), ("shadow_softness", F(0.0))], bright);
    assert!(s[0] > s[1] + 0.05, "{s:?}");
    // per-range saturation: Highlight Saturation 0 greys a bright colour, leaves a dark one
    let hs = [("highlight_saturation", F(0.0))];
    let b = tw(&hs, [1.0, 0.85, 0.85]);
    assert!((b[0] - b[1]).abs() < 0.01, "{b:?}");
    assert!(close(tw(&hs, [0.3, 0.05, 0.05]), [0.3, 0.05, 0.05]));
    // Secondary: limited to reds (hue range 60°), Master Saturation 0 greys red but not blue
    let sec = [("master_saturation", F(0.0)), ("sec_hue_range", F(60.0))];
    let r = tw(&sec, [0.8, 0.2, 0.2]);
    assert!((r[0] - r[1]).abs() < 0.01, "red is corrected: {r:?}");
    assert!(close(tw(&sec, [0.2, 0.2, 0.8]), [0.2, 0.2, 0.8]), "blue is not");
    let inv = [sec[0].clone(), sec[1].clone(), ("sec_invert", ParamValue::Bool(true))];
    assert!(close(tw(&inv, [0.8, 0.2, 0.2]), [0.8, 0.2, 0.2]), "inverted: red is left");
    // Output: Mask shows the secondary key, Luma a grey, Tonal Range black / grey / white
    let mask = [sec[1].clone(), ("output", ParamValue::Choice(2))];
    assert!(tw(&mask, [0.8, 0.2, 0.2])[0] > 0.99 && tw(&mask, [0.2, 0.2, 0.8])[0] < 0.01);
    let l = tw(&[("output", ParamValue::Choice(1))], [0.8, 0.2, 0.2]);
    assert!((l[0] - l[2]).abs() < 0.01 && l[0] > 0.2, "{l:?}");
    let tr = |c: f32| tw(&[("output", ParamValue::Choice(3))], [c; 3])[0];
    assert!(tr(0.05) < 0.01 && (tr(0.5) - 0.5).abs() < 0.02 && tr(0.95) > 0.99);
}

/// CLR-098: Change to Color's Change / Change By / per-axis tolerance / View Correction Matte.
#[test]
fn change_to_color_modes_tolerances_and_matte() {
    let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.01);
    let col = |r, g, b| ParamValue::Color([r, g, b, 1.0]);
    let ch = ParamValue::Choice;
    let hue = |c: [f32; 3]| assembly_color::rgb_to_hsl(c[0], c[1], c[2])[0];
    // defaults (From red, To blue, Hue, Setting To Color): red turns blue; green and grey stay
    assert!(close(legacy("change_to_color", &[], [1.0, 0.0, 0.0]), [0.0, 0.0, 1.0]));
    assert!(close(legacy("change_to_color", &[], [0.0, 1.0, 0.0]), [0.0, 1.0, 0.0]));
    assert!(close(legacy("change_to_color", &[], [0.5; 3]), [0.5; 3]), "grey is outside the saturation tolerance");
    // Setting sets the hue; Transforming shifts it by From → To
    let orange_red = [1.0, 0.12, 0.0];
    assert!((hue(legacy("change_to_color", &[], orange_red)) - 2.0 / 3.0).abs() < 0.01);
    let t = hue(legacy("change_to_color", &[("change_by", ch(1))], orange_red));
    assert!((t - (2.0 / 3.0 + hue(orange_red))).abs() < 0.01, "{t}");
    // Hue & Lightness takes To's lightness; Hue alone keeps the pixel's
    let dark_blue = [("to", col(0.0, 0.0, 0.5))];
    assert!(close(legacy("change_to_color", &dark_blue, [1.0, 0.0, 0.0]), [0.0, 0.0, 1.0]));
    let hl = [dark_blue[0].clone(), ("change", ch(1))];
    assert!(close(legacy("change_to_color", &hl, [1.0, 0.0, 0.0]), [0.0, 0.0, 0.5]));
    // Colorizing takes To's hue and saturation
    let cz = [("to", col(0.25, 0.25, 0.75)), ("change", ch(3))];
    assert!(close(legacy("change_to_color", &cz, [1.0, 0.0, 0.0]), [0.25, 0.25, 0.75]));
    // Lightness Tolerance: a dark red is matched at 50 %, not at 10 % with no softness
    let dark_red = [0.2, 0.0, 0.0];
    assert!(!close(legacy("change_to_color", &[], dark_red), dark_red));
    assert!(close(legacy("change_to_color", &[("light_tol", F(10.0)), ("softness", F(0.0))], dark_red), dark_red));
    // View Correction Matte: white where changed, black elsewhere
    let m = [("view_matte", ParamValue::Bool(true))];
    assert!(close(legacy("change_to_color", &m, [1.0, 0.0, 0.0]), [1.0; 3]));
    assert!(close(legacy("change_to_color", &m, [0.0, 1.0, 0.0]), [0.0; 3]));
}

/// CLR-099: Change Color moves only colours near Color To Change; the mask view, Invert and the
/// hue match.
#[test]
fn change_color_transforms_the_matched_colour_only() {
    let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.01);
    let (red, green) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    assert!(close(legacy("change_color", &[], red), red), "identity");
    // Hue Transform 120°: red turns green; green (far from red) stays
    let hue = [("hue", F(120.0))];
    assert!(close(legacy("change_color", &hue, red), green));
    assert!(close(legacy("change_color", &hue, green), green));
    // Invert: now everything except red changes
    let inv = [("hue", F(120.0)), ("invert", ParamValue::Bool(true))];
    assert!(close(legacy("change_color", &inv, red), red));
    assert!(close(legacy("change_color", &inv, green), [0.0, 0.0, 1.0]));
    // Lightness Transform -100 on the match makes red black; Saturation -100 makes it grey
    assert!(close(legacy("change_color", &[("lightness", F(-100.0))], red), [0.0; 3]));
    assert!(close(legacy("change_color", &[("saturation", F(-100.0))], red), [0.5; 3]));
    // Using RGB a dark red is too far at 15 %; Using Hue it matches
    let dark = [0.4, 0.0, 0.0];
    assert!(close(legacy("change_color", &hue, dark), dark));
    assert!(!close(legacy("change_color", &[("hue", F(120.0)), ("match", ParamValue::Choice(1))], dark), dark));
    // Using Chroma: a dark red has red's chromaticity
    assert!(!close(legacy("change_color", &[("hue", F(120.0)), ("match", ParamValue::Choice(2))], dark), dark));
    // Color Correction Mask view
    let m = [("view", ParamValue::Choice(1))];
    assert!(close(legacy("change_color", &m, red), [1.0; 3]));
    assert!(close(legacy("change_color", &m, green), [0.0; 3]));
}

/// CLR-103: Levels has (R) / (G) / (B) rows next to (RGB); each moves only its channel.
#[test]
fn levels_per_channel_rows_move_only_their_channel() {
    let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.01);
    let c = [0.3, 0.5, 0.7];
    assert!(close(legacy("levels", &[], c), c), "identity");
    // (R) Input White 127.5 doubles red; green and blue untouched
    assert!(close(legacy("levels", &[("r_in_white", F(127.5))], c), [0.6, 0.5, 0.7]));
    // (B) Output Black 51 lifts blue only
    assert!(close(legacy("levels", &[("b_out_black", F(51.0))], [0.0; 3]), [0.0, 0.0, 0.2]));
    // (G) Gamma 200 brightens green's midtones only
    let g = legacy("levels", &[("g_gamma", F(200.0))], [0.25; 3]);
    assert!(g[1] > 0.45 && (g[0] - 0.25).abs() < 0.01 && (g[2] - 0.25).abs() < 0.01, "{g:?}");
    // the channel stage runs first, then (RGB): red doubled, then all halved by Output White 127.5
    assert!(close(legacy("levels", &[("r_in_white", F(127.5)), ("out_white", F(127.5))], c), [0.3, 0.25, 0.35]));
}

#[test]
fn rgb_color_corrector_and_luma_corrector() {
    let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.01);
    let c = [0.3, 0.5, 0.7];
    assert!(close(legacy("rgb_color_corrector", &[], c), c), "RGB: identity");
    assert!(close(legacy("luma_corrector", &[], c), c), "Luma: identity");
    // RGB: Red Gain 1.5 scales red only; master Pedestal 0.1 lifts all; Gamma 2 brightens mid grey
    let r = legacy("rgb_color_corrector", &[("red_gain", F(1.5))], c);
    assert!(close(r, [0.45, 0.5, 0.7]), "{r:?}");
    assert!(close(legacy("rgb_color_corrector", &[("pedestal", F(0.1))], c), [0.4, 0.6, 0.8]));
    assert!(legacy("rgb_color_corrector", &[("gamma", F(2.0))], [0.25; 3])[0] > 0.45);
    // Tonal Range Shadows: a bright pixel is left alone
    let sh = [("tonal_range", ParamValue::Choice(3)), ("gain", F(2.0))];
    assert!(close(legacy("rgb_color_corrector", &sh, [0.9; 3]), [0.9; 3]));
    assert!(legacy("rgb_color_corrector", &sh, [0.05; 3])[0] > 0.09);
    // Luma: Brightness lifts and keeps the colour differences; Contrast spreads about 50%
    let b = legacy("luma_corrector", &[("brightness", F(40.0))], c);
    assert!(b[0] > 0.45 && ((b[2] - b[0]) - 0.4).abs() < 0.01, "{b:?}");
    let k = legacy("luma_corrector", &[("contrast", F(100.0))], [0.25; 3]);
    assert!(k[0] < 0.05, "{k:?}");
    // the shared frame: a Secondary limited to blues leaves red alone
    let sec = [("gain", F(0.0)), ("sec_hue_range", F(60.0)), ("sec_center", ParamValue::Color([0.0, 0.0, 1.0, 1.0]))];
    assert!(close(legacy("luma_corrector", &sec, [0.8, 0.2, 0.2]), [0.8, 0.2, 0.2]));
    assert!(legacy("luma_corrector", &sec, [0.2, 0.2, 0.8])[2] < 0.6);
}

#[test]
fn legacy_rgb_curves_and_luma_curve() {
    let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.01);
    let c = [0.3, 0.5, 0.7];
    assert!(close(legacy("rgb_curves", &[], c), c), "defaults are the identity");
    assert!(close(legacy("luma_curve", &[], c), c));
    // Master inverted: every channel inverts; Red only lifted: green and blue untouched
    let inv = ParamValue::Curve(vec![[0.0, 1.0], [1.0, 0.0]]);
    assert!(close(legacy("rgb_curves", &[("master", inv.clone())], c), [0.7, 0.5, 0.3]));
    let lift = ParamValue::Curve(vec![[0.0, 0.2], [1.0, 1.0]]);
    let r = legacy("rgb_curves", &[("red", lift.clone())], c);
    assert!(r[0] > c[0] + 0.1 && (r[1] - c[1]).abs() < 0.01 && (r[2] - c[2]).abs() < 0.01, "{r:?}");
    // Luma Curve lifts all three channels by the same amount (chroma kept)
    let l = legacy("luma_curve", &[("luma", lift)], c);
    let d = l[0] - c[0];
    assert!(d > 0.05 && (l[1] - c[1] - d).abs() < 0.01 && (l[2] - c[2] - d).abs() < 0.01, "{l:?}");
}

#[test]
fn color_balance_hls_hue_lightness_saturation() {
    let hls = |p: &[(&str, ParamValue)], c| legacy("color_balance_hls", p, c);
    let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.01);
    assert!(close(hls(&[], [0.3, 0.5, 0.7]), [0.3, 0.5, 0.7]), "defaults are the identity");
    let g = hls(&[("hue", F(120.0))], [0.8, 0.2, 0.2]);
    assert!(g[1] > 0.7 && g[0] < 0.3, "hue 120°: red turns green {g:?}");
    let grey = hls(&[("saturation", F(-100.0))], [0.8, 0.2, 0.2]);
    assert!((grey[0] - grey[2]).abs() < 0.01, "saturation -100: grey {grey:?}");
    assert!(hls(&[("lightness", F(100.0))], [0.1, 0.4, 0.2]).iter().all(|v| *v > 0.99), "lightness 100: white");
    assert!(hls(&[("lightness", F(-100.0))], [0.9, 0.4, 0.2]).iter().all(|v| *v < 0.01), "lightness -100: black");
}

#[test]
fn proc_amp_split_screen_leaves_the_right_part_unadjusted() {
    let mut e = find_effect("proc_amp").unwrap().instance();
    for (k, v) in [("saturation", F(0.0)), ("split_screen", ParamValue::Bool(true)), ("split_percent", F(25.0))] {
        e.params.get_mut(k).unwrap().value = v;
    }
    let mut img = Image::new(8, 1);
    for p in img.px.chunks_mut(4) {
        p.copy_from_slice(&[0.6, 0.1, 0.1, 1.0]);
    }
    apply(&mut img, &e, &cx());
    let grey = |i: usize| (img.px[i * 4] - img.px[i * 4 + 1]).abs() < 1e-4;
    assert!(grey(0) && grey(1), "the left 25% is adjusted");
    assert!((2..8).all(|i| !grey(i) && img.px[i * 4] == 0.6), "the rest is untouched");
}

#[test]
fn hsl_three_wheel_correction_weights_shadows_and_highlights() {
    // a key over every colour; shadows wheel pushes blue, highlights wheel pushes red
    let run = |three: bool, c: [f32; 3]| {
        let mut e = find_effect("color_grade").unwrap().instance();
        for (k, v) in [
            ("hsl_on", ParamValue::Bool(true)),
            ("hsl_hue_on", ParamValue::Bool(false)),
            ("hsl_sat_on", ParamValue::Bool(false)),
            ("hsl_luma_on", ParamValue::Bool(false)),
            ("hsl_wheel_mode", ParamValue::Choice(three as u32)),
            ("hsl_wheel_sh", ParamValue::Vec2(assembly_geom::Vec2::new(-0.5, -0.866))),
            ("hsl_wheel_hi", ParamValue::Vec2(assembly_geom::Vec2::new(1.0, 0.0))),
        ] {
            e.params.get_mut(k).unwrap_or_else(|| panic!("no param {k}")).value = v;
        }
        let mut img = Image::new(1, 1);
        img.px.copy_from_slice(&[assembly_color::srgb_to_linear(c[0]), assembly_color::srgb_to_linear(c[1]), assembly_color::srgb_to_linear(c[2]), 1.0]);
        apply(&mut img, &e, &cx());
        [0, 1, 2].map(|k| assembly_color::linear_to_srgb(img.px[k]))
    };
    let (dark, light) = ([0.15, 0.15, 0.15], [0.85, 0.85, 0.85]);
    // 1 wheel (the midtone wheel is neutral): nothing changes
    assert!(run(false, dark).iter().all(|v| (v - 0.15).abs() < 0.01));
    let d = run(true, dark);
    assert!(d[2] > d[0] + 0.1, "shadows turn blue: {d:?}");
    let l = run(true, light);
    assert!(l[0] > l[2] + 0.1, "highlights turn red: {l:?}");
}

#[test]
fn keyframed_luma_curve_animates_the_grade() {
    // CLR-012: identity at 0 s, a lifted midtone at 1 s → 0.5 s sits in between
    use assembly_project::Keyframe;
    let sec = Tick::from_seconds_f64;
    let mut e = lumetri(&[]);
    let lifted = ParamValue::Curve(vec![[0.0, 0.0], [0.5, 0.8], [1.0, 1.0]]);
    if let Some(p) = e.params.get_mut("curve_luma") {
        p.keyframes = vec![Keyframe::new(sec(0.0), ParamValue::Curve(vec![[0.0, 0.0], [1.0, 1.0]])), Keyframe::new(sec(1.0), lifted)];
    }
    let green_at = |t: f64| {
        let mut img = Image::new(1, 1);
        img.px.copy_from_slice(&[0.2, 0.2, 0.2, 1.0]);
        apply(&mut img, &e, &FxCtx { t: sec(t), ..cx() });
        img.px[1]
    };
    let (start, mid, end) = (green_at(0.0), green_at(0.5), green_at(1.0));
    assert!((start - 0.2).abs() < 0.01, "identity at the first key {start}");
    assert!(start + 0.02 < mid && mid + 0.02 < end, "{start} {mid} {end}");
}

/// HSL Secondary's shared Soften is retired for new grades (the reference editor: softness per H / S / L
/// axis): a new grade stores Soften 0 and 20 per axis, keying exactly like an old default grade
/// (Soften 20, axes 0) and like a grade saved before the per-axis sliders (keys missing). An old
/// grade's own Soften still softens.
#[test]
fn hsl_soften_retired_for_new_grades_old_grades_unchanged() {
    let new = lumetri(&[("hsl_on", ParamValue::Bool(true))]);
    assert_eq!(new.f64_at("hsl_soft", Tick::ZERO), 0.0);
    assert_eq!(new.f64_at("hsl_sat_soft", Tick::ZERO), 20.0);
    let mut old = new.clone();
    old.params.get_mut("hsl_soft").unwrap().value = F(20.0);
    for id in ["hsl_hue_soft", "hsl_sat_soft", "hsl_luma_soft"] {
        old.params.get_mut(id).unwrap().value = F(0.0);
    }
    let mut older = new.clone();
    for id in ["hsl_soft", "hsl_hue_soft", "hsl_sat_soft", "hsl_luma_soft"] {
        older.params.remove(id);
    }
    let mut old_soft = old.clone();
    old_soft.params.get_mut("hsl_soft").unwrap().value = F(80.0);
    // a hue / saturation / lightness ramp through the key's edges, as a mask
    let run = |e: &EffectInstance| {
        let mut e = e.clone();
        e.params.get_mut("hsl_show_mask").unwrap().value = ParamValue::Choice(3);
        let mut img = Image::new(64, 1);
        for (i, p) in img.px.chunks_mut(4).enumerate() {
            let c = assembly_color::hsl_to_rgb(i as f32 / 64.0 * 0.3, 0.2 + i as f32 / 80.0, 0.3 + i as f32 / 200.0);
            p.copy_from_slice(&[assembly_color::srgb_to_linear(c[0]), assembly_color::srgb_to_linear(c[1]), assembly_color::srgb_to_linear(c[2]), 1.0]);
        }
        apply(&mut img, &e, &cx());
        img.px
    };
    let mask = run(&new);
    assert!(mask.chunks(4).any(|p| p[0] > 0.05 && p[0] < 0.95), "the ramp crosses a soft edge");
    assert_eq!(run(&old), mask, "old default grade keys the same");
    assert_eq!(run(&older), mask, "grade saved before per-axis softness keys the same");
    assert_ne!(run(&old_soft), mask, "an old grade's Soften still counts");
}

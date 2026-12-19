//! Property and golden tests for every video transition.
//!
//! Golden fingerprints (`goldens.txt`): a 4×4 grid of mean 8-bit RGB values at p = 0.25 / 0.5 /
//! 0.75 on two procedural test frames. Re-bless after an intended change with
//! `ASSEMBLY_BLESS=1 cargo test -p assembly-render transitions::tests::golden_fingerprints`
//! and review the diff.

use assembly_geom::Vec2;
use assembly_project::{EffectDef, EffectKind, ParamKind, ParamValue, effect_defs};

use super::*;

const W: usize = 128;
const H: usize = 72;

/// Outgoing test frame: warm horizontal ramp with a checker overlay.
fn frame_a() -> Image {
    paint(W, H, |x, y| {
        let u = x / W as f32;
        let cell = W as f32 / 8.0;
        let chk = if ((x / cell).floor() as i32 + (y / cell).floor() as i32) % 2 == 0 { 0.15 } else { 0.0 };
        [0.2 + 0.7 * u + chk, 0.1 + 0.3 * (y / H as f32), 0.05 + chk, 1.0]
    })
}
/// Incoming test frame: cool vertical ramp with a bright disc.
fn frame_b() -> Image {
    paint(W, H, |x, y| {
        let v = y / H as f32;
        let d = ((x - W as f32 * 0.62).powi(2) + (y - H as f32 * 0.4).powi(2)).sqrt();
        let disc = if d < H as f32 * 0.22 { 0.6 } else { 0.0 };
        [0.05 + disc, 0.2 + 0.2 * v + disc, 0.4 + 0.5 * v, 1.0]
    })
}

fn transitions() -> impl Iterator<Item = &'static EffectDef> {
    effect_defs().iter().filter(|d| d.kind == EffectKind::VideoTransition)
}

fn mean_abs(a: &Image, b: &Image) -> f32 {
    a.px.iter().zip(&b.px).map(|(x, y)| (x - y).abs()).sum::<f32>() / a.px.len() as f32
}

#[test]
fn endpoints_are_exact_outgoing_and_incoming() {
    let (a, b) = (frame_a(), frame_b());
    for d in transitions() {
        let e = d.instance();
        assert_eq!(apply(&e, &a, &b, 0.0), a, "{} p=0 is A", d.id);
        assert_eq!(apply(&e, &a, &b, 1.0), b, "{} p=1 is B", d.id);
    }
}

#[test]
fn continuous_near_both_ends() {
    let (a, b) = (frame_a(), frame_b());
    for d in transitions() {
        let e = d.instance();
        let near_a = mean_abs(&apply(&e, &a, &b, 0.01), &a);
        let near_b = mean_abs(&apply(&e, &a, &b, 0.99), &b);
        assert!(near_a < 0.06, "{}: p=0.01 jumps away from A by {near_a}", d.id);
        assert!(near_b < 0.06, "{}: p=0.99 jumps away from B by {near_b}", d.id);
    }
}

#[test]
fn midpoint_is_a_real_transition_and_sane() {
    let (a, b) = (frame_a(), frame_b());
    for d in transitions() {
        let e = d.instance();
        for p in [0.3, 0.5, 0.7] {
            let m = apply(&e, &a, &b, p);
            assert_eq!((m.w, m.h), (W, H));
            assert!(m.px.iter().all(|v| v.is_finite()), "{} p={p}: non-finite", d.id);
            assert!(m.px.chunks(4).all(|c| (-1e-4..=1.0 + 1e-4).contains(&c[3])), "{} p={p}: alpha out of range", d.id);
            assert!(m.px.iter().all(|v| *v > -0.3 && *v < 50.0), "{} p={p}: wild values", d.id);
        }
        let m = apply(&e, &a, &b, 0.5);
        let (da, db) = (mean_abs(&m, &a), mean_abs(&m, &b));
        assert!(da > 0.005 && db > 0.005, "{}: midpoint equals one side (ΔA {da}, ΔB {db})", d.id);
    }
}

#[test]
fn deterministic() {
    let (a, b) = (frame_a(), frame_b());
    for d in transitions() {
        let e = d.instance();
        assert_eq!(apply(&e, &a, &b, 0.37), apply(&e, &a, &b, 0.37), "{}", d.id);
    }
}

#[test]
fn no_nan_on_degenerate_inputs() {
    let clear = Image::new(W, H);
    let (a, b) = (frame_a(), frame_b());
    let tiny_a = Image::filled(1, 1, [1.0, 0.0, 0.0, 1.0]);
    let tiny_b = Image::filled(1, 1, [0.0, 0.0, 1.0, 1.0]);
    let odd_a = Image::filled(3, 2, [0.5, 0.5, 0.0, 1.0]);
    let odd_b = Image::filled(3, 2, [0.0, 0.5, 0.5, 1.0]);
    for d in transitions() {
        let e = d.instance();
        for p in [f32::NAN, -1.0, 1e-6, 0.25, 0.5, 0.999_999, 2.0] {
            for (x, y) in [(&a, &clear), (&clear, &b), (&tiny_a, &tiny_b), (&odd_a, &odd_b)] {
                let m = apply(&e, x, y, p);
                assert!(m.px.iter().all(|v| v.is_finite()), "{} p={p} {}x{}", d.id, x.w, x.h);
            }
        }
        // a single-sided fade from nothing ends exactly on B
        assert_eq!(apply(&e, &clear, &b, 1.0), b);
    }
}

/// A non-default value for a parameter (to check every parameter is wired).
fn changed(def: &assembly_project::ParamDef) -> Option<ParamValue> {
    Some(match (&def.kind, &def.default) {
        (ParamKind::Float { min, max, .. }, ParamValue::Float(v)) => {
            let hi = if *max > 1e5 { v * 2.0 + 10.0 } else { *max };
            let target = if (hi - v).abs() > (v - min).abs() { v + (hi - v) * 0.5 } else { v - (v - min) * 0.5 };
            // pixel sizes are authored for 1080p; keep them meaningful on the small test frame
            ParamValue::Float(if def.id == "border_width" {
                6.0
            } else if matches!(&def.kind, ParamKind::Float { unit: "px", .. }) && *v > 20.0 {
                v * 0.25
            } else {
                target
            })
        }
        (ParamKind::Choice(opts), ParamValue::Choice(c)) => ParamValue::Choice((c + 1) % opts.len() as u32),
        (_, ParamValue::Bool(v)) => ParamValue::Bool(!v),
        (_, ParamValue::Color(c)) => ParamValue::Color([1.0 - c[0], 0.5, c[2] * 0.3, 1.0]),
        (ParamKind::Point, _) => ParamValue::Vec2(Vec2::new(12.0, 9.0)),
        (ParamKind::Angle, ParamValue::Float(v)) => ParamValue::Float(v + 70.0),
        _ => return None,
    })
}

#[test]
fn every_parameter_changes_the_picture() {
    let (a, b) = (frame_a(), frame_b());
    let mut failures = Vec::new();
    for d in transitions() {
        let mut base = d.instance();
        // make shape/border parameters observable on the small test frame
        let mut set = |id: &str, v: ParamValue| {
            if let Some(p) = base.params.get_mut(id) {
                p.value = v;
            }
        };
        if d.id == "shape_dissolve" {
            set("size", ParamValue::Float(16.0));
            set("shape", ParamValue::Choice(3));
        }
        // Start / End remap the progress before the pixel function runs (`Transition::progress`;
        // pixel-tested in the render lib tests)
        for pd in d.params.iter().filter(|pd| ![assembly_project::vtransition::START_PERCENT, assembly_project::vtransition::END_PERCENT].contains(&pd.id)) {
            let Some(v) = changed(pd) else { continue };
            let mut base = base.clone();
            if pd.id == "border_color"
                && let Some(bw) = base.params.get_mut("border_width")
            {
                bw.value = ParamValue::Float(6.0);
            }
            let base = base;
            let mut e = base.clone();
            e.params.get_mut(pd.id).unwrap().value = v;
            if pd.id == "border_width" {
                // a border only shows if it differs from the content
                if let Some(c) = e.params.get_mut("border_color") {
                    c.value = ParamValue::Color([0.0, 1.0, 0.0, 1.0]);
                }
            }
            let differs = [0.2, 0.35, 0.5, 0.65, 0.8].iter().any(|&p| mean_abs(&apply(&base, &a, &b, p), &apply(&e, &a, &b, p)) > 1e-4);
            if !differs {
                failures.push(format!("{}.{}", d.id, pd.id));
            }
        }
    }
    assert!(failures.is_empty(), "parameters with no visible effect: {failures:?}");
}

#[test]
fn directions_differ() {
    let (a, b) = (frame_a(), frame_b());
    for d in transitions().filter(|d| d.param("direction").is_some()) {
        let mut renders = Vec::new();
        for dir in 0..4 {
            let mut e = d.instance();
            e.params.get_mut("direction").unwrap().value = ParamValue::Choice(dir);
            renders.push(apply(&e, &a, &b, 0.4));
        }
        assert!(mean_abs(&renders[1], &renders[3]) > 1e-3, "{}: East vs West identical", d.id);
    }
}

#[test]
fn wipe_border_and_centre() {
    let (a, b) = (frame_a(), frame_b());
    let def = assembly_project::find_effect("iris_round").unwrap();
    let mut e = def.instance();
    e.params.get_mut("border_width").unwrap().value = ParamValue::Float(3.0);
    e.params.get_mut("border_color").unwrap().value = ParamValue::Color([0.0, 1.0, 0.0, 1.0]);
    let m = apply(&e, &a, &b, 0.4);
    let green = m.px.chunks(4).filter(|c| c[1] > 0.9 && c[0] < 0.1 && c[2] < 0.1).count();
    assert!(green > 20, "border drawn ({green} px)");
    // centre at the top-left: the incoming clip shows there first
    let mut e = def.instance();
    e.params.get_mut("center").unwrap().value = ParamValue::Vec2(Vec2::new(0.0, 0.0));
    let m = apply(&e, &a, &b, 0.2);
    assert_eq!(m.get(1, 1), b.get(1, 1));
    assert_eq!(m.get(W - 2, H - 2), a.get(W - 2, H - 2));
    // half-resolution parameters scale with the image
    let half = apply_scaled(&def.instance(), &a, &b, 0.5, 0.5);
    assert!(half.px.iter().all(|v| v.is_finite()));
}

#[test]
fn linear_wipe_reveals_from_the_trailing_side() {
    let (a, b) = (frame_a(), frame_b());
    let e = assembly_project::find_effect("linear_wipe").unwrap().instance(); // 90° = left → right
    let m = apply(&e, &a, &b, 0.5);
    assert_eq!(m.get(2, 10), b.get(2, 10));
    assert_eq!(m.get(W - 3, 10), a.get(W - 3, 10));
}

/// TRN-056: Wipe sweeps from its Direction edge and draws a border / anti-aliased edge.
#[test]
fn wipe_direction_border_and_antialias() {
    let (a, b) = (frame_a(), frame_b());
    let def = assembly_project::find_effect("wipe").unwrap();
    for (dir, b_at, a_at) in
        [(0u32, (W / 2, 2), (W / 2, H - 3)), (1, (W - 3, H / 2), (2, H / 2)), (2, (W / 2, H - 3), (W / 2, 2)), (3, (2, H / 2), (W - 3, H / 2))]
    {
        let mut e = def.instance();
        e.params.get_mut("direction").unwrap().value = ParamValue::Choice(dir);
        let m = apply(&e, &a, &b, 0.5);
        assert_eq!(m.get(b_at.0, b_at.1), b.get(b_at.0, b_at.1), "direction {dir}: B at the starting edge");
        assert_eq!(m.get(a_at.0, a_at.1), a.get(a_at.0, a_at.1), "direction {dir}: A at the far edge");
    }
    // From West, 4 px green border: a green column band right of the B side
    let mut e = def.instance();
    e.params.get_mut("border_width").unwrap().value = ParamValue::Float(4.0);
    e.params.get_mut("border_color").unwrap().value = ParamValue::Color([0.0, 1.0, 0.0, 1.0]);
    let m = apply(&e, &a, &b, 0.5);
    let green_cols = (0..W).filter(|&x| (0..H).all(|y| m.get(x, y)[1] > 0.95 && m.get(x, y)[0] < 0.05)).count();
    assert!((2..=5).contains(&green_cols), "{green_cols} solid border columns");
    // anti-aliasing: High blends more edge pixels than Off
    let partial = |aa: u32| {
        let mut e = def.instance();
        e.params.get_mut("antialias").unwrap().value = ParamValue::Choice(aa);
        let m = apply(&e, &a, &b, 0.5);
        (0..W).filter(|&x| m.get(x, 10) != a.get(x, 10) && m.get(x, 10) != b.get(x, 10)).count()
    };
    assert!(partial(3) > partial(0), "High {} vs Off {}", partial(3), partial(0));
}

#[test]
fn push_moves_frames_by_the_eased_distance() {
    let (a, b) = (frame_a(), frame_b());
    let mut e = assembly_project::find_effect("push").unwrap().instance();
    e.params.get_mut("motion_blur").unwrap().value = ParamValue::Float(0.0);
    let m = apply(&e, &a, &b, 0.5); // eased 0.5 → half a frame, from the west
    for x in [4usize, 20, 28] {
        let want = b.get(x + W / 2, 12);
        let got = m.get(x, 12);
        assert!(want.iter().zip(got).all(|(p, q)| (p - q).abs() < 1e-3), "x={x}: {got:?} vs {want:?}");
    }
}

#[test]
fn modern_and_legacy_ids_are_distinct_renders() {
    let (a, b) = (frame_a(), frame_b());
    for (modern, legacy) in [("push", "push_legacy"), ("clock_wipe", "clock_wipe_legacy"), ("cross_zoom", "cross_zoom_legacy"), ("whip", "whip_legacy")] {
        let m = apply(&assembly_project::find_effect(modern).unwrap().instance(), &a, &b, 0.4);
        let l = apply(&assembly_project::find_effect(legacy).unwrap().instance(), &a, &b, 0.4);
        assert!(mean_abs(&m, &l) > 1e-4, "{modern} vs {legacy}");
    }
    // the legacy dissolves keep their exact maths
    let e = assembly_project::find_effect("cross_dissolve_legacy").unwrap().instance();
    let m = apply(&e, &a, &b, 0.25);
    let want = a.clone().lerp(&b, 0.25);
    assert!(mean_abs(&m, &want) < 1e-6);
}

// ---------------------------------------------------------------------------------------------
// Golden fingerprints

fn fingerprint(img: &Image) -> String {
    let mut s = String::new();
    for by in 0..4 {
        for bx in 0..4 {
            let mut acc = [0.0f32; 3];
            let (x0, x1, y0, y1) = (bx * W / 4, (bx + 1) * W / 4, by * H / 4, (by + 1) * H / 4);
            for y in y0..y1 {
                for x in x0..x1 {
                    let c = img.get(x, y);
                    for k in 0..3 {
                        acc[k] += c[k];
                    }
                }
            }
            let n = ((x1 - x0) * (y1 - y0)) as f32;
            for v in acc {
                s.push_str(&format!("{:02x}", ((v / n).clamp(0.0, 1.0) * 255.0).round() as u8));
            }
        }
    }
    s
}

fn golden_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/transitions/goldens.txt")
}

#[test]
fn golden_fingerprints() {
    let (a, b) = (frame_a(), frame_b());
    let mut lines = Vec::new();
    for d in transitions() {
        let e = d.instance();
        for p in [0.25f32, 0.5, 0.75] {
            lines.push(format!("{} {p:.2} {}", d.id, fingerprint(&apply(&e, &a, &b, p))));
        }
    }
    let path = golden_path();
    if std::env::var_os("ASSEMBLY_BLESS").or_else(|| std::env::var_os("FILMCRAFT_BLESS")).is_some() {
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path).expect("goldens.txt (bless with ASSEMBLY_BLESS=1)");
    let want: std::collections::HashMap<(String, String), String> = want
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            Some(((it.next()?.to_string(), it.next()?.to_string()), it.next()?.to_string()))
        })
        .collect();
    let mut bad = Vec::new();
    for l in &lines {
        let mut it = l.split_whitespace();
        let (id, p, got) = (it.next().unwrap(), it.next().unwrap(), it.next().unwrap());
        let Some(exp) = want.get(&(id.to_string(), p.to_string())) else {
            bad.push(format!("{id} {p}: no golden"));
            continue;
        };
        let bytes = |s: &str| (0..s.len() / 2).map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap_or(0) as i32).collect::<Vec<_>>();
        let (g, e) = (bytes(got), bytes(exp));
        let worst = g.iter().zip(&e).map(|(x, y)| (x - y).abs()).max().unwrap_or(255);
        if g.len() != e.len() || worst > 4 {
            bad.push(format!("{id} {p}: max Δ {worst}"));
        }
    }
    assert!(bad.is_empty(), "transition goldens differ: {bad:?}");
}

/// Contact sheets for eyeballing: `ASSEMBLY_TRANSITION_SHEETS=<dir> cargo test -p assembly-render
/// contact_sheets -- --ignored` writes one PNG per folder (rows = transitions, columns = p).
#[test]
#[ignore]
fn contact_sheets() {
    let Some(dir) = std::env::var_os("ASSEMBLY_TRANSITION_SHEETS").or_else(|| std::env::var_os("FILMCRAFT_TRANSITION_SHEETS")) else { return };
    let (cw, chh) = (192usize, 108usize);
    let a = paint(cw, chh, |x, y| {
        let u = x / cw as f32;
        let cell = cw as f32 / 8.0;
        let chk = if ((x / cell).floor() as i32 + (y / cell).floor() as i32) % 2 == 0 { 0.15 } else { 0.0 };
        [0.2 + 0.7 * u + chk, 0.1 + 0.3 * (y / chh as f32), 0.05 + chk, 1.0]
    });
    let b = paint(cw, chh, |x, y| {
        let v = y / chh as f32;
        let d = ((x - cw as f32 * 0.62).powi(2) + (y - chh as f32 * 0.4).powi(2)).sqrt();
        let disc = if d < chh as f32 * 0.22 { 0.6 } else { 0.0 };
        [0.05 + disc, 0.2 + 0.2 * v + disc, 0.4 + 0.5 * v, 1.0]
    });
    let ps = [0.1f32, 0.25, 0.4, 0.5, 0.6, 0.75, 0.9];
    let key = |d: &EffectDef| d.category.join("-").replace([' ', '&'], "");
    let mut folders: Vec<String> = transitions().map(key).collect();
    folders.dedup();
    for f in folders {
        let defs: Vec<_> = transitions().filter(|d| key(d) == f).collect();
        let (sw, sh) = (cw * ps.len(), chh * defs.len());
        let mut sheet = ::image::RgbaImage::new(sw as u32, sh as u32);
        for (r, d) in defs.iter().enumerate() {
            for (c, &p) in ps.iter().enumerate() {
                let m = apply(&d.instance(), &a, &b, p);
                let px = m.over_black_rgba8();
                for y in 0..chh {
                    for x in 0..cw {
                        let i = (y * cw + x) * 4;
                        sheet.put_pixel((c * cw + x) as u32, (r * chh + y) as u32, ::image::Rgba([px[i], px[i + 1], px[i + 2], 255]));
                    }
                }
            }
            eprintln!("{f}: row {r} = {}", d.id);
        }
        sheet.save(std::path::Path::new(&dir).join(format!("{f}.png"))).unwrap();
    }
}

/// TRN-017: the A/B thumbnails show the transition at its Start / End: a linear wipe at 0 % is all
/// A, at 100 % all B, at 50 % half each; Reverse mirrors it.
#[test]
fn placeholder_previews_draw_the_transition_at_start_and_end() {
    let e = assembly_project::find_effect("linear_wipe").unwrap().instance();
    let share_b = |img: &Image| img.px.chunks(4).filter(|c| (c[2] - PREVIEW_B[2]).abs() < 0.05).count() as f32 / (img.w * img.h) as f32;
    assert_eq!(share_b(&placeholder_preview(&e, false, 0.0, 96, 54, 0.05)), 0.0);
    assert_eq!(share_b(&placeholder_preview(&e, false, 1.0, 96, 54, 0.05)), 1.0);
    let half = share_b(&placeholder_preview(&e, false, 0.5, 96, 54, 0.05));
    assert!((0.35..0.65).contains(&half), "{half}");
    assert_eq!(share_b(&placeholder_preview(&e, true, 0.0, 96, 54, 0.05)), 0.0, "Reverse still starts on A");
}

/// TRN-027: with Show Actual Sources the A / B boxes mix the real frames through the transition:
/// a cross dissolve at 50 % averages them, at 0 % shows A; a B of another size is fitted to A.
#[test]
fn actual_source_preview_mixes_the_real_frames() {
    let e = assembly_project::find_effect("cross_dissolve").unwrap().instance();
    let a = Image::filled(96, 54, [0.8, 0.2, 0.0, 1.0]);
    let b = Image::filled(48, 27, [0.0, 0.2, 0.8, 1.0]);
    let half = preview(&e, false, 0.5, &a, &b, 0.05);
    assert_eq!((half.w, half.h), (96, 54));
    let p = half.get(40, 20);
    assert!((p[0] - 0.4).abs() < 0.02 && (p[2] - 0.4).abs() < 0.02, "{p:?}");
    assert_eq!(preview(&e, false, 0.0, &a, &b, 0.05).get(40, 20), a.get(40, 20));
    assert!((preview(&e, true, 0.0, &a, &b, 0.05).get(40, 20)[0] - 0.8).abs() < 1e-3, "Reverse still starts on A");
}

/// TRN-044 (w10): Blur Dissolve, Burn Alpha and VR Iris Wipe have a GPU mix: Blur Dissolve carries
/// the CPU's own Gaussian box passes for each side (none at the ends of its ramps), VR Iris Wipe
/// is a shape-wipe field whose edge sits on the great circle the CPU wipes along.
#[test]
fn gpu_mix_covers_blur_dissolve_burn_alpha_and_vr_iris() {
    let (w, h) = (320, 180);
    let blur = assembly_project::find_effect("blur_dissolve").unwrap().instance();
    let m = gpu_mix(&blur, 0.5, w, h, 1.0).unwrap();
    assert_eq!(m.head[0], 0.0);
    let Some([crate::gpufx::FxOp::Gaussian { rx: ax, .. }, crate::gpufx::FxOp::Gaussian { rx: bx, .. }]) = &m.blur else { panic!("{:?}", m.blur) };
    assert!(!ax.is_empty() && !bx.is_empty());
    let early = gpu_mix(&blur, 0.1, w, h, 1.0).unwrap();
    let Some([_, crate::gpufx::FxOp::Gaussian { rx, .. }]) = &early.blur else { panic!() };
    assert!(rx.len() == 3 && rx.iter().sum::<u32>() > ax.iter().sum::<u32>() / 2, "B starts fully blurred");
    assert_eq!(gpu_mix(&assembly_project::find_effect("burn_alpha").unwrap().instance(), 0.5, w, h, 1.0).unwrap().head[0], 12.0);
    let vr = assembly_project::find_effect("vr_iris_wipe").unwrap().instance();
    let m = gpu_mix(&vr, 0.5, w, h, 1.0).unwrap();
    assert_eq!((m.head[0], m.v[0][0]), (4.0, 13.0));
    // the frame centre is on the equator: a quarter turn of longitude away is a quarter circle
    let one = Image::new(1, 1);
    let t = Tx { e: &vr, a: &one, b: &one, p: 0.5, w, h, wf: w as f32, hf: h as f32, scale: 1.0 };
    let f = super::wipe::Field::of("vr_iris_wipe", &t).unwrap();
    assert!(f.at(160.0, 90.0).abs() < 1e-3);
    assert!((f.at(240.0, 90.0) - 80.0).abs() < 0.01, "{}", f.at(240.0, 90.0));
}

/// TRN-044 (w10): Cross Zoom / Zoom Blur, Flash and Light / Chroma Leak have GPU mixes (kinds 13,
/// 14, 15; the leaks carry their three light blobs), then Directional / Lens / Radial Blur, Light
/// Sweep, Solarize and Phosphor (16-21).
#[test]
fn gpu_mix_covers_zooms_flash_and_leaks() {
    let kind = |id: &str| gpu_mix(&assembly_project::find_effect(id).unwrap().instance(), 0.4, 320, 180, 1.0).map(|m| (m.head[0], m.samples.len()));
    assert_eq!(kind("cross_zoom"), Some((13.0, 0)));
    assert_eq!(kind("zoom_blur"), Some((13.0, 0)));
    assert_eq!(kind("flash"), Some((14.0, 0)));
    assert_eq!(kind("light_leak"), Some((15.0, 3)));
    assert_eq!(kind("chroma_leak"), Some((15.0, 3)));
    // the blurs and light passes of Lights & Blurs (kinds 16-21)
    for (id, k) in
        [("directional_blur_transition", 16.0), ("lens_blur", 17.0), ("radial_blur", 18.0), ("light_sweep", 19.0), ("solarize", 20.0), ("phosphor", 21.0)]
    {
        assert_eq!(kind(id), Some((k, 0)), "{id}");
    }
    // TRN-044 (w11): Burn Chroma, Flare, Stripe
    for (id, k) in [("burn_chroma", 22.0), ("flare", 23.0), ("stripe", 24.0)] {
        assert_eq!(kind(id), Some((k, 0)), "{id}");
    }
    assert_eq!(kind("glow"), None, "Glow still pre-renders");
}

//! Colour presets (Effects panel ▸ colour presets): built-in colour grade looks, and their
//! thumbnails rendered by our own colour grade on a generated preview picture.
//!
//! The presets are original work: parameter values chosen by Assembly Pro Engine contributors, named
//! descriptively (no third-party look names, LUTs or preview images). The preview picture
//! ([`preview_image`]) is procedural: a dusk sky with a sun, mountain ridges, a lake with its
//! reflection, a grey ramp down the left edge and six colour chips along the bottom, so a
//! thumbnail shows what a look does to sky, shadows, saturated colours and neutrals.

use assembly_color::srgb_to_linear;
use assembly_geom::Vec2;
use assembly_project::{EffectInstance, ParamValue, find_effect};
use assembly_time::Tick;

use crate::Image;
use crate::effects::{FxCtx, apply};

/// One preset: a colour grade instance with these parameters (the rest at their defaults).
#[derive(Clone, Debug)]
pub struct LumetriPreset {
    /// Sub-folder of colour presets.
    pub folder: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub params: Vec<(&'static str, ParamValue)>,
}

impl LumetriPreset {
    /// A colour grade effect instance configured as the preset.
    pub fn instance(&self) -> EffectInstance {
        let mut e = match find_effect("color_grade") {
            Some(def) => def.instance(),
            // A bare instance named after the effect; the preset's parameters are added below.
            None => EffectInstance {
                effect: "color_grade".into(),
                enabled: true,
                params: Default::default(),
                masks: Vec::new(),
                post_fader: false,
                essential: false,
                layer: None,
            },
        };
        for (k, v) in &self.params {
            if let Some(p) = e.params.get_mut(*k) {
                p.value = v.clone();
            }
        }
        e
    }
}

/// The preset folders in Effects panel order.
pub const FOLDERS: [&str; 5] = ["Cinematic", "Film Emulation", "Monochrome", "Camera Log", "Technical"];

fn fl(v: f64) -> ParamValue {
    ParamValue::Float(v)
}
fn rgb(r: f32, g: f32, b: f32) -> ParamValue {
    ParamValue::Color([r, g, b, 1.0])
}
/// A colour-wheel offset towards hue `deg` (0 = red, 120 = green, 240 = blue) of length `len`.
fn wheel(deg: f64, len: f64) -> ParamValue {
    let a = deg.to_radians();
    ParamValue::Vec2(Vec2::new(a.cos() * len, a.sin() * len))
}
fn curve(points: &[[f32; 2]]) -> ParamValue {
    ParamValue::Curve(points.to_vec())
}

/// Every built-in preset, by folder.
pub fn presets() -> Vec<LumetriPreset> {
    let p = |folder, name, description, params| LumetriPreset { folder, name, description, params };
    let mut v = vec![
        // ---- Cinematic
        p(
            "Cinematic",
            "Teal Shadows, Warm Skin",
            "Cyan-teal shadows and warm highlights with a little more contrast",
            vec![("shadow_tint", rgb(0.36, 0.52, 0.6)), ("highlight_tint", rgb(0.64, 0.53, 0.42)), ("contrast", fl(20.0)), ("creative_sat", fl(110.0))],
        ),
        p(
            "Cinematic",
            "Night Exterior",
            "Day for night: darker, cooler and less saturated",
            vec![("temperature", fl(-45.0)), ("exposure", fl(-0.9)), ("contrast", fl(15.0)), ("creative_sat", fl(70.0)), ("shadow_tint", rgb(0.4, 0.45, 0.62))],
        ),
        p(
            "Cinematic",
            "Golden Dusk",
            "Warm, soft late-afternoon light",
            vec![("temperature", fl(35.0)), ("tint", fl(8.0)), ("highlights", fl(-15.0)), ("vibrance", fl(20.0)), ("highlight_tint", rgb(0.66, 0.55, 0.4))],
        ),
        p("Cinematic", "Steel Blue", "Cool, desaturated and punchy", vec![("temperature", fl(-25.0)), ("saturation", fl(80.0)), ("contrast", fl(25.0))]),
        p(
            "Cinematic",
            "Hard Sun",
            "High contrast with held highlights and deep shadows",
            vec![("contrast", fl(45.0)), ("shadows", fl(-20.0)), ("highlights", fl(-25.0)), ("vibrance", fl(15.0))],
        ),
        // ---- Film Emulation
        p(
            "Film Emulation",
            "Faded Print",
            "Lifted blacks, softer contrast, muted colour",
            vec![("faded_film", fl(45.0)), ("contrast", fl(-10.0)), ("creative_sat", fl(85.0))],
        ),
        p(
            "Film Emulation",
            "Silver Retention",
            "Bleach-bypass style: desaturated with hard contrast",
            vec![("look", ParamValue::Choice(4)), ("look_intensity", fl(80.0))],
        ),
        p(
            "Film Emulation",
            "Cross Processed",
            "Yellow-green highlights and blue-lifted shadows from crossed channel curves",
            vec![
                ("curve_red", curve(&[[0.0, 0.0], [0.5, 0.56], [1.0, 1.0]])),
                ("curve_green", curve(&[[0.0, 0.02], [0.5, 0.54], [1.0, 0.98]])),
                ("curve_blue", curve(&[[0.0, 0.12], [1.0, 0.82]])),
            ],
        ),
        p("Film Emulation", "Warm Negative", "Warm print stock with gentle roll-off", vec![("look", ParamValue::Choice(2)), ("temperature", fl(10.0))]),
        // ---- Monochrome
        p("Monochrome", "Neutral Mono", "Black and white", vec![("saturation", fl(0.0))]),
        p(
            "Monochrome",
            "Hard Mono",
            "Black and white with crushed blacks and strong contrast",
            vec![("saturation", fl(0.0)), ("contrast", fl(60.0)), ("blacks", fl(-25.0))],
        ),
        p(
            "Monochrome",
            "Sepia Tone",
            "Monochrome toned warm brown",
            vec![("look", ParamValue::Choice(6)), ("wheel_midtones", wheel(30.0, 0.35)), ("wheel_highlights", wheel(45.0, 0.2))],
        ),
        p("Monochrome", "Cold Mono", "Monochrome toned cyan-blue", vec![("look", ParamValue::Choice(6)), ("wheel_midtones", wheel(210.0, 0.3))]),
        // ---- Technical
        p("Technical", "Lift Shadows", "Opens up the shadows", vec![("shadows", fl(40.0)), ("blacks", fl(10.0))]),
        p("Technical", "Protect Highlights", "Pulls highlights and whites down", vec![("highlights", fl(-40.0)), ("whites", fl(-15.0))]),
        p("Technical", "Half Saturation", "Saturation at 50 %", vec![("saturation", fl(50.0))]),
        p("Technical", "Boost Vibrance", "More colour in the less saturated areas", vec![("vibrance", fl(40.0))]),
        p(
            "Technical",
            "Legal Range Squeeze",
            "Maps full-range levels into 16–235 (video range) with a luma curve",
            vec![("curve_luma", curve(&[[0.0, 16.0 / 255.0], [1.0, 235.0 / 255.0]]))],
        ),
    ];
    // ---- Film Emulation (CLR-032): one per built-in film look, as the Look LUT
    let at = v.iter().position(|x| x.folder == "Monochrome").unwrap_or(v.len());
    let films = crate::luts::film_builtins().map(|b| {
        p("Film Emulation", b.label.as_str(), "Film emulation look (Creative ▸ Look)", vec![("look_lut", ParamValue::Text(format!("builtin:{}", b.id)))])
    });
    v.splice(at..at, films);
    // ---- Camera Log (CLR-060): one per built-in camera conversion, as its Input LUT
    let at = v.iter().position(|x| x.folder == "Technical").unwrap_or(v.len());
    let cams = crate::luts::input_builtins().map(|b| {
        p(
            "Camera Log",
            b.label.as_str(),
            "Converts camera log footage to Rec. 709 (Input LUT)",
            vec![("input_lut", ParamValue::Text(format!("builtin:{}", b.id)))],
        )
    });
    v.splice(at..at, cams);
    v
}

/// The camera log space a preset's Input LUT expects (Camera Log presets).
fn log_space(preset: &LumetriPreset) -> Option<assembly_color::ColorSpace> {
    preset.params.iter().find_map(|(k, v)| match v {
        ParamValue::Text(t) if *k == "input_lut" => crate::luts::builtins().iter().find(|b| t.strip_prefix("builtin:") == Some(b.id.as_str()))?.log_space(),
        _ => None,
    })
}

/// The preview picture as that camera would record it (log-encoded, read as Rec. 709).
fn log_preview(cs: assembly_color::ColorSpace, w: usize, h: usize) -> Image {
    let mut img = preview_image(w, h);
    for p in img.px.chunks_mut(4) {
        for c in &mut p[..3] {
            *c = srgb_to_linear(assembly_color::transform::encode_channel(*c as f64, cs.curve(), assembly_color::Range::Limited) as f32);
        }
    }
    img
}

/// The preset called `name` (case-insensitive).
pub fn find(name: &str) -> Option<LumetriPreset> {
    presets().into_iter().find(|p| p.name.eq_ignore_ascii_case(name))
}

/// The procedural preview picture (`w`×`h`, opaque, linear premultiplied like every [`Image`]).
pub fn preview_image(w: usize, h: usize) -> Image {
    let mut img = Image::new(w, h);
    let (wf, hf) = (w as f32, h as f32);
    let horizon = 0.56;
    let ramp_w = (wf * 0.05).max(2.0);
    let chips: [[f32; 3]; 6] = [[0.85, 0.12, 0.1], [0.95, 0.8, 0.1], [0.15, 0.7, 0.2], [0.1, 0.75, 0.8], [0.15, 0.25, 0.85], [0.8, 0.2, 0.75]];
    let chip_h = (hf * 0.12).max(2.0);
    let mix = |a: [f32; 3], b: [f32; 3], t: f32| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t];
    // mountain ridge heights (fraction of the height above the horizon), two layers
    let ridge = |u: f32, k: f32| 0.12 * k * (0.55 + 0.25 * (u * 7.3 + k).sin() + 0.15 * (u * 17.1 + 2.0 * k).sin() + 0.05 * (u * 41.0).sin());
    let sky = |v: f32| mix([0.98, 0.62, 0.32], [0.16, 0.3, 0.62], (1.0 - v / horizon).clamp(0.0, 1.0).powf(0.8));
    let (sun_x, sun_y, sun_r) = (0.68f32, 0.33f32, 0.07f32);
    for y in 0..h {
        for x in 0..w {
            let (u, v) = ((x as f32 + 0.5) / wf, (y as f32 + 0.5) / hf);
            let mut c = if v < horizon {
                let mut c = sky(v);
                // the sun and its glow
                let d = (((u - sun_x) * wf / hf).powi(2) + (v - sun_y).powi(2)).sqrt();
                if d < sun_r {
                    c = [1.0, 0.93, 0.7];
                } else {
                    let g = (1.0 - (d - sun_r) / 0.25).clamp(0.0, 1.0).powi(2) * 0.35;
                    c = mix(c, [1.0, 0.85, 0.55], g);
                }
                // far ridge (blue-grey), near ridge (dark green-brown)
                if horizon - v < ridge(u, 1.6) {
                    c = mix([0.36, 0.4, 0.52], c, 0.2);
                }
                if horizon - v < ridge(u, 0.9) {
                    c = mix([0.16, 0.2, 0.12], [0.3, 0.28, 0.2], ((horizon - v) / 0.12).clamp(0.0, 1.0));
                }
                c
            } else {
                // the lake: a darker, bluer reflection of the sky, rippled
                let mirror = horizon - (v - horizon);
                let ripple = 0.04 * ((v * 140.0).sin() * (u * 9.0 + v * 30.0).cos());
                let r = sky(mirror.max(0.0));
                mix(mix(r, [0.05, 0.12, 0.22], 0.45 + (v - horizon) * 0.8), [0.0; 3], 0.1 + ripple)
            };
            // grey ramp down the left edge
            if (x as f32) < ramp_w {
                let g = 1.0 - v;
                c = [g, g, g];
            }
            // colour chips along the bottom
            if (y as f32) >= hf - chip_h && (x as f32) >= ramp_w {
                let k = (((x as f32 - ramp_w) / (wf - ramp_w)) * 6.0).floor().clamp(0.0, 5.0) as usize;
                c = chips[k];
            }
            let i = (y * w + x) * 4;
            img.px[i] = srgb_to_linear(c[0].clamp(0.0, 1.0));
            img.px[i + 1] = srgb_to_linear(c[1].clamp(0.0, 1.0));
            img.px[i + 2] = srgb_to_linear(c[2].clamp(0.0, 1.0));
            img.px[i + 3] = 1.0;
        }
    }
    img
}

/// A preset's thumbnail: the preview picture graded by the preset (Rec. 709).
pub fn thumbnail(preset: &LumetriPreset, w: usize, h: usize) -> Image {
    // a camera conversion is previewed on log footage, so its thumbnail looks like normal video
    let mut img = log_space(preset).map_or_else(|| preview_image(w, h), |cs| log_preview(cs, w, h));
    let cx = FxCtx {
        t: Tick::ZERO,
        px_scale: w as f32 / 1920.0,
        seconds: 0.0,
        timecode: "",
        clip_name: "",
        project: None,
        env: None,
        working: assembly_color::WorkingSpace::Rec709,
        unclamped: false,
    };
    apply(&mut img, &preset.instance(), &cx);
    img
}

/// A grid of thumbnails (`cols` columns of `w`×`h` cells, 4 px gaps over a dark background), in
/// the order given: the Effects panel's thumbnail view of a colour presets folder.
pub fn grid(presets: &[LumetriPreset], cols: usize, w: usize, h: usize) -> Image {
    const GAP: usize = 4;
    let cols = cols.max(1);
    let rows = presets.len().div_ceil(cols).max(1);
    let (gw, gh) = (cols * (w + GAP) + GAP, rows * (h + GAP) + GAP);
    let bg = srgb_to_linear(0.11);
    let mut out = Image::filled(gw, gh, [bg, bg, bg, 1.0]);
    for (k, p) in presets.iter().enumerate() {
        let t = thumbnail(p, w, h);
        let (x0, y0) = (GAP + (k % cols) * (w + GAP), GAP + (k / cols) * (h + GAP));
        for y in 0..h {
            let src = &t.px[y * w * 4..(y + 1) * w * 4];
            let d = ((y0 + y) * gw + x0) * 4;
            out.px[d..d + w * 4].copy_from_slice(src);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_are_valid_and_change_the_picture() {
        let all = presets();
        assert!(all.len() >= 16);
        let mut names: Vec<&str> = all.iter().map(|p| p.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), all.len(), "unique names");
        let def = find_effect("color_grade").unwrap();
        for p in &all {
            let base = log_space(p).map_or_else(|| preview_image(64, 36), |cs| log_preview(cs, 64, 36));
            assert!(FOLDERS.contains(&p.folder), "{}", p.name);
            for (k, _) in &p.params {
                assert!(def.param(k).is_some(), "{}: unknown param {k}", p.name);
            }
            let t = thumbnail(p, 64, 36);
            let diff: f32 = t.px.iter().zip(&base.px).map(|(a, b)| (a - b).abs()).sum::<f32>() / base.px.len() as f32;
            assert!(diff > 0.004, "{} barely changes the picture ({diff})", p.name);
            assert!(t.px.iter().all(|v| v.is_finite()));
        }
        // Monochrome presets are monochrome (Sepia / Cold are toned: low but not zero chroma)
        let t = thumbnail(&find("Neutral Mono").unwrap(), 64, 36);
        assert!(t.px.chunks(4).all(|p| (p[0] - p[1]).abs() < 1e-3 && (p[1] - p[2]).abs() < 1e-3));
        assert!(find("neutral mono").is_some() && find("nope").is_none());
    }

    #[test]
    fn camera_log_presets_convert_log_footage_back_to_video() {
        // CLR-060: one preset per camera conversion; graded log footage lands near the original
        let cams: Vec<_> = presets().into_iter().filter(|p| p.folder == "Camera Log").collect();
        assert_eq!(cams.len(), crate::luts::input_builtins().count());
        assert!(cams.len() >= 6);
        let orig = preview_image(64, 36);
        let err = |img: &Image| img.px.iter().zip(&orig.px).map(|(a, b)| (a - b).abs()).sum::<f32>() / orig.px.len() as f32;
        for p in &cams {
            let cs = log_space(p).unwrap_or_else(|| panic!("{}: no log space", p.name));
            let (log, graded) = (log_preview(cs, 64, 36), thumbnail(p, 64, 36));
            assert!(err(&graded) < err(&log) * 0.6, "{}: {} vs log {}", p.name, err(&graded), err(&log));
        }
    }

    #[test]
    fn film_emulation_presets_set_the_look_lut() {
        // CLR-032: Film Emulation holds one preset per built-in film look
        let films: Vec<_> = presets().into_iter().filter(|p| p.params.iter().any(|(k, _)| *k == "look_lut")).collect();
        assert_eq!(films.len(), crate::luts::film_builtins().count());
        assert!(films.iter().all(|p| p.folder == "Film Emulation"));
        let e = find("Vivid Slide").unwrap().instance();
        assert_eq!(e.param("look_lut").map(|p| &p.value), Some(&ParamValue::Text("builtin:film-vivid-slide".into())));
    }

    #[test]
    fn preview_picture_has_ramp_chips_and_sky() {
        let img = preview_image(320, 180);
        let px = |x: usize, y: usize| img.get(x, y);
        assert!(px(4, 2)[0] > 0.9 && px(4, 177)[0] < 0.05, "grey ramp: white at the top, black at the bottom");
        let red = px(60, 176);
        assert!(red[0] > 0.5 && red[1] < 0.1, "a red chip: {red:?}");
        let sky = px(160, 10);
        assert!(sky[2] > sky[0], "blue sky at the top: {sky:?}");
        let grid = grid(&presets()[..5], 3, 32, 18);
        assert_eq!((grid.w, grid.h), (3 * 36 + 4, 2 * 22 + 4));
    }
}

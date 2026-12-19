//! 2D code effects (V1 item 2, `guides/code.md`): what Chat reads before writing a code layer, and
//! the data a code layer can't read itself.
//! - `code.guide`: the engine-first rule (tools first, code only for what they can't express, with
//!   a stated `why`) and six tested example effects (particles, physics, glitch, data, audio, math);
//! - `code.audioToControl`: keys a code layer's number control from the loudness of the audio under
//!   its graphic (one key per layer frame), so audio-reactive scripts react to the real sound.

use assembly_project::{SceneControl, TrackItem};
use assembly_time::Tick;
use serde_json::{Value, json};

use super::layer::{SceneRef, open};
use crate::commands::{CommandSpec, always, bad, has_seq, str_p};
use crate::{EngineError, Result, Session};

const GUIDE: &str = include_str!("../guides/code.md");

/// (name, what it is, a sample `why`, script). Original work (V1 item 2).
pub(crate) const EFFECTS: [(&str, &str, &str, &str); 6] = [
    (
        "particles",
        "A swarm of particles flies together and settles into a word. Controls: text, color, count, arrive, size.",
        "particles that land on the shape of a word",
        include_str!("../../../script-engine/clips/effects/particles.js"),
    ),
    (
        "physics",
        "Balls drop in, bounce off the floor and walls and knock into each other. Controls: balls, gravity, bounce, color, accent.",
        "balls that collide with each other (a small physics simulation)",
        include_str!("../../../script-engine/clips/effects/physics.js"),
    ),
    (
        "glitch",
        "A title tears into slices with a red/blue split and scanlines, in bursts. Controls: text, color, amount, bursts.",
        "torn slices with a per-slice color split that change every few frames",
        include_str!("../../../script-engine/clips/effects/glitch.js"),
    ),
    (
        "data-series",
        "A long data series (hundreds of values) drawn as a growing line with a moving value. Controls: values, color, grow, label.",
        "a line chart of hundreds of values from one text control",
        include_str!("../../../script-engine/clips/effects/data-series.js"),
    ),
    (
        "audio-rings",
        "Rings of bars that jump with the sound; key `level` with code.audioToControl. Controls: level, bars, color, inner.",
        "rings of bars that react to the episode's loudness",
        include_str!("../../../script-engine/clips/effects/audio-rings.js"),
    ),
    (
        "epicycles",
        "Spinning circles (a Fourier series) draw a heart. Controls: circles, color, guides, draw.",
        "circle sizes and speeds computed from a shape (Fourier series)",
        include_str!("../../../script-engine/clips/effects/epicycles.js"),
    ),
];

/// The loudest frame maps to the control's max, this many dB below it (and quieter) to its min.
const RANGE_DB: f64 = 36.0;
/// Per-frame fall of the level after a peak (1 = no fall): keeps the response from flickering.
/// ponytail: one fixed release; a `release` param when someone asks for snappier or smoother.
const RELEASE: f64 = 0.85;
/// Longest stretch of audio read at once (samples per channel at the sequence rate).
const MAX_SAMPLES: usize = 48_000 * 60 * 20;

pub(super) fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "code.guide",
            label: "Code Effects Guide",
            menu: &[],
            shortcut: None,
            params: r#"{"template":"particles"|"physics"|"glitch"|"data-series"|"audio-rings"|"epicycles"?} -> {guide, templates} or {name, about, why, code}; read-only. Read before any 2D code layer: tools first (which effects to try), code only for what they can't do, with a why"#,
            enabled: always,
            run: guide,
            journal: false,
        },
        CommandSpec {
            id: "code.audioToControl",
            label: "Audio to Code Layer Control",
            menu: &[],
            shortcut: None,
            params: r#"{item: motion graphic on the active sequence, layer: code layer, compPath?, control: a number control, clips?: [audio clip ids] (default: every audio clip under the graphic)} keys the control from the loudness, one key per layer frame (loudest = the control's max); returns keys, peakFrame"#,
            enabled: has_seq,
            run: audio_to_control,
            journal: true,
        },
    ]
}

fn guide(_: &mut Session, p: &Value) -> Result<Value> {
    let Some(name) = str_p(p, "template") else {
        let templates: Vec<Value> = EFFECTS.iter().map(|(name, about, why, _)| json!({"name": name, "about": about, "why": why})).collect();
        return Ok(json!({"guide": GUIDE, "templates": templates}));
    };
    let names: Vec<&str> = EFFECTS.iter().map(|e| e.0).collect();
    let (name, about, why, code) =
        EFFECTS.iter().find(|e| e.0 == name).ok_or_else(|| bad("code.guide", format!("no example effect `{name}` (examples: {})", names.join(", "))))?;
    Ok(json!({"name": name, "about": about, "why": why, "code": code}))
}

fn audio_to_control(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "code.audioToControl";
    let r = SceneRef::from_params(p, CMD)?;
    let SceneRef::Layer(l) = &r else { return Err(bad(CMD, "need `layer` (a code layer of the graphic `item`)")) };
    let control = str_p(p, "control").ok_or_else(|| bad(CMD, "need `control` (a number control the script declares)"))?.to_string();
    let opened = open(&s.project, l, CMD)?;
    let sc = &opened.scene;
    if sc.controls_schema.is_null() {
        return Err(bad(CMD, "the layer's controls are not loaded yet; wait a moment (or render a frame) and try again"));
    }
    let spec = sc.control_spec(&control).ok_or_else(|| bad(CMD, format!("the script declares no control {control:?}")))?;
    if spec.get("type").and_then(Value::as_str) != Some("number") || !sc.control_animatable(&control) {
        return Err(bad(CMD, format!("control {control:?} is not a number that can be keyframed")));
    }
    let lo = spec.get("min").and_then(Value::as_f64).unwrap_or(0.0);
    let hi = spec.get("max").and_then(Value::as_f64).unwrap_or(1.0);

    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let clip = seq
        .video_tracks
        .iter()
        .flat_map(|t| &t.items)
        // ponytail: a graphic placed twice is keyed from its first placement (one set of keys per layer).
        .find(|c| c.item == l.graphic)
        .ok_or_else(|| bad(CMD, "place the graphic on the active sequence first (the audio under it drives the control)"))?;
    let wanted: Option<Vec<u64>> = match p.get("clips") {
        None | Some(Value::Null) => None,
        Some(v) => Some(serde_json::from_value(v.clone()).map_err(|_| bad(CMD, "clips must be audio clip ids"))?),
    };
    // By default only what the user hears: tracks that are on, not muted, and soloed when any is.
    let solo = seq.audio_tracks.iter().any(|t| t.solo);
    let audio: Vec<&TrackItem> = seq
        .audio_tracks
        .iter()
        .filter(|t| wanted.is_some() || (t.enabled && !t.muted && (t.solo || !solo)))
        .flat_map(|t| &t.items)
        .filter(|a| match &wanted {
            Some(ids) => ids.contains(&a.id.0),
            None => a.enabled && a.range().overlaps(&clip.range()),
        })
        .collect();
    if audio.is_empty() {
        return Err(bad(CMD, "no audio clips under the graphic (or none of `clips` is an audio clip)"));
    }
    let sr = seq.settings.sample_rate.max(1);
    let rate = sc.rate.sane();
    let frames = sc.duration_frames.max(1);
    // Each layer frame's first sample on the timeline (graphic time 0 = the clip's source in).
    // ponytail: the graphic clip's speed is not followed (graphics play at 100%).
    let starts: Vec<i64> = (0..frames)
        .map(|k| {
            Tick(clip.start.0.saturating_add(opened.root_time(rate.tick_of(i64::from(k))).0).saturating_sub(clip.source_in.0)).to_units_floor(i64::from(sr))
        })
        .collect();
    let hop = ((f64::from(sr) / rate.as_f64().max(1e-9)).round() as usize).max(1);
    let (a0, a1) = (starts.iter().copied().min().unwrap_or(0), starts.iter().copied().max().unwrap_or(0).saturating_add(hop as i64));
    let len = usize::try_from(a1.saturating_sub(a0)).unwrap_or(usize::MAX);
    if len > MAX_SAMPLES {
        return Err(bad(CMD, "the layer is longer than 20 minutes of audio"));
    }
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let mut mix = [vec![0.0f32; len], vec![0.0f32; len]];
    for a in &audio {
        if let Some(b) = assembly_render::audio::clip_signal(a, a0, len, sr, &provider) {
            for (m, c) in mix.iter_mut().zip(&b) {
                for (d, x) in m.iter_mut().zip(c) {
                    *d += x;
                }
            }
        }
    }
    let rms: Vec<f64> = starts
        .iter()
        .map(|&st| {
            let i = usize::try_from(st - a0).unwrap_or(0).min(len);
            let e = (i + hop).min(len);
            let sum: f64 = (i..e).map(|j| 0.5 * (f64::from(mix[0][j]).powi(2) + f64::from(mix[1][j]).powi(2))).sum();
            (sum / (e - i).max(1) as f64).sqrt()
        })
        .collect();
    let peak = rms.iter().copied().fold(0.0, f64::max);
    if peak < 1e-5 {
        return Err(bad(CMD, "the audio under the graphic is silent"));
    }
    let peak_db = 20.0 * peak.log10();
    let mut level = 0.0f64;
    let keys: Vec<(u32, Value)> = rms
        .iter()
        .enumerate()
        .map(|(k, &x)| {
            let db = 20.0 * x.max(1e-12).log10();
            level = ((db - (peak_db - RANGE_DB)) / RANGE_DB).clamp(0.0, 1.0).max(level * RELEASE);
            let v = ((lo + level * (hi - lo)) * 1000.0).round() / 1000.0;
            (k as u32, json!(v))
        })
        .collect();
    let peak_frame = rms.iter().enumerate().fold((0, 0.0), |b, (k, &x)| if x > b.1 { (k, x) } else { b }).0;
    let first = keys.first().map(|k| k.1.clone()).unwrap_or(Value::Null);
    let n = keys.len();
    s.edit("Audio to Code Layer Control", |pr, _| {
        r.edit(pr, CMD, |sc| {
            sc.controls.insert(control.clone(), SceneControl { value: first, keys, ease: Default::default() });
            Ok(())
        })
    })?;
    Ok(json!({"item": l.graphic.0, "layer": l.layer, "control": control, "keys": n, "peakFrame": peak_frame}))
}

#[cfg(all(test, unix))]
mod tests {
    use std::time::{Duration, Instant};

    use assembly_motion_engine as ec;
    use assembly_render::scene3d::{code_layer_frame, layer_key, stop_all};
    use assembly_scene::HelperConfig;
    use ec::project::code::CodeLayer;
    use ec::time::{FrameRate as EcRate, Tick as EcTick};

    use super::*;

    #[test]
    fn guide_teaches_tools_first_and_every_example_has_a_why() {
        let mut s = Session::default();
        let g = s.execute("code.guide", json!({})).unwrap();
        let text = g["guide"].as_str().unwrap();
        for must in ["tools first", "`why`", "CC Particle World", "Audio Spectrum", "code.audioToControl", "never code"] {
            assert!(text.contains(must), "guide lacks {must:?}");
        }
        assert!(text.len() < 10_000, "the guide stays short ({} bytes)", text.len());
        let list = g["templates"].as_array().unwrap();
        assert_eq!(list.len(), EFFECTS.len());
        for (name, _, why, code) in EFFECTS {
            let t = s.execute("code.guide", json!({"template": name})).unwrap();
            assert_eq!((t["code"].as_str(), t["why"].as_str()), (Some(code), Some(why)), "{name}");
            assert!(why.chars().count() >= 12, "{name}: why too short for layer.newCode");
            assert!(code.contains("export function render"), "{name}");
        }
        assert!(s.execute("code.guide", json!({"template": "nope"})).unwrap_err().to_string().contains("particles"));
    }

    fn picture(name: &str, code: &str, (w, h): (u32, u32), t: f64) -> Vec<u8> {
        let sc = super::super::code_layer::scene_of(&CodeLayer::new(code), (w, h), EcRate::FPS_30, EcTick::from_seconds_f64(4.0)).unwrap();
        let key = layer_key(7_000, name.len() as u64 * 31 + w as u64);
        let f = code_layer_frame(key, &sc, Tick::from_seconds_f64(t), (w, h));
        assert!(assembly_scene::status::failure(key.0).is_none(), "{name}: {:?}", assembly_scene::status::failure(key.0));
        f.to_rgba8()
    }

    /// Every example runs in the real helper: it draws something, moves, and gives the same pixels
    /// from a fresh helper (frames are a function of the frame number). Stills land in
    /// `$APPA_CODE_EFFECT_STILLS` when set (for looking at them).
    #[test]
    fn real_helper_examples_draw_animate_and_are_deterministic() {
        if HelperConfig::locate().is_err() {
            eprintln!("scene helper not built; skipping");
            return;
        }
        let size = (320, 180);
        for (name, _, _, code) in EFFECTS {
            stop_all();
            let check = Session::default().execute("scene3d.check", json!({"code": code, "frames": 120})).unwrap();
            assert_eq!(check["ok"], true, "{name}: {check}");
            assert_eq!(check["warnings"], json!([]), "{name}: {check}");
            let a = picture(name, code, size, 1.0);
            let b = picture(name, code, size, 2.5);
            let drawn = |px: &[u8]| px.chunks_exact(4).filter(|p| p[3] > 0).count();
            assert!(drawn(&a) > 200 && drawn(&b) > 200, "{name}: draws ({} / {} px)", drawn(&a), drawn(&b));
            assert_ne!(a, b, "{name}: animates");
            stop_all();
            assert_eq!(picture(name, code, size, 2.5), b, "{name}: same frame, same pixels");
            if let Ok(dir) = std::env::var("APPA_CODE_EFFECT_STILLS") {
                for (t, px) in [(1.0, &a), (2.5, &b)] {
                    let img = assembly_testkit::golden::Rgba8 { w: size.0, h: size.1, px: px.clone() };
                    let _ = assembly_testkit::golden::write_png(&std::path::Path::new(&dir).join(format!("{name}-{t}.png")), &img);
                }
            }
        }
        stop_all();
    }

    /// Cost numbers for docs/code-effects.md: ms per 1080p frame (median of 15, warm helper).
    /// `cargo test -p assembly-engine --lib code_effects -- --ignored --nocapture`.
    #[test]
    #[ignore = "measurement, prints numbers"]
    fn measure_examples_at_1080p() {
        for (name, _, _, code) in EFFECTS {
            stop_all();
            let _ = picture(name, code, (1920, 1080), 0.0);
            let mut ms: Vec<f64> = (0..15)
                .map(|k| {
                    let t0 = Instant::now();
                    let _ = picture(name, code, (1920, 1080), 0.2 + f64::from(k) * 0.2);
                    t0.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            ms.sort_by(f64::total_cmp);
            println!("{name}: {} bytes (~{} tokens), {:.1} ms/frame at 1920x1080", code.len(), code.len() / 4, ms[7]);
        }
        stop_all();
        // The tools route for comparison: one built-in particle effect on a solid, whole Program frame.
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"name": "S", "fps": 30.0, "width": 1920, "height": 1080})).unwrap();
        let item = s.execute("podcast.graphic.new", json!({"name": "P", "duration": 4})).unwrap()["item"].as_u64().unwrap();
        let cmds = json!({"item": item, "commands": [
            {"id": "layer.newSolid", "params": {"name": "Sparks", "color": "#000000"}},
            {"id": "effect.apply", "params": {"effect": "CC Particle World", "layers": ["Sparks"]}}]});
        s.execute("podcast.graphic.command", cmds.clone()).unwrap();
        for (label, t) in [("Program frame with the tools route (CC Particle World)", true), ("Program frame, empty graphic", false)] {
            if !t {
                s.execute("edit.undo", json!({})).unwrap();
            }
            let mut ms: Vec<f64> = (0..15)
                .map(|k| {
                    s.set_playhead(assembly_time::FrameRate::FPS_30.tick_of(6 + k * 6));
                    let t0 = Instant::now();
                    let _ = s.render_program(1.0);
                    t0.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            ms.sort_by(f64::total_cmp);
            println!("{label}: {} bytes of commands, {:.1} ms/frame", if t { cmds.to_string().len() } else { 0 }, ms[7]);
            // The look-vs-look still: the tools route next to particles-1.png from the test above.
            if let (true, Ok(dir)) = (t, std::env::var("APPA_CODE_EFFECT_STILLS")) {
                s.set_playhead(assembly_time::FrameRate::FPS_30.tick_of(30));
                let f = s.render_program(1.0 / 6.0).unwrap(); // 320x180, as the example stills
                let img = assembly_testkit::golden::Rgba8 { w: f.w as u32, h: f.h as u32, px: f.to_rgba8() };
                let _ = assembly_testkit::golden::write_png(&std::path::Path::new(&dir).join("tools-cc-particle-world-1.png"), &img);
            }
        }
    }

    /// The audio under the graphic keys the control: loud where the tone plays (first second),
    /// falling to the control's min after it; one key per layer frame; one Undo.
    #[test]
    fn real_helper_audio_keys_a_code_control() {
        if HelperConfig::locate().is_err() {
            eprintln!("scene helper not built; skipping");
            return;
        }
        stop_all();
        let mut s = Session::default();
        let tone = s.execute("file.newBarsAndTone", json!({"seconds": 1})).unwrap()["item"].as_u64().unwrap();
        s.execute("file.newSequenceFromClip", json!({"items": [tone]})).unwrap();
        s.set_playhead(Tick::ZERO);
        let item = s.execute("podcast.graphic.add", json!({"title": "T", "subtitle": "S", "duration": 3})).unwrap()["item"].as_u64().unwrap();
        let (_, _, why, code) = EFFECTS[4];
        let layer = s.execute("compose3d.addCodeLayer", json!({"item": item, "code": code, "why": why})).unwrap()["layer"].as_u64().unwrap();
        let p = json!({"item": item, "layer": layer, "control": "level"});
        let deadline = Instant::now() + Duration::from_secs(20);
        let r = loop {
            match s.execute("code.audioToControl", p.clone()) {
                Err(e) if e.to_string().contains("not loaded") && Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                other => break other.unwrap(),
            }
        };
        let opened = open(&s.project, &super::super::layer::SceneLayer { graphic: assembly_project::ItemId(item), comp_path: vec![], layer }, "t").unwrap();
        // 3 s at the sequence's rate (bars and tone: 24 fps); the tone is the first second.
        let frames = opened.scene.duration_frames;
        let fps = opened.scene.rate.as_f64();
        assert_eq!(r["keys"], (3.0 * fps).round() as u32, "{r}");
        assert!((r["peakFrame"].as_f64().unwrap()) < fps, "{r}");
        let v = s.execute("podcast.graphic.inspect", json!({"item": item})).unwrap();
        let row = v["layers"].as_array().unwrap().iter().find(|l| l["id"] == layer).cloned().unwrap();
        assert_eq!(row["code"]["controls"]["level"]["keys"].as_array().unwrap().len(), frames as usize);
        let at = |f: u32| opened.scene.control_at("level", f).and_then(|v| v.as_f64()).unwrap();
        assert!(at(10) > 0.95 && at(frames - 2) < 0.05, "loud {} quiet {}", at(10), at(frames - 2));
        // Bad calls.
        for bad in [
            json!({"item": item, "layer": layer, "control": "bars"}),
            json!({"item": item, "layer": layer, "control": "nope"}),
            json!({"item": item, "control": "level"}),
        ] {
            assert!(s.execute("code.audioToControl", bad.clone()).is_err(), "{bad}");
        }
        s.execute("edit.undo", json!({})).unwrap();
        let v = s.execute("podcast.graphic.inspect", json!({"item": item})).unwrap();
        let row = v["layers"].as_array().unwrap().iter().find(|l| l["id"] == layer).cloned().unwrap();
        assert_eq!(row["code"]["controls"]["level"]["keys"], json!([]));
        // A muted track is not heard, so it doesn't drive the control.
        s.edit_sequence("mute", |q, _, _| {
            q.audio_tracks.iter_mut().for_each(|t| t.muted = true);
            Ok(())
        })
        .unwrap();
        let e = s.execute("code.audioToControl", p.clone()).unwrap_err().to_string();
        assert!(e.contains("no audio clips"), "{e}");
        // Nor is a track that is off.
        s.edit_sequence("off", |q, _, _| {
            q.audio_tracks.iter_mut().for_each(|t| (t.muted, t.enabled) = (false, false));
            Ok(())
        })
        .unwrap();
        assert!(s.execute("code.audioToControl", p.clone()).unwrap_err().to_string().contains("no audio clips"));
        // With another track soloed, the tone's track is not heard; soloing it too brings it back.
        s.edit_sequence("solo", |q, _, _| {
            q.audio_tracks.iter_mut().for_each(|t| t.enabled = true);
            let mut other = q.audio_tracks[0].clone();
            other.id.0 = q.audio_tracks.iter().chain(&q.video_tracks).map(|t| t.id.0).max().unwrap() + 1;
            (other.items, other.solo) = (Vec::new(), true);
            q.audio_tracks.push(other);
            Ok(())
        })
        .unwrap();
        assert!(s.execute("code.audioToControl", p.clone()).unwrap_err().to_string().contains("no audio clips"));
        s.edit_sequence("solo both", |q, _, _| {
            q.audio_tracks.iter_mut().for_each(|t| t.solo = true);
            Ok(())
        })
        .unwrap();
        s.execute("code.audioToControl", p.clone()).unwrap();
        stop_all();
    }
}

//! The reference editor audio-effect set through engine commands: listed with folders by
//! `effects.list`, applicable as clip effects (`effects.apply`) and track effects
//! (`mixer.addInsert`), parameters settable by id, and the sequence still renders.

use super::*;
use assembly_project::ParamValue;
use assembly_project::effect::PREMIERE_AUDIO_EFFECTS;
use serde_json::json;

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

fn a1_clip(s: &Session) -> u64 {
    s.active_sequence().unwrap().audio_tracks[0].items[0].id.0
}

fn render(s: &Session, frames: usize) -> assembly_frame::AudioBuffer {
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    assembly_render::audio::mix_sequence(&s.project, s.active_sequence().unwrap(), 0, frames, &provider)
}

#[test]
fn effects_list_has_every_audio_effect_in_its_folder() {
    let mut s = demo();
    let list = s.execute("effects.list", json!({})).unwrap();
    let arr = list.as_array().unwrap();
    for id in PREMIERE_AUDIO_EFFECTS {
        let e = arr.iter().find(|e| e["id"] == id).unwrap_or_else(|| panic!("{id} not listed"));
        assert_eq!(e["kind"], "Audio", "{id}");
        assert_eq!(e["category"][0], "Audio Effects", "{id}");
    }
    let folder = |id: &str| arr.iter().find(|e| e["id"] == id).unwrap()["category"][1].clone();
    assert_eq!(folder("tube_compressor"), "Amplitude and Compression");
    assert_eq!(folder("chorus_flanger"), "Modulation");
    assert_eq!(folder("binauralizer"), "Special");
    assert!(folder("volume_a").is_null(), "loose item");
}

#[test]
fn every_audio_effect_applies_to_clips_and_tracks_and_renders() {
    let mut s = demo();
    let clip = a1_clip(&s);
    for id in PREMIERE_AUDIO_EFFECTS {
        let n0 = s.active_sequence().unwrap().find_item(ClipId(clip)).unwrap().1.effects.len();
        s.execute("effects.apply", json!({"clips": [clip], "effect": id})).unwrap_or_else(|e| panic!("{id}: {e}"));
        let it = s.active_sequence().unwrap().find_item(ClipId(clip)).unwrap().1.clone();
        assert_eq!(it.effects.len(), n0 + 1, "{id}");
        assert_eq!(it.effects.last().unwrap().effect, id);
        assert!(assembly_render::audio_fx::supported(id), "{id}");
        s.execute("mixer.addInsert", json!({"strip": "A1", "effect": id})).unwrap_or_else(|e| panic!("{id}: {e}"));
        let b = render(&s, 2400);
        assert_eq!(b.frames(), 2400);
        assert!(b.channels.iter().flatten().all(|v| v.is_finite()), "{id}: non-finite mix");
        s.execute("mixer.removeInsert", json!({"strip": "A1", "slot": 0})).unwrap();
        s.execute("effects.remove", json!({"clip": clip, "index": n0})).unwrap();
    }
}

#[test]
fn parameters_are_set_by_id_and_change_the_sound() {
    let mut s = demo();
    let clip = a1_clip(&s);
    let before = render(&s, 4800);
    let peak = |b: &assembly_frame::AudioBuffer| b.channels.iter().flatten().fold(0.0f32, |a, v| a.max(v.abs()));
    assert!(peak(&before) > 1e-3, "the demo has audio on A1");
    // Mute (a loose item) silences the clip.
    s.execute("effects.apply", json!({"clips": [clip], "effect": "Mute"})).unwrap();
    let it = s.active_sequence().unwrap().find_item(ClipId(clip)).unwrap().1.clone();
    let idx = it.effects.iter().position(|e| e.effect == "mute").unwrap();
    s.execute("effects.setParam", json!({"clip": clip, "effect": idx, "param": "mute", "value": true})).unwrap();
    let it = s.active_sequence().unwrap().find_item(ClipId(clip)).unwrap().1.clone();
    assert_eq!(it.effects[idx].param("mute").unwrap().value, ParamValue::Bool(true));
    // the clip's own signal (other tracks of the demo keep playing)
    let it = s.active_sequence().unwrap().find_item(ClipId(clip)).unwrap().1.clone();
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let a0 = it.start.to_units_floor(48000);
    let sig = assembly_render::audio::clip_signal(&it, a0, 4800, 48000, &provider).unwrap();
    let pk = sig.iter().flatten().fold(0.0f32, |a, v| a.max(v.abs()));
    assert!(pk < 1e-6, "muted clip peak {pk}");
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    // A track-level Graphic Equalizer, its master gain set through mixer.setInsert (A1 soloed so
    // only it is heard).
    s.execute("mixer.setStrip", json!({"strip": "A1", "solo": true})).unwrap();
    let before = render(&s, 4800);
    s.execute("mixer.addInsert", json!({"strip": "A1", "effect": "graphic_eq_30"})).unwrap();
    s.execute("mixer.setInsert", json!({"strip": "A1", "slot": 0, "params": {"gain": -12.0}})).unwrap();
    let quieter = render(&s, 4800);
    let rms = |b: &assembly_frame::AudioBuffer| {
        (b.channels.iter().flatten().map(|v| (*v as f64).powi(2)).sum::<f64>() / (b.frames() * b.channel_count()) as f64).sqrt()
    };
    let d = 20.0 * (rms(&quieter) / rms(&before)).log10();
    assert!((d + 12.0).abs() < 1.0, "master gain −12 dB → {d}");
}

#[test]
fn denoise_gain_restores_the_level() {
    let mut s = demo();
    let clip = a1_clip(&s);
    s.execute("effects.apply", json!({"clips": [clip], "effect": "DeNoise"})).unwrap();
    let idx = s.active_sequence().unwrap().find_item(ClipId(clip)).unwrap().1.effects.iter().position(|e| e.effect == "denoise").unwrap();
    s.execute("effects.setParam", json!({"clip": clip, "effect": idx, "param": "amount", "value": 0.0})).unwrap();
    let rms = |s: &Session| {
        let it = s.active_sequence().unwrap().find_item(ClipId(clip)).unwrap().1.clone();
        let provider = s.media.provider(s.project.clone(), s.services.clone());
        let a0 = (it.start + assembly_time::Tick::from_seconds_f64(1.0)).to_units_floor(48000);
        let sig = assembly_render::audio::clip_signal(&it, a0, 9600, 48000, &provider).unwrap();
        (sig.iter().flatten().map(|v| (*v as f64).powi(2)).sum::<f64>() / sig.iter().map(Vec::len).sum::<usize>().max(1) as f64).sqrt()
    };
    let flat = rms(&s);
    assert!(flat > 1e-4, "{flat}");
    s.execute("effects.setParam", json!({"clip": clip, "effect": idx, "param": "gain", "value": 6.0})).unwrap();
    let d = 20.0 * (rms(&s) / flat).log10();
    assert!((d - 6.0).abs() < 0.5, "Gain +6 dB → {d}");
}

#[test]
fn shared_names_resolve_by_track_kind() {
    let mut s = demo();
    let clip = a1_clip(&s);
    for (name, id) in [("Invert", "invert_a"), ("Volume", "volume_a"), ("Channel Volume", "channel_volume_a"), ("Balance", "balance_a")] {
        s.execute("effects.apply", json!({"clips": [clip], "effect": name})).unwrap();
        let it = s.active_sequence().unwrap().find_item(ClipId(clip)).unwrap().1.clone();
        assert_eq!(it.effects.last().unwrap().effect, id, "{name}");
    }
    // On a video clip "Invert" is still the video effect.
    let v = s.active_sequence().unwrap().video_tracks[0].items[0].id.0;
    s.execute("effects.apply", json!({"clips": [v], "effect": "Invert"})).unwrap();
    let it = s.active_sequence().unwrap().find_item(ClipId(v)).unwrap().1.clone();
    assert!(it.effects.iter().any(|e| e.effect == "invert"));
}

fn a1_level(s: &Session) -> assembly_project::Param {
    s.active_sequence().unwrap().audio_tracks[0].items[0].effect("volume").unwrap().param("level").unwrap().clone()
}

/// The timeline's clip volume rubber band: ⌘-click adds a keyframe on the line, dragging a keyframe or
/// a segment (several keyframes) moves them in one undo step, Delete removes several at once.
#[test]
fn clip_volume_rubber_band_keyframe_commands() {
    let mut s = demo();
    let clip = a1_clip(&s);
    let src_in = s.active_sequence().unwrap().audio_tracks[0].items[0].source_in;
    let at = |sec: f64| src_in.0 + Tick::from_seconds_f64(sec).0;
    let base = a1_level(&s).f64_at(Tick(at(0.0)));
    let id = |extra: Value| {
        let mut v = json!({"clip": clip, "effect": "volume", "param": "level"});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        v
    };
    for sec in [1.0, 2.0, 3.0] {
        s.execute("effects.addKeyframe", id(json!({"mediaTime": at(sec)}))).unwrap();
    }
    let p = a1_level(&s);
    assert_eq!(p.keyframes.len(), 3);
    assert!(p.keyframes.iter().all(|k| (k.value.as_f64().unwrap() - base).abs() < 1e-9), "added on the line");
    // a second add at the same media time does not toggle it away
    s.execute("effects.addKeyframe", id(json!({"mediaTime": at(1.0)}))).unwrap();
    assert_eq!(a1_level(&s).keyframes.len(), 3);
    // segment drag: two keyframes up 4 dB, one undo
    let undo = s.history.undo.len();
    s.execute("effects.shiftKeyframes", id(json!({"mediaTimes": [at(1.0), at(2.0)], "dv": 4.0}))).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1);
    let v: Vec<f64> = a1_level(&s).keyframes.iter().map(|k| k.value.as_f64().unwrap()).collect();
    assert_eq!(v, vec![base + 4.0, base + 4.0, base]);
    // keyframe drag: time and value together, clamped to the param's range, one undo
    s.execute("effects.shiftKeyframes", id(json!({"mediaTimes": [at(3.0)], "dt": Tick::from_seconds_f64(0.5).0, "dv": 1000.0}))).unwrap();
    let k = a1_level(&s).keyframes[2].clone();
    assert_eq!(k.time, Tick(at(3.5)));
    assert_eq!(k.value.as_f64(), Some(15.0), "clamped to the Volume Level maximum");
    s.undo().unwrap();
    assert_eq!(a1_level(&s).keyframes[2].time, Tick(at(3.0)));
    s.redo().unwrap();
    // delete two at once, one undo
    s.execute("effects.deleteKeyframe", id(json!({"mediaTimes": [at(1.0), at(2.0)]}))).unwrap();
    assert_eq!(a1_level(&s).keyframes.len(), 1);
    s.undo().unwrap();
    assert_eq!(a1_level(&s).keyframes.len(), 3);
    // hostile / missing input: an error, nothing changes
    let before = s.project.clone();
    assert!(s.execute("effects.shiftKeyframes", id(json!({"dv": 1.0}))).is_err());
    assert!(s.execute("effects.shiftKeyframes", json!({"clip": 999_999, "effect": "volume", "param": "level", "mediaTimes": [0]})).is_err());
    s.execute("effects.shiftKeyframes", id(json!({"mediaTimes": [at(1.0)], "dt": i64::MAX, "dv": f64::MAX}))).unwrap();
    assert!(a1_level(&s).keyframes.iter().all(|k| k.value.as_f64().unwrap().is_finite()));
    s.undo().unwrap();
    assert_eq!(s.project, before);
}

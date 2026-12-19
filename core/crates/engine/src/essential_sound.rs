//! Sound cleanup commands (`soundCleanup.*`).
//!
//! Clips get an audio type (Dialogue / Music / SFX / Ambience) and per-type settings
//! ([`assembly_project::essential`]). Every change goes through one undoable edit that updates the
//! settings and reconciles the clip's essential effects, clip gain, Volume and Panner
//! ([`assembly_project::essential::apply`]), so what the panel does is ordinary clip data that the
//! mixer, playback and export render without special cases.
//!
//! | command | does |
//! |---|---|
//! | `soundCleanup.inspect` | types, settings and essential effects of the selected audio clips; presets; targets |
//! | `soundCleanup.setType` / `clearType` | assign / clear the audio type (clearing removes its effects and gain) |
//! | `soundCleanup.set` | one setting by dotted key (`repair.noise.amount`), or several (`values`) |
//! | `soundCleanup.applyPreset` / `savePreset` / `deletePreset` | built-in and user presets |
//! | `soundCleanup.autoMatch` | measure integrated loudness (BS.1770) and set the match gain to the target |
//! | `soundCleanup.generateDucking` | Volume keyframes that duck Music / Ambience under the trigger types |
//! | `audio.levels` | per-track loudness report; with `tracks`, the whole mix in one call (types, auto-match, ducking) |

use serde_json::{Value, json};

use assembly_audio_dsp::LoudnessMeter;
use assembly_project::essential::{self as es, AudioType, Preset, Section, SoundCleanup};
use assembly_project::{ClipId, ParamValue, Project, TrackItem};
use assembly_render::SourceProvider;
use assembly_time::Tick;

use crate::autosave::UserSoundPreset;
use crate::commands::{CommandSpec, always, bad, bool_p, f64_p, has_seq, str_p, with_links};
use crate::{EngineError, Result, Session};

type Run = fn(&mut Session, &Value) -> Result<Value>;
type Enabled = fn(&Session) -> std::result::Result<(), String>;

/// The audio clips a command acts on: `clips` (or `clip`), else the selection, with linked partners.
pub fn targets(s: &Session, p: &Value) -> Vec<ClipId> {
    let sel: Vec<ClipId> = match p.get("clips").and_then(Value::as_array) {
        Some(a) => a.iter().filter_map(|v| v.as_u64().map(ClipId)).collect(),
        None => match p.get("clip").and_then(Value::as_u64) {
            Some(c) => vec![ClipId(c)],
            None => s.state.selection.clone(),
        },
    };
    let Some(seq) = s.active_sequence() else { return Vec::new() };
    let all = with_links(s, &sel);
    seq.audio_tracks.iter().flat_map(|t| t.items.iter()).filter(|i| all.contains(&i.id)).map(|i| i.id).collect()
}

fn mt_of(it: &TrackItem, t: Tick) -> Tick {
    it.source_time_at(t.clamp(it.start, (it.end() - Tick(1)).max(it.start)))
}

/// Change the settings of `clips` with `f` and reconcile their effects, as one undo step (or merged
/// into the previous step with the same `merge` key while a control is dragged).
fn update(
    s: &mut Session,
    cmd: &str,
    label: &str,
    merge: Option<String>,
    clips: &[ClipId],
    f: impl Fn(&TrackItem, &mut Option<SoundCleanup>) -> std::result::Result<(), String>,
) -> Result<usize> {
    if clips.is_empty() {
        return Err(bad(cmd, "select one or more audio clips"));
    }
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let ph = s.playhead();
    let body = |p: &mut Project, _: &mut crate::EditorState| -> Result<usize> {
        let seq = p.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
        let mut n = 0;
        for it in seq.audio_tracks.iter_mut().flat_map(|t| t.items.iter_mut()).filter(|i| clips.contains(&i.id)) {
            let old = it.essential.clone();
            let mut next = old.clone();
            f(it, &mut next).map_err(|e| bad(cmd, e))?;
            if next != old {
                it.essential = next;
                let mt = mt_of(it, ph);
                es::apply(it, old.as_ref(), mt);
                n += 1;
            }
        }
        Ok(n)
    };
    match merge {
        Some(k) => s.edit_merged(label, &k, body),
        None => s.edit(label, body),
    }
}

/// Built-in presets followed by the user's.
pub fn presets(s: &Session) -> Vec<Preset> {
    let mut v = es::builtin_presets();
    v.extend(s.prefs.essential_sound.user_presets.iter().map(|u| Preset {
        name: u.name.clone(),
        kind: u.settings.kind,
        settings: u.settings.clone(),
        builtin: false,
    }));
    v
}

fn type_p(p: &Value, cmd: &str) -> Result<Option<AudioType>> {
    match str_p(p, "type") {
        None => Ok(None),
        Some(t) => AudioType::parse(t).map(Some).ok_or_else(|| bad(cmd, format!("unknown audio type `{t}` (dialogue, music, sfx, ambience)"))),
    }
}

fn clip_json(s: &Session, it: &TrackItem, track: &str) -> Value {
    let t = s.playhead();
    let level = it.effect("volume").map(|e| e.f64_at("level", mt_of(it, t))).unwrap_or(0.0);
    json!({
        "clip": it.id.0,
        "name": it.name,
        "track": track,
        "type": it.essential.as_ref().map(|e| e.kind.label()),
        "settings": it.essential.as_ref().map(SoundCleanup::to_value),
        "gainDb": it.gain_db,
        "volumeDb": level,
        "volumeAnimated": it.effect("volume").and_then(|e| e.param("level")).is_some_and(|p| p.is_animated()),
        "effects": it.effects.iter().enumerate().filter(|(_, e)| e.essential).map(|(i, e)| json!({"index": i, "effect": e.effect, "enabled": e.enabled})).collect::<Vec<_>>(),
    })
}

fn inspect(s: &mut Session, p: &Value) -> Result<Value> {
    let clips = targets(s, p);
    let mut out = Vec::new();
    let mut kinds = Vec::new();
    if let Some(seq) = s.active_sequence() {
        for (k, t) in seq.audio_tracks.iter().enumerate() {
            for it in t.items.iter().filter(|i| clips.contains(&i.id)) {
                out.push(clip_json(s, it, &format!("A{}", k + 1)));
                kinds.push(it.essential.as_ref().map(|e| e.kind));
            }
        }
    }
    kinds.dedup();
    let kind = match kinds.as_slice() {
        [Some(k)] => json!(k.label()),
        [None] | [] => Value::Null,
        _ => json!("mixed"),
    };
    let ps = presets(s);
    let by_type = |t: AudioType| ps.iter().filter(|p| p.kind == t).map(|p| json!({"name": p.name, "builtin": p.builtin})).collect::<Vec<_>>();
    Ok(json!({
        "clips": out,
        "type": kind,
        "presets": AudioType::ALL.iter().map(|t| (t.label().to_string(), json!(by_type(*t)))).collect::<serde_json::Map<_, _>>(),
        "sections": AudioType::ALL.iter().map(|t| (t.label().to_string(), json!(t.sections().iter().map(|s| s.label()).collect::<Vec<_>>()))).collect::<serde_json::Map<_, _>>(),
        "targets": AudioType::ALL.iter().map(|t| (t.label().to_string(), json!(s.prefs.audio.loudness_target(*t)))).collect::<serde_json::Map<_, _>>(),
        "eqPresets": es::EQ_PRESETS.iter().map(|p| p.name).collect::<Vec<_>>(),
        "reverbPresets": es::REVERB_PRESETS.iter().map(|p| p.name).collect::<Vec<_>>(),
    }))
}

fn set_type(s: &mut Session, p: &Value) -> Result<Value> {
    let t = type_p(p, "soundCleanup.setType")?.ok_or_else(|| bad("soundCleanup.setType", "need `type`"))?;
    let clips = targets(s, p);
    let n = update(s, "soundCleanup.setType", &format!("Set Audio Type to {}", t.label()), None, &clips, |_, e| {
        if e.as_ref().is_none_or(|x| x.kind != t) {
            *e = Some(SoundCleanup::new(t));
        }
        Ok(())
    })?;
    Ok(json!({"clips": n, "type": t.label()}))
}

fn clear_type(s: &mut Session, p: &Value) -> Result<Value> {
    let clips = targets(s, p);
    let n = update(s, "soundCleanup.clearType", "Clear Audio Type", None, &clips, |_, e| {
        *e = None;
        Ok(())
    })?;
    Ok(json!({"clips": n}))
}

fn set(s: &mut Session, p: &Value) -> Result<Value> {
    let mut kv: Vec<(String, Value)> = Vec::new();
    if let Some(k) = str_p(p, "key") {
        kv.push((k.to_string(), p.get("value").cloned().ok_or_else(|| bad("soundCleanup.set", "need `value`"))?));
    }
    if let Some(m) = p.get("values").and_then(Value::as_object) {
        kv.extend(m.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    if kv.is_empty() {
        return Err(bad("soundCleanup.set", "need `key` + `value` or `values`"));
    }
    let clips = targets(s, p);
    if bool_p(p, "begin").unwrap_or(false) {
        s.history.merge_key = None;
    }
    let keys: Vec<&str> = kv.iter().map(|(k, _)| k.as_str()).collect();
    let merge = format!("soundCleanup:{clips:?}:{}", keys.join(","));
    let n = update(s, "soundCleanup.set", "Sound Cleanup", Some(merge), &clips, |it, e| {
        let st = e.as_mut().ok_or_else(|| format!("clip `{}` has no audio type; set one first", it.name))?;
        for (k, v) in &kv {
            st.set(k, v)?;
        }
        Ok(())
    })?;
    Ok(json!({"clips": n}))
}

fn apply_preset(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "soundCleanup.applyPreset";
    let name = str_p(p, "preset").ok_or_else(|| bad(cmd, "need `preset`"))?.to_string();
    let forced = type_p(p, cmd)?;
    let ps = presets(s);
    let clips = targets(s, p);
    let n = update(s, cmd, &format!("Apply Sound Preset {name}"), None, &clips, |it, e| {
        let kind = forced.or(e.as_ref().map(|x| x.kind)).ok_or_else(|| format!("clip `{}` has no audio type; pass `type`", it.name))?;
        let pr =
            ps.iter().rev().find(|x| x.kind == kind && x.name.eq_ignore_ascii_case(&name)).ok_or_else(|| format!("no {} preset `{name}`", kind.label()))?;
        *e = Some(es::with_preset(e.as_ref(), pr));
        Ok(())
    })?;
    Ok(json!({"clips": n, "preset": name}))
}

fn save_preset(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "soundCleanup.savePreset";
    let name = str_p(p, "name").map(str::trim).filter(|n| !n.is_empty()).ok_or_else(|| bad(cmd, "need `name`"))?.to_string();
    let clips = targets(s, p);
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let mut st =
        clips.iter().find_map(|c| seq.find_item(*c).and_then(|(_, i)| i.essential.clone())).ok_or_else(|| bad(cmd, "select a clip with an audio type"))?;
    if es::builtin_presets().iter().any(|b| b.kind == st.kind && b.name.eq_ignore_ascii_case(&name)) {
        return Err(bad(cmd, format!("`{name}` is a built-in preset name")));
    }
    st.preset = name.clone();
    st.loudness = es::Loudness { enabled: st.loudness.enabled, ..Default::default() };
    st.volume = Default::default();
    st.mute = false;
    let kind = st.kind;
    let mut prefs = s.prefs.clone();
    prefs.essential_sound.user_presets.retain(|u| !(u.settings.kind == kind && u.name.eq_ignore_ascii_case(&name)));
    prefs.essential_sound.user_presets.push(UserSoundPreset { name: name.clone(), settings: st });
    s.set_prefs(prefs).map_err(|e| EngineError::Other(format!("saving preferences: {e}")))?;
    // the clips now show the saved preset
    let _ = update(s, cmd, "Save Sound Preset", None, &clips, |_, e| {
        if let Some(x) = e.as_mut().filter(|x| x.kind == kind) {
            x.preset = name.clone();
        }
        Ok(())
    });
    Ok(json!({"name": name, "type": kind.label()}))
}

fn delete_preset(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "soundCleanup.deletePreset";
    let name = str_p(p, "name").or_else(|| str_p(p, "preset")).ok_or_else(|| bad(cmd, "need `name`"))?.to_string();
    let kind = type_p(p, cmd)?;
    let mut prefs = s.prefs.clone();
    let before = prefs.essential_sound.user_presets.len();
    prefs.essential_sound.user_presets.retain(|u| !(u.name.eq_ignore_ascii_case(&name) && kind.is_none_or(|k| k == u.settings.kind)));
    if prefs.essential_sound.user_presets.len() == before {
        return Err(bad(cmd, format!("no user preset `{name}` (built-in presets cannot be deleted)")));
    }
    s.set_prefs(prefs).map_err(|e| EngineError::Other(format!("saving preferences: {e}")))?;
    Ok(json!({"deleted": name}))
}

// ------------------------------------------------------------------------------------- loudness

/// Integrated loudness (LUFS) of a clip's own signal (clip gain + clip effects) over its whole
/// timeline range, or `None` when it is silent / has no audio.
pub fn clip_loudness(item: &TrackItem, sr: u32, sources: &dyn SourceProvider) -> Option<f64> {
    clip_meter(item, sr, sources).map(|m| m.integrated()).filter(|v| v.is_finite())
}

/// A BS.1770 meter fed a clip's own signal (clip gain + clip effects) over its timeline range.
fn clip_meter(item: &TrackItem, sr: u32, sources: &dyn SourceProvider) -> Option<LoudnessMeter> {
    let a0 = item.start.to_units_floor(sr as i64);
    let a1 = item.end().to_units_floor(sr as i64);
    let mut meter = LoudnessMeter::new(sr as f64, 2);
    let mut pos = a0;
    while pos < a1 {
        let n = (a1 - pos).min(sr as i64) as usize;
        let [l, r] = assembly_render::audio::clip_signal(item, pos, n, sr, sources)?;
        meter.process(&[&l, &r]);
        pos += n as i64;
    }
    Some(meter)
}

/// `clip.loudness {clip, effect?}`: integrated loudness, loudness range and true peak of a clip's
/// signal (the Loudness Meter effect's readout in Effect Controls). With `effect` (an effect index)
/// it measures the signal at that slot (clip gain + the effects before it); when that effect is a
/// Loudness Meter the reply adds its `targetLufs` and `offTargetLu` (integrated − target).
/// Null values: silent.
pub(crate) fn clip_loudness_query(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "clip.loudness";
    let c = crate::commands::clip_p(p, "clip").ok_or_else(|| bad(cmd, "need `clip`"))?;
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let it = seq.audio_tracks.iter().flat_map(|t| t.items.iter()).find(|i| i.id == c).ok_or_else(|| bad(cmd, "no such audio clip"))?;
    let sr = seq.settings.sample_rate.max(1);
    let mut at = it.clone();
    let mut target = None;
    if let Some(v) = p.get("effect") {
        let idx = v
            .as_u64()
            .and_then(|i| usize::try_from(i).ok())
            .filter(|&i| i < at.effects.len())
            .ok_or_else(|| bad(cmd, "`effect` must be an effect index of the clip"))?;
        target = at.effects.get(idx).filter(|e| e.effect == "loudness_radar").map(|e| e.f64_at("target", Tick::ZERO));
        at.effects.truncate(idx);
    }
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let m = clip_meter(&at, sr, &provider);
    let num = |v: Option<f64>| v.filter(|x| x.is_finite()).map_or(Value::Null, |x| json!(x));
    let integrated = m.as_ref().map(LoudnessMeter::integrated).filter(|x| x.is_finite());
    let mut r = json!({
        "clip": c.0,
        "integratedLufs": num(integrated),
        "rangeLu": num(m.as_ref().map(LoudnessMeter::loudness_range)),
        "truePeakDbtp": num(m.as_ref().map(LoudnessMeter::true_peak_dbtp)),
    });
    if let Some(t) = target {
        r["targetLufs"] = json!(t);
        r["offTargetLu"] = num(integrated.map(|i| i - t));
    }
    Ok(r)
}

/// Integrated loudness (LUFS) of a whole audio track's mixer input (summed clip audio, clip gain
/// and clip effects, pre-fader) over the span of its enabled clips, or `None` when the track has
/// no audible clip audio (empty or silent).
pub fn track_loudness(project: &Project, track: &assembly_project::Track, sr: u32, sources: &dyn SourceProvider) -> Option<f64> {
    track_measure(project, track, sr, sources).map(|(lufs, _)| lufs)
}

/// Integrated loudness (LUFS) and true peak (dBTP) of a track's input, before its fader.
pub fn track_measure(project: &Project, track: &assembly_project::Track, sr: u32, sources: &dyn SourceProvider) -> Option<(f64, f64)> {
    let a0 = track.items.iter().filter(|i| i.enabled).map(|i| i.start.to_units_floor(sr as i64)).min()?;
    let a1 = track.items.iter().filter(|i| i.enabled).map(|i| i.end().to_units_floor(sr as i64)).max()?;
    if a1 <= a0 {
        return None;
    }
    let mut meter: Option<LoudnessMeter> = None;
    let mut pos = a0;
    while pos < a1 {
        let n = (a1 - pos).min(sr as i64) as usize;
        let buf = assembly_render::audio::track_input(project, track, pos, n, sr, sources);
        let m = meter.get_or_insert_with(|| LoudnessMeter::new(sr as f64, buf.channels.len().max(1)));
        let refs: Vec<&[f32]> = buf.channels.iter().map(Vec::as_slice).collect();
        m.process(&refs);
        pos += n as i64;
    }
    meter.map(|m| (m.integrated(), m.true_peak_dbtp())).filter(|v| v.0.is_finite())
}

fn auto_match(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "soundCleanup.autoMatch";
    let clips = targets(s, p);
    let target_p = f64_p(p, "target");
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let sr = seq.settings.sample_rate.max(1);
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    // measure first (read-only), then write every match in one undo step
    let mut matches: Vec<(ClipId, f64, f64, f64)> = Vec::new(); // clip, measured (without match gain), target, new match gain
    let mut report = Vec::new();
    for it in seq.audio_tracks.iter().flat_map(|t| t.items.iter()).filter(|i| clips.contains(&i.id)) {
        let Some(st) = it.essential.as_ref() else {
            report.push(json!({"clip": it.id.0, "skipped": "no audio type"}));
            continue;
        };
        let target = target_p.unwrap_or_else(|| s.prefs.audio.loudness_target(st.kind)).clamp(-60.0, 0.0);
        let Some(l) = clip_loudness(it, sr, &provider) else {
            report.push(json!({"clip": it.id.0, "skipped": "silent"}));
            continue;
        };
        // the clip gain (including any earlier match gain) applies linearly after the effects
        let current = st.loudness_gain_db();
        let measured = l - current;
        let gain = assembly_audio_dsp::normalize_gain_db(measured, target);
        matches.push((it.id, measured, target, gain));
        report.push(json!({"clip": it.id.0, "measuredLufs": measured, "targetLufs": target, "gainDb": gain}));
    }
    if matches.is_empty() {
        return Err(bad(cmd, "no clips with an audio type and audible audio in the selection"));
    }
    let ids: Vec<ClipId> = matches.iter().map(|m| m.0).collect();
    update(s, cmd, "Auto-Match Loudness", None, &ids, |it, e| {
        if let (Some(st), Some(m)) = (e.as_mut(), matches.iter().find(|m| m.0 == it.id)) {
            st.loudness.enabled = true;
            st.loudness.measured_lufs = Some(m.1);
            st.loudness.target_lufs = Some(m.2);
            st.loudness.gain_db = m.3;
        }
        Ok(())
    })?;
    Ok(json!({"clips": report}))
}

// ------------------------------------------------------------------------------------- ducking

/// Analysis hop and smoothing window of the ducking detector.
const DUCK_HOP_S: f64 = 0.01;
const DUCK_WINDOW_HOPS: usize = 5;
/// Ignore trigger blips shorter than this; bridge pauses between words shorter than this.
const DUCK_MIN_ON_S: f32 = 0.1;
const DUCK_BRIDGE_S: f32 = 0.25;

/// Level envelope (dBFS, 10 ms hops, 50 ms centred window) of the summed trigger clips over
/// timeline samples `[a0, a1)`.
fn trigger_envelope(triggers: &[&TrackItem], a0: i64, a1: i64, sr: u32, sources: &dyn SourceProvider) -> Vec<f32> {
    let hop = ((sr as f64 * DUCK_HOP_S).round() as usize).max(1);
    let hops = ((a1 - a0).max(0) as usize).div_ceil(hop);
    let mut power = vec![0.0f64; hops];
    let chunk = hop * 100;
    let mut pos = a0;
    while pos < a1 {
        let n = ((a1 - pos) as usize).min(chunk);
        let mut sum = [vec![0.0f32; n], vec![0.0f32; n]];
        for t in triggers {
            if let Some(b) = assembly_render::audio::clip_signal(t, pos, n, sr, sources) {
                for c in 0..2 {
                    for (d, x) in sum[c].iter_mut().zip(&b[c]) {
                        *d += x;
                    }
                }
            }
        }
        let base = ((pos - a0) as usize) / hop;
        for (k, i) in (0..n).step_by(hop).enumerate() {
            let e = (i + hop).min(n);
            let pw: f64 = (i..e).map(|j| 0.5 * ((sum[0][j] as f64).powi(2) + (sum[1][j] as f64).powi(2))).sum::<f64>() / (e - i) as f64;
            if let Some(p) = power.get_mut(base + k) {
                *p = pw;
            }
        }
        pos += n as i64;
    }
    let h = DUCK_WINDOW_HOPS / 2;
    (0..hops)
        .map(|k| {
            let (lo, hi) = (k.saturating_sub(h), (k + h + 1).min(hops));
            let m = power[lo..hi].iter().sum::<f64>() / (hi - lo) as f64;
            (10.0 * m.max(1e-12).log10()).max(-120.0) as f32
        })
        .collect()
}

fn generate_ducking(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "soundCleanup.generateDucking";
    let clips = targets(s, p);
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let sr = seq.settings.sample_rate.max(1);
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let all: Vec<&TrackItem> = seq.audio_tracks.iter().flat_map(|t| t.items.iter()).collect();
    let mut plans: Vec<(ClipId, Vec<(Tick, f64)>, f64)> = Vec::new();
    let mut report = Vec::new();
    for it in all.iter().copied().filter(|i| clips.contains(&i.id)) {
        let Some(st) = it.essential.as_ref().filter(|e| e.kind.has(Section::Ducking)) else { continue };
        let d = &st.ducking;
        let triggers: Vec<&TrackItem> = all
            .iter()
            .copied()
            .filter(|o| o.id != it.id && o.enabled && o.range().overlaps(&it.range()))
            .filter(|o| match o.essential.as_ref() {
                Some(e) => !e.mute && d.against.contains(&e.kind),
                None => d.against_untyped,
            })
            .collect();
        let (a0, a1) = (it.start.to_units_floor(sr as i64), it.end().to_units_floor(sr as i64));
        let env = trigger_envelope(&triggers, a0, a1, sr, &provider);
        let thr = assembly_audio_dsp::ducking::sensitivity_threshold_db(d.sensitivity as f32);
        let regions = assembly_audio_dsp::ducking::activity(&env, DUCK_HOP_S as f32, thr, DUCK_MIN_ON_S, DUCK_BRIDGE_S);
        let start_s = a0 as f64 / sr as f64;
        let end_s = a1 as f64 / sr as f64;
        let abs: Vec<(f64, f64)> = regions.iter().map(|(x, y)| (start_s + x, start_s + y)).collect();
        let lvl = it.effect("volume").and_then(|e| e.param("level"));
        let base = match lvl {
            Some(p) if p.is_animated() => p.keyframes.iter().filter_map(|k| k.value.as_f64()).fold(f64::NEG_INFINITY, f64::max),
            Some(p) => p.value.as_f64().unwrap_or(0.0),
            None => 0.0,
        };
        let kfs = assembly_audio_dsp::ducking::duck_keyframes(&abs, start_s, end_s, base, d.reduce_db, d.fade_s);
        let ticks: Vec<(Tick, f64)> = kfs.iter().map(|(t, v)| (Tick::from_seconds_f64(*t).clamp(it.start, it.end()), *v)).collect();
        report.push(json!({
            "clip": it.id.0,
            "triggers": triggers.iter().map(|t| t.id.0).collect::<Vec<_>>(),
            "regions": abs.iter().map(|(a, b)| json!([a, b])).collect::<Vec<_>>(),
            "keyframes": ticks.iter().map(|(t, v)| json!({"time": t.0, "seconds": t.seconds(), "levelDb": v})).collect::<Vec<_>>(),
        }));
        plans.push((it.id, ticks, base));
    }
    if plans.is_empty() {
        return Err(bad(cmd, "select Music or Ambience clips (ducking applies to those types)"));
    }
    write_level_keys(s, "Generate Ducking Keyframes", &plans)?;
    Ok(json!({"clips": report}))
}

// ------------------------------------------------------------------------------------- music under speech (`audio.levels`)

/// `audio.levels` music curve (2026-12-03, quick test + hypothesis recipe: the old curve was one long 8 dB dip with no
/// fades and a hard stop, Claude alone ducked 11-16 dB with lifts and fades): music dips under each spoken phrase and
/// lifts between phrases (pauses of at least `PHRASE_GAP_S`; shorter ones stay ducked so it never pumps on every
/// breath), with `PHRASE_RAMP_S` ramps; fades in at its first frame and out at its last. The depth is the caller's;
/// only the intelligibility floor is enforced (speech at least `FLOOR_DB` over the music under it).
const PHRASE_GAP_S: f32 = 0.8;
const PHRASE_RAMP_S: f64 = 0.3;
/// Speech over the music under it, at least (dB, median levels while speaking).
pub(crate) const FLOOR_DB: f64 = 10.0;
/// The depth editors usually pick (reported, never applied unasked).
pub(crate) const USUAL_DUCK_DB: [f64; 2] = [11.0, 16.0];
const FADE_IN_S: f64 = 1.0;
const FADE_OUT_S: f64 = 2.0;
/// Level a fade starts from / ends at (dB on the Volume level).
const FADE_FLOOR_DB: f64 = -60.0;

fn median(mut v: Vec<f32>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f32::total_cmp);
    v.get(v.len() / 2).map(|x| f64::from(*x))
}

/// Value of piecewise-linear keys `(t, v)` at `t` (`base` with no keys; held before the first and after the last).
fn keys_at(keys: &[(f64, f64)], base: f64, t: f64) -> f64 {
    let Some(first) = keys.first() else { return base };
    if t <= first.0 {
        return first.1;
    }
    for w in keys.windows(2) {
        if let [a, b] = w
            && t <= b.0
        {
            let k = if b.0 > a.0 { (t - a.0) / (b.0 - a.0) } else { 1.0 };
            return a.1 + (b.1 - a.1) * k;
        }
    }
    keys.last().map_or(base, |k| k.1)
}

/// The music's whole level curve: the duck `keys` plus a fade in over `[start, start + fi]` and out over
/// `[end - fo, end]` (dB-linear from / to `FADE_FLOOR_DB` below the curve), as keys at every corner.
fn with_fades(keys: &[(f64, f64)], base: f64, start: f64, end: f64, fi: f64, fo: f64) -> Vec<(f64, f64)> {
    let fade = |t: f64| {
        let mut g = 0.0;
        if fi > 0.0 && t < start + fi {
            g += FADE_FLOOR_DB * (1.0 - ((t - start) / fi).clamp(0.0, 1.0));
        }
        if fo > 0.0 && t > end - fo {
            g += FADE_FLOOR_DB * ((t - (end - fo)) / fo).clamp(0.0, 1.0);
        }
        g
    };
    let mut ts: Vec<f64> = keys.iter().map(|k| k.0).chain([start, start + fi, end - fo, end]).filter(|t| *t >= start && *t <= end).collect();
    ts.sort_by(f64::total_cmp);
    ts.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    if fi <= 0.0 && fo <= 0.0 {
        return keys.to_vec();
    }
    ts.into_iter().map(|t| (t, (keys_at(keys, base, t) + fade(t)).max(FADE_FLOOR_DB))).collect()
}

/// Where a pause starts on this recording: the sensitivity's level, raised to `PAUSE_SHARE` of the way from the room's
/// noise (10th percentile) to the speech (90th) when the room is that loud (hypothesis recipe: phone audio with its
/// kitchen noise at -45 dB never fell under the fixed -44 dB, so 171 s of talk had 2 pauses instead of 21).
fn phrase_threshold(env: &[f32], sensitivity_db: f32) -> f32 {
    let mut v: Vec<f32> = env.iter().copied().filter(|x| *x > -100.0).collect();
    if v.len() < 100 {
        return sensitivity_db;
    }
    v.sort_by(f32::total_cmp);
    let at = |q: f32| v.get(((v.len() - 1) as f32 * q) as usize).copied().unwrap_or(sensitivity_db);
    let (noise, talk) = (at(0.1), at(0.9));
    if talk - noise < 6.0 {
        return sensitivity_db;
    }
    sensitivity_db.max(noise + PAUSE_SHARE * (talk - noise))
}

const PAUSE_SHARE: f32 = 0.3;

/// The fade lengths for a music clip: asked (or the defaults), at most a quarter of the clip each, none on an edge
/// that already has an audio transition or that touches another clip on its track (a looped bed: the music runs on).
fn fade_lengths(seq: &assembly_project::Sequence, it: &TrackItem, p: &Value) -> (f64, f64) {
    let dur = (it.end() - it.start).seconds().max(0.0);
    let frame = seq.settings.frame_rate.tick_of(1);
    let track = seq.audio_tracks.iter().find(|t| t.items.iter().any(|i| i.id == it.id));
    let touches = |start: bool| {
        track.is_some_and(|t| {
            t.items
                .iter()
                .filter(|o| o.id != it.id && o.enabled)
                .any(|o| if start { (o.end() - it.start).0.abs() <= frame.0 } else { (o.start - it.end()).0.abs() <= frame.0 })
        })
    };
    let on_edge = |start: bool| {
        touches(start) || seq.audio_tracks.iter().flat_map(|t| t.transitions.iter()).any(|x| if start { x.to == Some(it.id) } else { x.from == Some(it.id) })
    };
    let len = |key: &str, def: f64, start: bool| if on_edge(start) { 0.0 } else { f64_p(p, key).unwrap_or(def).clamp(0.0, dur / 4.0) };
    (len("fadeIn", FADE_IN_S, true), len("fadeOut", FADE_OUT_S, false))
}

/// `audio.levels`' music: for each music / ambience clip in `clips`, the speech/music measure, the depth (asked, raised
/// to the floor when needed), the phrase curve with fades, written in one undo step; returns the per-clip report.
fn music_under_speech(s: &mut Session, clips: &[ClipId], p: &Value) -> Result<Vec<Value>> {
    let asked = f64_p(p, "duck").map(f64::abs);
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let sr = seq.settings.sample_rate.max(1);
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let all: Vec<(usize, &TrackItem)> = seq.audio_tracks.iter().enumerate().flat_map(|(k, t)| t.items.iter().map(move |i| (k, i))).collect();
    let mut plans: Vec<(ClipId, Vec<(Tick, f64)>, f64)> = Vec::new();
    let mut report = Vec::new();
    for (track, it) in all.iter().copied().filter(|(_, i)| clips.contains(&i.id)) {
        let Some(st) = it.essential.as_ref().filter(|e| e.kind.has(Section::Ducking)) else { continue };
        let d = &st.ducking;
        let triggers: Vec<&TrackItem> = all
            .iter()
            .map(|(_, o)| *o)
            .filter(|o| o.id != it.id && o.enabled && o.range().overlaps(&it.range()))
            .filter(|o| match o.essential.as_ref() {
                Some(e) => !e.mute && d.against.contains(&e.kind),
                None => d.against_untyped,
            })
            .collect();
        let (a0, a1) = (it.start.to_units_floor(sr as i64), it.end().to_units_floor(sr as i64));
        let (start_s, end_s) = (a0 as f64 / sr as f64, a1 as f64 / sr as f64);
        let speech = trigger_envelope(&triggers, a0, a1, sr, &provider);
        // the music as it plays before its Volume level (clip gain and effects in)
        let music = trigger_envelope(&[it], a0, a1, sr, &provider);
        let thr = phrase_threshold(&speech, assembly_audio_dsp::ducking::sensitivity_threshold_db(d.sensitivity as f32));
        let regions = assembly_audio_dsp::ducking::activity(&speech, DUCK_HOP_S as f32, thr, DUCK_MIN_ON_S, PHRASE_GAP_S);
        let abs: Vec<(f64, f64)> = regions.iter().map(|(x, y)| (start_s + x, start_s + y)).collect();
        let lvl = it.effect("volume").and_then(|e| e.param("level"));
        let base = match lvl {
            Some(p) if p.is_animated() => p.keyframes.iter().filter_map(|k| k.value.as_f64()).fold(f64::NEG_INFINITY, f64::max),
            Some(p) => p.value.as_f64().unwrap_or(0.0),
            None => 0.0,
        };
        let hop_t = |k: usize| start_s + k as f64 * DUCK_HOP_S;
        let speaking = |t: f64| abs.iter().any(|(a, b)| t >= *a && t < *b);
        let audible = |k: usize| music.get(k).is_some_and(|v| *v > -80.0);
        let under = |curve: &dyn Fn(f64) -> f64| {
            median((0..music.len()).filter(|k| speaking(hop_t(*k)) && audible(*k)).map(|k| music[k] + curve(hop_t(k)) as f32).collect())
        };
        let speech_db = median((0..speech.len()).filter(|k| speaking(hop_t(*k))).map(|k| speech[k]).collect());
        let raw_gap = speech_db.zip(under(&|_| base)).map(|(sp, mu)| sp - mu);
        let need = raw_gap.map_or(0.0, |g| (FLOOR_DB - g).max(0.0));
        let depth = if abs.is_empty() { 0.0 } else { asked.unwrap_or(0.0).max(need) };
        let keys = if depth > 0.05 { assembly_audio_dsp::ducking::duck_keyframes(&abs, start_s, end_s, base, depth, PHRASE_RAMP_S) } else { Vec::new() };
        let (fi, fo) = fade_lengths(seq, it, p);
        let curve_keys = with_fades(&keys, base, start_s, end_s, fi, fo);
        let curve = |t: f64| keys_at(&curve_keys, base, t);
        // measured after: music under speech, music in the pauses (fades aside), speech over the music
        let under_after = under(&curve);
        let in_fade = |t: f64| t < start_s + fi || t > end_s - fo;
        // the dip itself: the level curve in the pauses over the curve under speech (fades aside); the music's own
        // swells stay out of it (measured on the music, a 15 dB duck under a louder passage read -3.3 dB)
        let curve_median = |talk: bool| {
            median((0..music.len()).filter(|k| speaking(hop_t(*k)) == talk && !in_fade(hop_t(*k)) && audible(*k)).map(|k| curve(hop_t(k)) as f32).collect())
        };
        let pauses = curve_median(false).zip(curve_median(true)).map(|(a, b)| (a - b).max(0.0));
        let lifts = if keys.is_empty() { 0 } else { abs.iter().filter(|(a, _)| *a > start_s + PHRASE_RAMP_S && *a < end_s).count().saturating_sub(1) };
        let r1 = |x: Option<f64>| x.map_or(Value::Null, round1);
        let note = match (asked, abs.is_empty()) {
            (_, true) => "no speech under this music: not ducked; fades only".to_string(),
            (Some(a), _) if need > a + 0.05 => {
                format!(
                    "asked {a:.1} dB, deepened to {depth:.1} dB so speech stays {FLOOR_DB:.0} dB over the music (it was {:.1} dB over)",
                    raw_gap.unwrap_or(0.0)
                )
            }
            (Some(a), _) => format!("ducked {a:.1} dB as asked; usual {:.0}-{:.0} dB", USUAL_DUCK_DB[0], USUAL_DUCK_DB[1]),
            (None, _) if depth > 0.05 => format!(
                "no depth asked: lowered only to the floor ({depth:.1} dB, speech {FLOOR_DB:.0} dB over the music); usual {:.0}-{:.0} dB: pass duck=<dB>",
                USUAL_DUCK_DB[0], USUAL_DUCK_DB[1]
            ),
            (None, _) => format!(
                "no depth asked: speech is already {:.1} dB over the music, so it is not ducked; usual {:.0}-{:.0} dB: pass duck=<dB>",
                raw_gap.unwrap_or(0.0),
                USUAL_DUCK_DB[0],
                USUAL_DUCK_DB[1]
            ),
        };
        let faded = |start: bool| {
            seq.audio_tracks
                .iter()
                .flat_map(|t| t.transitions.iter())
                .any(|x| if start { x.to == Some(it.id) && x.from.is_none() } else { x.from == Some(it.id) && x.to.is_none() })
        };
        let note = match (faded(true), faded(false)) {
            (true, true) => format!("{note}; its audio transitions fade it in and out"),
            (true, false) => format!("{note}; an audio transition fades it in"),
            (false, true) => format!("{note}; an audio transition fades it out"),
            _ => note,
        };
        report.push(json!({
            "clip": it.id.0, "track": format!("A{}", track + 1), "askedDb": asked.map_or(Value::Null, round1), "depthDb": round1(depth),
            "floorDb": FLOOR_DB, "speechOverMusicDb": r1(speech_db.zip(under_after).map(|(a, b)| a - b)),
            "duckDepthDb": r1(pauses), "lifts": lifts, "fadeInS": round1(fi), "fadeOutS": round1(fo), "note": note,
        }));
        let ticks: Vec<(Tick, f64)> = curve_keys.iter().map(|(t, v)| (Tick::from_seconds_f64(*t).clamp(it.start, it.end()), *v)).collect();
        plans.push((it.id, ticks, base));
    }
    if !plans.is_empty() {
        write_level_keys(s, "Music Under Speech", &plans)?;
    }
    Ok(report)
}

/// Replace the Volume level keys of each planned clip (one undo step); its ducking setting is marked on.
fn write_level_keys(s: &mut Session, label: &str, plans: &[(ClipId, Vec<(Tick, f64)>, f64)]) -> Result<()> {
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    s.edit(label, |pr, _| {
        let seq = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
        for (c, ticks, base) in plans {
            let Some((_, it)) = seq.find_item_mut(*c) else { continue };
            if let Some(e) = it.essential.as_mut() {
                e.ducking.enabled = true;
            }
            let at: Vec<(Tick, f64)> = ticks.iter().map(|(t, v)| (mt_of(it, *t), *v)).collect();
            let Some(par) = it.effect_mut("volume").and_then(|e| e.param_mut("level")) else { continue };
            par.keyframes.clear();
            par.value = ParamValue::Float(*base);
            for (mt, v) in at {
                par.put_keyframe(mt, ParamValue::Float(v));
            }
        }
        Ok(())
    })?;
    Ok(())
}

/// Ramp into and out of a [`level_range`] stretch (just outside it, so the stretch itself is fully at the new level).
pub(crate) const RANGE_RAMP_S: f64 = 0.5;

/// `sound level=dB from= to=`: each clip's Volume level curve moved by `db` over timeline seconds `[from, to]` (the
/// whole clip when open), ramped over `RANGE_RAMP_S` outside it; the rest of the curve (ducks, fades) is kept as is.
/// One undo step; returns the clips it changed.
pub(crate) fn level_range(s: &mut Session, clips: &[ClipId], from: Option<f64>, to: Option<f64>, db: f64) -> Result<Vec<u64>> {
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let (a, b) = (from.unwrap_or(f64::NEG_INFINITY), to.unwrap_or(f64::INFINITY));
    let off = |t: f64| {
        let r = RANGE_RAMP_S;
        if t < a - r || t > b + r {
            0.0
        } else if t < a {
            db * (t - (a - r)) / r
        } else if t > b {
            db * ((b + r) - t) / r
        } else {
            db
        }
    };
    let mut changed = Vec::new();
    s.edit("Music Level", |pr, _| {
        let seq = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
        for c in clips {
            let Some((_, it)) = seq.find_item_mut(*c) else { continue };
            let (cs, ce) = (it.start.seconds(), it.end().seconds());
            if a - RANGE_RAMP_S >= ce || b + RANGE_RAMP_S <= cs {
                continue;
            }
            // the corners inside the clip, in media time, with the offset there (linear between them)
            let mut pts: Vec<(Tick, f64)> = [cs, a - RANGE_RAMP_S, a, b, b + RANGE_RAMP_S, ce]
                .into_iter()
                .filter(|t| t.is_finite())
                .map(|t| t.clamp(cs, ce))
                .map(|t| (mt_of(it, Tick::from_seconds_f64(t)), off(t)))
                .collect();
            pts.sort_by_key(|p| p.0);
            pts.dedup_by_key(|p| p.0);
            // piecewise linear through `pts`, held before the first and after the last
            let off_mt = |m: Tick| {
                if let Some(p) = pts.first().filter(|p| m <= p.0) {
                    return p.1;
                }
                for w in pts.windows(2) {
                    if let [p, q] = w
                        && m <= q.0
                    {
                        let span = (q.0 - p.0).0.max(1) as f64;
                        return p.1 + (q.1 - p.1) * ((m - p.0).0 as f64 / span).clamp(0.0, 1.0);
                    }
                }
                pts.last().map_or(0.0, |p| p.1)
            };
            let Some(par) = it.effect_mut("volume").and_then(|e| e.param_mut("level")) else { continue };
            let moved = |v: f64, o: f64| (v + o).clamp(FADE_FLOOR_DB.min(v), 15.0);
            if !par.is_animated() && pts.iter().all(|p| (p.1 - db).abs() < 1e-9) {
                let v = par.value.as_f64().unwrap_or(0.0);
                par.value = ParamValue::Float(moved(v, db));
            } else {
                let add: Vec<(Tick, f64)> = pts.iter().map(|(m, o)| (*m, moved(par.f64_at(*m), *o))).collect();
                for k in par.keyframes.iter_mut() {
                    if let Some(v) = k.value.as_f64() {
                        k.value = ParamValue::Float(moved(v, off_mt(k.time)));
                    }
                }
                for (m, v) in add {
                    if par.is_animated() { par.set_at(m, ParamValue::Float(v)) } else { par.put_keyframe(m, ParamValue::Float(v)) }
                }
            }
            changed.push(c.0);
        }
        Ok(())
    })?;
    Ok(changed)
}

// ------------------------------------------------------------------------------------- levels

fn round1(x: f64) -> Value {
    if x.is_finite() { json!((x * 10.0).round() / 10.0) } else { Value::Null }
}

/// What `audio.levels` reports: each audio track's loudness (its input before the fader: clip gain, clip effects and
/// ducking keys included) and the whole mix's as delivered ([`mix_measure`]), in LUFS and dBTP.
fn level_report(s: &Session) -> Result<Value> {
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let sr = seq.settings.sample_rate.max(1);
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let mut tracks = vec![];
    for (k, t) in seq.audio_tracks.iter().enumerate().filter(|(_, t)| t.items.iter().any(|i| i.enabled)) {
        let mut kinds: Vec<&str> = t.items.iter().filter_map(|i| i.essential.as_ref().map(|e| e.kind.id())).collect();
        kinds.sort_unstable();
        kinds.dedup();
        let m = track_measure(&s.project, t, sr, &provider);
        // ducked: a Volume key inside the clip dips under its level (fade keys sit at the clip's ends or at that level),
        // or the whole clip sits under it
        let ducked = t.items.iter().any(|i| {
            i.effect("volume").and_then(|e| e.param("level")).is_some_and(|p| {
                let base = p.value.as_f64().unwrap_or(0.0);
                let n = p.keyframes.len();
                let under = |key: &assembly_project::Keyframe| key.value.as_f64().is_some_and(|v| v < base - 0.5);
                p.keyframes.iter().enumerate().any(|(k, key)| k > 0 && k + 1 < n && under(key)) || (n > 0 && p.keyframes.iter().all(under))
            })
        });
        tracks.push(json!({
            "track": format!("A{}", k + 1),
            "name": t.name,
            "type": kinds.join("+"),
            "lufs": m.map_or(Value::Null, |m| round1(m.0)),
            "truePeakDbtp": m.map_or(Value::Null, |m| round1(m.1)),
            "clips": t.items.iter().filter(|i| i.enabled).count(),
            "ducked": ducked,
        }));
    }
    let mix = mix_measure(s).map_or(json!({"lufs": null, "truePeakDbtp": null}), |(l, tp)| json!({"lufs": round1(l), "truePeakDbtp": round1(tp)}));
    Ok(json!({"tracks": tracks, "mix": mix}))
}

/// The whole mix as the export delivers it (through its -1 dBTP output ceiling, `qc::export_ceiling`): integrated
/// loudness (LUFS) and true peak (dBTP). A mix read before the ceiling showed peaks over 0 the export never has, and
/// an agent turned the whole mix down to "fix" them (v4 podcast run 2 shipped at -21.6 LUFS).
fn mix_measure(s: &Session) -> Option<(f64, f64)> {
    let seq = s.active_sequence()?;
    let sr = i64::from(seq.settings.sample_rate.max(1));
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let end = seq.duration().to_units_floor(sr);
    let mut meter: Option<LoudnessMeter> = None;
    let mut ceiling = None;
    let mut pos = 0i64;
    while pos < end {
        let n = (end - pos).min(sr * 10) as usize;
        let mut out = assembly_render::audio::mix_sequence(&s.project, seq, pos, n, &provider).channels;
        crate::qc::export_ceiling(&mut ceiling, &mut out, sr);
        let chans: Vec<&[f32]> = out.iter().map(Vec::as_slice).collect();
        meter.get_or_insert_with(|| LoudnessMeter::new(sr as f64, chans.len().max(1))).process(&chans);
        pos += n as i64;
    }
    // the ceiling's look-ahead still holds the last samples
    if let (Some(lim), Some(m)) = (ceiling.as_mut(), meter.as_mut()) {
        let mut tail = vec![vec![0.0f32; assembly_audio_dsp::AudioEffect::latency(lim)]; m.channels()];
        crate::qc::export_ceiling(&mut ceiling, &mut tail, sr);
        m.process(&tail.iter().map(Vec::as_slice).collect::<Vec<_>>());
    }
    meter.map(|m| (m.integrated(), m.true_peak_dbtp())).filter(|v| v.0.is_finite())
}

/// `loudness`: the LUFS the whole mix is brought to, `None` for `"off"` or not given.
fn loudness_p(p: &Value, cmd: &str) -> Result<Option<f64>> {
    match p.get("loudness") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(t)) if t.eq_ignore_ascii_case("off") => Ok(None),
        Some(v) => v
            .as_f64()
            .or_else(|| v.as_str().and_then(|t| t.trim().parse().ok()))
            .filter(|x| (-40.0..=-5.0).contains(x))
            .map(Some)
            .ok_or_else(|| bad(cmd, format!("loudness={v}: LUFS (-16 online, -14 loud platforms, -23 broadcast) or off"))),
    }
}

/// The whole mix to `target` LUFS as delivered, with the Mix fader (the levels and ducking under it stay as set; the
/// export's ceiling holds the peaks). A few passes, since the ceiling takes a little loudness off a pushed mix.
/// Returns the fader (dB).
fn mix_to_loudness(s: &mut Session, target: f64) -> Result<f64> {
    use assembly_project::mixer::{FADER_MAX_DB, FADER_MIN_DB};
    for _ in 0..3 {
        let Some((lufs, _)) = mix_measure(s) else { break };
        let fader = s.active_sequence().ok_or(EngineError::NoSequence)?.master_volume_db;
        let next = ((fader + target - lufs).clamp(FADER_MIN_DB, FADER_MAX_DB) * 10.0).round() / 10.0;
        if (target - lufs).abs() <= 0.3 || (next - fader).abs() < 0.05 {
            break;
        }
        s.execute("mixer.setStrip", json!({"strip": "Mix", "volumeDb": next}))?;
    }
    Ok(s.active_sequence().map_or(0.0, |q| q.master_volume_db))
}

/// `audio.levels`: the per-track loudness report; with `tracks` it first sets the whole mix in one call: each named
/// track's clips get that audio type, every clip is matched to its type's target loudness (`dialogue`, `music`, `sfx`,
/// `ambience`: LUFS; default the app's targets) and music / ambience go under the dialogue phrase by phrase
/// ([`music_under_speech`]: `duck` dB, never closer than the floor, lifts between phrases, fades in and out).
fn levels(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "audio.levels";
    let mut out = set_levels(s, p)?;
    if let Some(target) = loudness_p(p, cmd)? {
        let fader = mix_to_loudness(s, target)?;
        let report = level_report(s)?;
        out["tracks"] = report["tracks"].clone();
        out["mix"] = report["mix"].clone();
        out["mix"]["faderDb"] = round1(fader);
    }
    Ok(out)
}

/// [`levels`] before the loudness step.
fn set_levels(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "audio.levels";
    if let Some(map) = p.get("tracks") {
        let obj = map.as_object().filter(|o| !o.is_empty()).ok_or_else(|| bad(cmd, r#"tracks: {"A1": "dialogue", "A2": "music"}"#))?;
        let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
        let mut plan: Vec<(AudioType, Vec<ClipId>)> = vec![];
        for (k, v) in obj {
            let idx = k
                .strip_prefix(['A', 'a'])
                .and_then(|n| n.parse::<usize>().ok())
                .and_then(|n| n.checked_sub(1))
                .filter(|i| *i < seq.audio_tracks.len())
                .or_else(|| seq.audio_tracks.iter().position(|t| t.name == *k))
                .ok_or_else(|| bad(cmd, format!("no audio track `{k}` (A1, A2, ... or a track name)")))?;
            let t = v.as_str().and_then(AudioType::parse).ok_or_else(|| bad(cmd, format!("`{k}`: dialogue, music, sfx or ambience")))?;
            let items = seq.audio_tracks.get(idx).map(|tr| tr.items.iter().filter(|i| i.enabled).map(|i| i.id).collect()).unwrap_or_default();
            plan.push((t, items));
        }
        let duck = f64_p(p, "duck").map(f64::abs);
        for (t, clips) in plan.iter().filter(|(_, c)| !c.is_empty()) {
            update(s, cmd, &format!("Set Audio Type to {}", t.label()), None, clips, |_, e| {
                if e.as_ref().is_none_or(|x| x.kind != *t) {
                    *e = Some(SoundCleanup::new(*t));
                }
                if let (Some(d), Some(e)) = (duck, e.as_mut()) {
                    e.ducking.reduce_db = -d;
                }
                Ok(())
            })?;
            let mut ap = json!({"clips": clips});
            if let Some(x) = f64_p(p, t.id()) {
                ap["target"] = json!(x);
            }
            // a track that is silent throughout has nothing to match
            let _ = auto_match(s, &ap);
        }
        let under: Vec<ClipId> = plan.iter().filter(|(t, _)| t.has(Section::Ducking)).flat_map(|(_, c)| c.iter().copied()).collect();
        if !under.is_empty() {
            let music = music_under_speech(s, &under, p)?;
            let mut out = level_report(s)?;
            out["music"] = json!(music);
            out["usualDuckDb"] = json!(USUAL_DUCK_DB);
            return Ok(out);
        }
    }
    level_report(s)
}

fn spec(id: &'static str, label: &'static str, params: &'static str, enabled: Enabled, run: Run, journal: bool) -> CommandSpec {
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled, run, journal }
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        spec("soundCleanup.inspect", "Inspect Sound Cleanup", r#"{"clips":[id]?}"#, always, inspect, false),
        spec("soundCleanup.setType", "Set Audio Type", r#"{"clips":[id]?,"type":"dialogue|music|sfx|ambience"}"#, has_seq, set_type, true),
        spec("soundCleanup.clearType", "Clear Audio Type", r#"{"clips":[id]?}"#, has_seq, clear_type, true),
        spec(
            "soundCleanup.set",
            "Sound Cleanup Setting",
            r#"{"clips":[id]?,"key":"repair.noise.on|repair.noise.amount|repair.humHz|clarity.eqPreset|creative.reverbPreset|ducking.reduceDb|volume.levelDb|mute|…","value":any,"values":{key:value}?,"begin":bool?}"#,
            has_seq,
            set,
            true,
        ),
        spec(
            "soundCleanup.applyPreset",
            "Apply Sound Preset",
            r#"{"clips":[id]?,"preset":str,"type":"dialogue|music|sfx|ambience"?}"#,
            has_seq,
            apply_preset,
            true,
        ),
        spec("soundCleanup.savePreset", "Save Sound Preset", r#"{"clips":[id]?,"name":str}"#, has_seq, save_preset, true),
        spec("soundCleanup.deletePreset", "Delete Sound Preset", r#"{"name":str,"type":"dialogue|music|sfx|ambience"?}"#, always, delete_preset, true),
        spec("soundCleanup.autoMatch", "Auto-Match Loudness", r#"{"clips":[id]?,"target":lufs?}"#, has_seq, auto_match, true),
        spec("soundCleanup.generateDucking", "Generate Ducking Keyframes", r#"{"clips":[id]?}"#, has_seq, generate_ducking, true),
        spec(
            "audio.levels",
            "Set Audio Levels",
            r#"{"tracks":{"A1":"dialogue","A2":"music","A3":"sfx"}? (each track's clips get that audio type),"dialogue"|"music"|"sfx"|"ambience":LUFS? (target per clip; default the app's: dialogue -23, music -25, sfx -21, ambience -30; online video: dialogue -16, music -24, sfx -20),"duck":dB? (how far music/ambience dips under each spoken phrase: your call, usually 11-16; not given = only as far as speech needs to stay 10 dB over the music),"fadeIn":s?=1,"fadeOut":s?=2 (music fades; 0 = none),"loudness":LUFS|"off"? (the whole mix to this loudness with the Mix fader, e.g. -16 online)} -> {tracks:[{track, name, type, lufs, truePeakDbtp, clips, ducked}], mix:{lufs, truePeakDbtp (as exported, through its -1 dBTP ceiling), faderDb?}, music:[{clip, depthDb, speechOverMusicDb, duckDepthDb, lifts, fadeInS, fadeOutS, note}], usualDuckDb}. The whole mix in ONE call: types every clip on those tracks, matches each clip to its target loudness (clip gain), dips music/ambience under each phrase and lifts it between phrases, fades it in and out (Volume keys), and reports the measured result; without `tracks` it only reports each track's and the mix's loudness. Set levels once with it, then check once"#,
            has_seq,
            levels,
            true,
        ),
    ]
}

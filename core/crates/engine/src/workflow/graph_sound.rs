//! Deterministic sound-levelling pass (`sound.level.plan`). Measures each audio track's integrated
//! loudness and proposes per-track fader gain toward a dialogue target. Publication (per-track
//! volume plus optional sound cleanup DeNoise on dialogue clips) is one undo unit owned by the
//! runtime; see `graph_runtime::apply_sound_level`.
use crate::Session;
use assembly_project::{AudioType, ItemId};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};

type Result<T> = std::result::Result<T, String>;

/// A single levelling pass never swings a track more than this.
const MAX_GAIN_DB: f64 = 12.0;
/// Tracks already within this of the target are left untouched.
const DEAD_BAND_DB: f64 = 0.5;
/// A raise never lifts a track's true peak above this (Check edit's default limit), so levelling cannot clip.
pub const PEAK_CEILING_DBTP: f64 = -1.0;

/// Per-track gain (dB, clamped +/-12) toward `target_lufs`, or `None`/`0.0` inside the dead band.
/// `measured_lufs` is the effective loudness as it plays now (track content through the current
/// fader), so the dead band and gain compare directly against the target.
pub fn gain_toward(measured_lufs: f64, target_lufs: f64) -> f64 {
    if (target_lufs - measured_lufs).abs() <= DEAD_BAND_DB {
        return 0.0;
    }
    assembly_audio_dsp::normalize_gain_db(measured_lufs, target_lufs).clamp(-MAX_GAIN_DB, MAX_GAIN_DB)
}

/// A raise is held so the track's true peak (dBTP, as it plays now) stays at or under [`PEAK_CEILING_DBTP`]; a
/// track already over it is not raised (never lowered for that reason either). Cuts are unaffected.
pub fn peak_safe(gain_db: f64, peak_dbtp: f64) -> f64 {
    if gain_db <= 0.0 || !peak_dbtp.is_finite() {
        return gain_db;
    }
    gain_db.min((PEAK_CEILING_DBTP - peak_dbtp).max(0.0))
}

/// Measure the bound sequence's audio tracks and build the `sound_level` proposal. Runs in a
/// preparation worker: audio decode happens here, off the UI thread.
pub fn plan(s: &Session, binding: &Value, settings: &Value, flag: &AtomicBool) -> Result<Value> {
    let cancelled = |flag: &AtomicBool| if flag.load(Ordering::Acquire) { Err("Preparation cancelled".to_string()) } else { Ok(()) };
    cancelled(flag)?;
    let sequence = binding["sequence"].as_u64().map(ItemId).ok_or("Missing bound sequence")?;
    let seq = s.project.sequence(sequence).ok_or("Bound native sequence no longer exists")?;
    let denoise = settings["denoise"].as_bool().unwrap_or(false);
    let target_lufs = match settings.get("target_lufs").and_then(Value::as_f64) {
        Some(v) if v.is_finite() => v,
        _ => s.prefs.audio.loudness_target(AudioType::Dialogue),
    };
    let sr = seq.settings.sample_rate.max(1);
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let mut tracks = Vec::new();
    for track in &seq.audio_tracks {
        cancelled(flag)?;
        if track.items.iter().all(|i| !i.enabled) {
            tracks.push(json!({"track":track.id.0,"label":track.name,"skipped":"empty track"}));
            continue;
        }
        let Some((input_lufs, input_peak)) = crate::essential_sound::track_measure(&s.project, track, sr, &provider) else {
            tracks.push(json!({"track":track.id.0,"label":track.name,"skipped":"silent"}));
            continue;
        };
        // Applying the fader shifts integrated loudness (and the peak) by exactly that many dB.
        let measured_lufs = input_lufs + track.volume_db;
        let peak = input_peak + track.volume_db;
        let wanted = gain_toward(measured_lufs, target_lufs);
        let gain = peak_safe(wanted, peak);
        let mut t = json!({
            "track":track.id.0,
            "label":track.name,
            "measured_lufs":measured_lufs,
            "peak_dbtp":peak,
            "gain_db":gain,
            "before_volume_db":track.volume_db,
        });
        if gain < wanted {
            t["held_by_peak"] = json!(format!("Raised {gain:.1} dB, not {wanted:.1} dB: its peaks would pass {PEAK_CEILING_DBTP} dBTP and clip"));
        }
        tracks.push(t);
    }
    let changed = tracks.iter().filter(|t| t["gain_db"].as_f64().is_some_and(|g| g != 0.0)).count();
    let held = tracks.iter().filter(|t| t.get("held_by_peak").is_some()).count();
    let skipped = tracks.iter().filter(|t| t.get("skipped").is_some()).count();
    Ok(json!({
        "kind":"sound_level",
        "binding":binding,
        "target_lufs":target_lufs,
        "denoise":denoise,
        "tracks":tracks,
        "summary":format!("Level {changed} audio track(s) to {target_lufs:.0} LUFS{}{}", if denoise { " with DeNoise" } else { "" }, if skipped > 0 { format!(", {skipped} skipped") } else { String::new() })
            + &if held > 0 { format!("; {held} held below the target so the peaks do not clip") } else { String::new() },
        "before":format!("{} audio track(s) at current levels", seq.audio_tracks.len()),
        "after":format!("Dialogue at {target_lufs:.0} LUFS"),
    }))
}

#[cfg(test)]
mod tests {
    use super::{gain_toward, peak_safe};
    #[test]
    fn raises_stop_at_the_peak_ceiling_and_cuts_are_untouched() {
        assert_eq!(peak_safe(6.0, -20.0), 6.0); // plenty of headroom
        assert_eq!(peak_safe(6.0, -4.0), 3.0); // -4 + 3 = -1 dBTP
        assert_eq!(peak_safe(6.0, -0.3), 0.0); // already over the ceiling: not raised
        assert_eq!(peak_safe(-6.0, 0.5), -6.0); // a cut is a cut
        assert_eq!(peak_safe(4.0, f64::NEG_INFINITY), 4.0);
    }
    #[test]
    fn gain_respects_the_dead_band_and_clamps_to_twelve_db() {
        // Inside +/-0.5 dB of the target: no change.
        assert_eq!(gain_toward(-23.0, -23.0), 0.0);
        assert_eq!(gain_toward(-23.4, -23.0), 0.0);
        assert_eq!(gain_toward(-22.6, -23.0), 0.0);
        // Outside the dead band but within range: exact difference.
        assert_eq!(gain_toward(-26.0, -23.0), 3.0);
        assert_eq!(gain_toward(-19.0, -23.0), -4.0);
        // Beyond +/-12 dB: clamped.
        assert_eq!(gain_toward(-9.0, -23.0), -12.0);
        assert_eq!(gain_toward(-40.0, -23.0), 12.0);
        // Silent / unmeasurable input stays at zero.
        assert_eq!(gain_toward(f64::NEG_INFINITY, -23.0), 0.0);
    }
}

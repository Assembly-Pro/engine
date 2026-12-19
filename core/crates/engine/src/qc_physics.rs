//! `qc.physics` (the `check` verb, lane A 2026-12-03): physics only, every line labelled honestly.
//!
//! Each line says **measured** (read from the sound or the pictures), **estimated** (from the transcript or the
//! timeline data alone) or **not checked** (and why). Nothing is called fine that was not measured.
//! Checks: joins in the sound ([`crate::cut_framework`]), clicks (a join with no crossfade where the sound is not
//! quiet), true peak through the export's output ceiling, caption text (on screen, platform safe zone, contrast,
//! highlight vs the other words), faces covered by captions (the system face finder), picture gaps and linked
//! sound out of sync, and a thumbnail sequence's frame count.
//!
//! `fix: true` repairs physics only: a limiter for the true peak, a crossfade at a clicking join, a caption moved back
//! on screen. Never framing, fill, layout, colour or style. Clips and caption tracks a layout page placed (sequence
//! metadata [`PAGE_LAYOUT`], lane C) are intentional layout: never a finding, never touched.
use std::collections::HashSet;

use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bool_p, has_seq};
use crate::{EngineError, Result, Session};

const CMD: &str = "qc.physics";
/// Sequence metadata set by layout pages (lane C, `page_layout::META_CLIPS`): `{"<clip id>": {page, kind, ...},
/// "captions:<caption track id>": {...}}`. Every clip or caption track it names is intentional layout.
pub(crate) const PAGE_LAYOUT: &str = crate::page_layout::META_CLIPS;
/// The export's true-peak ceiling the check holds the mix to.
const CEILING_DBTP: f64 = -1.0;
/// Mixing is the slow part: longer sequences say "not checked" for the peak.
const MAX_MIX_SECS: f64 = 20.0 * 60.0;
/// Caption pages looked at for faces.
const FACE_SAMPLES: usize = 12;

fn r1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// The clip ids (and `captions:<track id>` keys) a layout page placed on `seq`.
pub(crate) fn page_layout(s: &Session, seq: ItemId) -> HashSet<String> {
    s.project
        .item(seq)
        .and_then(|it| it.metadata.get(PAGE_LAYOUT))
        .and_then(|raw| serde_json::from_str::<serde_json::Map<String, Value>>(raw).ok())
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default()
}

/// One check's line plus its findings.
struct Check {
    name: &'static str,
    label: &'static str,
    line: String,
    findings: Vec<Value>,
}

fn check(name: &'static str, label: &'static str, line: String) -> Check {
    Check { name, label, line, findings: vec![] }
}

/// The true peak (dBTP) of the sequence as a WAV export delivers it: the real export path (output limiter included)
/// into a temporary file, read back and deleted. The higher of the BS.1770 meter and the long-filter reading.
fn true_peak(s: &Session, seq: ItemId) -> Option<f64> {
    let path = std::env::temp_dir().join(format!("assembly-qc-peak-{}-{}.wav", std::process::id(), seq.0));
    let path_s = path.to_string_lossy().to_string();
    let settings = assembly_export::ExportSettings { format: assembly_export::Format::Wav, path: path_s, ..Default::default() };
    let provider = s.media.full_res_provider(s.project.clone(), s.services.clone());
    let done = assembly_export::export(&s.project, seq, &settings, &provider, &Default::default());
    let bytes = std::fs::read(&path).ok();
    let _ = std::fs::remove_file(&path);
    done.ok()?;
    let b = bytes?;
    // 16-bit PCM WAV as the export writes it: channels at byte 22, samples after the 44-byte header
    let ch = usize::from(u16::from_le_bytes([*b.get(22)?, *b.get(23)?])).max(1);
    let mut chans = vec![Vec::new(); ch];
    for (i, p) in b.get(44..)?.chunks_exact(2).enumerate() {
        if let Some(c) = chans.get_mut(i % ch) {
            c.push(f32::from(i16::from_le_bytes([p[0], p[1]])) / 32768.0);
        }
    }
    let sr = u32::from_le_bytes([*b.get(24)?, *b.get(25)?, *b.get(26)?, *b.get(27)?]).max(1);
    let mut m = assembly_audio_dsp::loudness::LoudnessMeter::new(f64::from(sr), ch);
    m.process(&chans.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let fine = chans.iter().map(|c| fine_true_peak(c, 0, c.len())).fold(f64::NEG_INFINITY, f64::max);
    Some(m.true_peak_dbtp().max(fine))
}

/// True peak (dBTP) as ffmpeg / SciPy read it (4x, a Kaiser-windowed sinc, beta 5, 10 input samples a side), around
/// samples above -6 dBFS: up to ~0.3 dB above the 16-tap BS.1770 meter on loud transient mixes.
fn fine_true_peak(x: &[f32], from: usize, to: usize) -> f64 {
    const UP: usize = 4;
    const TAPS: isize = 10;
    // modified Bessel function of order 0 (series), for the Kaiser window
    let i0 = |v: f64| {
        let (mut sum, mut term, mut k) = (1.0f64, 1.0f64, 1.0f64);
        while term > 1e-12 * sum && k < 50.0 {
            term *= (v / (2.0 * k)).powi(2);
            sum += term;
            k += 1.0;
        }
        sum
    };
    let beta = 5.0;
    let half = TAPS as f64;
    let mut phases = Vec::with_capacity(UP);
    for ph in 0..UP {
        let f = ph as f64 / UP as f64;
        let h: Vec<f64> = (-TAPS + 1..=TAPS)
            .map(|k| {
                let d = k as f64 - f;
                let sinc = if d.abs() < 1e-12 { 1.0 } else { (std::f64::consts::PI * d).sin() / (std::f64::consts::PI * d) };
                let r = (d / half).clamp(-1.0, 1.0);
                sinc * i0(beta * (1.0 - r * r).sqrt()) / i0(beta)
            })
            .collect();
        phases.push(h);
    }
    let mut peak = 0.0f64;
    for i in from as isize..(to as isize).min(x.len() as isize - 1) {
        let (a, b) = (x.get(i as usize).copied().unwrap_or(0.0), x.get(i as usize + 1).copied().unwrap_or(0.0));
        if a.abs() < 0.5 && b.abs() < 0.5 {
            continue;
        }
        peak = peak.max(f64::from(a.abs()));
        for h in phases.iter().skip(1) {
            let mut acc = 0.0f64;
            for (j, k) in (-TAPS + 1..=TAPS).enumerate() {
                let Some(v) = usize::try_from(i + k).ok().and_then(|t| x.get(t)) else { continue };
                acc += f64::from(*v) * h.get(j).copied().unwrap_or(0.0);
            }
            peak = peak.max(acc.abs());
        }
    }
    if peak > 0.0 { 20.0 * peak.log10() } else { f64::NEG_INFINITY }
}

/// Colour distance (CIE76 on sRGB through Lab) and luminance ratio of two colours.
fn colour_gap(a: [u8; 4], b: [u8; 4]) -> (f64, f64) {
    let lin = |c: u8| {
        let c = f64::from(c) / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    let lab = |c: [u8; 4]| {
        let (r, g, b) = (lin(c[0]), lin(c[1]), lin(c[2]));
        let x = (0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.95047;
        let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let z = (0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.08883;
        let f = |t: f64| if t > 0.008856 { t.cbrt() } else { 7.787 * t + 16.0 / 116.0 };
        (116.0 * f(y) - 16.0, 500.0 * (f(x) - f(y)), 200.0 * (f(y) - f(z)), y)
    };
    let (la, aa, ba, ya) = lab(a);
    let (lb, ab, bb, yb) = lab(b);
    let de = ((la - lb).powi(2) + (aa - ab).powi(2) + (ba - bb).powi(2)).sqrt();
    let ratio = (ya.max(yb) + 0.05) / (ya.min(yb) + 0.05);
    (de, ratio)
}

fn qc_physics(s: &mut Session, p: &Value) -> Result<Value> {
    let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let fix = bool_p(p, "fix").unwrap_or(false);
    let mut checks: Vec<Check> = Vec::new();
    let mut fixed: Vec<String> = Vec::new();

    // ---- joins: measured in the sound
    let page = page_layout(s, seq);
    let is_page = |c: &assembly_project::TrackItem| crate::page_layout::is_page_clip(&s.project, seq, c.id);
    let js = crate::cut_framework::joins(s, seq);
    let mine = crate::cut_framework::set_by_you(s, seq);
    let c = if js.is_empty() {
        check("joins", "not checked", "joins: not checked (no two analysed speech clips meet on a sound track)".into())
    } else {
        let mut c = check("joins", "measured", String::new());
        let (mut rough, mut clicks, mut unmeasured) = (0, 0, 0);
        let mut click_keys: HashSet<crate::audio_snap::Key> = HashSet::new();
        let tj = crate::cut_framework::tight_joins(s, seq);
        for j in &js {
            let mut lk = crate::cut_framework::look(s, j, &mine);
            crate::cut_framework::mark_tight(s, j, &mut lk, &tj);
            if lk.out_sound.is_none() || lk.in_sound.is_none() {
                unmeasured += 1;
                continue;
            }
            if lk.rough() {
                rough += 1;
                c.findings.push(json!({"check": "joins", "label": "measured", "at": r1(j.at), "what": crate::cut_framework::line(j, &lk), "fix": "a craft call: cut.join (the options on the line); check fix only adds a crossfade"}));
            } else if lk.tight_warn() && !lk.set_by_you {
                c.findings.push(json!({"check": "joins", "label": "measured", "at": r1(j.at), "what": crate::cut_framework::line(j, &lk), "fix": "a craft call: cut join=N with an option on the line, or keep it"}));
            }
            // a hard splice where the sound is not quiet clicks
            let loud = lk.out_db.zip(lk.in_db).is_some_and(|(a, b)| a.max(b) > -45.0);
            if !j.fade && (loud || lk.rough()) && !is_page(&j.a) && !is_page(&j.b) {
                clicks += 1;
                click_keys.insert(j.key());
                c.findings.push(json!({"check": "clicks", "label": "measured", "at": r1(j.at), "what": format!("join {} @{:.2}: a hard splice in sound (no crossfade): it clicks", j.n, j.at), "fix": "crossfade (check fix=true)"}));
            }
        }
        c.line = format!(
            "joins: measured {} joins in the sound: {} cut into sound (ROUGH), {} click risk (hard splice in sound){}",
            js.len() - unmeasured,
            rough,
            clicks,
            if unmeasured > 0 { format!("; {unmeasured} not checked (no sound analysis)") } else { String::new() }
        );
        if unmeasured > 0 && unmeasured == js.len() {
            c.label = "not checked";
        }
        if fix && clicks > 0 {
            let others: HashSet<crate::audio_snap::Key> = js.iter().map(|j| j.key()).filter(|k| !click_keys.contains(k)).collect();
            let n = crate::audio_snap::crossfade_joins(s, seq, &others);
            fixed.push(format!("crossfaded {n} clicking join(s)"));
        }
        c
    };
    checks.push(c);

    // ---- crossfades: every listed one is heard (measured: the mix with and without it)
    checks.push(crossfades_check(s, seq, fix, &mut fixed));

    // ---- true peak through the export ceiling: measured
    let dur = s.project.sequence(seq).map_or(0.0, |q| q.duration().seconds());
    let has_audio = s.project.sequence(seq).is_some_and(|q| q.audio_tracks.iter().any(|t| !t.items.is_empty()));
    let peak = if !has_audio {
        check("truePeak", "not checked", "true peak: not checked (no sound in the sequence)".into())
    } else if dur > MAX_MIX_SECS {
        check("truePeak", "not checked", format!("true peak: not checked over {:.0} min (mixing takes too long here)", MAX_MIX_SECS / 60.0))
    } else {
        match true_peak(s, seq) {
            Some(tp) if tp.is_finite() => {
                let mut c = check(
                    "truePeak",
                    "measured",
                    format!(
                        "true peak: measured {tp:.1} dBTP on a WAV export (4x oversampled, BS.1770 meter or the long-filter reading ffmpeg gives, whichever is higher; ceiling {CEILING_DBTP:.0}; AAC exports run lower still)"
                    ),
                );
                if tp > CEILING_DBTP + 0.05 {
                    c.findings.push(json!({"check": "truePeak", "label": "measured", "what": format!("true peak {tp:.1} dBTP, over {CEILING_DBTP:.0}"), "fix": "a limiter on the Mix at -1.5 (check fix=true)"}));
                    if fix && s.execute("mixer.addInsert", json!({"strip": "Mix", "effect": "hard_limiter"})).is_ok() {
                        let slot = s.project.sequence(seq).map_or(0, |q| q.master_effects.len().saturating_sub(1));
                        s.execute("mixer.setInsert", json!({"strip": "Mix", "slot": slot, "params": {"max": CEILING_DBTP - 0.5}})).ok();
                        fixed.push("added a limiter on the Mix (-1.5 dB)".into());
                    }
                }
                c
            }
            _ => check("truePeak", "not checked", "true peak: not checked (the mix could not be read)".into()),
        }
    };
    checks.push(peak);

    // ---- caption text: on screen, safe zone, contrast (measured on rendered frames), highlight vs words (style)
    let has_caps = s.project.sequence(seq).is_some_and(|q| q.caption_tracks.iter().any(|t| t.enabled && !t.captions.is_empty()));
    if has_caps {
        let mut qp = json!({});
        if let Some(pl) = p.get("platform") {
            qp["platform"] = pl.clone();
        }
        match s.execute("qc.captions", qp) {
            Ok(r) => {
                let f: Vec<Value> = r["findings"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|x| matches!(x["kind"].as_str(), Some("offscreen" | "safeZone" | "contrast")))
                    .collect();
                let (off, safe, con) = (
                    f.iter().filter(|x| x["kind"] == "offscreen").count(),
                    f.iter().filter(|x| x["kind"] == "safeZone").count(),
                    f.iter().filter(|x| x["kind"] == "contrast").count(),
                );
                let mut c = check(
                    "text",
                    "measured",
                    format!(
                        "captions: measured: {off} off screen, {safe} in the {} safe zone, {con} below 4.5:1 contrast on the picture",
                        r["platform"].as_str().unwrap_or("track")
                    ),
                );
                if let Some(sk) = r.get("skipped") {
                    c.line.push_str(&format!(" ({})", sk));
                }
                for x in f {
                    c.findings.push(json!({"check": "text", "label": "measured", "at": x["t"], "what": format!("caption {}: {} {}", x["id"], x["kind"].as_str().unwrap_or(""), x["value"]), "caption": x["id"]}));
                }
                let page_caps = s.project.sequence(seq).is_some_and(|q| q.caption_tracks.iter().any(|t| page.contains(&format!("captions:{}", t.id.0))));
                if fix && off > 0 && page_caps {
                    fixed.push("captions off screen not moved: a layout page made them (fix the page)".into());
                } else if fix && off > 0 {
                    // physics: text back on screen (the caption block re-placed inside the frame), nothing else
                    if s.execute("captions.position", json!({"at": "auto"})).is_ok() {
                        fixed.push("captions placed back on screen, clear of faces, inside the safe zone".into());
                    }
                }
                checks.push(c);
            }
            Err(e) => checks.push(check("text", "not checked", format!("captions: not checked ({e})"))),
        }
        // highlight vs the other words: the style's colours
        let styles: Vec<(usize, Option<[u8; 4]>, [u8; 4])> = s
            .project
            .sequence(seq)
            .map(|q| q.caption_tracks.iter().enumerate().map(|(i, t)| (i, t.style.highlight, t.style.color)).collect())
            .unwrap_or_default();
        let mut hl = check("highlight", "measured", String::new());
        let mut parts = vec![];
        for (i, h, base) in styles {
            match h {
                Some(h) => {
                    let (de, ratio) = colour_gap(h, base);
                    let visible = de >= 25.0 || ratio >= 1.5;
                    parts.push(format!(
                        "C{}: highlight vs words colour distance {de:.0}, luminance {ratio:.1}:1 ({})",
                        i + 1,
                        if visible { "visible" } else { "too close" }
                    ));
                    if !visible {
                        hl.findings.push(json!({"check": "highlight", "label": "measured", "what": format!("C{}: the highlighted word looks like the others (distance {de:.0}, {ratio:.1}:1)", i + 1), "fix": "a craft call: pick a highlight colour that differs (captions.setStyle highlight)"}));
                    }
                }
                None => parts.push(format!("C{}: no colour highlight (bold only)", i + 1)),
            }
        }
        hl.line = format!("highlight: measured from the caption styles: {}", parts.join("; "));
        checks.push(hl);
        // faces covered by captions: the system face finder on program frames (captions off), against each caption box
        checks.push(faces_check(s, seq));
    } else {
        checks.push(check("text", "not checked", "captions: none in this sequence".into()));
    }
    // graphics text over faces: measured by the warn line (crate::warn), not here

    // ---- picture gaps and sync: estimated from the timeline data
    if let Some(q) = s.project.sequence(seq) {
        let mut c = check("sync", "estimated", String::new());
        let fd = q.settings.frame_rate.frame_duration();
        // gaps on V1 (black between clips) and sound clips out of step with their linked picture
        let mut gaps = 0;
        // a review timeline's gaps between its shorts are its layout, not a hole
        let review = s.project.item(seq).is_some_and(|i| i.metadata.contains_key(crate::job_commands::REVIEW_LAYOUT));
        if let Some(t) = q.video_tracks.first().filter(|_| !review) {
            let mut items: Vec<_> = t.items.iter().filter(|x| x.enabled).collect();
            items.sort_by_key(|x| x.start);
            // black only where no other video track shows a picture over the gap
            let upper: Vec<_> = q.video_tracks.iter().skip(1).flat_map(|t| &t.items).filter(|x| x.enabled).collect();
            for w in items.windows(2) {
                if let [a, b] = w
                    && b.start - a.end() > fd
                {
                    let mut t0 = a.end();
                    while let Some(x) = upper.iter().filter(|x| x.start <= t0 && x.end() > t0).max_by_key(|x| x.end()) {
                        t0 = x.end();
                    }
                    if b.start - t0 <= fd {
                        continue;
                    }
                    gaps += 1;
                    c.findings.push(json!({"check": "gaps", "label": "estimated", "at": r1(t0.seconds()), "what": format!("V1 gap {:.2}-{:.2} s (black)", t0.seconds(), b.start.seconds())}));
                }
            }
        }
        let mut off = 0;
        for v in q.video_tracks.iter().flat_map(|t| &t.items) {
            let Some(l) = v.link else { continue };
            for a in q.audio_tracks.iter().flat_map(|t| &t.items).filter(|a| a.link == Some(l) && a.item == v.item) {
                let d = (a.source_in.seconds() - a.start.seconds()) - (v.source_in.seconds() - v.start.seconds());
                if d.abs() >= fd.seconds() - 1e-6 {
                    off += 1;
                    c.findings.push(json!({"check": "sync", "label": "estimated", "at": r1(v.start.seconds()), "what": format!("\"{}\": sound {:+.0} ms against its picture", v.name, d * 1000.0)}));
                }
            }
        }
        // a clip of a few frames (a remove that left a sliver): a flash on screen, as qc.sequence counts it
        let mut flash = 0;
        let thumb = s.project.item(seq).is_some_and(|i| {
            i.name.to_lowercase().contains("thumbnail") || i.metadata.get("appa.stage").is_some_and(|x| x.to_lowercase().contains("thumbnail"))
        });
        for (ti, t) in q.video_tracks.iter().enumerate().filter(|(_, t)| t.enabled && !thumb) {
            for v in t
                .items
                .iter()
                .filter(|v| v.enabled && !s.project.podcast_graphics.contains_key(&v.item) && !crate::page_layout::is_page_clip(&s.project, seq, v.id))
            {
                let frames = v.duration.0 / fd.0.max(1);
                if (frames as f64) < crate::qc::SHORT_CLIP_FRAMES {
                    flash += 1;
                    c.findings.push(json!({"check": "flash", "label": "measured", "at": r1(v.start.seconds()), "what": format!("V{} \"{}\" @{:.2}s: only {frames} frames on screen (a flash)", ti + 1, v.name, v.start.seconds()), "fix": "remove it (cut remove=[[start,end]]) or lengthen it (cut clip= edge= by=)"}));
                }
            }
        }
        c.line = format!("sync + gaps: estimated from the timeline: {off} linked clip(s) out of sync, {gaps} gap(s) on V1, {flash} flash clip(s)");
        checks.push(c);
        // a thumbnail sequence is one frame
        let name = s.project.item(seq).map(|i| i.name.to_lowercase()).unwrap_or_default();
        let stage = s.project.item(seq).and_then(|i| i.metadata.get("appa.stage")).map(|x| x.to_lowercase()).unwrap_or_default();
        if name.contains("thumbnail") || stage.contains("thumbnail") {
            let frames = (q.duration().0 as f64 / fd.0.max(1) as f64).round() as i64;
            let mut c = check("thumbnail", "measured", format!("thumbnail: {frames} frame(s)"));
            if frames != 1 {
                c.findings.push(json!({"check": "thumbnail", "label": "measured", "what": format!("a thumbnail sequence is 1 frame; this one is {frames}")}));
            }
            checks.push(c);
        }
    }

    let findings: Vec<Value> = checks.iter().flat_map(|c| c.findings.iter().cloned()).collect();
    let lines: Vec<String> = checks.iter().map(|c| c.line.clone()).collect();
    let not_checked: Vec<&str> = checks.iter().filter(|c| c.label == "not checked").map(|c| c.name).collect();
    let verdict = if findings.is_empty() {
        if not_checked.is_empty() {
            "no physics findings in what was measured".to_string()
        } else {
            format!("no physics findings in what was measured; not checked: {}", not_checked.join(", "))
        }
    } else {
        format!("{} finding(s)", findings.len())
    };
    let mut out = json!({"verdict": verdict, "lines": lines, "findings": findings, "scope": "physics only: framing, fill, layout and style are craft calls and are not judged here"});
    if fix {
        out["fixed"] = json!(fixed);
    }
    Ok(out)
}

/// Listed audio transitions that are not heard: off their join (stranded by a move), or making no difference to the mix.
/// Measured with the mixer itself: the transition's stretch mixed with and without it. `fix`: stranded ones are
/// removed and their joins crossfaded again.
fn crossfades_check(s: &mut Session, seq: ItemId, fix: bool, fixed: &mut Vec<String>) -> Check {
    let Some(q) = s.project.sequence(seq) else { return check("crossfades", "not checked", String::new()) };
    let sr = q.settings.sample_rate.max(1) as i64;
    let provider = s.media.full_res_provider(s.project.clone(), s.services.clone());
    let (mut listed, mut silent) = (0usize, 0usize);
    let mut stranded: Vec<(assembly_project::TrackId, assembly_project::TransitionId)> = Vec::new();
    let mut c = check("crossfades", "measured", String::new());
    for t in q.audio_tracks.iter() {
        for tr in t.transitions.iter().take(400) {
            listed += 1;
            let from = tr.from.and_then(|id| t.item(id));
            let to = tr.to.and_then(|id| t.item(id));
            let at = tr.start.seconds();
            if assembly_render::audio::transition_sides(tr, from, to).is_none() {
                stranded.push((t.id, tr.id));
                c.findings.push(json!({"check": "crossfades", "label": "measured", "at": r1(at), "what": format!("A{} crossfade at {:.2} s is off its join (its clips moved or no longer meet): not heard, and the join it belonged to plays as a raw splice", q.audio_tracks.iter().position(|x| x.id == t.id).unwrap_or(0) + 1, at), "fix": "check fix=true removes it and crossfades the join again"}));
                continue;
            }
            // heard: the mix over its stretch differs from the same track without it
            let s0 = tr.start.to_units_floor(sr);
            let n = (tr.end().to_units_floor(sr) - s0).clamp(1, sr) as usize;
            let with = assembly_render::audio::track_input(&s.project, t, s0, n, sr as u32, &provider);
            let mut bare = t.clone();
            bare.transitions.retain(|x| x.id != tr.id);
            let without = assembly_render::audio::track_input(&s.project, &bare, s0, n, sr as u32, &provider);
            let (mut diff, mut level) = (0f64, 0f64);
            for (a, b) in with.channels.iter().zip(&without.channels) {
                for (x, y) in a.iter().zip(b) {
                    diff += f64::from(x - y).powi(2);
                    level += f64::from(*y).powi(2) + f64::from(*x).powi(2);
                }
            }
            // silence on both sides: nothing to hear either way
            if level > 1e-9 && diff < 1e-6 * level {
                silent += 1;
                c.findings.push(json!({"check": "crossfades", "label": "measured", "at": r1(at), "what": format!("crossfade at {:.2} s is listed but changes nothing in the mix", at)}));
            }
        }
    }
    c.line = format!("crossfades: measured {listed} listed: {} off their join (stranded), {silent} listed but not heard in the mix", stranded.len());
    if listed == 0 {
        c.line = "crossfades: none listed (joins without one are counted under joins)".into();
    }
    if fix && !stranded.is_empty() {
        let n = stranded.len();
        let ok = s
            .edit_sequence("Remove Stranded Crossfades", |q, _, _| {
                for t in q.audio_tracks.iter_mut() {
                    let id = t.id;
                    t.transitions.retain(|x| !stranded.contains(&(id, x.id)));
                }
                Ok(())
            })
            .is_ok();
        let added = crate::audio_snap::crossfade_joins(s, seq, &HashSet::new());
        if ok {
            fixed.push(format!("removed {n} stranded crossfade(s); crossfaded {added} join(s) again"));
        }
    }
    c
}

fn faces_check(s: &Session, seq: ItemId) -> Check {
    if !assembly_media::faces::has_face_finder() {
        return check("faces", "not checked", "faces under captions: not checked (no face finder on this system)".into());
    }
    let Some(q) = s.project.sequence(seq) else { return check("faces", "not checked", String::new()) };
    let (w, h) = (q.settings.width, q.settings.height);
    let mut pages: Vec<(Tick, [f32; 4], u64)> = Vec::new();
    for t in q.caption_tracks.iter().filter(|t| t.enabled) {
        let caps: Vec<&assembly_project::Caption> = t.captions.iter().filter(|c| c.media.is_empty()).collect();
        for c in crate::qc_captions::shown(&caps) {
            if let Some(b) = crate::qc_captions::caption_box(c.first, &t.style, w, h) {
                pages.push((Tick(c.start.0 + (c.end.0 - c.start.0) / 2), b, c.first.id.0));
            }
        }
    }
    if pages.is_empty() {
        return check("faces", "not checked", "faces under captions: not checked (no caption laid out)".into());
    }
    let step = pages.len().div_ceil(FACE_SAMPLES).max(1);
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let scale = (360.0 / w.max(1) as f32).min(1.0);
    let opts = assembly_render::RenderOptions { scale, captions: false, ..Default::default() };
    let mut c = check("faces", "measured", String::new());
    let (mut looked, mut covered) = (0, 0);
    for (t, b, id) in pages.iter().step_by(step) {
        let img = assembly_render::render_sequence(&s.project, seq, *t, opts, &provider);
        let rgba: Vec<u8> = img.px.iter().map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8).collect();
        let found = assembly_media::faces::find_faces(&rgba, img.w as u32, img.h as u32).unwrap_or_default();
        looked += 1;
        let (fw, fh) = (w as f32, h as f32);
        let hit = found.iter().filter(|f| f[3] >= 0.06).any(|f| {
            let fb = [f[0] * fw, f[1] * fh, (f[0] + f[2]) * fw, (f[1] + f[3]) * fh];
            b[0] < fb[2] && fb[0] < b[2] && b[1] < fb[3] && fb[1] < b[3]
        });
        if hit {
            covered += 1;
            c.findings.push(json!({"check": "faces", "label": "measured", "at": r1(t.seconds()), "what": format!("caption {id} covers a face"), "fix": "captions.position at=auto (places captions clear of faces)"}));
        }
    }
    c.line = format!("faces under captions: measured on {looked} of {} caption pages: {covered} cover a face", pages.len());
    c
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "Physics Check",
        menu: &[],
        shortcut: None,
        params: r#"{fix?: bool, platform?: tiktok|reels|shorts|all} -> {verdict, lines, findings: [{check, label: measured|estimated|not checked, at?, what, fix?}], scope, fixed?}: physics only, every line labelled measured / estimated / not checked: joins measured in the sound (cut into sound, clicks), true peak as exported (ceiling -1 dBTP), captions on screen / in the safe zone / contrast on the picture, the highlight vs the other words, faces under captions (system face finder), sync and gaps (timeline), a thumbnail's frame count. fix=true repairs physics only (a limiter for the peak, a crossfade at a clicking join or in place of a stranded one, captions placed back on screen); never framing, fill, layout or style; clips and captions a layout page placed (sequence metadata assembly.pageLayout.clips) are never touched"#,
        enabled: has_seq,
        run: qc_physics,
        journal: true,
    }]
}

#[cfg(test)]
#[path = "qc_physics_tests.rs"]
mod tests;

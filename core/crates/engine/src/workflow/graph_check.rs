//! `edit.check`, the Check edit tool: a deterministic, mechanical quality pass over the bound sequence. No AI.
//!
//! Reads the timeline as it is and lists issues `{kind, severity, at, detail, suggested_fix, auto_fix}`:
//! cuts inside words, loudness jumps across cuts and programme loudness / true peak off target, black or frozen
//! passages, offline media, captions and graphics outside the action-safe area or over each other, gaps on the
//! camera tracks (the main picture, or every track of the stacked camera layout), very short shots and flash frames, clipped audio,
//! and elements stacked on the wrong side of the screen-layout order (B-roll under the sidebar). Each check is a setting.
//!
//! Issues with one right answer carry an automatic fix (editor actions, `EMITS`): a cut inside a word rolls to
//! the nearest word gap, a gap in the picture closes, a flash frame is turned off. Each fix is previewed on a scratch copy
//! here; one that does not apply cleanly is reported only. The fixes reach the project through
//! `review.native -> native.apply` as one Undo ([`apply`]). Taste calls (loudness, short shots, black or frozen
//! picture, placement) are reported with a suggested tool step and never changed. The summary is templated from
//! the issue list (hard rule 3).
use crate::Session;
use assembly_media::MediaKind;
use assembly_project::{AudioType, ItemId, ItemKind, MediaRef, Project, Sequence, Track, TrackItem, Transcript};
use assembly_time::{FrameRate, Tick, TimeRange, format_timecode_frames};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

type Result<T> = std::result::Result<T, String>;

/// Editor actions the automatic fixes may run; all are audited `PROJECT_EDITS`.
pub const EMITS: &[&str] = &["timeline.roll", "sequence.closeGap", "timeline.select", "clip.enable"];
/// Summary labels per issue kind: (kind, one, many).
const LABELS: &[(&str, &str, &str)] = &[
    ("offline_media", "offline media file", "offline media files"),
    ("cut_in_word", "cut inside a word", "cuts inside words"),
    ("gap", "gap on the main video track", "gaps on the main video track"),
    ("flash_frame", "flash frame", "flash frames"),
    ("short_shot", "very short shot", "very short shots"),
    ("black_frames", "black passage", "black passages"),
    ("frozen_frames", "frozen passage", "frozen passages"),
    ("loudness_jump", "loudness jump", "loudness jumps"),
    ("loudness_target", "programme loudness off target", "programme loudness off target"),
    ("true_peak", "true peak over the limit", "true peaks over the limit"),
    ("clipping", "clipped audio passage", "clipped audio passages"),
    ("caption_safe_area", "caption outside the safe area", "captions outside the safe area"),
    ("caption_overlap", "caption over a graphic", "captions over graphics"),
    ("graphic_safe_area", "graphic outside the safe area", "graphics outside the safe area"),
    ("graphic_overlap", "pair of overlapping graphics", "pairs of overlapping graphics"),
    ("stacking", "element under a lower layer", "elements under lower layers"),
];
/// Linear sample level counted as clipped (just under 0 dBFS).
const CLIP_LEVEL: f32 = 0.999;
/// Loudness below this on either side of a cut is a pause, not a jump.
const SILENCE_LUFS: f64 = -50.0;
/// ponytail: fixed caps keep a pathological timeline bounded; raise if real episodes hit them.
const MAX_ISSUES_PER_KIND: usize = 200;
const MAX_PICTURE_SAMPLES: usize = 3000;

struct Issue {
    kind: &'static str,
    severity: &'static str,
    at: Tick,
    end: Tick,
    detail: String,
    suggested: Value,
    commands: Vec<Value>,
}
fn issue(kind: &'static str, severity: &'static str, at: Tick, detail: String) -> Issue {
    Issue { kind, severity, at, end: at, detail, suggested: Value::Null, commands: vec![] }
}
fn on(settings: &Value, key: &str) -> bool {
    settings[key].as_bool().unwrap_or(true)
}
fn num(settings: &Value, key: &str, default: f64) -> f64 {
    settings[key].as_f64().filter(|n| n.is_finite()).unwrap_or(default)
}
fn cancelled(flag: &AtomicBool) -> Result<()> {
    if flag.load(Ordering::Acquire) { Err("Preparation cancelled".into()) } else { Ok(()) }
}
/// Fingerprint of the sequence; apply refuses fixes planned against a timeline that has changed since.
fn sequence_sha256(seq: &Sequence) -> String {
    format!("{:x}", Sha256::digest(serde_json::to_vec(seq).unwrap_or_default()))
}
/// `m:ss` / `h:mm:ss` for the summary.
fn clock(t: Tick) -> String {
    let s = t.seconds().max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}
/// Plays forward at a constant speed: the only clips whose word times map to the timeline directly.
fn plain(it: &TrackItem) -> bool {
    it.enabled && !it.reverse && it.frame_hold.is_none() && it.speed > 0.0
}
fn scaled(d: Tick, speed: f64) -> Tick {
    Tick((d.0 as f64 * speed).round() as i64)
}
fn source_out(it: &TrackItem) -> Tick {
    it.source_in + scaled(it.duration, it.speed)
}
/// The word `p` (media time) falls inside by more than `tol` from both its edges, if any. A cut snapped to a word edge
/// lands on the frame grid, up to half a frame off the edge (most transcripts butt words together, so that half frame
/// is in the next word); that is not a chopped word.
fn word_at(tr: &Transcript, p: Tick, tol: Tick) -> Option<&assembly_project::transcript::Word> {
    let i = tr.words.partition_point(|w| w.start < p).checked_sub(1)?;
    tr.words.get(i).filter(|w| w.end > p && p - w.start > tol && w.end - p > tol)
}
fn media_len(p: &Project, item: ItemId) -> Option<Tick> {
    match &p.item(item)?.kind {
        ItemKind::Media(m) if matches!(m.media, MediaRef::File { .. }) => Some(m.duration()),
        _ => None,
    }
}

/// Run every enabled check on the bound sequence and build the `edit-check` proposal.
pub fn plan(s: &Session, binding: &Value, settings: &Value, flag: &AtomicBool) -> Result<Value> {
    cancelled(flag)?;
    let seq_id = binding["sequence"].as_u64().map(ItemId).ok_or("Missing bound sequence")?;
    let seq = s.project.sequence(seq_id).ok_or("Bound native sequence no longer exists")?;
    let rate = seq.settings.frame_rate;
    let mut issues = Vec::new();
    if on(settings, "check_offline") {
        offline(s, seq, &mut issues);
    }
    if on(settings, "check_word_cuts") {
        word_cuts(&s.project, seq, rate, num(settings, "snap_frames", 12.0).clamp(1.0, 120.0) as i64, &mut issues);
    }
    if on(settings, "check_gaps") {
        gaps(seq, &cameras(seq), &mut issues);
    }
    if on(settings, "check_short_shots") {
        short_shots(&cameras(seq), rate, num(settings, "flash_frames", 2.0), num(settings, "short_shot_frames", 12.0), &mut issues);
    }
    cancelled(flag)?;
    if on(settings, "check_picture") {
        picture(
            s,
            seq_id,
            seq,
            rate,
            num(settings, "black_frozen_frames", 12.0).clamp(2.0, 600.0) as i64,
            num(settings, "sample_seconds", 5.0).clamp(0.5, 600.0),
            flag,
            &mut issues,
        )?;
    }
    if on(settings, "check_loudness") || on(settings, "check_clipping") {
        let target = settings["target_lufs"].as_f64().filter(|v| v.is_finite()).unwrap_or_else(|| s.prefs.audio.loudness_target(AudioType::Dialogue));
        audio(s, seq, settings, target, flag, &mut issues)?;
    }
    let graphics = if on(settings, "check_graphics") || on(settings, "check_captions") { graphic_boxes(s, seq_id, seq) } else { vec![] };
    let margin = (s.project.settings.action_safe.0 / 200.0, s.project.settings.action_safe.1 / 200.0);
    if on(settings, "check_graphics") {
        graphics_check(&graphics, margin, &mut issues);
    }
    if on(settings, "check_captions") {
        captions(seq, &graphics, margin, &mut issues);
    }
    if on(settings, "check_stacking") {
        stacking(s, seq, &mut issues);
    }
    cancelled(flag)?;
    // Per kind: earliest first, capped.
    issues.sort_by_key(|i| (LABELS.iter().position(|l| l.0 == i.kind), i.at));
    let mut kept: BTreeMap<&str, usize> = BTreeMap::new();
    issues.retain(|i| {
        let n = kept.entry(i.kind).or_default();
        *n += 1;
        *n <= MAX_ISSUES_PER_KIND
    });
    if settings["apply_fixes"].as_bool() == Some(false) {
        issues.iter_mut().for_each(|i| i.commands.clear());
    }
    // Preview the fixes right to left (earlier times do not move) on a scratch copy; keep the ones that land.
    let mut work = crate::podcast_assistant::snapshot(s);
    work.state.active_sequence = Some(seq_id);
    let mut order: Vec<usize> = (0..issues.len()).filter(|&i| !issues[i].commands.is_empty()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(issues[i].at));
    let mut commands = Vec::new();
    for i in order {
        let undo = work.history.undo.len();
        if run(&mut work, &issues[i].commands).is_ok() {
            commands.extend(issues[i].commands.iter().cloned());
        } else {
            while work.history.undo.len() > undo && work.undo().is_some() {}
            issues[i].commands.clear();
        }
    }
    let words = assembly_edit::transcript::sequence_words(seq, &s.project.transcripts);
    let near = |t: Tick| -> String {
        let pad = Tick::from_seconds_f64(1.5);
        let lo = words.partition_point(|w| w.end < t - pad);
        words.get(lo..).unwrap_or_default().iter().take_while(|w| w.start <= t + pad).take(8).map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
    };
    let views: Vec<Value> = issues
        .iter()
        .enumerate()
        .map(|(n, i)| {
            let frame = rate.frame_at(i.at);
            json!({"id":format!("issue-{}", n + 1),"kind":i.kind,"severity":i.severity,
                "at":{"seconds":i.at.seconds(),"end_seconds":(i.end > i.at).then(|| i.end.seconds()),"timecode":format_timecode_frames(frame, rate, seq.settings.drop_frame),"words":near(i.at)},
                "detail":i.detail,"suggested_fix":i.suggested,"auto_fix":!i.commands.is_empty(),"commands":i.commands})
        })
        .collect();
    let fixes = issues.iter().filter(|i| !i.commands.is_empty()).count();
    let mut counts: Vec<(&str, usize, Tick)> = vec![];
    for i in &issues {
        match counts.iter_mut().find(|c| c.0 == i.kind) {
            Some(c) => c.1 += 1,
            None => counts.push((i.kind, 1, i.at)),
        }
    }
    let summary = summary(&counts, fixes);
    let after = work.active_sequence().map_or(seq.duration(), Sequence::duration);
    Ok(json!({
        "kind":"edit-check",
        "binding":binding,
        "sequence_sha256":sequence_sha256(seq),
        "issues":views,
        "counts":counts.iter().map(|c| (c.0.to_string(), json!(c.1))).collect::<serde_json::Map<_, _>>(),
        "fixes":fixes,
        "commands":commands,
        "summary":summary,
        "before":format!("{} issue(s); length {:.1} s", issues.len(), seq.duration().seconds()),
        "after":format!("{} fixed automatically; {} reported; length {:.1} s", fixes, issues.len() - fixes, after.seconds()),
    }))
}

/// "3 cuts inside words, 1 loudness jump at 0:12. 3 can be fixed automatically."
fn summary(counts: &[(&str, usize, Tick)], fixes: usize) -> String {
    if counts.is_empty() {
        return "No issues found.".into();
    }
    let parts: Vec<String> = counts
        .iter()
        .map(|(kind, n, at)| {
            let (one, many) = LABELS.iter().find(|l| l.0 == *kind).map_or((*kind, *kind), |l| (l.1, l.2));
            if *n == 1 { format!("1 {one} at {}", clock(*at)) } else { format!("{n} {many}") }
        })
        .collect();
    let fixed = match fixes {
        0 => String::new(),
        1 => " 1 can be fixed automatically.".into(),
        n => format!(" {n} can be fixed automatically."),
    };
    format!("{}.{fixed}", parts.join(", "))
}

fn offline(s: &Session, seq: &Sequence, out: &mut Vec<Issue>) {
    let mut seen: BTreeMap<ItemId, (Tick, usize)> = BTreeMap::new();
    for it in seq.all_tracks().flat_map(|t| t.items.iter()).filter(|it| it.enabled) {
        let e = seen.entry(it.item).or_insert((it.start, 0));
        e.0 = e.0.min(it.start);
        e.1 += 1;
    }
    for (item, (at, clips)) in seen {
        let Some(project_item) = s.project.item(item) else { continue };
        let ItemKind::Media(m) = &project_item.kind else { continue };
        let MediaRef::File { path } = &m.media else { continue };
        // A missing file resolves to the offline slate and records why. ponytail: a source opened before the file
        // went missing stays cached until the pool is cleared.
        let _ = s.media.full_res_source(&s.project, item, &*s.services);
        if m.offline || s.media.offline_status(item).is_some() {
            let mut i = issue("offline_media", "error", at, format!("\"{}\" is offline ({path}); {clips} clip(s) use it.", project_item.name));
            i.suggested = json!({"label":"Find the missing file and relink it"});
            out.push(i);
        }
    }
}

/// Cuts on audio tracks whose edge falls inside a transcribed word. Adjacent clips get a roll to the nearest frame
/// where neither side is inside a word (within `snap_frames`); an edge next to a gap is reported only.
fn word_cuts(p: &Project, seq: &Sequence, rate: FrameRate, snap_frames: i64, out: &mut Vec<Issue>) {
    let fd = rate.frame_duration();
    let half = Tick(fd.0 / 2);
    for track in &seq.audio_tracks {
        let items: Vec<&TrackItem> = track.items.iter().filter(|it| it.enabled).collect();
        for (n, it) in items.iter().enumerate() {
            let next = items.get(n + 1).copied().filter(|r| r.start == it.end());
            let prev_adjacent = n.checked_sub(1).and_then(|k| items.get(k)).is_some_and(|prev| prev.end() == it.start);
            // The in edge of a clip after a gap (or at the start).
            if !prev_adjacent
                && plain(it)
                && let Some(w) = p.transcripts.get(&it.item).and_then(|tr| word_at(tr, it.source_in, half))
            {
                out.push(issue("cut_in_word", "warning", it.start, format!("\"{}\" starts mid-word (\"{}\") on {}.", it.name, w.text, track.name)));
            }
            if next.is_some_and(|r| r.item == it.item && r.source_in == source_out(it)) {
                continue; // a through edit: the word plays on
            }
            let left = plain(it).then(|| p.transcripts.get(&it.item)).flatten().and_then(|tr| word_at(tr, source_out(it), half));
            let right =
                next.filter(|r| plain(r)).and_then(|r| p.transcripts.get(&r.item)).and_then(|tr| word_at(tr, next.map_or(Tick::ZERO, |r| r.source_in), half));
            let chopped: Vec<&str> = left.iter().chain(right.iter()).map(|w| w.text.as_str()).collect();
            if chopped.is_empty() {
                continue;
            }
            let mut i = issue("cut_in_word", "warning", it.end(), format!("The cut on {} falls inside \"{}\".", track.name, chopped.join("\" / \"")));
            if let Some(r) = next.filter(|r| plain(r)) {
                let fits = |d: Tick| {
                    let (lo, ri) = (source_out(it) + scaled(d, it.speed), r.source_in + scaled(d, r.speed));
                    it.duration + d >= fd
                        && r.duration - d >= fd
                        && ri >= Tick::ZERO
                        && media_len(p, it.item).is_none_or(|len| lo <= len)
                        && p.transcripts.get(&it.item).is_none_or(|tr| word_at(tr, lo, half).is_none())
                        && p.transcripts.get(&r.item).is_none_or(|tr| word_at(tr, ri, half).is_none())
                };
                let mut frames: Vec<i64> = (-snap_frames..=snap_frames).filter(|f| *f != 0).collect();
                frames.sort_by_key(|f| (f.abs(), *f));
                if let Some(f) = frames.into_iter().find(|f| fits(rate.tick_of(*f))) {
                    let d = rate.tick_of(f);
                    i.commands = vec![json!({"id":"timeline.roll","params":{"left":it.id.0,"right":r.id.0,"delta":d.0,"linked":true}})];
                    i.suggested = json!({"tool":"timeline.roll","label":format!("Move the cut {} frame(s) {} to the word gap", f.abs(), if f < 0 { "earlier" } else { "later" })});
                }
            }
            if i.commands.is_empty() {
                i.suggested = json!({"tool":"judgment.edit","label":"Move the cut to a word gap by hand or with Edit with judgment"});
            }
            out.push(i);
        }
    }
}

/// The camera tracks the picture checks read: the stacked camera layout's tracks ("A: …", "B: …", "AB: …", made by
/// multicam.switch) when there are any, else the main picture, the lowest video track that is not the key background.
pub(super) fn cameras(seq: &Sequence) -> Vec<&Track> {
    let stacked: Vec<&Track> = seq.video_tracks.iter().filter(|t| ["A: ", "B: ", "AB: "].iter().any(|p| t.name.starts_with(p))).collect();
    if !stacked.is_empty() {
        return stacked;
    }
    let background = |t: &Track| t.name == "Background" || (!t.items.is_empty() && t.items.iter().all(|i| i.name == super::graph_picture::KEY_BACKGROUND));
    seq.video_tracks.iter().find(|t| !background(t)).into_iter().collect()
}

/// Holes in the main picture (black): from the start or between clips, where no camera track has a clip; closed
/// when nothing else plays in them.
fn gaps(seq: &Sequence, cameras: &[&Track], out: &mut Vec<Issue>) {
    let Some(v1) = cameras.first().filter(|_| cameras.iter().any(|t| !t.items.is_empty())) else { return };
    let mut items: Vec<&TrackItem> = cameras.iter().flat_map(|t| t.items.iter()).collect();
    items.sort_by_key(|i| i.start);
    let mut end = Tick::ZERO;
    for it in items {
        if it.start > end {
            let mut i = issue("gap", "error", end, format!("{:.2} s of empty picture on {}.", (it.start - end).seconds(), v1.name));
            i.end = it.start;
            let mid = Tick(end.0 + (it.start.0 - end.0) / 2);
            i.commands = vec![json!({"id":"sequence.closeGap","params":{"track":v1.id.0,"time":mid.0}})];
            i.suggested = json!({"tool":"sequence.closeGap","label":"Close the gap"});
            out.push(i);
        }
        end = end.max(it.end());
    }
    if seq.duration() > end {
        let mut i = issue("gap", "error", end, format!("{:.2} s of empty picture at the end of {}.", (seq.duration() - end).seconds(), v1.name));
        i.end = seq.duration();
        i.suggested = json!({"label":"Extend the last shot or trim the sound to the picture"});
        out.push(i);
    }
}

fn short_shots(cameras: &[&Track], rate: FrameRate, flash: f64, short: f64, out: &mut Vec<Issue>) {
    let fd = rate.frame_duration().0.max(1) as f64;
    for (v1, it) in cameras.iter().flat_map(|t| t.items.iter().filter(|it| it.enabled).map(move |it| (t, it))) {
        let frames = (it.duration.0 as f64 / fd).round();
        if frames <= flash {
            let mut i = issue("flash_frame", "error", it.start, format!("\"{}\" shows for {frames} frame(s) on {}.", it.name, v1.name));
            // Turned off, never deleted (the material stays in the edit); its sound keeps playing.
            i.commands = vec![
                json!({"id":"timeline.select","params":{"clips":[it.id.0],"linked":false}}),
                json!({"id":"clip.enable","params":{"clips":[it.id.0],"linked":false}}),
            ];
            i.suggested = json!({"tool":"clip.enable","label":"Turn off the flash frame"});
            out.push(i);
        } else if frames < short {
            let mut i = issue("short_shot", "info", it.start, format!("\"{}\" shows for {frames} frames on {}.", it.name, v1.name));
            i.suggested = json!({"label":"Lengthen the shot or remove it"});
            out.push(i);
        }
    }
}

/// Sample-render the programme on the camera tracks' clips (just after each cut, then every `every` seconds) and look `span` frames
/// on: both frames black is a black passage; identical frames of a movie is a frozen one.
#[allow(clippy::too_many_arguments)]
fn picture(s: &Session, seq_id: ItemId, seq: &Sequence, rate: FrameRate, span: i64, every: f64, flag: &AtomicBool, out: &mut Vec<Issue>) -> Result<()> {
    let cameras = cameras(seq);
    if seq.settings.width == 0 || seq.settings.height == 0 {
        return Ok(());
    }
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    // ponytail: 64 px wide is enough to tell black and identical frames apart; raise for subtler checks.
    let scale = (64.0 / seq.settings.width as f32).min(1.0);
    let frame = |t: Tick| assembly_render::render_sequence(&s.project, seq_id, t, assembly_render::RenderOptions { scale, ..Default::default() }, &provider);
    let luma = |img: &assembly_render::Image| {
        let n = (img.px.len() / 4).max(1) as f32;
        img.px.chunks(4).map(|p| 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]).sum::<f32>() / n
    };
    let gap = rate.tick_of(span - 1);
    let step = Tick::from_seconds_f64(every);
    // Full-screen graphics (charts and maps, often on a dark ground) cover the cameras: what plays under them is not
    // seen, and the graphic's own dark ground is not a black shot.
    let covered: Vec<TimeRange> = seq
        .video_tracks
        .iter()
        .filter(|t| t.enabled)
        .flat_map(|t| &t.items)
        .filter(|it| {
            it.enabled && s.project.podcast_graphics.get(&it.item).map(crate::podcast_scene::metadata).is_some_and(|m| m["source"]["layout"] == "full_screen")
        })
        .map(|it| it.range())
        .collect();
    let mut samples = 0;
    let mut last: [Option<usize>; 2] = [None, None];
    for it in cameras.iter().flat_map(|t| t.items.iter()).filter(|it| it.enabled) {
        let movie = it.frame_hold.is_none()
            && matches!(s.project.item(it.item).map(|p| &p.kind), Some(ItemKind::Media(m)) if matches!(m.media, MediaRef::File { .. }) && m.info.kind == MediaKind::Movie);
        let mut t = it.start;
        while t + gap < it.end() && samples < MAX_PICTURE_SAMPLES {
            cancelled(flag)?;
            samples += 1;
            let hidden = covered.iter().any(|r| r.contains(t) && r.contains(t + gap));
            let (black, frozen) = if hidden {
                (false, false)
            } else {
                let (a, b) = (frame(t), frame(t + gap));
                let black = luma(&a) < 0.03 && luma(&b) < 0.03;
                (black, !black && movie && a.px.len() == b.px.len() && a.px.iter().zip(&b.px).all(|(x, y)| (x - y).abs() < 1e-4))
            };
            for (k, hit, kind) in [(0, black, "black_frames"), (1, frozen, "frozen_frames")] {
                if !hit {
                    last[k] = None;
                    continue;
                }
                match last[k] {
                    // Consecutive hits extend one passage.
                    Some(n) => {
                        if let Some(i) = out.get_mut(n) {
                            i.end = t + gap;
                        }
                    }
                    None => {
                        let what = if k == 0 { "Black picture" } else { "The picture does not move" };
                        let mut i = issue(kind, "warning", t, format!("{what} for at least {span} frames in \"{}\".", it.name));
                        i.end = t + gap;
                        i.suggested =
                            json!({"label":if k == 0 { "Check the shot or trim the black frames" } else { "Check the source or replace the frozen shot" }});
                        out.push(i);
                        last[k] = Some(out.len() - 1);
                    }
                }
            }
            t = if t == it.start { (t + step).min(it.end() - gap - rate.frame_duration()).max(t + rate.frame_duration()) } else { t + step };
        }
        last = [None, None];
    }
    Ok(())
}

/// Programme loudness and true peak, clipped passages, and loudness jumps across audio cuts (1 s each side).
fn audio(s: &Session, seq: &Sequence, settings: &Value, target: f64, flag: &AtomicBool, out: &mut Vec<Issue>) -> Result<()> {
    use assembly_audio_dsp::loudness::{LoudnessMeter, measure};
    let sr = seq.settings.sample_rate.max(1);
    let total = seq.duration().to_units_floor(sr as i64);
    if total <= 0 {
        return Ok(());
    }
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let mix = |start: i64, n: usize| assembly_render::audio::mix_sequence(&s.project, seq, start, n, &provider);
    let at = |sample: i64| Tick::from_seconds_f64(sample as f64 / sr as f64);
    let mut meter = LoudnessMeter::new(sr as f64, 2);
    let mut clipped: Vec<(i64, i64)> = vec![];
    let mut pos = 0;
    while pos < total {
        cancelled(flag)?;
        let n = (total - pos).min(sr as i64) as usize;
        let buf = mix(pos, n);
        let refs: Vec<&[f32]> = buf.channels.iter().map(Vec::as_slice).collect();
        meter.process(&refs);
        if let Some(first) = (0..n).find(|&k| buf.channels.iter().any(|c| c.get(k).is_some_and(|x| x.abs() >= CLIP_LEVEL))) {
            let last = (0..n).rev().find(|&k| buf.channels.iter().any(|c| c.get(k).is_some_and(|x| x.abs() >= CLIP_LEVEL))).unwrap_or(first);
            match clipped.last_mut() {
                Some(r) if r.1 >= pos - sr as i64 / 10 => r.1 = pos + last as i64,
                _ => clipped.push((pos + first as i64, pos + last as i64)),
            }
        }
        pos += n as i64;
    }
    if on(settings, "check_clipping") {
        for (a, b) in clipped {
            let mut i = issue("clipping", "error", at(a), format!("The mix reaches full scale for {:.2} s.", (b - a + 1) as f64 / sr as f64));
            i.end = at(b + 1);
            i.suggested = json!({"tool":"clip.audioGain","label":"Lower the gain of the clipped clip"});
            out.push(i);
        }
    }
    if !on(settings, "check_loudness") {
        return Ok(());
    }
    let integrated = meter.integrated();
    let tolerance = num(settings, "loudness_tolerance_lu", 2.0);
    if integrated.is_finite() && (integrated - target).abs() > tolerance {
        let mut i = issue("loudness_target", "warning", Tick::ZERO, format!("The programme measures {integrated:.1} LUFS; the target is {target:.0} LUFS."));
        i.end = seq.duration();
        i.suggested = json!({"tool":"sound.level.plan","label":format!("Level sound to {target:.0} LUFS"),"settings":{"target_lufs":target}});
        out.push(i);
    }
    let peak = meter.true_peak_dbtp();
    let max_peak = num(settings, "max_true_peak_dbtp", -1.0);
    if peak.is_finite() && peak > max_peak {
        let mut i = issue("true_peak", "warning", Tick::ZERO, format!("The true peak is {peak:.1} dBTP; the limit is {max_peak:.1} dBTP."));
        i.end = seq.duration();
        i.suggested = json!({"label":"Lower the loudest clip or add a limiter to the mix"});
        out.push(i);
    }
    let jump = num(settings, "jump_lu", 6.0);
    let mut cuts: Vec<(Tick, u64)> = vec![];
    for track in &seq.audio_tracks {
        for w in track.items.windows(2).filter(|w| w[0].enabled && w[1].enabled && w[0].end() == w[1].start) {
            if !(w[0].item == w[1].item && w[1].source_in == source_out(&w[0])) {
                cuts.push((w[1].start, w[1].id.0));
            }
        }
    }
    cuts.sort();
    cuts.dedup_by_key(|c| c.0);
    for (t, right) in cuts {
        cancelled(flag)?;
        let c = t.to_units_floor(sr as i64);
        if c < sr as i64 || c + sr as i64 > total {
            continue;
        }
        let level = |start: i64| {
            let buf = mix(start, sr as usize);
            let refs: Vec<&[f32]> = buf.channels.iter().map(Vec::as_slice).collect();
            measure(&refs, sr as f64).integrated_lufs
        };
        let (before, after) = (level(c - sr as i64), level(c));
        if !before.is_finite() || !after.is_finite() || before < SILENCE_LUFS || after < SILENCE_LUFS || (after - before).abs() < jump {
            continue;
        }
        let mut i =
            issue("loudness_jump", "warning", t, format!("Loudness changes by {:+.1} LU across the cut ({before:.1} to {after:.1} LUFS).", after - before));
        i.suggested = json!({"tool":"clip.audioGain","label":format!("Change the gain of the clip after the cut by {:+.1} dB", before - after),"clip":right});
        out.push(i);
    }
    Ok(())
}

/// A graphic clip and its drawn bounds as fractions of the frame `[x0, y0, x1, y1]`.
struct Graphic {
    name: String,
    track: String,
    start: Tick,
    end: Tick,
    bounds: [f64; 4],
    /// A full-screen chart or map: it fills the frame and covers what is under it on purpose.
    full: bool,
}
/// Graphic clips (native graphics and placed scenes) on every video track, measured from their own render at the
/// clip's middle frame. ponytail: one frame per clip; animated graphics that travel are measured mid-move.
fn graphic_boxes(s: &Session, seq_id: ItemId, seq: &Sequence) -> Vec<Graphic> {
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let mut out = vec![];
    for track in &seq.video_tracks {
        for it in track.items.iter().filter(|it| it.enabled) {
            let graphic =
                matches!(s.project.item(it.item).map(|p| &p.kind), Some(ItemKind::Graphic { .. })) || s.project.podcast_graphics.contains_key(&it.item);
            if !graphic {
                continue;
            }
            let Some(bounds) = drawn_box(s, seq_id, it, &provider) else { continue };
            out.push(Graphic {
                name: it.name.clone(),
                track: track.name.clone(),
                start: it.start,
                end: it.end(),
                bounds,
                full: s.project.podcast_graphics.get(&it.item).map(crate::podcast_scene::metadata).is_some_and(|m| m["source"]["layout"] == "full_screen"),
            });
        }
    }
    out
}
/// What a clip draws at its middle frame, as fractions of the frame `[x0, y0, x1, y1]`; None when it draws nothing.
pub(super) fn drawn_box(s: &Session, seq_id: ItemId, it: &TrackItem, provider: &dyn assembly_render::SourceProvider) -> Option<[f64; 4]> {
    let mid = Tick(it.start.0 + it.duration.0 / 2);
    let opts = assembly_render::RenderOptions { scale: 0.5, ..Default::default() };
    let img = assembly_render::render_clip(&s.project, seq_id, it.id, mid, opts, provider)?;
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for (k, p) in img.px.chunks(4).enumerate() {
        if p.get(3).is_some_and(|a| *a > 0.05) {
            let (x, y) = (k % img.w.max(1), k / img.w.max(1));
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
        }
    }
    if x1 == 0 {
        return None;
    }
    let (w, h) = (img.w.max(1) as f64, img.h.max(1) as f64);
    Some([x0 as f64 / w, y0 as f64 / h, x1 as f64 / w, y1 as f64 / h])
}
fn outside(b: [f64; 4], margin: (f64, f64)) -> bool {
    let eps = 1e-3;
    b[0] < margin.0 - eps || b[1] < margin.1 - eps || b[2] > 1.0 - margin.0 + eps || b[3] > 1.0 - margin.1 + eps
}
pub(super) fn overlaps(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}
fn graphics_check(graphics: &[Graphic], margin: (f64, f64), out: &mut Vec<Issue>) {
    for (n, g) in graphics.iter().enumerate() {
        if !g.full && outside(g.bounds, margin) {
            let mut i = issue("graphic_safe_area", "warning", g.start, format!("\"{}\" on {} reaches outside the action-safe area.", g.name, g.track));
            i.end = g.end;
            i.suggested = json!({"label":"Move or scale the graphic inside the safe area"});
            out.push(i);
        }
        for h in &graphics[n + 1..] {
            if !g.full && !h.full && g.start < h.end && h.start < g.end && overlaps(g.bounds, h.bounds) {
                let mut i = issue(
                    "graphic_overlap",
                    "warning",
                    g.start.max(h.start),
                    format!("\"{}\" ({}) and \"{}\" ({}) cover each other.", g.name, g.track, h.name, h.track),
                );
                i.end = g.end.min(h.end);
                i.suggested = json!({"label":"Move one graphic or shift it in time"});
                out.push(i);
            }
        }
    }
}
/// Elements on the wrong side of the stacking order (`screen_layout`, spec section 2): one under an element of a lower
/// role on screen at the same time, e.g. full-screen B-roll under the sidebar. One issue per element (the first one
/// over it), with the track the order gives it as the suggested move; reported only, never moved.
fn stacking(s: &Session, seq: &Sequence, out: &mut Vec<Issue>) {
    use super::screen_layout::{Role, Stack, rank};
    let plural = |r: Role| match r {
        Role::Visual => "visuals",
        Role::Popup => "popups",
        r => r.name(),
    };
    let stack = Stack::of(s, seq);
    let shown =
        |l: &&super::screen_layout::Layer| l.clip.and_then(|c| seq.find_item(c)).is_some_and(|(_, it)| it.enabled) && l.rank.is_some() && l.role.is_some();
    let layers: Vec<&super::screen_layout::Layer> = stack.layers.iter().filter(shown).collect();
    for a in &layers {
        let Some(over) = layers.iter().filter(|b| b.track > a.track && b.rank < a.rank && b.range.overlaps(&a.range)).min_by_key(|b| (b.range.start, b.track))
        else {
            continue;
        };
        let (Some(ra), Some(rb), Some(ca), Some(cb)) = (a.role, over.role, a.clip, over.clip) else { continue };
        let name = |c| seq.find_item(c).map_or(String::new(), |(_, it)| it.name.clone());
        let (na, nb) = (name(ca), name(cb));
        let mut rest = stack.clone();
        rest.layers.retain(|l| l.clip != Some(ca));
        let track_name = rest.names.get(a.track).cloned().unwrap_or_default();
        let (t, insert) = rest.place(ra, a.rank == Some(rank(Role::Furniture, true)), a.range, &track_name);
        let at = a.range.start.max(over.range.start);
        let mut i = issue(
            "stacking",
            "warning",
            at,
            format!(
                "\"{na}\" ({}, V{}) is under \"{nb}\" ({}, V{}); {} go above {}.",
                ra.name(),
                a.track + 1,
                rb.name(),
                over.track + 1,
                plural(ra),
                plural(rb)
            ),
        );
        i.end = a.range.end().min(over.range.end());
        let to = if insert { format!("a new track at V{}", t + 1) } else { format!("V{}", t + 1) };
        i.suggested = json!({"label":format!("Move \"{na}\" to {to}"),"clip":ca.0,"track":format!("V{}", t + 1),"new_track":insert});
        out.push(i);
    }
}
/// Captions (drawn text box at the caption's middle) against the action-safe area and graphic clips shown with them.
fn captions(seq: &Sequence, graphics: &[Graphic], margin: (f64, f64), out: &mut Vec<Issue>) {
    // ponytail: half-size raster is enough for the box; the text layout scales with the frame.
    let (w, h) = ((seq.settings.width / 2).max(1) as usize, (seq.settings.height / 2).max(1) as usize);
    for track in seq.caption_tracks.iter().filter(|t| t.enabled) {
        for c in track.captions.iter().filter(|c| c.media.is_empty()) {
            let mid = Tick(c.start.0 + c.duration.0 / 2);
            let Some(o) = assembly_render::caption_overlay(track, mid, w, h) else { continue };
            let b = [o.x as f64 / w as f64, o.y as f64 / h as f64, (o.x as f64 + o.w as f64) / w as f64, (o.y as f64 + o.h as f64) / h as f64];
            let text = c.plain_lines().join(" ");
            if outside(b, margin) {
                let mut i = issue("caption_safe_area", "warning", c.start, format!("\"{text}\" on {} reaches outside the action-safe area.", track.name));
                i.end = c.end();
                i.suggested = json!({"tool":"captions.setStyle","label":"Raise the caption margin or reduce the size"});
                out.push(i);
            }
            // Captions stay on top of full-screen charts and maps by design (screen layout spec section 4).
            for g in graphics.iter().filter(|g| !g.full && g.start < c.end() && c.start < g.end && overlaps(b, g.bounds)) {
                let mut i = issue("caption_overlap", "warning", c.start.max(g.start), format!("\"{text}\" covers \"{}\" on {}.", g.name, g.track));
                i.end = c.end().min(g.end);
                i.suggested = json!({"label":"Move the caption or the graphic so both read"});
                out.push(i);
            }
        }
    }
}

/// Run fix commands in `work`, refusing anything outside `EMITS` or the audited project edits. A roll must land
/// exactly where it was planned (a clamped roll would leave the cut inside the word).
fn run(work: &mut Session, commands: &[Value]) -> crate::Result<()> {
    for c in commands {
        let id = c["id"].as_str().unwrap_or("");
        if !EMITS.contains(&id) || !crate::podcast_assistant::project_edit(id) {
            return Err(crate::commands::bad("edit.check", format!("`{id}` is not an allowed editor action")));
        }
        crate::assistant_parameters::validate_proposal(id, &c["params"])?;
        let result = work.execute(id, c["params"].clone())?;
        if id == "timeline.roll" && result["delta"] != c["params"]["delta"] {
            return Err(crate::commands::bad("edit.check", "the cut could not move to the word gap"));
        }
    }
    Ok(())
}

/// `native.apply` arm for `edit-check`: replay the previewed fixes on the unchanged sequence.
pub fn apply(work: &mut Session, proposal: &Value) -> crate::Result<Value> {
    let sequence = proposal["binding"]["sequence"].as_u64();
    let seq = work.active_sequence().filter(|_| work.state.active_sequence.map(|id| id.0) == sequence);
    let Some(seq) = seq else {
        return Err(crate::commands::bad("edit.check", "Open the checked sequence"));
    };
    if proposal["sequence_sha256"].as_str() != Some(sequence_sha256(seq).as_str()) {
        return Err(crate::commands::bad("edit.check", "The sequence changed after the check. Run the check again."));
    }
    let commands: Vec<Value> = proposal["commands"].as_array().cloned().unwrap_or_default();
    run(work, &commands)?;
    Ok(json!({"sequence":sequence,"fixed":proposal["fixes"],"commands":commands.len()}))
}

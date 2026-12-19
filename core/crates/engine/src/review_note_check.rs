//! Chat note options, checked before they are offered or made (product decision 2026-11-30: "there's a giant gap, whenever I
//! just wanted to extend the audio so he finishes the full sentence").
//!
//! Two halves, both deterministic (no AI):
//! - What the AI is shown about speech around a note ([`speech_json`]): each dialogue clip with the words heard in it
//!   and what the RECORDING says right before its start and right after its end (what trimming that edge out would
//!   add), plus every phrase the user quoted with where it is really said. Captions can differ from what is said (a
//!   shorts picker may have corrected "the G" to "the GT3 RS"), so an option is built from the recording.
//! - The check of an option made on a trial copy ([`verify`]): no new gap on a picture or dialogue track at the
//!   change, the words it promises (`heard`) are heard in what it adds and not cut mid-word, material after the
//!   change still lines up with the words (B-roll, captions, lower thirds), and the length changes plausibly (it only
//!   gets shorter when it says it `removes` material). Each failure is one plain sentence.

use std::collections::HashMap;

use assembly_edit::transcript::{SeqWord, sequence_words};
use assembly_project::{ClipId, ItemKind, Project, Sequence, Track, TrackItem};
use assembly_time::{TICKS_PER_SECOND, Tick, TimeRange};
use serde_json::{Value, json};

use crate::Session;

const SECOND: i64 = TICKS_PER_SECOND;
/// How far past a clip's edge the recording is shown.
const BEYOND: i64 = 4 * SECOND;
/// The most a note option may change the length by.
const MAX_LENGTH_CHANGE: i64 = 20 * SECOND;
const MAX_SPEECH_CLIPS: usize = 6;
const MAX_CLIP_WORDS: usize = 60;

fn secs(t: Tick) -> f64 {
    (t.seconds() * 100.0).round() / 100.0
}

fn clock(t: Tick) -> String {
    let s = t.seconds().max(0.0);
    format!("{}:{:04.1}", (s / 60.0) as u64, s % 60.0)
}

fn norm(w: &str) -> String {
    assembly_project::transcript::normalize_word(w)
}

/// The phrases a note quotes ("every kid is obsessed with the G", "the GT3 RS"): text between straight or curly
/// double quotes, at most four, each 1..80 characters.
pub fn quotes(text: &str) -> Vec<String> {
    text.split(['"', '\u{201c}', '\u{201d}'])
        .skip(1)
        .step_by(2)
        .map(str::trim)
        .filter(|q| !q.is_empty() && q.chars().count() <= 80 && q.chars().any(char::is_alphanumeric))
        .take(4)
        .map(str::to_string)
        .collect()
}

/// The normalized tokens of a phrase.
fn tokens(phrase: &str) -> Vec<String> {
    phrase.split_whitespace().map(norm).filter(|t| !t.is_empty()).collect()
}

/// Start indices in `words` (normalized) where `phrase`'s tokens follow one another.
fn find(words: &[String], phrase: &[String]) -> Vec<usize> {
    if phrase.is_empty() || words.len() < phrase.len() {
        return Vec::new();
    }
    (0..=words.len() - phrase.len()).filter(|&i| words.get(i..i + phrase.len()).is_some_and(|w| w == phrase)).collect()
}

fn speech_clip_words(tr: &assembly_project::Transcript, r: TimeRange) -> Vec<&assembly_project::Word> {
    tr.words_in(r).filter_map(|i| tr.words.get(i)).collect()
}

/// The speech around `from`..`to` of the open sequence for a note's request: the dialogue clips, what they say, what
/// the recording says just past each edge, and where each quoted phrase is really said. Null without a transcript.
pub fn speech_json(s: &Session, from: Tick, to: Tick, quoted: &[String]) -> Value {
    let Some(q) = s.active_sequence() else { return Value::Null };
    let transcripts = &s.project.transcripts;
    let words = sequence_words(q, transcripts);
    if words.is_empty() {
        return Value::Null;
    }
    let (lo, hi) = (Tick(from.0.saturating_sub(2 * SECOND)), Tick(to.0.saturating_add(2 * SECOND)));
    let mut clips = Vec::new();
    for (ti, track) in q.audio_tracks.iter().enumerate() {
        for it in track.items.iter().filter(|c| c.enabled && !c.reverse && c.speed > 0.0 && c.start < hi && lo < c.end()) {
            let Some(tr) = transcripts.get(&it.item) else { continue };
            if clips.len() >= MAX_SPEECH_CLIPS {
                break;
            }
            let src_out = it.source_in + Tick((it.duration.0 as f64 * it.speed).round() as i64);
            let heard: Vec<Value> = words
                .iter()
                .enumerate()
                .filter(|(_, w)| w.clip == it.id)
                .take(MAX_CLIP_WORDS)
                .map(|(i, w)| json!({"i":i,"w":w.text,"t":secs(w.start),"end":secs(w.end)}))
                .collect();
            let after: Vec<Value> = speech_clip_words(tr, TimeRange::from_bounds(src_out, src_out + Tick(BEYOND)))
                .into_iter()
                .filter(|w| w.start >= src_out - Tick(SECOND / 20))
                .take(15)
                .map(|w| json!({"w":w.text,"after_s":secs(Tick(((w.start - src_out).0 as f64 / it.speed) as i64).max(Tick::ZERO))}))
                .collect();
            let before: Vec<Value> = speech_clip_words(tr, TimeRange::from_bounds((it.source_in - Tick(BEYOND)).max(Tick::ZERO), it.source_in))
                .into_iter()
                .filter(|w| w.end <= it.source_in + Tick(SECOND / 20))
                .map(|w| json!({"w":w.text,"before_s":secs(Tick(((it.source_in - w.start).0 as f64 / it.speed) as i64))}))
                .collect();
            let cut_with = |edge_in: bool| -> Vec<u64> {
                q.video_tracks
                    .iter()
                    .chain(&q.audio_tracks)
                    .flat_map(|t| &t.items)
                    .filter(|c| c.id != it.id && if edge_in { c.start == it.start } else { c.end() == it.end() })
                    .map(|c| c.id.0)
                    .collect()
            };
            let mut v = json!({"clip":it.id.0,"track":format!("A{}", ti + 1),"start_s":secs(it.start),"end_s":secs(it.end()),
                "speaker":words.iter().find(|w| w.clip == it.id).and_then(|w| w.speaker.clone()),"words":heard,
                "cut_at_start_with":cut_with(true),"cut_at_end_with":cut_with(false),
                "recording_before_start":before,"recording_after_end":after});
            if after.is_empty() {
                v["recording_after_end_note"] = json!("no words in the 4 s of recording after this clip's end");
            }
            clips.push((it, v));
        }
    }
    let quotes: Vec<Value> = quoted
        .iter()
        .map(|phrase| {
            let toks = tokens(phrase);
            let near: Vec<String> = words.iter().filter(|w| w.end > lo && w.start < hi).map(|w| norm(&w.text)).collect();
            // Right past a dialogue clip's end in its recording?
            let after_cut = clips.iter().find_map(|(it, _)| {
                let tr = transcripts.get(&it.item)?;
                let src_out = it.source_in + Tick((it.duration.0 as f64 * it.speed).round() as i64);
                let next: Vec<String> = speech_clip_words(tr, TimeRange::from_bounds(src_out, src_out + Tick(BEYOND))).iter().map(|w| norm(&w.text)).collect();
                (!find(&next, &toks).is_empty()).then_some(it.id.0)
            });
            // Elsewhere in the recordings of these clips: the nearest few, with their words around.
            let mut elsewhere: Vec<(i64, Value)> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for (it, _) in &clips {
                if !seen.insert(it.item) {
                    continue;
                }
                let Some(tr) = transcripts.get(&it.item) else { continue };
                let all: Vec<String> = tr.words.iter().map(|w| norm(&w.text)).collect();
                for i in find(&all, &toks) {
                    let (a, b) = (i.saturating_sub(6), (i + toks.len() + 6).min(tr.words.len()));
                    let Some(w) = tr.words.get(i) else { continue };
                    let text = tr.words.get(a..b).unwrap_or_default().iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
                    let distance = (w.start - it.source_in).0.abs();
                    elsewhere.push((distance, json!({"media_item":it.item.0,"source_s":secs(w.start),"text":text,"speaker":tr.speaker_name(w)})));
                }
            }
            elsewhere.sort_by_key(|(d, _)| *d);
            json!({"phrase":phrase,"heard_in_the_edit_here":!find(&near, &toks).is_empty(),"right_after_the_end_of_clip":after_cut,
                "said_in_the_recording":elsewhere.into_iter().take(3).map(|(_, v)| v).collect::<Vec<_>>()})
        })
        .collect();
    json!({"clips":clips.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),"quotes":quotes,
        "note":"What is SAID comes from the recording's transcript; captions may read differently (they can be corrected)."})
}

// ---- The check

/// What a lane shows at a time: (what, source offset) of the piece there, else None.
type Piece = (Tick, Tick, Tick, f64, String);

fn lanes(q: &Sequence) -> Vec<Vec<Piece>> {
    let what = |v: Value, drop: &[&str]| {
        let mut v = v;
        if let Some(o) = v.as_object_mut() {
            for k in drop {
                o.remove(*k);
            }
        }
        v.to_string()
    };
    let clips = |t: &Track| -> Vec<Piece> {
        t.items
            .iter()
            .map(|c| {
                (
                    c.start,
                    c.end(),
                    c.source_in,
                    c.speed,
                    what(serde_json::to_value(c).unwrap_or_default(), &["id", "name", "start", "duration", "source_in", "link", "group"]),
                )
            })
            .collect()
    };
    let captions = q.caption_tracks.iter().map(|t| {
        t.captions
            .iter()
            .map(|c| (c.start, c.end(), Tick::ZERO, 0.0, what(serde_json::to_value(c).unwrap_or_default(), &["id", "start", "duration", "cue_id"])))
            .collect()
    });
    q.video_tracks.iter().chain(&q.audio_tracks).map(clips).chain(captions).collect()
}

fn at(pieces: &[Piece], t: Tick) -> Option<(&str, i64)> {
    pieces.iter().find(|x| x.0 <= t && t < x.1).map(|x| (x.4.as_str(), x.2.0.saturating_add(((t.0.saturating_sub(x.0.0)) as f64 * x.3).round() as i64)))
}

/// Where an edit changed `before` into `after`: (t0, t1) in `after`'s time, t0 the first moment that plays
/// differently, t1 the end of the new material (t0 when material was only taken out). None when nothing on the
/// tracks changed.
pub fn change_window(before: &Sequence, after: &Sequence) -> Option<(Tick, Tick)> {
    let (a, b) = (lanes(before), lanes(after));
    let mut first: Option<Tick> = None;
    let mut last: Option<Tick> = None;
    for k in 0..a.len().max(b.len()) {
        let (pa, pb) = (a.get(k).map_or(&[][..], |l| &l[..]), b.get(k).map_or(&[][..], |l| &l[..]));
        let mut edges: Vec<Tick> = pa.iter().chain(pb).flat_map(|x| [x.0, x.1]).collect();
        edges.sort();
        edges.dedup();
        for w in edges.windows(2) {
            let &[s, e] = w else { continue };
            let mid = Tick(s.0.saturating_add(e.0.saturating_sub(s.0) / 2));
            if at(pa, mid) != at(pb, mid) {
                first = Some(first.map_or(s, |f| f.min(s)));
                last = Some(last.map_or(e, |l| l.max(e)));
            }
        }
    }
    let t0 = first?;
    let grew = after.duration().0.saturating_sub(before.duration().0);
    Some((t0, if grew != 0 { Tick(t0.0.saturating_add(grew.max(0))) } else { last.unwrap_or(t0).max(t0) }))
}

/// A clip that shows a picture or plays sound of its own (not a transparent spacer, overlay or graphic).
fn content(p: &Project, c: &TrackItem, audio: bool) -> bool {
    if !c.enabled || p.podcast_graphics.contains_key(&c.item) {
        return false;
    }
    match p.item(c.item).map(|i| &i.kind) {
        Some(ItemKind::Media(m)) if audio => m.info.has_audio(),
        Some(ItemKind::Media(m)) => m.info.video.as_ref().is_some_and(|v| !v.has_alpha),
        _ => false,
    }
}

/// Holes between a track's clips (and before its first) longer than `min`.
fn holes(t: &Track, min: Tick) -> Vec<(Tick, Tick)> {
    let mut out = Vec::new();
    let mut end = Tick::ZERO;
    for c in t.items.iter().filter(|c| c.enabled) {
        if c.start > end + min {
            out.push((end, c.start));
        }
        end = end.max(c.end());
    }
    out
}

fn hits(h: &[(Tick, Tick)], lo: Tick, hi: Tick) -> Option<(Tick, Tick)> {
    h.iter().copied().find(|(a, b)| *a < hi && lo < *b)
}

/// The tracks that carry the picture or dialogue at `t0` in `q`: every clip within a second of it is content and
/// the track has no hole there.
fn carrying(p: &Project, q: &Sequence, t0: Tick, frame: Tick) -> Vec<(bool, usize)> {
    let (lo, hi) = (Tick(t0.0.saturating_sub(SECOND)), Tick(t0.0.saturating_add(SECOND)));
    let mut out = Vec::new();
    for (audio, list) in [(false, &q.video_tracks), (true, &q.audio_tracks)] {
        for (k, t) in list.iter().enumerate() {
            if !t.enabled || (audio && t.muted) {
                continue;
            }
            let near: Vec<&TrackItem> = t.items.iter().filter(|c| c.enabled && c.start < hi && lo < c.end()).collect();
            if near.is_empty() || !near.iter().all(|c| content(p, c, audio)) || hits(&holes(t, frame), lo, hi).is_some() {
                continue;
            }
            out.push((audio, k));
        }
    }
    out
}

/// A word heard through one clip: the same recording can play twice in a short (a cold open repeated later), so a
/// word is its clip and its index, and clip ids survive ripples.
fn key(w: &SeqWord) -> (u64, usize) {
    (w.clip.0, w.index)
}

/// Check option change `after` against `before` (both the open sequence of their session). `heard`: words the
/// option must make heard; `removes`: it takes material out on purpose. Err is the plain reason it fails.
pub fn verify(before: &Session, after: &Session, heard: &[String], removes: bool) -> Result<(), String> {
    let (Some(bq), Some(aq)) = (before.active_sequence(), after.active_sequence()) else { return Ok(()) };
    let frame = after.sequence_rate().frame_duration();
    let Some((t0, t1)) = change_window(bq, aq) else { return Ok(()) };
    let grew = aq.duration().0.saturating_sub(bq.duration().0);
    // (d) the length
    if grew.abs() > MAX_LENGTH_CHANGE {
        return Err(format!("it changes the length by {:.1} s, far more than the note asks", grew as f64 / SECOND as f64));
    }
    if grew < -frame.0 && !removes {
        return Err(format!("it takes {:.1} s out of the edit, which this option does not say", -grew as f64 / SECOND as f64));
    }
    // (a) no new hole on a picture or dialogue track at the change (a picture hole with the picture below it showing
    // through, e.g. the speaker under the B-roll, is no gap)
    let (lo, hi) = (Tick(t0.0.saturating_sub(SECOND)), Tick(t1.0.saturating_add(SECOND)));
    if let Some(g) = new_gaps(before, after).into_iter().find(|g| !g.covered) {
        return Err(format!("it leaves a {:.1} s gap on {} ({}\u{2013}{})", (g.to - g.from).seconds(), g.name, clock(g.from), clock(g.to)));
    }
    let (bw, aw) = (sequence_words(bq, &before.project.transcripts), sequence_words(aq, &after.project.transcripts));
    let old: HashMap<(u64, usize), &SeqWord> = bw.iter().map(|w| (key(w), w)).collect();
    // A word cut short at the change that was whole before.
    let src_len = |w: &SeqWord, p: &Project| -> Option<Tick> {
        let x = p.transcripts.get(&w.item)?.words.get(w.index)?;
        let speed = aq.find_item(w.clip).map_or(1.0, |(_, c)| c.speed.max(1e-3));
        Some(Tick(((x.end - x.start).0 as f64 / speed) as i64))
    };
    let cut = |w: &SeqWord, p: &Project| src_len(w, p).is_some_and(|l| (w.end - w.start) + frame + Tick(frame.0 / 2) < l);
    if let Some(w) =
        aw.iter().filter(|w| w.end > lo && w.start < hi).find(|w| cut(w, &after.project) && old.get(&key(w)).is_none_or(|o| !cut(o, &before.project)))
    {
        return Err(format!("it cuts \u{201c}{}\u{201d} in half", w.text.trim_matches(|c: char| !c.is_alphanumeric())));
    }
    // (b) the promised words, heard in what the option adds (the words in the new span; when it adds no time, around
    // the change)
    let added: Vec<bool> = aw.iter().map(|w| grew > 0 && w.end > t0 && w.start < t1).collect();
    let normed: Vec<String> = aw.iter().map(|w| norm(&w.text)).collect();
    let near = |i: usize| aw.get(i).is_some_and(|w| w.end > Tick(t0.0.saturating_sub(3 * SECOND)) && w.start < Tick(t1.0.saturating_add(3 * SECOND)));
    for phrase in heard {
        let toks = tokens(phrase);
        if toks.is_empty() {
            continue;
        }
        let found = find(&normed, &toks).into_iter().any(|i| {
            let run = i..i + toks.len();
            near(i) && (!added.iter().any(|a| *a) || added.get(run).is_some_and(|r| r.iter().any(|a| *a)))
        });
        if !found {
            let new: Vec<&str> = aw.iter().zip(&added).filter(|(_, a)| **a).map(|(w, _)| w.text.as_str()).take(10).collect();
            let says = if new.is_empty() { String::new() } else { format!(": the recording there goes \u{201c}{}\u{201d}", new.join(" ")) };
            return Err(format!("\u{201c}{phrase}\u{201d} is not heard after this change{says}"));
        }
    }
    // (c) material after the change still lines up with the words
    let removed = Tick((-grew).max(0));
    let after_change = |t: Tick| t >= t0 + removed + frame;
    let shifts: Vec<i64> =
        bw.iter().filter(|w| after_change(w.start)).take(8).filter_map(|w| aw.iter().find(|x| key(x) == key(w)).map(|x| (x.start - w.start).0)).collect();
    let Some(&shift) = shifts.iter().max_by_key(|s| shifts.iter().filter(|x| *x == *s).count()) else { return Ok(()) };
    let limit = t0 + removed + Tick(30 * SECOND);
    let moved = |a: &[(ClipId, Tick)], b: &[(ClipId, Tick)]| -> Option<i64> {
        a.iter().filter(|(_, s)| after_change(*s) && *s < limit).find_map(|(id, s)| {
            let n = b.iter().find(|(x, _)| x == id)?.1;
            ((n - *s).0 - shift).abs().gt(&frame.0).then_some((n - *s).0)
        })
    };
    // Where a clip's material sits (its start less the source before it): a head lengthened earlier still lines up.
    let anchor = |c: &TrackItem| {
        if c.reverse || c.frame_hold.is_some() || c.speed <= 0.0 { c.start } else { Tick(c.start.0.saturating_sub((c.source_in.0 as f64 / c.speed) as i64)) }
    };
    let clips = |t: &Track| t.items.iter().map(|c| (c.id, c.start, anchor(c))).collect::<Vec<_>>();
    let clip_moved = |a: &[(ClipId, Tick, Tick)], b: &[(ClipId, Tick, Tick)]| -> Option<i64> {
        a.iter().filter(|(_, s, _)| after_change(*s) && *s < limit).find_map(|(id, _, m)| {
            let n = b.iter().find(|(x, _, _)| x == id)?.2;
            ((n - *m).0 - shift).abs().gt(&frame.0).then_some((n - *m).0)
        })
    };
    for (tb, ta) in bq.video_tracks.iter().zip(&aq.video_tracks) {
        if let Some(m) = clip_moved(&clips(tb), &clips(ta)) {
            return Err(format!(
                "{} no longer lines up with the words (it moved {:+.1} s, the words {:+.1} s)",
                tb.name,
                m as f64 / SECOND as f64,
                shift as f64 / SECOND as f64
            ));
        }
    }
    for (cb, ca) in bq.caption_tracks.iter().zip(&aq.caption_tracks) {
        let caps = |t: &assembly_project::CaptionTrack| t.captions.iter().map(|c| (c.id, c.start)).collect::<Vec<_>>();
        if moved(&caps(cb), &caps(ca)).is_some() {
            return Err("the captions no longer line up with the words".into());
        }
    }
    Ok(())
}

/// A hole an option leaves on a track that carried the picture or dialogue at the change.
#[derive(Clone, Debug)]
struct Gap {
    name: String,
    from: Tick,
    to: Tick,
    /// A picture hole with picture below it the whole time (the speaker under the B-roll shows through).
    covered: bool,
}

/// `from`..`to` is shown by picture on video tracks below `k` (opaque media clips) the whole time.
fn covered_below(p: &Project, q: &Sequence, k: usize, from: Tick, to: Tick) -> bool {
    let mut spans: Vec<(Tick, Tick)> =
        q.video_tracks.iter().take(k).filter(|t| t.enabled).flat_map(|t| t.items.iter().filter(|c| content(p, c, false)).map(|c| (c.start, c.end()))).collect();
    spans.sort();
    let mut at = from;
    for (a, b) in spans {
        if a > at {
            break;
        }
        at = at.max(b);
        if at >= to {
            return true;
        }
    }
    at >= to
}

/// The new holes `after` has at its change on the tracks that carried the picture or dialogue there in `before`.
fn new_gaps(before: &Session, after: &Session) -> Vec<Gap> {
    let (Some(bq), Some(aq)) = (before.active_sequence(), after.active_sequence()) else { return Vec::new() };
    let frame = after.sequence_rate().frame_duration();
    let Some((t0, t1)) = change_window(bq, aq) else { return Vec::new() };
    let (lo, hi) = (Tick(t0.0.saturating_sub(SECOND)), Tick(t1.0.saturating_add(SECOND)));
    let mut out = Vec::new();
    for (audio, k) in carrying(&before.project, bq, t0, frame) {
        let list = if audio { &aq.audio_tracks } else { &aq.video_tracks };
        let Some(t) = list.get(k) else { continue };
        for (from, to) in holes(t, frame).into_iter().filter(|(a, b)| *a < hi && lo < *b) {
            let covered = !audio && covered_below(&after.project, aq, k, from, to);
            out.push(Gap { name: t.name.clone(), from, to, covered });
        }
    }
    out
}

// ---- The repair (product decision 2026-11-30: "Couldn't make this work" was a dead end for two everyday fixes)

/// The most repair steps for one option.
const MAX_REPAIRS: usize = 6;

/// Tracks the option only moved (the same clips, same lengths and footage; only where they start changed): a hole
/// there was pulled open by a ripple, not made on purpose, so the repair may close it.
fn only_moved(before: &Sequence, after: &Sequence) -> Vec<(bool, usize)> {
    let same = |a: &Track, b: &Track| {
        let key = |t: &Track| {
            let mut v: Vec<(u64, i64, i64, bool)> = t.items.iter().map(|c| (c.id.0, c.duration.0, c.source_in.0, c.enabled)).collect();
            v.sort();
            v
        };
        key(a) == key(b)
    };
    let mut out = Vec::new();
    for (audio, (lb, la)) in [(false, (&before.video_tracks, &after.video_tracks)), (true, (&before.audio_tracks, &after.audio_tracks))] {
        for (k, (tb, ta)) in lb.iter().zip(la.iter()).enumerate() {
            if same(tb, ta) {
                out.push((audio, k));
            }
        }
    }
    out
}

/// Run one repair command on the trial copy: the delta it applied (0 = it could not move).
fn run_trim(work: &mut Session, params: Value, done: &mut Vec<Value>) -> Tick {
    match work.execute("timeline.trim", params.clone()) {
        Ok(r) => {
            let d = Tick(r["delta"].as_i64().unwrap_or_default());
            if d != Tick::ZERO {
                let mut p = params;
                // What it really did, so making it again (preview, apply) does exactly this.
                if let Some(o) = p.as_object_mut() {
                    o.remove("deltaFrames");
                    o.insert("delta".into(), json!(d.0));
                }
                done.push(json!({"id":"timeline.trim","params":p}));
            }
            d
        }
        Err(_) => Tick::ZERO,
    }
}

/// The holes a ripple pulled open at the change on the tracks the option only moved: something played at the hole's
/// start before the change, nothing does now. Picture tracks (B-roll, overlays) and the dialogue tracks.
fn pulled_open(before: &Session, work: &Session, fillable: &[(bool, usize)]) -> Vec<(bool, usize, Tick, Tick)> {
    let (Some(bq), Some(aq)) = (before.active_sequence(), work.active_sequence()) else { return Vec::new() };
    let frame = work.sequence_rate().frame_duration();
    let Some((t0, t1)) = change_window(bq, aq) else { return Vec::new() };
    let (lo, hi) = (Tick(t0.0.saturating_sub(SECOND)), Tick(t1.0.saturating_add(SECOND)));
    let dialogue = carrying(&before.project, bq, t0, frame);
    let mut out = Vec::new();
    for &(audio, k) in fillable {
        if audio && !dialogue.contains(&(true, k)) {
            continue;
        }
        let (lb, la) = if audio { (&bq.audio_tracks, &aq.audio_tracks) } else { (&bq.video_tracks, &aq.video_tracks) };
        let (Some(tb), Some(ta)) = (lb.get(k), la.get(k)) else { continue };
        if !ta.enabled {
            continue;
        }
        for (from, to) in holes(ta, frame).into_iter().filter(|(a, b)| *a < hi && lo < *b) {
            if tb.items.iter().any(|c| c.enabled && c.start <= from && from < c.end()) {
                out.push((audio, k, from, to));
            }
        }
    }
    out
}

/// Close the holes a ripple pulled open ([`pulled_open`]): the clip before the hole plays on (its end later), else
/// the clip after it starts earlier, as far as their footage goes. Holes it cannot close stay (a covered one shows
/// the picture below). True when something changed.
fn fill_gaps(before: &Session, work: &mut Session, fillable: &[(bool, usize)], done: &mut Vec<Value>) -> bool {
    let mut changed = false;
    for (audio, k, from, to) in pulled_open(before, work, fillable) {
        let Some(q) = work.active_sequence() else { break };
        let list = if audio { &q.audio_tracks } else { &q.video_tracks };
        let Some(t) = list.get(k) else { continue };
        let prev = t.items.iter().filter(|c| c.enabled && c.end() <= from).max_by_key(|c| c.end()).filter(|c| c.end() == from).map(|c| c.id);
        let next = t.items.iter().filter(|c| c.enabled && c.start >= to).min_by_key(|c| c.start).filter(|c| c.start == to).map(|c| c.id);
        let mut left = to - from;
        if let Some(c) = prev {
            let d = run_trim(work, json!({"clip":c.0,"edge":"out","mode":"regular","delta":left.0}), done);
            left = Tick(left.0.saturating_sub(d.0.max(0)));
            changed |= d != Tick::ZERO;
        }
        if left > Tick::ZERO
            && let Some(c) = next
        {
            let d = run_trim(work, json!({"clip":c.0,"edge":"in","mode":"regular","delta":-left.0}), done);
            changed |= d != Tick::ZERO;
        }
    }
    changed
}

/// A word cut in half at the change moves the cut to a clean word boundary. A word the option newly revealed (a
/// clip's start opened earlier ran into the end of the word before, e.g. "It's" before "not as satisfying") is never
/// opened further (that would say it twice): the edge closes back to the word's end, the last clean point. A word
/// that was whole before and is now cut is kept whole (the edge moves out over it), or dropped when the option takes
/// material out and that is nearer; the other when the footage cannot. The whole cut moves (`timeline.trim cut`) so
/// everything at it stays in sync. True when something changed.
fn whole_word(before: &Session, work: &mut Session, removes: bool, done: &mut Vec<Value>) -> bool {
    let (Some(bq), Some(aq)) = (before.active_sequence(), work.active_sequence()) else { return false };
    let frame = work.sequence_rate().frame_duration();
    if frame <= Tick::ZERO {
        return false;
    }
    let Some((t0, t1)) = change_window(bq, aq) else { return false };
    let (lo, hi) = (Tick(t0.0.saturating_sub(SECOND)), Tick(t1.0.saturating_add(SECOND)));
    let (bw, aw) = (sequence_words(bq, &before.project.transcripts), sequence_words(aq, &work.project.transcripts));
    let old: HashMap<(u64, usize), &SeqWord> = bw.iter().map(|w| (key(w), w)).collect();
    // (played, whole) length of a word in sequence time
    let lens = |w: &SeqWord, p: &Project, q: &Sequence| -> Option<(Tick, Tick)> {
        let x = p.transcripts.get(&w.item)?.words.get(w.index)?;
        let speed = q.find_item(w.clip).map_or(1.0, |(_, c)| c.speed.max(1e-3));
        Some((w.end - w.start, Tick(((x.end - x.start).0 as f64 / speed) as i64)))
    };
    let cut = |w: &SeqWord, p: &Project, q: &Sequence| lens(w, p, q).is_some_and(|(played, whole)| played + frame + Tick(frame.0 / 2) < whole);
    let Some(w) =
        aw.iter().filter(|w| w.end > lo && w.start < hi).find(|w| cut(w, &work.project, aq) && old.get(&key(w)).is_none_or(|o| !cut(o, &before.project, bq)))
    else {
        return false;
    };
    let Some((played, whole)) = lens(w, &work.project, aq) else { return false };
    let Some((_, c)) = aq.find_item(w.clip) else { return false };
    let edge_in = w.start <= c.start;
    if !edge_in && w.end < c.end() {
        return false;
    }
    // Whole frames, rounded so the word is wholly in or wholly out.
    let frames = |t: Tick| (t.0.max(0) + frame.0 - 1) / frame.0;
    let (keep, drop) = (frames(Tick(whole.0.saturating_sub(played.0))), frames(played));
    // Keeping the word lengthens at that edge (In earlier, Out later); dropping it shortens.
    let keep_d = if edge_in { -keep } else { keep };
    let drop_d = if edge_in { drop } else { -drop };
    let revealed = !old.contains_key(&key(w));
    let mut order = [keep_d, drop_d];
    if revealed || removes && drop < keep {
        order.swap(0, 1);
    }
    let clip = w.clip.0;
    let edge = if edge_in { "in" } else { "out" };
    for d in order.into_iter().filter(|d| *d != 0) {
        let saved = crate::podcast_assistant::snapshot_session(work);
        let got = run_trim(work, json!({"clip":clip,"edge":edge,"mode":"ripple","cut":true,"deltaFrames":d}), done);
        if got == Tick::ZERO {
            continue;
        }
        // Moved only part of the way (the footage ran out): the word is still cut, so put it back and try the
        // other boundary.
        if got.0.abs() < d.abs().saturating_mul(frame.0) {
            *work = saved;
            done.pop();
            continue;
        }
        return true;
    }
    false
}

/// Repair an option that fails the check, on its trial copy `work` (the option's commands already made there):
/// holes a ripple pulled open on B-roll, overlays or dialogue are closed by playing the neighbouring clips on, and a
/// word cut in half moves the cut to a clean word boundary. Returns the extra commands (to run after the option's
/// own) once [`verify`] passes, else the plain reason it still fails. Nothing in `before` changes.
pub fn repair(before: &Session, work: &mut Session, heard: &[String], removes: bool) -> Result<Vec<Value>, String> {
    let fillable = match (before.active_sequence(), work.active_sequence()) {
        (Some(bq), Some(aq)) => only_moved(bq, aq),
        _ => return verify(before, work, heard, removes).map(|()| Vec::new()),
    };
    let mut done = Vec::new();
    // A ripple's holes are closed even when the picture below would show through: B-roll on is the edit as it was.
    fill_gaps(before, work, &fillable, &mut done);
    for _ in 0..MAX_REPAIRS {
        let Err(why) = verify(before, work, heard, removes) else { return Ok(done) };
        if !fill_gaps(before, work, &fillable, &mut done) && !whole_word(before, work, removes, &mut done) {
            return Err(why);
        }
    }
    verify(before, work, heard, removes).map(|()| done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_are_read_from_straight_and_curly_marks() {
        let q = quotes(
            "hey this part is cut off he say \u{201c}every kid is obsess with the G\u{201d} but you cut off too early where he says \u{201c}the GT3 RS\"",
        );
        assert_eq!(q, vec!["every kid is obsess with the G".to_string(), "the GT3 RS".to_string()]);
        assert!(quotes("no quotes here").is_empty());
    }

    #[test]
    fn phrases_are_found_as_runs_of_words() {
        let words: Vec<String> = "the kids love the gt3 rs".split(' ').map(String::from).collect();
        assert_eq!(find(&words, &tokens("the GT3 RS.")), vec![3]);
        assert!(find(&words, &tokens("GT3 RS kids")).is_empty());
    }
}

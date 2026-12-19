//! "How the edit reads" (V5, 2026-12-04): a few plain text lines added to every build and `check` reply, so the agent
//! sees what its edit says, shows and sounds like without spending steps to look. Facts only, never taste:
//!
//! ```text
//! said:    0:42 · starts "I never slow down" · ends "...why I keep going" (ends mid-sentence)
//! shown:   0:00 camera · 0:08 broll-front under "the old shop" · 0:21 page "chart"
//! text:    0:03-0:07 "Dana Reyes" "Host" · captions 0:00-0:42 (0:31 line ends on "in the")
//! heard:   -15.8 LUFS · peak -1.2 dBTP · music under speech -18 dB
//! missing: page "chart" shows nothing 0:30-0:32 · captions missing 0:12-0:15 while speech plays
//! ```
//!
//! Each line is left out when it has nothing to say. Everything comes from what the engine already keeps: the words
//! heard on the open sequence, its clips, the pages' recorded specs (`spec.json` in the capture folder), caption cues
//! and the mix measure (`audio.levels`); rough joins moved to the `warn:` line ([`crate::warn`]). Off by default: side B
//! of the V5 A/B test (guidance carried by the skill) won, 2026-12-09; `ASSEMBLY_GUIDANCE=engine` turns side C back on
//! for tests ([`guidance_in_engine`]).

use std::collections::HashSet;
use std::path::Path;

use assembly_project::{ItemId, ItemKind, MediaRef, Sequence, TrackItem};
use serde_json::{Value, json};

use crate::Session;

/// V5 A/B switch: side B (default since 2026-12-09) leaves guidance to the skill; side C (`ASSEMBLY_GUIDANCE=engine`)
/// carries it in the engine (readout, auto defaults, outline-first). Facts, guarantees and checks are on for both.
pub fn guidance_in_engine() -> bool {
    #[cfg(test)]
    if let Some(on) = SIDE_C.with(std::cell::Cell::get) {
        return on;
    }
    guidance_from(std::env::var("ASSEMBLY_GUIDANCE").ok().as_deref())
}

fn guidance_from(v: Option<&str>) -> bool {
    v == Some("engine")
}

#[cfg(test)]
thread_local! {
    /// Tests pick a side for their own thread (the env var is process-wide).
    static SIDE_C: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Tests: run the rest of this test (its thread) as side C (`true`) or side B.
#[cfg(test)]
pub(crate) fn test_side_c(on: bool) {
    SIDE_C.with(|c| c.set(Some(on)));
}

/// Words that never end a caption line well (the reader waits for the rest).
const DANGLING: &[&str] = &[
    "a", "an", "the", "to", "of", "in", "on", "at", "by", "for", "from", "with", "and", "but", "or", "my", "your", "our", "their", "his", "her", "its", "is",
    "i",
];
/// Longest readout line (a hard cap of ~1,200 characters for six lines).
const LINE_MAX: usize = 200;
/// Most entries on the `shown` / `text` lines before "+N more".
const ENTRIES: usize = 4;

/// m:ss of `t` seconds.
pub(crate) fn mss(t: f64) -> String {
    let t = t.max(0.0).round() as i64;
    format!("{}:{:02}", t / 60, t % 60)
}

fn quote(words: &[&str]) -> String {
    format!("\"{}\"", words.join(" "))
}

fn short(t: &str, n: usize) -> String {
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() > n { format!("{}…", t.chars().take(n - 1).collect::<String>().trim_end()) } else { t }
}

fn ends_sentence(w: &str) -> bool {
    w.trim_end_matches(['"', '\'', ')', '”', '’']).ends_with(['.', '!', '?', '…'])
}

/// The readout of the open sequence (empty on side B or without a sequence).
pub fn reads(s: &mut Session) -> Vec<String> {
    if !guidance_in_engine() {
        return Vec::new();
    }
    let Some(seq) = s.state.active_sequence else { return Vec::new() };
    let Some(q) = s.project.sequence(seq).cloned() else { return Vec::new() };
    let mut words = crate::transcript::sequence_words(s);
    if words.is_empty() {
        words = crate::transcript::nested_words(s);
    }
    let words: Vec<(f64, f64, String, ItemId)> = words.into_iter().map(|w| (w.start.seconds(), w.end.seconds(), w.text, w.item)).collect();
    let pages = pages_of(s, &q);
    let mut out = Vec::new();
    let mut push = |label: &str, parts: Vec<String>| {
        if !parts.is_empty() {
            let l = format!("{:<9}{}", format!("{label}:"), parts.join(" · "));
            out.push(if l.chars().count() > LINE_MAX { format!("{}…", l.chars().take(LINE_MAX - 1).collect::<String>()) } else { l });
        }
    };
    push("said", said(&q, &words));
    push("shown", shown(s, &q, &words));
    push("text", text(&q, &pages));
    push("heard", heard(s));
    push("missing", missing(&q, &words, &pages));
    out
}

// ------------------------------------------------------------------ said

fn said(q: &Sequence, words: &[(f64, f64, String, ItemId)]) -> Vec<String> {
    let len = mss(q.duration().seconds());
    if words.is_empty() {
        return if q.duration().0 > 0 { vec![format!("{len} · no words heard")] } else { Vec::new() };
    }
    let texts: Vec<&str> = words.iter().map(|w| w.2.as_str()).collect();
    let n = texts.len();
    let head = texts.get(..n.min(6)).unwrap_or(&[]);
    let tail = texts.get(n.saturating_sub(6)..).unwrap_or(&[]);
    let mut parts = vec![len, format!("starts {}", quote(head))];
    let mut end = format!("ends \"...{}\"", tail.join(" "));
    // only when the transcript has punctuation at all (some transcribers give none)
    if texts.iter().any(|w| ends_sentence(w)) && !texts.last().is_some_and(|w| ends_sentence(w)) {
        end.push_str(" (ends mid-sentence)");
    }
    parts.push(end);
    parts
}

// ------------------------------------------------------------------ pages

/// A page placed on the sequence: its name, whether it is a footage layout, its recorded layers (page seconds) and
/// where its clips sit (timeline offset = timeline - page seconds, clip span on the timeline).
struct Page {
    name: String,
    layout: bool,
    layers: Vec<Layer>,
    spans: Vec<(f64, f64, f64)>,
    dropped: u64,
}

struct Layer {
    text: Option<(String, f64)>,
    from: f64,
    to: f64,
}

fn spec_time(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(t) => match t.split_once('/') {
            Some((a, b)) => Some(a.trim().parse::<f64>().ok()? / b.trim().parse::<f64>().ok()?.max(1e-9)),
            None => t.trim().parse().ok(),
        },
        _ => None,
    }
}

/// The root comp's layers of a recorded page (`spec.json`): each one's text (with its size) and when it is on.
fn read_spec(dir: &Path) -> Vec<Layer> {
    let Ok(t) = std::fs::read_to_string(dir.join("spec.json")) else { return Vec::new() };
    let Ok(v) = serde_json::from_str::<Value>(&t) else { return Vec::new() };
    let root = v["root"].as_str().unwrap_or("");
    let comp = &v["comps"][root];
    let dur = comp["duration"].as_f64().unwrap_or(0.0);
    comp["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|l| l["name"].as_str() != Some("Page background"))
        .map(|l| Layer {
            text: l["text"]["text"].as_str().map(|t| (t.to_string(), l["text"]["size"].as_f64().unwrap_or(0.0))),
            from: spec_time(&l["in"]).unwrap_or(0.0),
            to: spec_time(&l["out"]).unwrap_or(dur),
        })
        .collect()
}

fn capture_dir(s: &Session, c: &TrackItem) -> Option<(String, bool, String)> {
    let it = s.project.item(c.item)?;
    let dir = it.metadata.get("capture.dir")?;
    let layout = it.metadata.get("assembly.pageLayout");
    let name = layout.cloned().unwrap_or_else(|| if c.name.is_empty() { it.name.clone() } else { c.name.clone() });
    Some((dir.clone(), layout.is_some(), name))
}

fn pages_of(s: &Session, q: &Sequence) -> Vec<Page> {
    let mut pages: Vec<(String, Page)> = Vec::new();
    for c in q.video_tracks.iter().filter(|t| t.enabled).flat_map(|t| t.items.iter()).filter(|c| c.enabled) {
        let Some((dir, layout, name)) = capture_dir(s, c) else { continue };
        let span = (c.start.seconds() - c.source_in.seconds(), c.start.seconds(), c.end().seconds());
        if let Some((_, p)) = pages.iter_mut().find(|(d, _)| *d == dir) {
            if !p.spans.iter().any(|x| (x.1 - span.1).abs() < 0.01 && (x.2 - span.2).abs() < 0.01) {
                p.spans.push(span);
            }
            continue;
        }
        let path = Path::new(&dir);
        let dropped = std::fs::read_to_string(path.join("replay-stats.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["result"]["dropped"].as_u64())
            .unwrap_or(0);
        pages.push((dir.clone(), Page { name, layout, layers: read_spec(path), spans: vec![span], dropped }));
    }
    pages.into_iter().map(|(_, p)| p).collect()
}

/// Page seconds `[a, b]` on the timeline, through each of the page's clips.
fn on_timeline(p: &Page, a: f64, b: f64) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (off, c0, c1) in &p.spans {
        let (x, y) = ((a + off).max(*c0), (b + off).min(*c1));
        if y - x > 0.05 && !out.iter().any(|o| (o.0 - x).abs() < 0.05 && (o.1 - y).abs() < 0.05) {
            out.push((x, y));
        }
    }
    out
}

// ------------------------------------------------------------------ shown

pub(crate) fn footage_name(s: &Session, c: &TrackItem) -> Option<String> {
    let it = s.project.item(c.item)?;
    if it.metadata.contains_key("capture.dir") {
        return None;
    }
    let real = match &it.kind {
        ItemKind::Media(m) => matches!(m.media, MediaRef::File { .. }),
        ItemKind::Sequence(_) | ItemKind::Subclip { .. } => true,
        _ => false,
    };
    if !real {
        return None;
    }
    let n = if c.name.is_empty() { it.name.as_str() } else { c.name.as_str() };
    let stem = Path::new(n).file_stem().map_or(n.to_string(), |f| f.to_string_lossy().into_owned());
    Some(short(&stem, 28))
}

fn shown(s: &Session, q: &Sequence, words: &[(f64, f64, String, ItemId)]) -> Vec<String> {
    // every place the picture can change
    let mut cuts: Vec<f64> = vec![0.0];
    for c in q.video_tracks.iter().filter(|t| t.enabled).flat_map(|t| t.items.iter()).filter(|c| c.enabled) {
        cuts.push(c.start.seconds());
        cuts.push(c.end().seconds());
    }
    let end = q.duration().seconds();
    cuts.retain(|t| *t >= 0.0 && *t < end);
    cuts.sort_by(f64::total_cmp);
    cuts.dedup_by(|a, b| (*a - *b).abs() < 0.2);
    let mut entries: Vec<(f64, String)> = Vec::new();
    let mut last = String::new();
    for (i, a) in cuts.iter().enumerate() {
        let b = cuts.get(i + 1).copied().unwrap_or(end);
        let mid = a + (b - a) / 2.0;
        // the top footage clip (pages are on the `text` line; a graphics-only page that covers the frame is named)
        let mut what = None;
        // a layout page's own drawing (a title card over no footage) when nothing plays under it
        let mut drawn = None;
        for t in q.video_tracks.iter().rev().filter(|t| t.enabled) {
            let Some(c) = t.items.iter().find(|c| c.enabled && c.start.seconds() <= mid && mid < c.end().seconds()) else { continue };
            if let Some(n) = footage_name(s, c) {
                let under: Vec<&str> = words.iter().filter(|w| w.0 >= *a && w.0 < b && w.3 != c.item).take(3).map(|w| w.2.as_str()).collect();
                let heard_here = words.iter().any(|w| w.0 >= *a && w.0 < b && w.3 == c.item);
                // a nest carries its own sound; a media clip none of whose words are heard is B-roll
                let nest = s.project.sequence(c.item).is_some();
                let own_sound = nest || words.iter().any(|w| w.3 == c.item);
                what = Some(if !under.is_empty() && !heard_here && !own_sound { format!("{n} under {}", quote(&under)) } else { n });
                break;
            }
            match capture_dir(s, c) {
                Some((_, false, name)) => {
                    what = Some(format!("page \"{}\"", short(&name, 24)));
                    break;
                }
                Some((_, true, name)) if drawn.is_none() => drawn = Some(format!("page \"{}\"", short(&name, 24))),
                _ => {}
            }
        }
        let what = what.or(drawn).unwrap_or_else(|| "black".into());
        let key = what.split(" under ").next().unwrap_or("").to_string();
        if key != last {
            entries.push((*a, what));
            last = key;
        }
    }
    let n = entries.len();
    let mut parts: Vec<String> = entries.into_iter().take(ENTRIES + 2).map(|(t, w)| format!("{} {w}", mss(t))).collect();
    if n > ENTRIES + 2 {
        parts.push(format!("+{} more changes", n - ENTRIES - 2));
    }
    parts
}

// ------------------------------------------------------------------ text

fn text(q: &Sequence, pages: &[Page]) -> Vec<String> {
    // captions first: a long line is cut at its end
    let mut parts = captions(q);
    // page text, grouped: layers that come on together (within 5 s) and go off together (within 0.5 s)
    let mut groups: Vec<(f64, f64, Vec<(String, f64)>)> = Vec::new();
    for p in pages {
        let mut layers: Vec<&Layer> = p.layers.iter().filter(|l| l.text.as_ref().is_some_and(|t| !t.0.trim().is_empty())).collect();
        layers.sort_by(|a, b| a.from.total_cmp(&b.from));
        for l in layers {
            let Some(t) = &l.text else { continue };
            for (a, b) in on_timeline(p, l.from, l.to) {
                match groups.iter_mut().find(|g| (a - g.0).abs() <= 5.0 && (b - g.1).abs() <= 0.5) {
                    Some(g) => {
                        g.0 = g.0.min(a);
                        if !g.2.iter().any(|x| x.0 == t.0) {
                            g.2.push(t.clone());
                        }
                    }
                    None => groups.push((a, b, vec![t.clone()])),
                }
            }
        }
    }
    groups.sort_by(|a, b| a.0.total_cmp(&b.0));
    let n = groups.len();
    parts.extend(groups.into_iter().take(ENTRIES).map(|(a, b, mut ts)| {
        ts.sort_by(|x, y| y.1.total_cmp(&x.1));
        let mut s = format!("{}-{}", mss(a), mss(b));
        for (t, _) in ts.iter().take(2) {
            s.push_str(&format!(" \"{}\"", short(t, 28)));
        }
        if ts.len() > 2 {
            s.push_str(&format!(" +{}", ts.len() - 2));
        }
        s
    }));
    if n > ENTRIES {
        parts.push(format!("+{} more", n - ENTRIES));
    }
    // native graphic clips (titles made with graphics.*): their name and when
    for c in q.video_tracks.iter().filter(|t| t.enabled).flat_map(|t| t.items.iter()).filter(|c| c.enabled && !c.name.is_empty()) {
        if c.effects.iter().any(|e| e.effect.contains("text")) && parts.len() < ENTRIES + 2 {
            parts.push(format!("{}-{} \"{}\"", mss(c.start.seconds()), mss(c.end().seconds()), short(&c.name, 28)));
        }
    }
    parts
}

/// Each caption track: when it runs, and lines that end on a short word (`in the`, `to`).
fn captions(q: &Sequence) -> Vec<String> {
    let mut parts = Vec::new();
    for t in q.caption_tracks.iter().filter(|t| t.enabled && !t.captions.is_empty()) {
        let (a, b) = (t.captions.first().map_or(0.0, |c| c.start.seconds()), t.captions.last().map_or(0.0, |c| c.end().seconds()));
        let mut l = format!("captions {}-{}", mss(a), mss(b));
        let dangling: Vec<(f64, String)> = t
            .captions
            .iter()
            .flat_map(|c| c.text.lines().map(move |line| (c.start.seconds(), line)))
            .filter_map(|(at, line)| {
                let ws: Vec<&str> = line.split_whitespace().collect();
                let last = ws.last()?;
                let bare = last.trim_matches(|ch: char| !ch.is_alphanumeric()).to_lowercase();
                (!last.ends_with([',', '.', '!', '?', ';', ':', '…']) && DANGLING.contains(&bare.as_str()))
                    .then(|| (at, ws.get(ws.len().saturating_sub(2)..).unwrap_or(&[]).join(" ")))
            })
            .collect();
        match dangling.as_slice() {
            [] => {}
            [(at, w)] => l.push_str(&format!(" ({} line ends on \"{w}\")", mss(*at))),
            [(at, w), ..] => l.push_str(&format!(" ({} lines end on a short word, first {} \"{w}\")", dangling.len(), mss(*at))),
        }
        parts.push(l);
    }
    parts
}

// ------------------------------------------------------------------ heard

fn heard(s: &mut Session) -> Vec<String> {
    let has_sound = s.active_sequence().is_some_and(|q| q.audio_tracks.iter().any(|t| t.enabled && t.items.iter().any(|c| c.enabled)));
    if !has_sound {
        return Vec::new();
    }
    let Ok(m) = crate::verbs::query(s, "audio.levels", json!({})) else { return Vec::new() };
    let mut parts = Vec::new();
    if let Some(l) = m["mix"]["lufs"].as_f64() {
        parts.push(format!("{l:.1} LUFS"));
    }
    if let Some(p) = m["mix"]["truePeakDbtp"].as_f64() {
        parts.push(format!("peak {p:.1} dBTP"));
    }
    let of = |kind: &str| {
        m["tracks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["type"] == kind)
            .filter_map(|t| t["lufs"].as_f64())
            .fold(None, |a: Option<f64>, x| Some(a.map_or(x, |a| a.max(x))))
    };
    if let (Some(d), Some(mu)) = (of("dialogue"), of("music")) {
        parts.push(format!("music under speech {:.0} dB", mu - d));
    }
    parts
}

// ------------------------------------------------------------------ missing

fn missing(q: &Sequence, words: &[(f64, f64, String, ItemId)], pages: &[Page]) -> Vec<String> {
    let mut parts = Vec::new();
    // a graphics page with nothing on it for a second or more
    for p in pages.iter().filter(|p| !p.layout) {
        for (off, c0, c1) in &p.spans {
            let on: Vec<(f64, f64)> = p.layers.iter().map(|l| (l.from + off, l.to + off)).collect();
            let mut t = *c0;
            let mut gap: Option<(f64, f64)> = None;
            while t < *c1 {
                let lit = on.iter().any(|(a, b)| *a <= t + 0.05 && t + 0.05 < *b);
                match (&mut gap, lit) {
                    (None, false) => gap = Some((t, t)),
                    (Some(g), false) => g.1 = t,
                    (Some(g), true) if g.1 - g.0 + 0.1 < 1.0 => gap = None,
                    _ => {}
                }
                if lit && gap.is_some() {
                    break;
                }
                t += 0.1;
            }
            if let Some((a, b)) = gap.filter(|g| g.1 - g.0 + 0.1 >= 1.0) {
                parts.push(format!("page \"{}\" shows nothing {}-{}", short(&p.name, 24), mss(a), mss(b + 0.1)));
            }
        }
        if p.dropped > 0 {
            parts.push(format!("page \"{}\" dropped {} element(s)", short(&p.name, 24), p.dropped));
        }
    }
    if let Some(p) = pages.iter().find(|p| p.layout && p.dropped > 0) {
        parts.push(format!("page \"{}\" dropped {} element(s)", short(&p.name, 24), p.dropped));
    }
    // captions on, but none while someone speaks for 1.5 s or more
    let caps: Vec<(f64, f64)> =
        q.caption_tracks.iter().filter(|t| t.enabled).flat_map(|t| t.captions.iter()).map(|c| (c.start.seconds(), c.end().seconds())).collect();
    if !caps.is_empty() {
        let mut runs: Vec<(f64, f64)> = Vec::new();
        for w in words {
            let covered = caps.iter().any(|(a, b)| *a < w.1 && w.0 < *b);
            match runs.last_mut() {
                Some(r) if !covered && w.0 - r.1 < 0.6 => r.1 = w.1,
                _ if !covered => runs.push((w.0, w.1)),
                _ => {}
            }
        }
        let gaps: Vec<String> = runs.iter().filter(|r| r.1 - r.0 >= 1.5).take(3).map(|r| format!("{}-{}", mss(r.0), mss(r.1))).collect();
        if !gaps.is_empty() {
            parts.push(format!("captions missing {} while speech plays", gaps.join(", ")));
        }
    }
    // black: no picture at all for 0.2 s or more
    let mut spans: Vec<(f64, f64)> = q
        .video_tracks
        .iter()
        .filter(|t| t.enabled)
        .flat_map(|t| t.items.iter())
        .filter(|c| c.enabled)
        .map(|c| (c.start.seconds(), c.end().seconds()))
        .collect();
    if !spans.is_empty() {
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut reach = 0.0f64;
        let mut black = Vec::new();
        for (a, b) in spans {
            if a - reach >= 0.2 {
                black.push((reach, a));
            }
            reach = reach.max(b);
        }
        let end = q.duration().seconds();
        if end - reach >= 0.2 && !q.audio_tracks.is_empty() {
            black.push((reach, end));
        }
        let b: Vec<String> = black.iter().take(3).map(|(a, b)| format!("{}-{}", mss(*a), mss(*b))).collect();
        if !b.is_empty() {
            parts.push(format!("black {}", b.join(", ")));
        }
    }
    parts
}

// ------------------------------------------------------------------ joins

/// The engine's own low-confidence spots: joins still rough in the sound (not set by the agent), on this sequence or
/// on the cut nested in it, in timeline seconds. Reported on the `warn:` line ([`crate::warn`]), both sides.
pub(crate) fn rough_joins(s: &Session, seq: ItemId, q: &Sequence) -> Vec<f64> {
    let mut spots: Vec<f64> = Vec::new();
    let mut seen: HashSet<ItemId> = HashSet::new();
    let look = |inner: ItemId, off: f64, c0: f64, c1: f64, spots: &mut Vec<f64>| {
        let mine = crate::cut_framework::set_by_you(s, inner);
        for j in crate::cut_framework::joins(s, inner) {
            let at = j.at + off;
            if at < c0 || at >= c1 {
                continue;
            }
            let lk = crate::cut_framework::look(s, &j, &mine);
            // (a side with no words cut through the room or a breath cuts no word: the join line says so)
            if lk.rough() && !lk.set_by_you && !lk.no_word_cut() {
                spots.push(at);
            }
        }
    };
    look(seq, 0.0, 0.0, f64::MAX, &mut spots);
    if spots.is_empty() {
        for c in q.video_tracks.iter().chain(q.audio_tracks.iter()).flat_map(|t| t.items.iter()).filter(|c| c.enabled) {
            if s.project.sequence(c.item).is_some() && seen.insert(c.item) {
                look(c.item, c.start.seconds() - c.source_in.seconds(), c.start.seconds(), c.end().seconds(), &mut spots);
            }
        }
    }
    spots.sort_by(f64::total_cmp);
    spots
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use assembly_project::{SequenceSettings, TrackKind};
    use assembly_time::{FrameRate, Tick, TimeRange};
    use serde_json::json;

    use super::*;
    use crate::media_test_util::tmp_dir;

    #[test]
    fn side_b_is_the_default_and_has_no_readout() {
        assert!(!guidance_from(None));
        assert!(!guidance_from(Some("skill")));
        assert!(guidance_from(Some("engine")));
        test_side_c(false);
        let mut s = Session::default();
        assert!(reads(&mut s).is_empty());
    }

    #[test]
    fn said_quotes_both_ends_and_flags_a_mid_sentence_ending() {
        test_side_c(true);
        let dir = tmp_dir("readout-said");
        let wav = dir.join("talk.wav");
        assembly_testkit::wav::write_f32(&wav, &[&vec![0.0f32; 16_000 * 6]], 16_000).unwrap();
        let mut s = Session::default();
        let r = s.execute("file.import", json!({"paths": [wav.to_string_lossy()]})).unwrap();
        let item = ItemId(r["items"][0].as_u64().unwrap());
        let words = ["So", "here", "is", "the", "thing.", "We", "kept", "going", "into", "the"];
        let ws: Vec<_> = words.iter().enumerate().map(|(i, w)| json!({"word": w, "start": 0.2 + i as f64 * 0.5, "end": 0.6 + i as f64 * 0.5})).collect();
        s.execute("transcript.set", json!({"item": item.0, "transcript": {"words": ws}})).unwrap();
        let mut p = (*s.project).clone();
        let rate = FrameRate::FPS_24;
        let seq = p.new_sequence("Talk", SequenceSettings { width: 64, height: 36, frame_rate: rate, ..Default::default() }, 1, 1, None);
        let c = p.make_track_item(item, TrackKind::Audio, Tick::ZERO, TimeRange::from_bounds(Tick::ZERO, Tick::from_seconds_f64(5.5)), rate).unwrap();
        p.sequence_mut(seq).unwrap().audio_tracks[0].items.push(c);
        s.project = Arc::new(p);
        s.state.active_sequence = Some(seq);
        let r = reads(&mut s);
        let said = r.iter().find(|l| l.starts_with("said:")).expect("a said line");
        assert!(said.contains("0:06") || said.contains("0:05"), "{said}");
        assert!(said.contains("starts \"So here is the thing. We\""), "{said}");
        assert!(said.ends_with("going into the\" (ends mid-sentence)"), "{said}");
        assert!(r.iter().all(|l| l.chars().count() <= LINE_MAX), "{r:?}");
    }

    #[test]
    fn page_text_reads_as_groups_on_the_timeline_and_an_empty_page_is_missing() {
        let dir = tmp_dir("readout-page");
        // a lower third (two lines, on together) and a chart title later; the page starts 10 s into the edit
        let spec = json!({"format": "appa-comp-spec-1", "root": "P", "comps": {"P": {"duration": 20, "layers": [
            {"name": "Page background", "solid": "#000"},
            {"name": "\"Dana Reyes\"", "text": {"text": "Dana Reyes", "size": 54}, "in": "98/30", "out": "224/30"},
            {"name": "\"Host\"", "text": {"text": "Host", "size": 38}, "in": "99/30", "out": "224/30"},
            {"name": "box", "in": 3.2, "out": 7.4},
            {"name": "\"Prices since 2015\"", "text": {"text": "Prices since 2015", "size": 60}, "in": 12, "out": 16}
        ]}}});
        std::fs::write(dir.join("spec.json"), spec.to_string()).unwrap();
        let page = Page { name: "lower".into(), layout: false, layers: read_spec(&dir), spans: vec![(10.0, 10.0, 30.0)], dropped: 2 };
        let mut p0 = (*Session::default().project).clone();
        let id = p0.new_sequence("Edit", SequenceSettings::default(), 1, 1, None);
        let q = p0.sequence(id).cloned().unwrap();
        let t = text(&q, std::slice::from_ref(&page));
        assert_eq!(t, vec!["0:13-0:17 \"Dana Reyes\" \"Host\"".to_string(), "0:22-0:26 \"Prices since 2015\"".into()]);
        let m = missing(&q, &[], std::slice::from_ref(&page));
        assert_eq!(m.first().map(String::as_str), Some("page \"lower\" shows nothing 0:10-0:13"), "{m:?}");
        assert!(m.iter().any(|l| l == "page \"lower\" dropped 2 element(s)"), "{m:?}");
    }
}

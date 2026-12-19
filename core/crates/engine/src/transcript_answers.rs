//! Short answers to the questions an agent otherwise writes a script for (`transcript.speakers`,
//! `transcript.pauses`): who speaks when and how much, and where the long pauses are. Read-only.
//!
//! Without `item` they read the active sequence's transcript (timeline seconds, what is heard in the
//! cut), as `transcript.read` does; `item`/`items` read media transcripts (media seconds); with no
//! sequence open, every media transcript. `start`/`end` (seconds) limit them to a span.

use assembly_project::ItemId;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, bool_p, f64_p, u64_p};
use crate::{Result, Session};

const SPEAKERS: &str = "transcript.speakers";
const PAUSES: &str = "transcript.pauses";
/// A pause this long or longer ends a stretch of talk (it is not counted as talking time).
const TALK_GAP: f64 = 1.0;

/// One word: start, end (seconds), text, speaker name.
struct W {
    s: f64,
    e: f64,
    text: String,
    sp: Option<String>,
}

/// One transcript to answer from: the media item (None = the sequence), its name, its words.
struct Source {
    item: Option<ItemId>,
    name: String,
    words: Vec<W>,
}

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn item_source(s: &Session, item: ItemId) -> Option<Source> {
    let t = s.project.transcripts.get(&item)?;
    let words = t.words.iter().map(|w| W { s: w.start.seconds(), e: w.end.seconds(), text: w.text.clone(), sp: t.speaker_name(w) }).collect();
    Some(Source { item: Some(item), name: s.project.item(item).map(|i| i.name.clone()).unwrap_or_default(), words })
}

/// The transcripts the command reads, and whether times are media seconds.
fn sources(s: &Session, p: &Value, cmd: &str) -> Result<(Vec<Source>, bool)> {
    let ids: Option<Vec<ItemId>> = p
        .get("items")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_u64).map(ItemId).collect())
        .or_else(|| u64_p(p, "item").map(|i| vec![ItemId(i)]));
    if let Some(ids) = ids {
        let mut out = Vec::new();
        for i in ids {
            let m = crate::transcript::media_item(s, i).unwrap_or(i);
            out.push(item_source(s, m).ok_or_else(|| bad(cmd, format!("item {} has no transcript (import one with transcript.import)", i.0)))?);
        }
        return Ok((out, true));
    }
    let seq = crate::transcript::sequence_words(s);
    if !seq.is_empty() {
        let name = s.state.active_sequence.and_then(|q| s.project.item(q)).map(|i| i.name.clone()).unwrap_or_default();
        let words = seq.iter().map(|w| W { s: w.start.seconds(), e: w.end.seconds(), text: w.text.clone(), sp: w.speaker.clone() }).collect();
        return Ok((vec![Source { item: None, name, words }], false));
    }
    let out: Vec<Source> = s.project.transcripts.keys().filter_map(|i| item_source(s, *i)).collect();
    if out.is_empty() {
        return Err(bad(cmd, "no transcript: import one with transcript.import first"));
    }
    Ok((out, true))
}

/// The words overlapping `start`..`end` (seconds).
fn window<'a>(words: &'a [W], p: &Value) -> Vec<&'a W> {
    let (a, b) = (f64_p(p, "start").unwrap_or(f64::NEG_INFINITY), f64_p(p, "end").unwrap_or(f64::INFINITY));
    words.iter().filter(|w| w.e > a && w.s < b).collect()
}

fn label(src: &Source, v: &mut Value) {
    if let Some(i) = src.item {
        v["item"] = json!(i.0);
    }
    v["name"] = json!(src.name);
}

/// Several transcripts: `{items: [...]}`; one: its answer with `time` alongside.
fn wrap(mut answers: Vec<Value>, media: bool) -> Value {
    let time = if media { "media seconds" } else { "timeline seconds" };
    if answers.len() == 1 {
        let mut v = answers.remove(0);
        v["time"] = json!(time);
        return v;
    }
    json!({"time": time, "items": answers})
}

// ------------------------------------------------------------------ transcript.speakers

/// Per speaker: words, seconds of talk (word spans plus the gaps under 1 s between them), share of
/// all talk, turns (runs before another speaker takes over) and the first word's time.
fn speakers_of(src: &Source, p: &Value) -> Value {
    let words = window(&src.words, p);
    let mut names: Vec<String> = Vec::new();
    // (words, seconds, turns, first)
    let mut stats: Vec<(usize, f64, usize, f64)> = Vec::new();
    let mut turns: Vec<(f64, f64, usize)> = Vec::new();
    let mut prev: Option<(&W, usize)> = None;
    for w in &words {
        let name = w.sp.clone().unwrap_or_else(|| "(no speaker)".into());
        let k = names.iter().position(|n| *n == name).unwrap_or_else(|| {
            names.push(name);
            stats.push((0, 0.0, 0, w.s));
            names.len() - 1
        });
        let Some(st) = stats.get_mut(k) else { continue };
        st.0 += 1;
        st.1 += (w.e - w.s).max(0.0);
        match prev {
            Some((pw, pk)) if pk == k => {
                let gap = w.s - pw.e;
                if gap > 0.0 && gap < TALK_GAP {
                    st.1 += gap;
                }
                if let Some(t) = turns.last_mut() {
                    t.1 = w.e;
                }
            }
            _ => {
                st.2 += 1;
                turns.push((w.s, w.e, k));
            }
        }
        prev = Some((w, k));
    }
    let total: f64 = stats.iter().map(|x| x.1).sum();
    let rows: Vec<Value> = names
        .iter()
        .zip(&stats)
        .map(|(n, (words, secs, t, first))| {
            json!({"name": n, "words": words, "seconds": r2(*secs).round(), "share": if total > 0.0 { (secs / total * 100.0).round() } else { 0.0 }, "turns": t, "first": r2(*first)})
        })
        .collect();
    let mut v = json!({"speakers": rows, "switches": turns.len().saturating_sub(1)});
    if bool_p(p, "turns").unwrap_or(false) {
        let limit = u64_p(p, "limit").map_or(200, |n| n.clamp(1, 5000) as usize);
        v["turns"] = json!(turns.iter().take(limit).map(|(a, b, k)| json!([r2(*a), r2(*b), k])).collect::<Vec<_>>());
        v["key"] = json!("turns: [start, end, speaker index in speakers]");
        if turns.len() > limit {
            v["more"] = json!(turns.len() - limit);
        }
    }
    label(src, &mut v);
    v
}

fn speakers(s: &mut Session, p: &Value) -> Result<Value> {
    let (srcs, media) = sources(s, p, SPEAKERS)?;
    Ok(wrap(srcs.iter().map(|x| speakers_of(x, p)).collect(), media))
}

// ------------------------------------------------------------------ transcript.pauses

fn ctx(words: &[&W], from: usize, to: usize) -> String {
    words.get(from..to).unwrap_or_default().iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
}

/// What fills a media-time gap, from the cached audio analysis: `quiet` (nothing sounds for most of
/// it), the sounds in it (`laugh`, `breath`, ...), else `sound` (noise, music or untranscribed talk).
fn fill(a: Option<&crate::audio_analysis::Analysis>, s: f64, e: f64) -> Option<String> {
    let a = a?;
    let quiet: f64 = a.quiet.iter().map(|q| (q[1].min(e) - q[0].max(s)).max(0.0)).sum();
    if quiet >= 0.7 * (e - s) {
        return Some("quiet".into());
    }
    let mut kinds: Vec<&str> = a.events.iter().filter(|(_, a0, b0)| *b0 > s && *a0 < e).map(|(k, _, _)| k.as_str()).collect();
    kinds.dedup();
    Some(if kinds.is_empty() { "sound".into() } else { kinds.join("+") })
}

fn pauses_of(s: &Session, src: &Source, p: &Value, min: f64, limit: usize) -> Value {
    let words = window(&src.words, p);
    let analysis = src.item.and_then(|i| crate::audio_analysis::cached_for_item(s, i));
    let mut rows = Vec::new();
    let (mut n, mut total) = (0usize, 0.0);
    for (i, pair) in words.windows(2).enumerate() {
        let i = i + 1;
        let [l, r] = pair else { continue };
        let (a, b) = (l.e, r.s);
        if b - a < min {
            continue;
        }
        n += 1;
        total += b - a;
        if rows.len() < limit {
            let text = format!("{} | {}", ctx(&words, i.saturating_sub(3), i), ctx(&words, i, (i + 3).min(words.len())));
            let mut r = vec![json!(r2(a)), json!(r2(b)), json!(r2(b - a)), json!(text)];
            if let Some(f) = fill(analysis.as_deref(), a, b) {
                r.push(json!(f));
            }
            rows.push(Value::Array(r));
        }
    }
    let mut v = json!({"count": n, "seconds": r2(total), "pauses": rows});
    v["key"] = json!(if analysis.is_some() {
        "pauses: [start, end, seconds, \"words before | words after\", what fills it: quiet | laugh | breath | sound]"
    } else {
        "pauses: [start, end, seconds, \"words before | words after\"]"
    });
    if n > rows.len() {
        v["more"] = json!(n - rows.len());
    }
    label(src, &mut v);
    v
}

fn pauses(s: &mut Session, p: &Value) -> Result<Value> {
    let min = f64_p(p, "minSeconds").unwrap_or(1.0);
    if min.is_nan() || min <= 0.0 {
        return Err(bad(PAUSES, "`minSeconds` must be above 0"));
    }
    let limit = u64_p(p, "limit").map_or(30, |n| n.clamp(1, 2000) as usize);
    let (srcs, media) = sources(s, p, PAUSES)?;
    Ok(wrap(srcs.iter().map(|x| pauses_of(s, x, p, min, limit)).collect(), media))
}

/// The `transcript.import` reply for one item: its speakers with seconds of talk, and the span of
/// its words, so the transcript file never has to be opened to learn its shape.
pub(crate) fn import_summary(s: &Session, item: ItemId, v: &mut Value) {
    let Some(src) = item_source(s, item) else { return };
    let (Some(first), Some(last)) = (src.words.first(), src.words.last()) else { return };
    let span = json!([r2(first.s), r2(last.e)]);
    let sp = speakers_of(&src, &json!({}));
    if let Some(o) = v.as_object_mut() {
        o.insert("span".into(), span);
        let rows: Vec<Value> = sp["speakers"].as_array().into_iter().flatten().map(|r| json!([r["name"], r["seconds"]])).collect();
        o.insert("speakers".into(), json!(rows));
    }
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: SPEAKERS,
            label: "Transcript Speakers (who speaks when, how much)",
            menu: &[],
            shortcut: None,
            params: r#"{"item":id|"items":[id]? (media transcripts, media seconds; default the open sequence, timeline seconds),"start":seconds?,"end":seconds?,"turns":bool? (adds turns [[start,end,speaker index]]),"limit":n=200?} -> {speakers:[{name,words,seconds,share %,turns,first}], switches}; read-only"#,
            enabled: always,
            run: speakers,
            journal: false,
        },
        CommandSpec {
            id: PAUSES,
            label: "Transcript Pauses (long gaps, silence between words)",
            menu: &[],
            shortcut: None,
            params: r#"{"minSeconds":f=1?,"item":id|"items":[id]? (media transcripts, media seconds; default the open sequence, timeline seconds),"start":seconds?,"end":seconds?,"limit":n=30?} -> {count, seconds, pauses:[[start,end,seconds,"words before | words after",quiet|laugh|breath|sound (media items)]], more}; read-only (to cut them: transcript.removePauses or sequence.tighten)"#,
            enabled: always,
            run: pauses,
            journal: false,
        },
    ]
}

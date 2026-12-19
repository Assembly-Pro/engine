//! Moment references: the one shape for pointing at spoken words (framework middle-layer spec, section 5).
//!
//! Used by judgment plans (`judgment.edit`), step exceptions ("keep the pause after ...") and word-based ranges.
//! A reference names words, never ticks or clip ids, so it re-resolves after upstream edits move the words.
//!
//! ```json
//! {"quote":"so the thing is", "occurrence":1, "near_seconds":12.0, "edge":"start"}
//! {"from":{"quote":"so before we start"}, "to":{"quote":"the real problem","edge":"before"}}
//! ```
//!
//! - `quote` (required): exact spoken words, one contiguous run. Matched word by word after the transcript
//!   normalisation (lowercase, punctuation at word edges ignored). No fuzzy matching: a near miss fails.
//! - `occurrence` (optional): which match inside the scope, counting from 1.
//! - `near_seconds` (optional): sequence time used to choose between matches; the match must start within
//!   [`Tolerances::near_seconds`] of it.
//! - `edge` (optional): `start` / `before` = the gap before the first word; `end` / `after` = the gap after the
//!   last word. Defaults: `start` for a point and for a range's `from`, `end` for a range's `to`. So
//!   `to:{quote, edge:"before"}` stops just before the quote and `to:{quote}` keeps it inside the range.
//!
//! Resolution ([`resolve`]) is deterministic. The cut lands in the gap between words, keeping a handle of
//! [`Tolerances::keep_frames`] on the quote's side, on the sequence frame grid, never inside a word. Words that
//! touch (a gap under one frame) cut at the word boundary with a "tight cut" warning. Every resolution returns a
//! report (matched words, occurrence, frame, timecode, how far the cut moved from the raw word time, warnings)
//! or the reason it failed; views are templated from that report.
//! ponytail: word gaps only; a low-energy search (crates/audio-dsp) is the upgrade if gap cuts sound wrong.
use assembly_edit::transcript::SeqWord;
use assembly_project::transcript::normalize_word;
use assembly_time::{FrameRate, Tick, TimeRange, format_timecode_frames};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Edge {
    Start,
    End,
    Before,
    After,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MomentRef {
    pub quote: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurrence: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub near_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge: Option<Edge>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MomentRange {
    pub from: MomentRef,
    pub to: MomentRef,
}
/// Precision-tool tolerances. Fixed defaults in v1 (spec 5.3); set on the tool, not per reference.
#[derive(Clone, Copy, Debug)]
pub struct Tolerances {
    pub near_seconds: f64,
    pub keep_frames: i64,
}
impl Default for Tolerances {
    fn default() -> Self {
        Tolerances { near_seconds: 3.0, keep_frames: 2 }
    }
}
/// A resolved point and its report.
#[derive(Clone, Debug)]
pub struct Resolved {
    pub at: Tick,
    pub report: Value,
}

/// Resolve one reference to a frame inside `scope`. `Err` carries the report with an `error` reason.
pub fn resolve(words: &[SeqWord], scope: TimeRange, r: &MomentRef, default_edge: Edge, rate: FrameRate, tol: Tolerances) -> Result<Resolved, Value> {
    let edge = r.edge.unwrap_or(default_edge);
    let mut report = json!({"quote":r.quote,"edge":edge});
    let fail = |mut report: Value, reason: String| {
        report["error"] = json!(reason);
        Err(report)
    };
    let query: Vec<String> = r.quote.split_whitespace().map(normalize_word).filter(|w| !w.is_empty()).collect();
    if query.is_empty() {
        return fail(report, "the quote has no words".into());
    }
    // Spoken words only (a bare punctuation token normalises to nothing), as indices into `words`.
    let spoken: Vec<usize> = (0..words.len()).filter(|&i| !words[i].normalized().is_empty()).collect();
    let matches: Vec<(usize, usize)> = spoken
        .windows(query.len())
        .filter(|w| w.iter().zip(&query).all(|(&i, q)| words[i].normalized() == *q))
        .map(|w| (w[0], w[w.len() - 1]))
        .filter(|&(a, b)| words[a].start >= scope.start && words[b].end <= scope.end())
        .collect();
    report["matches"] = json!(matches.len());
    let chosen = match (matches.len(), r.occurrence, r.near_seconds) {
        (0, _, _) => return fail(report, "not spoken in range".into()),
        (n, Some(k), _) => match matches.get((k as usize).wrapping_sub(1)) {
            Some(_) => k as usize - 1,
            None => return fail(report, format!("occurrence {k} asked, {n} found in range")),
        },
        (_, None, Some(near)) => {
            let distance = |&(a, _): &(usize, usize)| (words[a].start.seconds() - near).abs();
            let mut order: Vec<usize> = (0..matches.len()).collect();
            order.sort_by(|&x, &y| distance(&matches[x]).total_cmp(&distance(&matches[y])));
            let best = order[0];
            if distance(&matches[best]) > tol.near_seconds {
                return fail(report, format!("no match within {} s of {near} s", tol.near_seconds));
            }
            if order.get(1).is_some_and(|&next| distance(&matches[next]) == distance(&matches[best])) {
                return fail(report, format!("ambiguous: two matches equally near {near} s"));
            }
            best
        }
        (1, None, None) => 0,
        (n, None, None) => return fail(report, format!("ambiguous: spoken {n} times in range; add occurrence or near_seconds")),
    };
    let (a, b) = matches[chosen];
    report["occurrence"] = json!(chosen + 1);
    report["matched"] = json!(words[a..=b].iter().filter(|w| !w.normalized().is_empty()).map(|w| w.text.as_str()).collect::<Vec<_>>().join(" "));
    report["words"] = json!([a, b]);
    let keep = Tick(rate.frame_duration().0 * tol.keep_frames);
    let ceil = |t: Tick| if rate.snap(t) < t { rate.snap(t) + rate.frame_duration() } else { rate.snap(t) };
    let mut warnings = vec![];
    let (raw, at) = if matches!(edge, Edge::Start | Edge::Before) {
        // Gap before the quote: from the end of the previous word (or the scope start) to the first word.
        let hi = words[a].start;
        let lo = words[..a].iter().map(|w| w.end).max().unwrap_or(scope.start).max(scope.start);
        let (f_lo, f_hi) = (ceil(lo), rate.snap(hi));
        let ideal = hi - keep;
        if f_lo > f_hi || hi - lo < rate.frame_duration() {
            warnings.push("tight cut: no frame-wide gap before the quote".to_string());
            (hi, rate.snap_nearest(hi))
        } else {
            let at = rate.snap(ideal).clamp(f_lo, f_hi);
            if at > ideal {
                warnings.push(format!("short handle: {} ms of silence before the quote", ms(hi - at)));
            }
            (hi, at)
        }
    } else {
        // Gap after the quote: from the last word to the next word (or the scope end).
        let lo = words[b].end;
        let hi = words[b + 1..].iter().map(|w| w.start).min().unwrap_or(scope.end()).min(scope.end());
        let (f_lo, f_hi) = (ceil(lo), rate.snap(hi));
        let ideal = lo + keep;
        if f_lo > f_hi || hi - lo < rate.frame_duration() {
            warnings.push("tight cut: no frame-wide gap after the quote".to_string());
            (lo, rate.snap_nearest(lo))
        } else {
            let at = ceil(ideal).clamp(f_lo, f_hi);
            if at < ideal {
                warnings.push(format!("short handle: {} ms of silence after the quote", ms(at - lo)));
            }
            (lo, at)
        }
    };
    report["tick"] = json!(at.0);
    report["seconds"] = json!(at.seconds());
    report["timecode"] = json!(format_timecode_frames(rate.frame_at(at), rate, false));
    report["moved_ms"] = json!(ms(at - raw));
    report["warnings"] = json!(warnings);
    Ok(Resolved { at, report })
}

/// Resolve a range (`from` defaults to `start`, `to` to `end`). `Err` lists the failed reports.
pub fn resolve_range(words: &[SeqWord], scope: TimeRange, r: &MomentRange, rate: FrameRate, tol: Tolerances) -> Result<(TimeRange, Value), Vec<Value>> {
    let from = resolve(words, scope, &r.from, Edge::Start, rate, tol);
    let to = resolve(words, scope, &r.to, Edge::End, rate, tol);
    match (from, to) {
        (Ok(a), Ok(b)) if b.at > a.at => Ok((TimeRange::from_bounds(a.at, b.at), json!({"from":a.report,"to":b.report}))),
        (Ok(a), Ok(mut b)) => {
            b.report["error"] = json!("the range ends before it starts");
            Err(vec![a.report, b.report])
        }
        (from, to) => Err([from, to].into_iter().filter_map(Result::err).collect()),
    }
}

fn ms(t: Tick) -> i64 {
    (t.seconds() * 1000.0).round() as i64
}

/// One line per failed reference, for step failure messages and "Decide again" reasons.
pub fn describe_failure(report: &Value) -> String {
    format!("\"{}\" ({}): {}", report["quote"].as_str().unwrap_or(""), report["edge"].as_str().unwrap_or("start"), report["error"].as_str().unwrap_or("failed"))
}

/// `moment.resolve`: check references against the active sequence transcript before proposing them.
/// `{refs:[ref]?, ranges:[{from,to}]?, scope?:{start_seconds,end_seconds}}` -> one report per reference/range.
fn resolve_command(s: &mut crate::Session, p: &Value) -> crate::Result<Value> {
    const CMD: &str = "moment.resolve";
    let parse = |key: &str| -> crate::Result<Vec<Value>> {
        let list = p.get(key).map(|v| v.as_array().cloned().ok_or_else(|| crate::commands::bad(CMD, format!("`{key}` must be an array")))).transpose()?;
        Ok(list.unwrap_or_default())
    };
    let (refs, ranges) = (parse("refs")?, parse("ranges")?);
    if refs.len() + ranges.len() > 256 {
        return Err(crate::commands::bad(CMD, "at most 256 references"));
    }
    let words = crate::transcript::sequence_words(s);
    let duration = s.active_sequence().map(|q| q.duration()).unwrap_or(Tick::ZERO);
    let seconds = |k: &str| p["scope"][k].as_f64().filter(|v| v.is_finite() && *v >= 0.0).map(Tick::from_seconds_f64);
    let scope = TimeRange::from_bounds(seconds("start_seconds").unwrap_or(Tick::ZERO), seconds("end_seconds").unwrap_or(duration));
    let (rate, tol) = (s.sequence_rate(), Tolerances::default());
    let bad_shape = |e: serde_json::Error| json!({"error":format!("not a moment reference: {e}")});
    let refs: Vec<Value> = refs
        .into_iter()
        .map(|v| match serde_json::from_value::<MomentRef>(v) {
            Ok(r) => resolve(&words, scope, &r, Edge::Start, rate, tol).map(|ok| ok.report).unwrap_or_else(|e| e),
            Err(e) => bad_shape(e),
        })
        .collect();
    let ranges: Vec<Value> = ranges
        .into_iter()
        .map(|v| match serde_json::from_value::<MomentRange>(v) {
            Ok(r) => match resolve_range(&words, scope, &r, rate, tol) {
                Ok((range, report)) => {
                    json!({"ok":true,"start_seconds":range.start.seconds(),"end_seconds":range.end().seconds(),"from":report["from"],"to":report["to"]})
                }
                Err(failed) => json!({"ok":false,"failed":failed}),
            },
            Err(e) => bad_shape(e),
        })
        .collect();
    Ok(json!({"words":words.len(),"scope":{"start_seconds":scope.start.seconds(),"end_seconds":scope.end().seconds()},"refs":refs,"ranges":ranges}))
}

pub(crate) fn commands() -> Vec<crate::commands::CommandSpec> {
    vec![crate::commands::CommandSpec {
        id: "moment.resolve",
        label: "Resolve Moment References",
        menu: &[],
        shortcut: None,
        params: r#"{"refs":[{"quote":str,"occurrence":n?,"near_seconds":f?,"edge":"start|end|before|after"?}]?,"ranges":[{"from":ref,"to":ref}]?,"scope":{"start_seconds":f?,"end_seconds":f?}?}"#,
        enabled: crate::commands::always,
        run: resolve_command,
        journal: false,
    }]
}

#[cfg(test)]
mod tests {
    use super::*;
    use assembly_project::{ClipId, ItemId};

    const RATE: FrameRate = FrameRate { num: 30, den: 1 };
    fn t(s: f64) -> Tick {
        Tick::from_seconds_f64(s)
    }
    /// "so the thing is" (0.5-1.5), pause, "the real problem" (2.0-2.9), "is" touching "the" at 3.0, "so the thing is" again (5.0-6.0).
    fn words() -> Vec<SeqWord> {
        [
            ("So,", 0.5, 0.7),
            ("the", 0.7, 0.9),
            ("thing", 0.9, 1.2),
            ("is", 1.2, 1.5),
            ("the", 2.0, 2.2),
            ("real", 2.2, 2.5),
            ("problem.", 2.5, 3.0),
            ("Is", 3.0, 3.2),
            ("so", 5.0, 5.2),
            ("the", 5.2, 5.4),
            ("thing", 5.4, 5.7),
            ("is", 5.7, 6.0),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (text, a, b))| SeqWord {
            text: text.into(),
            start: t(a),
            end: t(b),
            clip: ClipId(1),
            item: ItemId(1),
            index: i,
            track: 0,
            speaker: None,
            confidence: 1.0,
        })
        .collect()
    }
    fn all() -> TimeRange {
        TimeRange::from_bounds(Tick::ZERO, t(10.0))
    }
    fn r(v: Value) -> MomentRef {
        serde_json::from_value(v).unwrap()
    }
    fn go(v: Value) -> Result<Resolved, Value> {
        resolve(&words(), all(), &r(v), Edge::Start, RATE, Tolerances::default())
    }

    #[test]
    fn exact_match_snaps_into_the_gap_with_a_handle() {
        let ok = go(json!({"quote":"the real problem"})).unwrap();
        // 2 frames before 2.0 s on the 30 fps grid.
        assert_eq!(ok.at, RATE.tick_of(58));
        assert_eq!(ok.report["moved_ms"], -67);
        assert_eq!(ok.report["matched"], "the real problem.");
        assert_eq!(ok.report["timecode"], "00:00:01:28");
        assert_eq!(ok.report["warnings"], json!([]));
        let after = go(json!({"quote":"the real", "edge":"after"}));
        // "real" is followed by "problem" with no gap: the cut lands on the word boundary.
        let after = after.unwrap();
        assert_eq!(after.at, t(2.5));
        assert!(after.report["warnings"][0].as_str().unwrap().starts_with("tight cut"), "{}", after.report);
    }
    #[test]
    fn punctuation_and_case_are_ignored_but_words_are_exact() {
        assert!(go(json!({"quote":"SO THE THING IS!", "occurrence":1})).is_ok());
        let miss = go(json!({"quote":"the real problems"})).unwrap_err();
        assert_eq!(miss["error"], "not spoken in range");
        let prefix = go(json!({"quote":"the rea"})).unwrap_err();
        assert_eq!(prefix["error"], "not spoken in range", "no prefix or fuzzy matching");
    }
    #[test]
    fn ambiguity_is_resolved_only_by_occurrence_or_near_seconds() {
        let ambiguous = go(json!({"quote":"so the thing is"})).unwrap_err();
        assert!(ambiguous["error"].as_str().unwrap().starts_with("ambiguous"), "{ambiguous}");
        assert_eq!(go(json!({"quote":"so the thing is","occurrence":2})).unwrap().report["words"], json!([8, 11]));
        assert!(go(json!({"quote":"so the thing is","occurrence":3})).is_err());
        assert_eq!(go(json!({"quote":"so the thing is","near_seconds":4.0})).unwrap().report["occurrence"], 2);
        let far = go(json!({"quote":"so the thing is","near_seconds":9.5})).unwrap_err();
        assert!(far["error"].as_str().unwrap().starts_with("no match within"), "{far}");
    }
    #[test]
    fn scope_limits_matches_and_cut_points() {
        let first = TimeRange::from_bounds(Tick::ZERO, t(4.0));
        let one = resolve(&words(), first, &r(json!({"quote":"so the thing is"})), Edge::Start, RATE, Tolerances::default()).unwrap();
        assert_eq!(one.report["words"], json!([0, 3]));
        let outside = resolve(&words(), first, &r(json!({"quote":"so the thing is","occurrence":2})), Edge::Start, RATE, Tolerances::default());
        assert!(outside.is_err());
        // The gap after "is" (3.2 s) is open to 5.0 s, but the cut stays inside a scope ending at 3.25 s.
        let late = TimeRange::from_bounds(Tick::ZERO, t(3.25));
        let end = resolve(&words(), late, &r(json!({"quote":"problem is","edge":"end"})), Edge::Start, RATE, Tolerances::default()).unwrap();
        assert!(end.at <= t(3.25) && end.at >= t(3.2), "{}", end.report);
    }
    #[test]
    fn ranges_default_from_start_to_end_and_before_excludes_the_quote() {
        let range: MomentRange =
            serde_json::from_value(json!({"from":{"quote":"so the thing is","occurrence":1},"to":{"quote":"the real problem","edge":"before"}})).unwrap();
        let (got, _) = resolve_range(&words(), all(), &range, RATE, Tolerances::default()).unwrap();
        assert_eq!(got.start, RATE.tick_of(13), "2 frames before 0.5 s");
        assert_eq!(got.end(), RATE.tick_of(58), "stops 2 frames before 'the real problem'");
        let inclusive: MomentRange = serde_json::from_value(json!({"from":{"quote":"the real problem"},"to":{"quote":"the real problem"}})).unwrap();
        let (got, _) = resolve_range(&words(), all(), &inclusive, RATE, Tolerances::default()).unwrap();
        assert_eq!(got.end(), t(3.0), "touching 'Is' leaves no gap after 'problem'");
        let backwards: MomentRange = serde_json::from_value(json!({"from":{"quote":"the real problem"},"to":{"quote":"thing is","occurrence":1}})).unwrap();
        let failed = resolve_range(&words(), all(), &backwards, RATE, Tolerances::default()).unwrap_err();
        assert_eq!(failed[1]["error"], "the range ends before it starts");
        assert!(serde_json::from_value::<MomentRef>(json!({"quote":"x","tick":5})).is_err(), "no ticks or extra keys");
    }
}

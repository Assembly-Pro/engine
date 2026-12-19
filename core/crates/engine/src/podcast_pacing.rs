//! Native port of Assembly Pro CEP cuts.js: isFiller, pacingPassages and preview ranges.
//! Passages are derived review groups; their underlying cut IDs remain authoritative.
use assembly_time::{Tick, TimeRange};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

use crate::{Result, commands::bad};

pub fn is_pacing(edit: &Value) -> bool {
    edit["kind"] == "cut"
        && edit["source"] == "code"
        && edit["label"].as_str().is_some_and(|s| ["Filler", "Pause trim", "Repeat"].iter().any(|p| s.starts_with(p)))
}

pub fn included(edit: &Value) -> bool {
    edit["reviewStatus"] == "approved" || (is_pacing(edit) && edit["reviewStatus"] != "skipped")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PassageWord {
    pub text: String,
    pub start: Tick,
    pub end: Tick,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Passage {
    pub ids: Vec<String>,
    pub start: Tick,
    pub end: Tick,
    pub ranges: Vec<TimeRange>,
    pub words: Vec<PassageWord>,
    pub exception: bool,
    /// Pauses, fillers, repeats; same family labels as the CEP pacing card.
    pub families: [usize; 3],
}

impl Passage {
    pub fn removed(&self) -> Tick {
        Tick(self.ranges.iter().map(|r| r.duration.0).sum())
    }

    /// Same before/after union as preview.js, clamped to actual recording bounds.
    pub fn preview(&self, after: bool, context: Tick, duration: Tick) -> Vec<TimeRange> {
        let from = (self.ranges.first().map(|r| r.start).unwrap_or(self.start).min(self.start) - context).max(Tick::ZERO);
        let to = (self.ranges.last().map(|r| r.end()).unwrap_or(self.end).max(self.end) + context).min(duration);
        if to <= from {
            return Vec::new();
        }
        if !after {
            return vec![TimeRange::from_bounds(from, to)];
        }
        let mut cursor = from;
        let mut kept = Vec::new();
        for range in &self.ranges {
            let a = range.start.max(from).min(to);
            let b = range.end().min(to);
            if a > cursor {
                kept.push(TimeRange::from_bounds(cursor, a));
            }
            cursor = cursor.max(b);
        }
        if cursor < to {
            kept.push(TimeRange::from_bounds(cursor, to));
        }
        kept
    }
}

fn seconds(v: &Value) -> Result<Tick> {
    v.as_f64()
        .filter(|n| n.is_finite() && *n >= 0.0 && *n <= 43200.0)
        .map(Tick::from_seconds_f64)
        .ok_or_else(|| bad("podcast.episode.inspect", "invalid pacing time"))
}

fn sentence_end(text: &str) -> bool {
    text.trim().trim_end_matches(['\'', '"', ')', ']']).ends_with(['.', '!', '?'])
}

/// Original cuts.js autoTightenPacing rules, applied only on fresh native import.
/// Saved IDs (including dismissed pauses) and active content cuts take precedence.
/// Stage additions before mutation so exceeding episode limits leaves the sheet intact.
pub(crate) fn auto_tighten_pacing(sheet: &mut Value, transcript: &Value) -> Result<usize> {
    let edits = sheet["edits"].as_array().filter(|a| a.len() <= 20_000).ok_or_else(|| bad("podcast.episode.import", "invalid pacing edit sheet"))?;
    let input = transcript["words"].as_array().filter(|a| a.len() <= 200_000).ok_or_else(|| bad("podcast.episode.import", "invalid pacing transcript"))?;
    let words = input.iter().map(|w| Ok((w, seconds(&w["start"])?, seconds(&w["end"])?))).collect::<Result<Vec<_>>>()?;
    if words.iter().any(|(_, a, b)| b < a) || words.windows(2).any(|w| w[0].1 > w[1].1) {
        return Err(bad("podcast.episode.import", "invalid pacing transcript order"));
    }
    let mut existing: BTreeSet<_> = edits.iter().filter_map(|e| e["id"].as_str().map(str::to_owned)).collect();
    let ranges = edits
        .iter()
        .filter(|e| e["kind"] == "cut" && e["status"] != "dismissed" && e["end"].is_number())
        .map(|e| Ok(TimeRange::from_bounds(seconds(&e["start"])?, seconds(&e["end"])?)))
        .collect::<Result<Vec<_>>>()?;
    let ranges = assembly_edit::transcript::merge_ranges(ranges);
    let mut additions = Vec::new();
    let mut covered_end = Tick::ZERO;
    for pair in words.windows(2) {
        let (prev, _, end) = &pair[0];
        let (next, start, _) = &pair[1];
        // Separate dialogue microphones may overlap. A pause starts only after
        // every earlier word ends, never while another speaker is still talking.
        covered_end = covered_end.max(*end);
        let turn = !prev["speaker"].is_null() && !next["speaker"].is_null() && prev["speaker"] != next["speaker"];
        // Match the source panel: sentence punctuation comes from word, not the
        // independently corrected punctuated_word used by the native Text panel.
        let (threshold, target) = if turn {
            (1.0, 0.65)
        } else if sentence_end(prev["word"].as_str().unwrap_or("")) {
            (0.8, 0.5)
        } else {
            (0.5, 0.25)
        };
        let gap = *start - covered_end;
        if gap <= Tick::from_seconds_f64(threshold) {
            continue;
        }
        let half = Tick::from_seconds_f64(target / 2.0);
        let a = covered_end + half;
        let b = *start - half;
        if b <= a {
            continue;
        }
        let id = format!("pause-{}", (a + Tick::from_seconds_f64(0.0005)).to_units_floor(1000));
        if existing.contains(&id) {
            continue;
        }
        let first = ranges.partition_point(|r| r.end() <= a);
        if ranges.get(first).is_some_and(|r| r.start < b) {
            continue;
        }
        if edits.len() + additions.len() >= 20_000 {
            return Err(bad("podcast.episode.import", "automatic pacing exceeds 20000 episode decisions"));
        }
        existing.insert(id.clone());
        let tenths = (gap + Tick::from_seconds_f64(0.05)).to_units_floor(10);
        additions.push(json!({"id":id,"kind":"cut","start":a.seconds(),"end":b.seconds(),
            "label":format!("Pause trim ({}.{:01}s→{target}s)", tenths / 10, tenths % 10),
            "reason":"Pause tightened for pacing; a natural beat is left behind.",
            "status":"approved","source":"code","confidence":0.8}));
    }
    let added = additions.len();
    if added > 0 {
        let edits = sheet["edits"].as_array_mut().ok_or_else(|| bad("podcast.episode.import", "invalid pacing edit sheet"))?;
        edits.extend(additions);
        edits.sort_by(|a, b| a["start"].as_f64().unwrap_or(0.0).total_cmp(&b["start"].as_f64().unwrap_or(0.0)));
    }
    Ok(added)
}

/// Port the CEP's 12-second, sentence/speaker/utterance grouping. Cross-boundary
/// edits stay indivisible; their connected overlapping trims join one exception.
pub fn passages(cuts: &[Value], transcript: &Value) -> Result<Vec<Passage>> {
    let mut edits = cuts
        .iter()
        .filter(|e| is_pacing(e) && included(e))
        .map(|e| {
            let a = seconds(&e["reviewStart"])?;
            let b = seconds(&e["reviewEnd"])?;
            if b <= a {
                return Err(bad("podcast.episode.inspect", "pacing trim must have positive duration"));
            }
            Ok((e, a, b))
        })
        .collect::<Result<Vec<_>>>()?;
    edits.sort_by_key(|(_, a, _)| *a);
    let input = transcript["words"].as_array().map(Vec::as_slice).unwrap_or_default();
    if input.len() > 200_000 || edits.len() > 20_000 {
        return Err(bad("podcast.episode.inspect", "pacing review exceeds episode limits"));
    }
    let words = input
        .iter()
        .map(|w| {
            Ok(PassageWord {
                text: w["punctuated_word"].as_str().or_else(|| w["word"].as_str()).unwrap_or("").to_owned(),
                start: seconds(&w["start"])?,
                end: seconds(&w["end"])?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    if words.iter().any(|w| w.end < w.start) || words.windows(2).any(|w| w[0].start > w[1].start) {
        return Err(bad("podcast.episode.inspect", "invalid pacing transcript order"));
    }
    let mut max_end = Tick::ZERO;
    let word_ends: Vec<_> = words
        .iter()
        .map(|w| {
            max_end = max_end.max(w.end);
            max_end
        })
        .collect();
    let make = |members: &[usize], start: Tick, end: Tick, exception: bool| -> Passage {
        let mut ids = Vec::new();
        let mut ranges = Vec::new();
        let mut families = [0; 3];
        for (e, a, b) in members.iter().filter_map(|i| edits.get(*i)) {
            if let Some(id) = e["id"].as_str() {
                ids.push(id.to_owned());
            }
            ranges.push(TimeRange::from_bounds(*a, *b));
            let label = e["label"].as_str().unwrap_or("");
            families[if label.starts_with("Pause trim") {
                0
            } else if label.starts_with("Repeat") {
                2
            } else {
                1
            }] += 1;
        }
        ids.sort();
        let from = word_ends.partition_point(|t| *t <= start);
        let to = words.partition_point(|w| w.start < end);
        Passage {
            ids,
            start,
            end,
            exception,
            families,
            ranges: assembly_edit::transcript::merge_ranges(ranges),
            words: words.get(from.min(to)..to).unwrap_or_default().iter().filter(|w| w.end > start).cloned().collect(),
        }
    };
    if words.is_empty() {
        return Ok(edits.iter().enumerate().map(|(i, (_, a, b))| make(&[i], *a, *b, false)).collect());
    }
    let mut utterance_ends = vec![false; words.len()];
    // Sorted starts permit a bounded reverse search even when source word ends overlap.
    for u in transcript["utterances"].as_array().into_iter().flatten().take(200_000) {
        let end = seconds(&u["end"])?;
        let limit = words.partition_point(|w| w.start < end);
        if let Some(i) = (0..limit).rev().find(|i| words.get(*i).is_some_and(|w| w.end <= end)) {
            utterance_ends[i] = true;
        }
    }
    let mut bounds = Vec::new();
    let mut from = 0;
    for (i, word) in words.iter().enumerate() {
        let next = input.get(i + 1);
        let speaker_change = input.get(i).zip(next).is_some_and(|(a, b)| a["speaker"] != b["speaker"]);
        if !sentence_end(&word.text) && next.is_some() && !speaker_change {
            continue;
        }
        while from <= i {
            let Some(first) = words.get(from) else { break };
            let mut split = i;
            if word.end - first.start > Tick::from_seconds_f64(12.0) {
                let allowed = |j: &usize| words.get(*j).is_some_and(|w| w.end - first.start <= Tick::from_seconds_f64(12.0));
                split = (from..i).filter(allowed).rfind(|j| utterance_ends.get(*j) == Some(&true)).or_else(|| (from..i).rfind(allowed)).unwrap_or(from);
            }
            bounds.push((from, split));
            from = split + 1;
        }
    }
    let mut word_group = vec![0; words.len()];
    for (group, (a, b)) in bounds.iter().enumerate() {
        for value in word_group.iter_mut().take(b + 1).skip(*a) {
            *value = group;
        }
    }
    let mut assigned: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut wide = vec![false; edits.len()];
    for (i, (_, a, b)) in edits.iter().enumerate() {
        let limit = words.partition_point(|w| w.start < *b);
        let overlaps = |j: &usize| words.get(*j).is_some_and(|w| w.end > *a);
        let first = word_ends.partition_point(|t| *t <= *a);
        let first = (first < limit).then_some(first);
        let last = (0..limit).rfind(overlaps);
        let first_group = first.and_then(|w| word_group.get(w)).copied();
        let last_group = last.and_then(|w| word_group.get(w)).copied();
        if first_group.is_some() && first_group != last_group {
            wide[i] = true;
            continue;
        }
        let group = first_group.or_else(|| {
            let before = words.partition_point(|w| w.start <= *a);
            let word = (0..before).rfind(|j| words.get(*j).is_some_and(|w| w.end <= *a)).or_else(|| {
                let n = words.partition_point(|w| w.start < *b);
                (n < words.len()).then_some(n)
            });
            word.and_then(|j| word_group.get(j)).copied()
        });
        if let Some(group) = group {
            assigned.entry(group).or_default().push(i);
        }
    }
    // A sorted interval sweep is equivalent to the CEP's repeated overlap search.
    let mut exceptions = Vec::new();
    let mut taken = vec![false; edits.len()];
    let mut begin = 0;
    while let Some((_, start, end)) = edits.get(begin) {
        let mut end = *end;
        let mut finish = begin + 1;
        let mut exception = wide.get(begin) == Some(&true);
        while let Some((_, a, b)) = edits.get(finish) {
            if *a >= end {
                break;
            }
            end = end.max(*b);
            exception |= wide.get(finish) == Some(&true);
            finish += 1;
        }
        if exception {
            let members: Vec<_> = (begin..finish).collect();
            for flag in taken.iter_mut().take(finish).skip(begin) {
                *flag = true;
            }
            exceptions.push(make(&members, *start, end, true));
        }
        begin = finish;
    }
    let mut result = Vec::new();
    for (group, members) in assigned {
        let members: Vec<_> = members.into_iter().filter(|i| taken.get(*i) != Some(&true)).collect();
        if members.is_empty() {
            continue;
        }
        if let Some((a, b)) = bounds.get(group).and_then(|(a, b)| words.get(*a).zip(words.get(*b))) {
            result.push(make(&members, a.start, b.end, false));
        }
    }
    result.extend(exceptions);
    result.sort_by_key(|p| p.start);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pause_generation_matches_cep_tiers_strict_thresholds_and_ids() {
        for (prev, next, threshold, target) in [
            (json!({"word":"middle","speaker":0}), json!({"speaker":0}), 0.5, 0.25),
            (json!({"word":"Done.)]","speaker":0}), json!({"speaker":0}), 0.8, 0.5),
            (json!({"word":"Done.","speaker":0}), json!({"speaker":1}), 1.0, 0.65),
            (json!({"word":"middle","punctuated_word":"Done.","speaker":0}), json!({}), 0.5, 0.25),
        ] {
            let mut prev = prev;
            prev["start"] = json!(0.0);
            prev["end"] = json!(0.0);
            let mut next = next;
            next["start"] = json!(threshold);
            next["end"] = json!(threshold + 0.2);
            let mut sheet = json!({"edits":[]});
            assert_eq!(auto_tighten_pacing(&mut sheet, &json!({"words":[prev.clone(),next.clone()]})).unwrap(), 0);
            next["start"] = json!(threshold + 0.1);
            assert_eq!(auto_tighten_pacing(&mut sheet, &json!({"words":[prev.clone(),next.clone()]})).unwrap(), 1);
            let cut = &sheet["edits"][0];
            assert_eq!(cut["id"], json!(format!("pause-{}", (target * 500.0_f64).round() as u64)));
            assert_eq!(cut["start"], json!(target / 2.0));
            assert_eq!(cut["end"], json!(Tick::from_seconds_f64(threshold + 0.1 - target / 2.0).seconds()));
            assert_eq!(cut["status"], "approved");
            assert!(is_pacing(cut));
            let generated = sheet.clone();
            assert_eq!(auto_tighten_pacing(&mut sheet, &json!({"words":[prev,next]})).unwrap(), 0);
            assert_eq!(sheet, generated);
        }
    }

    #[test]
    fn pause_generation_preserves_dismissed_ids_and_active_cut_overlaps() {
        let transcript = json!({"words":[{"word":"a","start":0,"end":1},{"word":"b","start":2,"end":3}]});
        for (edit, added) in [
            (json!({"id":"pause-1125","kind":"cut","start":1.125,"end":1.875,"status":"dismissed","custom":42}), 0),
            (json!({"id":"content","kind":"cut","start":1.5,"end":1.6,"status":"pending"}), 0),
            (json!({"id":"content","kind":"cut","start":1.5,"end":1.6,"status":"dismissed"}), 1),
            (json!({"id":"beep","kind":"censor","start":1.5,"end":1.6,"status":"approved"}), 1),
            (json!({"id":"touch","kind":"cut","start":1.0,"end":1.125,"status":"approved"}), 1),
        ] {
            let mut sheet = json!({"edits":[edit.clone()]});
            assert_eq!(auto_tighten_pacing(&mut sheet, &transcript).unwrap(), added);
            assert!(sheet["edits"].as_array().unwrap().contains(&edit));
        }
        let mut sheet = json!({"edits":[]});
        auto_tighten_pacing(&mut sheet, &json!({"words":[{"start":0,"end":1},{"start":2.25,"end":3}]})).unwrap();
        assert_eq!(sheet["edits"][0]["label"], "Pause trim (1.3s→0.25s)");
    }

    #[test]
    fn pause_generation_rejects_invalid_words_and_budget_without_mutation() {
        let mut sheet = json!({"edits":[]});
        for words in [json!([{"start":0,"end":-1}]), json!([{"start":1,"end":2},{"start":0,"end":1}]), json!([{"start":0}])] {
            assert!(auto_tighten_pacing(&mut sheet, &json!({"words":words})).is_err());
            assert_eq!(sheet, json!({"edits":[]}));
        }
        let edits: Vec<_> = (0..20_000).map(|i| json!({"id":format!("topic-{i}"),"kind":"topic","start":0})).collect();
        sheet["edits"] = json!(edits);
        let original = sheet.clone();
        assert!(auto_tighten_pacing(&mut sheet, &json!({"words":[{"start":0,"end":1},{"start":2,"end":3}]})).is_err());
        assert_eq!(sheet, original);
    }

    #[test]
    fn cep_passage_fixture_preserves_membership_and_union_preview() {
        // Same fixture/expected outcomes as CEP test/smoke-pacing-passages.mjs.
        let words = [
            ("A", 0., 1.),
            ("B.", 1., 2.),
            ("C", 3., 4.),
            ("D", 5., 6.),
            ("E", 7., 8.),
            ("F", 9., 10.),
            ("G", 11., 12.),
            ("H", 13., 14.),
            ("I", 15., 16.),
            ("J", 17., 18.),
            ("K", 19., 20.),
            ("L.", 21., 22.),
            ("M", 23., 24.),
            ("N.", 24., 25.),
        ];
        let transcript = json!({"words": words.iter().map(|(w,a,b)| json!({"word":w,"start":a,"end":b,"speaker":0})).collect::<Vec<_>>(),
            "utterances":[{"end":14.0},{"end":22.0}]});
        let cuts: Vec<_> = [
            ("f1", 0.2, 0.5, "Filler: um"),
            ("p1", 2.2, 2.5, "Pause trim"),
            ("c180", 13.5, 15.5, "Repeat: that"),
            ("p2", 14.2, 15.8, "Pause trim"),
            ("r1", 18.2, 18.4, "Repeat: the"),
            ("f2", 23.2, 23.4, "Filler: uh"),
        ]
        .iter()
        .map(|(id, a, b, label)| json!({"id":id,"kind":"cut","source":"code","label":label,"reviewStart":a,"reviewEnd":b,"reviewStatus":"approved"}))
        .collect();
        let original = cuts.clone();
        let p = passages(&cuts, &transcript).unwrap();
        assert_eq!(p.len(), 4);
        let mut ids: Vec<_> = p.iter().flat_map(|p| p.ids.clone()).collect();
        ids.sort();
        assert_eq!(ids, vec!["c180", "f1", "f2", "p1", "p2", "r1"]);
        assert_eq!(cuts, original);
        let exception = p.iter().find(|p| p.exception).unwrap();
        assert_eq!(exception.ids, vec!["c180", "p2"]);
        assert_eq!(exception.removed(), Tick::from_seconds_f64(2.3));
        let seconds = |ranges: Vec<TimeRange>| ranges.iter().map(|r| (r.start.seconds(), r.end().seconds())).collect::<Vec<_>>();
        assert_eq!(seconds(exception.preview(false, Tick::from_seconds_f64(1.), Tick::from_seconds_f64(25.))), vec![(12.5, 16.8)]);
        assert_eq!(seconds(exception.preview(true, Tick::from_seconds_f64(1.), Tick::from_seconds_f64(25.))), vec![(12.5, 13.5), (15.8, 16.8)]);
        assert_eq!(seconds(p[0].preview(true, Tick::from_seconds_f64(1.), Tick::from_seconds_f64(25.))), vec![(0., 0.2), (0.5, 2.2), (2.5, 3.5)]);
        assert_eq!(p[0].families, [1, 1, 0]);
    }

    #[test]
    fn trusted_pacing_requires_code_source_and_honors_explicit_skips() {
        let mut e = json!({"kind":"cut","source":"code","label":"Filler: um","reviewStatus":"pending","reviewStart":0.1,"reviewEnd":0.4,"id":"f"});
        assert!(included(&e));
        e["reviewStatus"] = json!("skipped");
        assert!(!included(&e));
        e["reviewStatus"] = json!("pending");
        e["source"] = json!("host");
        assert!(!is_pacing(&e));
        assert!(!included(&e));
        e["source"] = json!("code");
        let p = passages(&[e.clone()], &json!({})).unwrap();
        assert_eq!(p[0].ids, vec!["f"]);
        e["reviewEnd"] = json!(-1);
        assert!(passages(&[e], &json!({})).is_err());
    }
}

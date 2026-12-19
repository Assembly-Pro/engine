//! `cleanup.suggest`: footage-analysis tags (pauses, fillers, repeats, restarts) become cut suggestions in the
//! `cut-suggestions` shape, so `review.cuts` and `cuts.apply` take them unchanged. Deterministic; never calls AI.
//!
//! Tags are the footage-log plug-ins' JSON Lines, `<analysis_dir>/tags/<plug-in>/<stem>.jsonl`, one
//! `{clip, start, end, kind, label, confidence, source}` per line, in seconds into the input file `<stem>`. This step
//! reads the tags of the episode's own recording, so tag time is episode source time.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Candidates carry this `source`; `cuts.apply` adds the approved ones to the saved analysis.
pub const SOURCE: &str = "cleanup";
/// An energy peak this close to a pause keeps the pause (the beat after a big line).
const NEAR_S: f64 = 0.5;
/// Shorter cuts are not worth a review row.
const MIN_CUT_S: f64 = 0.1;
const MAX_FILE: u64 = 8 << 20;
const MAX_CANDIDATES: usize = 2000;

fn number(settings: &Value, key: &str, default: f64) -> f64 {
    settings[key].as_f64().unwrap_or(default)
}
fn flag(settings: &Value, key: &str, default: bool) -> bool {
    settings[key].as_bool().unwrap_or(default)
}

/// Every plug-in's tags for one input file, and one sha256 over the files read (plug-in name + bytes).
pub fn load_tags(analysis_dir: &Path, stem: &str) -> Result<(Vec<Value>, String), String> {
    let root = analysis_dir.join("tags");
    let mut plugins: Vec<_> = std::fs::read_dir(&root)
        .map_err(|_| format!("No analysis tags in {}. Analyze the folder first; this step only reads the tags.", root.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    plugins.sort();
    let (mut tags, mut hash, mut found) = (vec![], Sha256::new(), false);
    for dir in plugins {
        let file = dir.join(format!("{stem}.jsonl"));
        if !file.is_file() {
            continue;
        }
        if std::fs::metadata(&file).map_err(|e| e.to_string())?.len() > MAX_FILE {
            return Err(format!("{} exceeds 8 MB", file.display()));
        }
        let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        hash.update(dir.file_name().unwrap_or_default().as_encoded_bytes());
        hash.update([0]);
        hash.update(text.as_bytes());
        found = true;
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            tags.push(serde_json::from_str(line).map_err(|e| format!("{}: {e}", file.display()))?);
        }
    }
    if !found {
        return Err(format!("The footage analysis has no tags for the recording \"{stem}\". Analyze the folder that holds it first."));
    }
    Ok((tags, format!("{:x}", hash.finalize())))
}

/// Episode transcript words `(start, end, word)`, sorted.
fn words(context: &Value) -> Vec<(f64, f64, String)> {
    let mut out: Vec<_> = context["documents"]["transcript.json"]["words"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| Some((w["start"].as_f64()?, w["end"].as_f64()?, w["word"].as_str().unwrap_or("").to_owned())))
        .filter(|(a, b, _)| a.is_finite() && b.is_finite() && a <= b)
        .collect();
    out.sort_by(|x, y| x.0.total_cmp(&y.0));
    out
}

/// Words whose midpoint lies in `[a, b]`: tolerant of small timing differences between the two transcribers.
fn within(words: &[(f64, f64, String)], a: f64, b: f64) -> Vec<&(f64, f64, String)> {
    words.iter().filter(|w| (a..=b).contains(&((w.0 + w.1) / 2.0))).collect()
}

/// Minimal clean-point snap: an edge inside a word moves to that word's nearer edge.
/// ponytail: word edges only; unify with the shared word/silence snap helper (gap list 0b) when it lands.
fn snap(words: &[(f64, f64, String)], t: f64) -> f64 {
    match words.iter().find(|w| w.0 < t && t < w.1) {
        Some(w) if t - w.0 <= w.1 - t => w.0,
        Some(w) => w.1,
        None => t,
    }
}

fn keep_ranges(settings: &Value) -> Result<Vec<(f64, f64)>, String> {
    let text = settings["keep_ranges"].as_str().unwrap_or("[]");
    let ranges: Vec<[f64; 2]> = serde_json::from_str(if text.trim().is_empty() { "[]" } else { text })
        .map_err(|_| "Keep ranges must look like [[12.5, 20], [61, 63]] (seconds)".to_owned())?;
    ranges
        .into_iter()
        .map(|[a, b]| if a.is_finite() && b.is_finite() && a < b { Ok((a, b)) } else { Err("Each keep range needs a start before its end".to_owned()) })
        .collect()
}

fn overlaps(ranges: &[(f64, f64)], a: f64, b: f64) -> bool {
    ranges.iter().any(|r| r.0 < b && a < r.1)
}

/// Turn tags into candidates. Returns the `cut-suggestions` payload minus binding/provenance fields.
pub fn plan(context: &Value, settings: &Value, tags: &[Value]) -> Result<Value, String> {
    let duration = context["documents"]["edits.json"]["episode"]["durationSeconds"]
        .as_f64()
        .filter(|d| d.is_finite() && *d > 0.0 && *d <= 43200.0)
        .ok_or("Invalid episode duration")?;
    let words = words(context);
    let min_confidence = number(settings, "min_confidence", 0.5);
    let min_pause = number(settings, "min_pause_seconds", 1.5);
    let keep_pause = number(settings, "keep_pause_seconds", 0.5);
    let keep = keep_ranges(settings)?;
    let sure = |kind: &str| -> Vec<(f64, f64)> {
        tags.iter()
            .filter(|t| t["kind"] == kind && t["confidence"].as_f64().unwrap_or(0.0) >= min_confidence)
            .filter_map(|t| Some((t["start"].as_f64()?, t["end"].as_f64()?)))
            .collect()
    };
    let laughter = if flag(settings, "keep_laughter", true) { sure("laughter") } else { vec![] };
    let energy = if flag(settings, "keep_energy_pauses", true) { sure("energy_peak") } else { vec![] };
    let mut skipped: BTreeMap<&str, u64> = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut candidates = vec![];
    for tag in tags {
        let kind = tag["kind"].as_str().unwrap_or("");
        let on = match kind {
            "pause" => flag(settings, "cut_pauses", true),
            "filler" => flag(settings, "cut_fillers", true),
            "repeat" => flag(settings, "cut_repeats", true),
            "restart" => flag(settings, "cut_restarts", true),
            _ => false,
        };
        let (Some(start), Some(end)) = (tag["start"].as_f64(), tag["end"].as_f64()) else { continue };
        if !on || !start.is_finite() || !end.is_finite() || end <= start {
            continue;
        }
        if tag["confidence"].as_f64().unwrap_or(0.0) < min_confidence {
            *skipped.entry("low_confidence").or_default() += 1;
            continue;
        }
        let label = tag["label"].as_str().unwrap_or("");
        let inside = within(&words, start, end);
        // Each kind's cut: a pause tightens around its middle; a filler goes word edge to word edge; a repeat loses
        // its first copy and a restart its abandoned start, both up to the start of the word that is kept.
        let cut = match kind {
            "pause" if end - start < min_pause => {
                *skipped.entry("short_pause").or_default() += 1;
                continue;
            }
            "pause" => {
                if energy.iter().any(|e| e.0 <= end + NEAR_S && start - NEAR_S <= e.1) {
                    *skipped.entry("energy").or_default() += 1;
                    continue;
                }
                let k = keep_pause.min(end - start) / 2.0;
                Some((start + k, end - k, format!("Pause {:.1} s, tightened to {:.1} s", end - start, keep_pause.min(end - start))))
            }
            "filler" => Some(match (inside.first(), inside.last()) {
                (Some(first), Some(last)) => (first.0, last.1, format!("Filler: {label}")),
                _ => (start, end, format!("Filler: {label}")),
            }),
            "repeat" if inside.len().is_multiple_of(2) => match (inside.first(), inside.get(inside.len() / 2)) {
                (Some(first), Some(kept)) if inside.len() >= 2 => Some((first.0, kept.0, format!("Repeat: {label}"))),
                _ => None,
            },
            "restart" => match (inside.first(), inside.last()) {
                (Some(first), Some(kept)) if inside.len() >= 2 => Some((first.0, kept.0, format!("Restart: {label}"))),
                _ => None,
            },
            _ => None,
        };
        let Some((a, b, label)) = cut else {
            *skipped.entry("no_clean_point").or_default() += 1;
            continue;
        };
        let ms = |t: f64| (t * 1000.0).round() / 1000.0;
        let (a, b) = (ms(snap(&words, a).max(0.0)), ms(snap(&words, b).min(duration)));
        if b - a < MIN_CUT_S {
            *skipped.entry("too_short").or_default() += 1;
            continue;
        }
        if overlaps(&laughter, a, b) {
            *skipped.entry("laughter").or_default() += 1;
            continue;
        }
        if overlaps(&keep, a, b) {
            *skipped.entry("keep_range").or_default() += 1;
            continue;
        }
        let id = format!("cleanup-{kind}-{}-{}", (a * 1000.0) as i64, (b * 1000.0) as i64);
        if !seen.insert(id.clone()) {
            continue;
        }
        let transcript = within(&words, a, b).iter().map(|w| w.2.as_str()).take(100).collect::<Vec<_>>().join(" ");
        candidates.push(json!({"id":id,"start":a,"end":b,"label":label,"transcript":transcript,"source":SOURCE,"kind":kind,"confidence":tag["confidence"]}));
        if candidates.len() > MAX_CANDIDATES {
            return Err("At most 2000 cleanup suggestions; raise the confidence or turn some kinds off".into());
        }
    }
    candidates.sort_by(|x, y| x["start"].as_f64().unwrap_or(0.0).total_cmp(&y["start"].as_f64().unwrap_or(0.0)));
    Ok(json!({"candidates":candidates,"skipped":skipped}))
}

/// The step: read the recording's tags from the connected footage log and plan the cuts.
pub fn suggest(context: &Value, footage_log: &Value, media_path: &str, settings: &Value) -> Result<Value, String> {
    let dir = footage_log["analysis_dir"].as_str().ok_or("Connect a footage log")?;
    let stem = Path::new(media_path).file_stem().and_then(|s| s.to_str()).ok_or("The episode recording has no file name")?;
    let (tags, tags_sha256) = load_tags(Path::new(dir), stem)?;
    let mut out = plan(context, settings, &tags)?;
    out["binding"] = context["binding"].clone();
    out["input_sha256"] = context["input_sha256"].clone();
    out["tags_sha256"] = json!(tags_sha256);
    out["provenance"] = json!(format!("footage analysis tags for {stem}; no new inference"));
    Ok(out)
}

/// `cuts.apply`: approved cleanup candidates are not in the saved analysis yet; add them as cuts so the existing
/// review-and-apply path removes them. Returns whether the sheet changed.
pub fn add_approved(sheet: &mut Value, candidates: &Value, decisions: &BTreeMap<String, String>) -> Result<bool, String> {
    let duration = sheet["episode"]["durationSeconds"].as_f64().ok_or("Invalid episode duration")?;
    let edits = sheet["edits"].as_array_mut().ok_or("Missing analysis edits")?;
    let known: BTreeSet<String> = edits.iter().filter_map(|e| e["id"].as_str().map(str::to_owned)).collect();
    let mut changed = false;
    for c in candidates.as_array().into_iter().flatten().filter(|c| c["source"] == SOURCE) {
        let id = c["id"].as_str().filter(|id| id.starts_with("cleanup-") && id.len() <= 256).ok_or("Invalid cleanup cut ID")?;
        if decisions.get(id).is_none_or(|d| d != "approved") || known.contains(id) {
            continue;
        }
        let (a, b) = (c["start"].as_f64().unwrap_or(f64::NAN), c["end"].as_f64().unwrap_or(f64::NAN));
        if !(a.is_finite() && b.is_finite() && 0.0 <= a && a < b && b <= duration) {
            return Err("Invalid cleanup cut range".into());
        }
        edits.push(json!({"id":id,"kind":"cut","start":a,"end":b,"label":c["label"],"source":SOURCE,"status":"pending"}));
        changed = true;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(kind: &str, start: f64, end: f64, confidence: f64, label: &str) -> Value {
        json!({"clip":"voice","start":start,"end":end,"kind":kind,"label":label,"confidence":confidence,"source":"test"})
    }
    fn context() -> Value {
        let w = |word: &str, start: f64, end: f64| json!({"word":word,"start":start,"end":end});
        json!({"binding":{"sequence":1},"input_sha256":"in","documents":{"edits.json":{"episode":{"durationSeconds":30}},"transcript.json":{"words":[
            w("So",0.0,0.4), w("um",0.5,0.8), w("the",1.0,1.2), w("the",1.3,1.5), w("robot",1.6,2.0),
            w("moves.",5.0,5.5), w("We",6.0,6.2), w("were,",6.3,6.6), w("we",6.8,7.0), w("are",7.1,7.3),
            w("funny",8.0,8.5), w("really",12.0,12.5), w("wow",16.0,16.5), w("end",20.0,20.5)]}}})
    }
    fn ids(out: &Value) -> Vec<(String, f64, f64)> {
        out["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| (c["id"].as_str().unwrap().into(), c["start"].as_f64().unwrap(), c["end"].as_f64().unwrap()))
            .collect()
    }

    #[test]
    fn tags_become_clean_cuts_and_keep_rules_hold() {
        let tags = [
            tag("filler", 0.45, 0.85, 0.9, "um"),         // snapped to the word: 0.5-0.8
            tag("repeat", 1.0, 1.5, 0.9, "the"),          // first copy: 1.0 up to the second "the" at 1.3
            tag("pause", 2.0, 5.0, 0.9, "3.0 s"),         // tightened to 0.5 s: 2.25-4.75
            tag("restart", 6.0, 7.0, 0.9, "We were, we"), // abandoned start: 6.0 up to "we" at 6.8
            tag("pause", 8.5, 12.0, 0.9, "3.5 s"),        // laughter inside: kept
            tag("laughter", 9.0, 10.0, 0.8, "laughter 0.8"),
            tag("pause", 12.5, 16.0, 0.9, "3.5 s"), // energy peak right after: kept
            tag("energy_peak", 16.0, 16.5, 0.9, "+6 dB"),
            tag("pause", 16.5, 20.0, 0.3, "3.5 s"), // unsure: kept
            tag("pause", 20.5, 21.5, 0.9, "1.0 s"), // shorter than the minimum
            tag("pause", 22.0, 26.0, 0.9, "4.0 s"), // inside a keep range
        ];
        let out = plan(&context(), &json!({"keep_ranges":"[[24, 25]]"}), &tags).unwrap();
        assert_eq!(
            ids(&out),
            [
                ("cleanup-filler-500-800".into(), 0.5, 0.8),
                ("cleanup-repeat-1000-1300".into(), 1.0, 1.3),
                ("cleanup-pause-2250-4750".into(), 2.25, 4.75),
                ("cleanup-restart-6000-6800".into(), 6.0, 6.8),
            ]
        );
        assert_eq!(out["skipped"], json!({"energy":1,"keep_range":1,"laughter":1,"low_confidence":1,"short_pause":1}));
        assert_eq!(out["candidates"][1]["transcript"], "the");
        assert_eq!(out["candidates"][0]["source"], SOURCE);

        // Kinds off, full pause removal, keep rules off.
        let settings = json!({"cut_fillers":false,"cut_repeats":false,"cut_restarts":false,"keep_pause_seconds":0,"keep_laughter":false,"keep_energy_pauses":false,"min_confidence":0.2});
        let pauses: Vec<_> = ids(&plan(&context(), &settings, &tags).unwrap()).into_iter().map(|c| (c.1, c.2)).collect();
        assert_eq!(pauses, [(2.0, 5.0), (8.5, 12.0), (12.5, 16.0), (16.5, 20.0), (22.0, 26.0)]);
        assert!(plan(&context(), &json!({"keep_ranges":"[[3, 1]]"}), &tags).is_err());
        assert!(plan(&context(), &json!({"keep_ranges":"oops"}), &tags).is_err());
    }

    #[test]
    fn no_transcript_word_split_means_no_repeat_cut() {
        let out = plan(&context(), &json!({}), &[tag("repeat", 30.0, 31.0, 0.9, "x"), tag("restart", 40.0, 41.0, 0.9, "y")]).unwrap();
        assert_eq!(ids(&out), []);
        assert_eq!(out["skipped"], json!({"no_clean_point":2}));
        // An edge inside a word moves to its nearer edge.
        assert_eq!(snap(&words(&context()), 1.65), 1.6);
        assert_eq!(snap(&words(&context()), 1.95), 2.0);
    }

    #[test]
    fn loads_every_plugin_file_for_the_recording_and_adds_only_approved_cuts() {
        let dir = std::env::temp_dir().join(format!("appa-cleanup-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (plugin, line) in [("pauses", tag("pause", 2.0, 5.0, 0.9, "3 s")), ("fillers", tag("filler", 0.5, 0.8, 0.9, "um"))] {
            std::fs::create_dir_all(dir.join("tags").join(plugin)).unwrap();
            std::fs::write(dir.join("tags").join(plugin).join("voice.jsonl"), format!("{line}\n")).unwrap();
        }
        std::fs::write(dir.join("tags/pauses/other.jsonl"), format!("{}\n", tag("pause", 9.0, 12.0, 0.9, "x"))).unwrap();
        let (tags, sha) = load_tags(&dir, "voice").unwrap();
        assert_eq!(tags.len(), 2);
        assert_eq!(sha.len(), 64);
        assert!(load_tags(&dir, "missing").is_err());
        let out = suggest(&context(), &json!({"analysis_dir":dir}), "/x/voice.wav", &json!({})).unwrap();
        assert_eq!(out["binding"], json!({"sequence":1}));
        assert_eq!(out["input_sha256"], "in");
        assert_eq!(out["candidates"].as_array().unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);

        let mut sheet = json!({"episode":{"durationSeconds":30},"edits":[{"id":"cleanup-filler-500-800","kind":"cut","start":0.5,"end":0.8}]});
        let decisions =
            BTreeMap::from([("cleanup-filler-500-800".to_owned(), "approved".to_owned()), ("cleanup-pause-2250-4750".to_owned(), "approved".to_owned())]);
        assert!(add_approved(&mut sheet, &out["candidates"], &decisions).unwrap());
        assert_eq!(sheet["edits"].as_array().unwrap().len(), 2, "already-known IDs are not added twice");
        assert_eq!(sheet["edits"][1]["id"], "cleanup-pause-2250-4750");
        assert!(!add_approved(&mut sheet, &out["candidates"], &BTreeMap::new()).unwrap());
    }
}

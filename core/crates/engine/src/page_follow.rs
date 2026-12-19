//! Pages keep their words through a re-cut (`page`, finish round 12-14). A page placed in seconds remembers what its
//! start and end sat on: the start of the cut, a word (by its place in the source transcript) or the end of the
//! footage. When the cut under it changes, the same `page` line places it on those words again (a whole build run
//! again), and after a change on the open cut (`cut remove=`, `cut gap=`, a join) the page is placed again on its
//! own. A page that started at the cut's start stays there; one that ended at (or past) the footage end keeps that.
//! Seconds typed anew are taken as typed. `times={"NAME":"end"|"end+3"|"quote:words"|"quote:words:end"|s}` are
//! resolved to the page's own seconds on every placement and given to its script (`window.assembly.times`).
//!
//! The record lives on the sequence (`assembly.pageTimes.<page>`) and survives a cut rebuilt in place.
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::commands::bad;
use crate::{Result, Session};

/// Sequence item metadata prefix: `assembly.pageTimes.<page>` = where the page was placed and what it sat on.
pub const META: &str = "assembly.pageTimes.";
/// Closer than this (seconds) is the same place.
const SAME: f64 = 0.05;

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// The page's record name: `name`, else the file's stem (`index.html`: its folder's name), as `page` names it.
pub(crate) fn key(p: &Value) -> Option<String> {
    if let Some(n) = p.get("name").and_then(Value::as_str) {
        return Some(n.to_string());
    }
    let path = std::path::Path::new(p.get("file").and_then(Value::as_str)?);
    let stem = path.file_stem()?.to_string_lossy().into_owned();
    let parent = path.parent().and_then(|d| d.file_name()).map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    Some(if stem == "index" && !parent.is_empty() { parent } else { stem })
}

/// `"end"`, `"end+3"`, `"end-1.5"`: seconds from where the footage ends. None when `t` is not that form.
pub(crate) fn end_form(s: &Session, t: &str) -> Option<Result<f64>> {
    let rest = t.trim().strip_prefix("end")?;
    let off = match rest.trim() {
        "" => 0.0,
        r if r.starts_with('+') || r.starts_with('-') => r.replace(' ', "").parse::<f64>().ok()?,
        _ => return None,
    };
    Some(crate::verbs::footage_end(s).map(|e| (e + off).max(0.0)).ok_or_else(|| bad("page", "\"end\": the sequence has no footage to end")))
}

/// Where a word / the cut sits on the timeline now: `(item, index) -> start` of every word of the open cut.
struct Cut {
    words: Vec<(u64, usize, f64)>,
    end: Option<f64>,
}

fn cut_now(s: &Session) -> Cut {
    let mut words: Vec<(u64, usize, f64)> = crate::transcript::sequence_words(s).iter().map(|w| (w.item.0, w.index, w.start.seconds())).collect();
    words.sort_by(|a, b| a.2.total_cmp(&b.2));
    Cut { words, end: crate::verbs::footage_end(s) }
}

/// The cut's words as one value: a change of the cut changes it, a page moved by hand does not.
fn cut_sig(c: &Cut) -> String {
    let rows: Vec<(u64, usize, i64)> = c.words.iter().map(|w| (w.0, w.1, (w.2 * 1000.0).round() as i64)).collect();
    let mut h = Sha256::new();
    h.update(serde_json::to_string(&(rows, c.end.map(|e| (e * 1000.0).round() as i64))).unwrap_or_default().as_bytes());
    h.finalize().iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// What a time sits on: the cut's start, the footage end (plus an offset), or a word (plus an offset).
fn anchor(c: &Cut, t: f64) -> Option<Value> {
    if t <= 0.02 {
        return Some(json!({"k": "start"}));
    }
    if let Some(e) = c.end.filter(|e| t >= e - 0.02) {
        return Some(json!({"k": "end", "d": r3(t - e)}));
    }
    let w = c.words.iter().rev().find(|w| w.2 <= t + 1e-6).or(c.words.first())?;
    Some(json!({"k": "word", "item": w.0, "index": w.1, "d": r3(t - w.2)}))
}

/// The time an anchor gives on the cut now; None when its word is no longer in the cut.
fn place(c: &Cut, a: &Value) -> Option<f64> {
    let d = a["d"].as_f64().unwrap_or(0.0);
    match a["k"].as_str()? {
        "start" => Some(0.0),
        "end" => c.end.map(|e| (e + d).max(0.0)),
        "word" => {
            let (item, index) = (a["item"].as_u64()?, a["index"].as_u64()? as usize);
            c.words.iter().find(|w| w.0 == item && w.1 == index).map(|w| (w.2 + d).max(0.0))
        }
        _ => None,
    }
}

fn record(s: &Session, name: &str) -> Option<Value> {
    let seq = s.state.active_sequence?;
    s.project.item(seq)?.metadata.get(&format!("{META}{name}")).and_then(|t| serde_json::from_str(t).ok())
}

/// A `page` line placed before on this sequence with the same seconds: the same params with `at` / `for` moved onto
/// the words (or cut edges) they sat on, and the one line saying so (also when its words were cut).
pub(crate) fn typed(s: &Session, p: &Value) -> (Value, Option<String>) {
    let out = p.clone();
    if p.get("new").and_then(Value::as_bool) == Some(true) {
        return (out, None);
    }
    let Some(rec) = key(p).and_then(|k| record(s, &k)) else { return (out, None) };
    let (Some(at), Some(a)) = (p.get("at").and_then(Value::as_f64), rec.get("a").filter(|a| a.is_object())) else { return (out, None) };
    if rec["raw"]["at"] != p["at"] {
        return (out, None);
    }
    let c = cut_now(s);
    // the same cut as at the last placement: where that placed it (a page kept on its words stays there)
    let same = rec["sig"].as_str() == Some(cut_sig(&c).as_str());
    let new_at = if same { rec["at"].as_f64() } else { place(&c, a) };
    let Some(new_at) = new_at else {
        return (out, Some(format!("its words at {:.2} s were cut: placed at the seconds typed", rec["at"].as_f64().unwrap_or(at))));
    };
    let mut out = out;
    out["at"] = json!(r3(new_at));
    let typed_end = p.get("for").and_then(Value::as_f64).map(|f| at + f);
    let mut new_end = typed_end.map(|e| new_at + (e - at));
    if p.get("for").is_some_and(Value::is_number) && p.get("to").is_none() && rec["raw"]["for"] == p["for"] {
        let e = if same { rec["end"].as_f64() } else { rec.get("e").filter(|e| e.is_object()).and_then(|e| place(&c, e)) };
        if let Some(e) = e.filter(|e| *e > new_at + 0.04) {
            out["for"] = json!(r3(e - new_at));
            new_end = Some(e);
        }
    }
    // footage pieces of a layout page's slots typed in seconds (`{"media":@x,"at":0,"for":54.4}`): the same
    if p.get("slots").is_some() && rec["p"]["slots"] == p["slots"] {
        for (slot, list) in p["slots"].as_object().into_iter().flatten() {
            for (i, e) in list.as_array().into_iter().flatten().enumerate() {
                let Some(r) = rec["pieces"][slot].get(i).filter(|r| r.is_object()) else { continue };
                let span = if same { r["at"].as_f64().zip(r["end"].as_f64()) } else { place(&c, &r["a"]).zip(place(&c, &r["e"])) };
                let (Some((a, b)), Some(f)) = (span.filter(|(a, b)| b > a), e.get("for").and_then(Value::as_f64)) else { continue };
                if (a - (at + e["at"].as_f64().unwrap_or(0.0))).abs() > 0.02 || (b - a - f).abs() > 0.02 {
                    out["slots"][slot][i]["at"] = json!(r3((a - new_at).max(0.0)));
                    out["slots"][slot][i]["for"] = json!(r3(b - a));
                }
            }
        }
    }
    let moved = (new_at - at).abs() > 0.02 || matches!((new_end, typed_end), (Some(a), Some(b)) if (a - b).abs() > 0.02);
    let line = moved.then(|| match (new_end, typed_end) {
        (Some(e), Some(te)) => format!("kept on its words: {new_at:.2}-{e:.2} s (typed {at}-{}); new seconds in the line are placed as typed", r3(te)),
        _ => format!("kept on its words: from {new_at:.2} s (typed {at}); new seconds in the line are placed as typed"),
    });
    (out, line)
}

/// `times={...}` in the page's own seconds (from `start`): `"end"`/`"end+3"`, `"quote:words"`/`"quote:words:end"`,
/// or seconds as they are.
pub(crate) fn times(s: &Session, v: &Value, start: f64) -> Result<Value> {
    let o = v.as_object().ok_or_else(|| bad("page", "times={\"NAME\":\"end\"|\"end+3\"|\"quote:words\"|\"quote:words:end\"|seconds}"))?;
    let mut out = Map::new();
    for (k, t) in o {
        let x = match t {
            Value::Number(n) => n.as_f64().unwrap_or(0.0),
            Value::String(w) => {
                let abs = match end_form(s, w) {
                    Some(r) => r?,
                    None => {
                        let q = if w.starts_with("quote:") { w.clone() } else { format!("quote:{w}") };
                        crate::notes::resolve_quote(s, "page", &q).unwrap_or_else(|| Err(bad("page", format!("times.{k}: \"{w}\""))))?.seconds()
                    }
                };
                r3(abs - start)
            }
            _ => return Err(bad("page", format!("times.{k}: \"end\", \"end+3\", \"quote:words\" or seconds"))),
        };
        out.insert(k.clone(), json!(x));
    }
    Ok(Value::Object(out))
}

/// Keep what page `p` (as typed; `placed_p` as placed) was placed on: `start`..`end` on the timeline, its resolved `times`, and the
/// graphic items it made (from the placement's answer `r`), so a later re-cut can place it again.
pub(crate) fn remember(s: &mut Session, p: &Value, placed_p: &Value, start: f64, end: f64, times: Option<&Value>, r: &Value) {
    let (Some(name), Some(seq)) = (key(p), s.state.active_sequence) else { return };
    if p.get("new").and_then(Value::as_bool) == Some(true) {
        return;
    }
    let mut items: Vec<u64> = r["items"].as_array().map(|a| a.iter().filter_map(Value::as_u64).collect()).unwrap_or_default();
    // a layout page (page.place): its graphic bands
    if let (Some(gs), Some(q)) = (r["graphics"].as_array(), s.active_sequence()) {
        for g in gs.iter().filter_map(|g| g["clip"].as_u64()) {
            if let Some((_, c)) = q.find_item(assembly_project::ClipId(g)) {
                items.push(c.item.0);
            }
        }
    }
    let c = cut_now(s);
    let numeric_at = p.get("at").is_some_and(Value::is_number);
    // (and a layout's footage pieces typed in seconds: page seconds, from the page's start)
    let mut pieces = Map::new();
    for (slot, list) in placed_p["slots"].as_object().into_iter().flatten() {
        let rows: Vec<Value> = list
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| match (numeric_at, e.get("at").map_or(Some(0.0), Value::as_f64), e.get("for").and_then(Value::as_f64)) {
                (true, Some(a), Some(f)) => {
                    let (a, b) = (start + a, start + a + f);
                    json!({"at": r3(a), "end": r3(b), "a": anchor(&c, a), "e": anchor(&c, b)})
                }
                _ => Value::Null,
            })
            .collect();
        pieces.insert(slot.clone(), Value::Array(rows));
    }
    let rec = json!({
        "p": p,
        "raw": {"at": p.get("at"), "for": p.get("for"), "to": p.get("to")},
        "at": r3(start),
        "end": r3(end),
        "a": if numeric_at { anchor(&c, start) } else { None },
        "e": if numeric_at && p.get("for").is_some_and(Value::is_number) && p.get("to").is_none() { anchor(&c, end) } else { None },
        "times": times,
        "pieces": pieces,
        "items": items,
        "n": placed(s, &items).map_or(0, |x| x.2),
        "sig": cut_sig(&c),
    });
    let _ = s.edit("Page times", |pr, _| {
        if let Some(it) = pr.item_mut(seq) {
            it.metadata.insert(format!("{META}{name}"), rec.to_string());
        }
        Ok(())
    });
}

/// Where the page's graphics are on the open sequence now: first start, last end, how many clips; None when gone.
fn placed(s: &Session, items: &[u64]) -> Option<(f64, f64, usize)> {
    let q = s.active_sequence()?;
    let clips: Vec<_> = q.video_tracks.iter().flat_map(|t| &t.items).filter(|c| c.enabled && items.contains(&c.item.0)).collect();
    let a = clips.iter().map(|c| c.start.seconds()).reduce(f64::min)?;
    let b = clips.iter().map(|c| c.end().seconds()).reduce(f64::max)?;
    Some((a, b, clips.len()))
}

/// After a change (`edges.guard`): every page of the open sequence whose cut changed since it was placed and whose
/// words (or times) now sit elsewhere is placed again with its own line, so it covers the same words; one line
/// names them, nothing when none moved.
pub(crate) fn follow(s: &mut Session) -> Option<String> {
    let seq = s.state.active_sequence?;
    let recs: Vec<(String, Value)> =
        s.project.item(seq)?.metadata.iter().filter_map(|(k, v)| Some((k.strip_prefix(META)?.to_string(), serde_json::from_str::<Value>(v).ok()?))).collect();
    let mut moved = Vec::new();
    let mut failed = Vec::new();
    for (name, rec) in recs {
        let c = cut_now(s);
        if rec["sig"].as_str() == Some(cut_sig(&c).as_str()) {
            continue;
        }
        let items: Vec<u64> = rec["items"].as_array().map(|a| a.iter().filter_map(Value::as_u64).collect()).unwrap_or_default();
        let Some((now_a, now_b, n)) = placed(s, &items) else { continue };
        let p = rec["p"].clone();
        // where its line would place it on the cut now
        let (want, _) = typed(s, &p);
        let at = match want.get("at") {
            Some(Value::Number(x)) => x.as_f64().unwrap_or(0.0),
            Some(Value::String(t)) => match end_form(s, t) {
                Some(r) => r.unwrap_or(now_a),
                None => crate::verbs::quote_seconds(s, t).unwrap_or(now_a),
            },
            _ => continue,
        };
        let end = match (want.get("for"), want.get("to")) {
            (Some(Value::Number(f)), None) => at + f.as_f64().unwrap_or(0.0),
            (_, Some(Value::String(t))) | (Some(Value::String(t)), None) => match end_form(s, t) {
                Some(r) => r.unwrap_or(now_b),
                None => {
                    let q = if t.starts_with("quote:") { t.clone() } else { format!("quote:{t}") };
                    crate::notes::resolve_quote(s, "page", &q).and_then(|r| r.ok()).map_or(now_b, |x| x.seconds())
                }
            },
            _ => c.end.unwrap_or(now_b),
        };
        let new_times = rec.get("times").filter(|t| t.is_object()).and_then(|_| p.get("times")).and_then(|t| times(s, t, at).ok());
        let same = (at - now_a).abs() <= SAME
            && (end - now_b).abs() <= SAME
            && n as u64 == rec["n"].as_u64().unwrap_or(0)
            && new_times.as_ref() == rec.get("times").filter(|t| t.is_object());
        if same {
            continue;
        }
        match crate::verbs::place_page_line(s, &p) {
            Ok(_) => moved.push(name),
            Err(e) => failed.push(format!("page `{name}` did not follow the cut ({e}): run its line again")),
        }
    }
    let mut out = Vec::new();
    if !moved.is_empty() {
        out.push(format!("pages moved with their words: {}", moved.join(", ")));
    }
    out.extend(failed);
    (!out.is_empty()).then(|| out.join("; "))
}

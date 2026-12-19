//! `edit.plan` ("Plan the edit", director ★): a timecoded edit plan for a short, written by the AI only when Decide is
//! pressed (`words-decide.js`, the same flow as `chapters.find`), saved verbatim as `path` with `decided_for` (the
//! transcript fingerprint). The runtime never calls AI: it reads the file, checks it against the short's words and
//! lists every failure as reasons for "Decide again" (never repairs).
//!
//! AI file (version 1), rows in spoken order:
//! ```json
//! {"version":1,"rows":[
//!   {"quote":"in 1976 Venezuela","shows":"image","until":"nationalized oil",
//!    "asset":{"need":"1976 photo of the PDVSA founding ceremony in Caracas","search":"PDVSA 1976 nationalization","kind":"photo"},
//!    "motion":"slow_zoom_in","caption":"OIL NATIONALIZED","transition":"cut","note":"new idea: an event"},
//!   {"quote":"and that is why","shows":"speaker","motion":"none","transition":"cut"}]}
//! ```
//! `shows`: speaker | image | portrait | figure | cutout. `asset` (every row but speaker): `name` (an asset already in
//! the `assets` list, optional), `need` (a specific, concrete description), `search` (suggested search terms), `kind`:
//! photo | portrait | map | document | chart. `motion`: slow_zoom_in | slow_zoom_out | pan_left | pan_right |
//! push_to_detail | none. `transition`: cut | zoom_blur. `occurrence` optional when the quote is spoken twice.
//!
//! Checked: every quote is spoken after the previous row's (a row starts where its quote starts, ends at its `until`
//! words or the next row), the first row starts within [`COVER_SECONDS`] of the first words, image / portrait /
//! cutout rows last [`IMAGE_SECONDS`], a figure 2 s to [`FIGURE_MAX_SECONDS`], at most `max_figures` figures, at least
//! `images_per_minute` picture rows per minute, a named asset is in the list. Soft (a warning, not a rejection): a
//! person named in the words (two capitalised words mid-sentence) with no portrait row.
//!
//! Output `plan` (`edit-plan`), and the missing-assets list written next to the decided file
//! (`<decision>.missing-assets.json`, rewritten on rerun) for an asset gatherer:
//! ```json
//! {"version":1,"binding":{"sequence":7},"path":"/abs/edit-plan-..json","sha256":"..","fingerprint":"..",
//!  "rows":[{"id":"r1","start_seconds":0.43,"end_seconds":3.1,"timecode":"00:00:00:13","quote":"in 1976 Venezuela",
//!           "when":{"quote":"in 1976 Venezuela","occurrence":1},"shows":"image","asset":{..},"motion":"slow_zoom_in",
//!           "caption":"OIL NATIONALIZED","transition":"cut","note":".."}],
//!  "table":[{"time":"0:00","quote":"..","shows":"image","asset":"1976 photo of ..","motion":"slow_zoom_in","transition":"cut"}],
//!  "missing_assets":[{"name":"r1","row":"r1","time":"0:00","start_seconds":0.43,"end_seconds":3.1,"need":"..","search":"..","kind":"photo"}],
//!  "missing_assets_file":"/abs/edit-plan-..missing-assets.json","warnings":[".."],"summary":".."}
//! ```
//! Downstream: `media.place` with `from_plan` reads this plan (its `plan` input) and the `media.import` result (its
//! `media` input). A row's picture is the imported item named by the row id (`r3`, the name the missing-assets list
//! gives) or by its asset `name` ([`place_settings`]). `rows[].when` / `end_seconds` also fill `subject.cutout`
//! (cutout rows) and `graphic.create` (the figure row) by hand or by a planner.
use super::moment_ref::{self, Edge, MomentRef, Tolerances};
use super::words::{clock, decision, rejected, words_of};
use crate::Session;
use assembly_edit::transcript::SeqWord;
use assembly_time::{Tick, TimeRange};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;

type Fail = (&'static str, String);
pub const SHOWS: &[&str] = &["speaker", "image", "portrait", "figure", "cutout"];
pub const KINDS: &[&str] = &["photo", "portrait", "map", "document", "chart"];
pub const MOTIONS: &[&str] = &["slow_zoom_in", "slow_zoom_out", "pan_left", "pan_right", "push_to_detail", "none"];
pub const TRANSITIONS: &[&str] = &["cut", "zoom_blur"];
/// How long an image, portrait or cutout row lasts (seconds).
pub const IMAGE_SECONDS: (f64, f64) = (2.0, 4.0);
pub const FIGURE_MAX_SECONDS: f64 = 12.0;
/// The first row starts this close to the first spoken word.
pub const COVER_SECONDS: f64 = 2.0;
pub const IMAGES_PER_MINUTE: f64 = 15.0;
const MAX_ROWS: usize = 200;
const MAX_ASSETS: usize = 2000;
const MAX_MANIFEST_BYTES: u64 = 1 << 20;
/// Duration checks allow half a frame-ish of rounding.
const SLACK: f64 = 0.05;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanFile {
    version: u32,
    rows: Vec<Row>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    quote: String,
    #[serde(default)]
    occurrence: Option<u32>,
    #[serde(default)]
    until: Option<String>,
    shows: String,
    #[serde(default)]
    asset: Option<Asset>,
    motion: String,
    #[serde(default)]
    caption: Option<String>,
    transition: String,
    #[serde(default)]
    note: Option<String>,
}
#[derive(Deserialize, serde::Serialize, Clone)]
#[serde(deny_unknown_fields)]
struct Asset {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    need: String,
    search: String,
    kind: String,
}

/// The `assets` setting's list (a JSON file: `[{"name","description"?,"path"?}]` or `{"assets":[..]}`, the
/// `media.import` manifest shape), as `{name, description}`. A missing setting is an empty list.
pub fn assets(s: &Session, settings: &Value) -> Result<Vec<Value>, Fail> {
    let Some(path) = settings["assets"].as_str().filter(|p| !p.trim().is_empty()) else { return Ok(vec![]) };
    let real = crate::media_import::resolve(path, &crate::media_import::approved_roots(s)).map_err(|e| ("invalid_input", format!("Asset list: {e}")))?;
    if std::fs::metadata(&real).map_err(|e| ("invalid_input", format!("{path}: {e}")))?.len() > MAX_MANIFEST_BYTES {
        return Err(("limit", format!("{path}: the asset list is larger than 1 MiB")));
    }
    let text = std::fs::read_to_string(&real).map_err(|e| ("invalid_input", format!("{path}: {e}")))?;
    let value: Value = serde_json::from_str(&text).map_err(|e| ("invalid_input", format!("{path}: not valid JSON: {e}")))?;
    let list = value.as_array().or_else(|| value["assets"].as_array()).ok_or(("invalid_input", format!("{path}: expected a list or {{\"assets\": [...]}}")))?;
    let stem = |p: &str| std::path::Path::new(p).file_stem().map(|n| n.to_string_lossy().into_owned());
    Ok(list
        .iter()
        .take(MAX_ASSETS)
        .filter_map(|e| {
            let name = e["name"].as_str().map(str::to_owned).or_else(|| e["path"].as_str().and_then(stem)).or_else(|| e.as_str().and_then(stem))?;
            Some(json!({"name":name,"description":e["description"].as_str().unwrap_or("")}))
        })
        .collect())
}

/// The plan's limits, for the Decide prompt (`words_context`).
pub fn rules(settings: &Value) -> Value {
    json!({"image_seconds":[IMAGE_SECONDS.0, IMAGE_SECONDS.1],"figure_max_seconds":FIGURE_MAX_SECONDS,"cover_seconds":COVER_SECONDS,
        "images_per_minute":images_per_minute(settings),"max_figures":max_figures(settings)})
}
fn images_per_minute(settings: &Value) -> f64 {
    settings["images_per_minute"].as_f64().filter(|n| n.is_finite() && *n >= 0.0).unwrap_or(IMAGES_PER_MINUTE)
}
fn max_figures(settings: &Value) -> u64 {
    settings["max_figures"].as_u64().unwrap_or(1)
}

/// Which occurrence of its own words (counting from 1 in the whole sequence) the match starting at word `first` is.
fn occurrence(words: &[SeqWord], all: TimeRange, quote: &str, first: u64, rate: assembly_time::FrameRate) -> Option<u32> {
    let r = |k| MomentRef { quote: quote.into(), occurrence: k, near_seconds: None, edge: None };
    let found = |res: Result<moment_ref::Resolved, Value>| match res {
        Ok(p) => p.report,
        Err(report) => report,
    };
    let n = found(moment_ref::resolve(words, all, &r(None), Edge::Start, rate, Tolerances::default()))["matches"].as_u64()?.min(10000) as u32;
    (1..=n).find(|&k| {
        moment_ref::resolve(words, all, &r(Some(k)), Edge::Start, rate, Tolerances::default()).is_ok_and(|p| p.report["words"][0].as_u64() == Some(first))
    })
}

/// People named in the words: two or more capitalised words in a row, not counting a sentence's first word.
/// ponytail: capitalisation heuristic (places and institutions count too); a named-entity pass is the upgrade.
fn named(words: &[SeqWord]) -> Vec<(String, f64)> {
    let cap = |w: &SeqWord| {
        let t = w.text.trim_matches(|c: char| !c.is_alphanumeric());
        t.len() > 1 && t.chars().next().is_some_and(char::is_uppercase)
    };
    let mut out: Vec<(String, f64)> = vec![];
    let mut run: Vec<&SeqWord> = vec![];
    let mut flush = |run: &mut Vec<&SeqWord>| {
        if run.len() >= 2 {
            let name = run.iter().map(|w| w.text.trim_matches(|c: char| !c.is_alphanumeric())).collect::<Vec<_>>().join(" ");
            if !out.iter().any(|(n, _)| *n == name) {
                out.push((name, run[0].start.seconds()));
            }
        }
        run.clear();
    };
    for (i, w) in words.iter().enumerate() {
        let sentence_start = i == 0 || words.get(i.wrapping_sub(1)).is_some_and(|p| p.text.ends_with(['.', '?', '!']));
        if cap(w) && !sentence_start {
            run.push(w);
        } else {
            flush(&mut run);
        }
        if w.text.ends_with(['.', '?', '!', ',']) {
            flush(&mut run);
        }
    }
    flush(&mut run);
    out
}

/// The `edit.plan` adapter: the checked plan (output `plan`), with the missing-assets list written next to the file.
pub fn plan(s: &Session, binding: &Value, settings: &Value) -> Result<Value, Fail> {
    let (words, duration) = words_of(s, binding)?;
    let (file, path, sha256) = decision::<PlanFile>(s, &words, settings)?;
    if file.version != 1 {
        return Err(("decision", format!("Unsupported edit plan version {}", file.version)));
    }
    let manifest = assets(s, settings)?;
    let known = |name: &str| manifest.iter().any(|a| a["name"] == name);
    let rate = s.sequence_rate();
    let all = TimeRange::from_bounds(Tick::ZERO, duration);
    let mut problems = vec![];
    if file.rows.is_empty() || file.rows.len() > MAX_ROWS {
        problems.push(format!("- {} rows; write 1 to {MAX_ROWS}", file.rows.len()));
    }
    // (row, start, first word index, until)
    let mut found: Vec<(usize, Tick, usize, Option<Tick>, String)> = vec![];
    let mut after = Tick::ZERO;
    for (i, row) in file.rows.iter().enumerate().take(MAX_ROWS) {
        let n = i + 1;
        for (field, value, allowed) in [("shows", &row.shows, SHOWS), ("motion", &row.motion, MOTIONS), ("transition", &row.transition, TRANSITIONS)] {
            if !allowed.contains(&value.as_str()) {
                problems.push(format!("- row {n}: {field} \"{value}\" is not one of {}", allowed.join(", ")));
            }
        }
        match (&row.asset, row.shows.as_str()) {
            (None, "speaker") => {}
            (None, _) => problems.push(format!("- row {n}: a {} row needs an asset (need, search, kind)", row.shows)),
            (Some(a), _) => {
                if a.need.split_whitespace().count() < 3 {
                    problems.push(format!("- row {n}: the asset need \"{}\" is too vague; describe the exact picture (who, what, where, when)", a.need));
                }
                if a.search.trim().is_empty() {
                    problems.push(format!("- row {n}: give search terms for the asset"));
                }
                if !KINDS.contains(&a.kind.as_str()) {
                    problems.push(format!("- row {n}: asset kind \"{}\" is not one of {}", a.kind, KINDS.join(", ")));
                }
                if let Some(name) = a.name.as_deref().filter(|name| !known(name)) {
                    problems.push(format!("- row {n}: \"{name}\" is not in the asset list; leave name out to ask for it"));
                }
            }
        }
        // Each quote is looked for after the previous row's words (or, with an occurrence, anywhere).
        let scope = if row.occurrence.is_some() { all } else { TimeRange::from_bounds(after, duration) };
        let r = MomentRef { quote: row.quote.clone(), occurrence: row.occurrence, near_seconds: None, edge: None };
        let point = match moment_ref::resolve(&words, scope, &r, Edge::Start, rate, Tolerances::default()) {
            Ok(point) => point,
            Err(report) => {
                problems.push(format!("- row {n}: {} (after the previous row)", moment_ref::describe_failure(&report)));
                continue;
            }
        };
        let first = point.report["words"][0].as_u64().unwrap_or(0) as usize;
        if let Some((_, prev, ..)) = found.last()
            && point.at <= *prev
        {
            problems.push(format!("- row {n}: \"{}\" is not after the previous row; list rows in spoken order", row.quote));
        }
        let until = match &row.until {
            Some(q) => {
                let first_start = words.get(first).map_or(point.at, |w| w.start);
                let r = MomentRef { quote: q.clone(), occurrence: None, near_seconds: None, edge: None };
                match moment_ref::resolve(&words, TimeRange::from_bounds(first_start, duration), &r, Edge::End, rate, Tolerances::default()) {
                    Ok(end) => Some(end.at),
                    Err(report) => {
                        problems.push(format!("- row {n} until: {}", moment_ref::describe_failure(&report)));
                        None
                    }
                }
            }
            None => None,
        };
        after = words.get(first).map_or(point.at, |w| w.start + Tick(1));
        let matched = point.report["matched"].as_str().unwrap_or(&row.quote).to_owned();
        found.push((i, point.at, first, until, matched));
    }
    if let Some((_, first, ..)) = found.first()
        && first.seconds() - words.first().map_or(0.0, |w| w.start.seconds()) > COVER_SECONDS
    {
        problems.push(format!("- the first row starts {:.1} s in; start at the first words (within {COVER_SECONDS:.0} s)", first.seconds()));
    }
    let mut rows = vec![];
    let (mut pictures, mut figures) = (0usize, 0u64);
    for (k, (i, start, first, until, matched)) in found.iter().enumerate() {
        let Some(row) = file.rows.get(*i) else { continue };
        let next = found.get(k + 1).map_or(duration, |f| f.1);
        let end = until.unwrap_or(next);
        let len = end.seconds() - start.seconds();
        let n = i + 1;
        if end <= *start {
            problems.push(format!("- row {n}: its until words end before it starts"));
        }
        let (lo, hi) = match row.shows.as_str() {
            "speaker" => (0.0, f64::INFINITY),
            "figure" => (IMAGE_SECONDS.0, FIGURE_MAX_SECONDS),
            _ => IMAGE_SECONDS,
        };
        if row.shows != "speaker" {
            pictures += 1;
            if len < lo - SLACK || len > hi + SLACK {
                // Too long: name the last words inside the limit, so the fix is concrete (an until, or the next row
                // starting there, often a second picture for the rest of a long phrase).
                let limit = start.seconds() + hi;
                let inside: Vec<&str> =
                    words.get(*first..).unwrap_or(&[]).iter().take_while(|w| w.end.seconds() <= limit + SLACK).map(|w| w.text.as_str()).collect();
                let hint = match inside.len() {
                    0 => "set until, or start the next row sooner".to_owned(),
                    k => format!(
                        "end it by \"{}\" (until \"{}\") and give the rest of the phrase its own row, or start the next row by then",
                        inside[k - 1],
                        inside[k.saturating_sub(3)..].join(" ")
                    ),
                };
                let hint = if len > hi + SLACK { hint } else { "set until later, or start the next row later".to_owned() };
                problems.push(format!("- row {n} ({}) lasts {len:.1} s; hold it {lo:.0} to {hi:.0} s ({hint})", row.shows));
            }
        }
        figures += u64::from(row.shows == "figure");
        let id = format!("r{n}");
        let when = json!({"quote":matched,"occurrence":occurrence(&words, all, matched, *first as u64, rate)});
        let mut v = json!({"id":id,"start_seconds":start.seconds(),"end_seconds":end.seconds(),"time":clock(start.seconds()),
            "quote":matched,"when":when,"shows":row.shows,"asset":row.asset,"motion":row.motion,"transition":row.transition});
        for (key, value) in [("caption", &row.caption), ("note", &row.note)] {
            if let Some(text) = value {
                v[key] = json!(text);
            }
        }
        rows.push(v);
    }
    if figures > max_figures(settings) {
        problems.push(format!("- {figures} figure rows; use at most {}", max_figures(settings)));
    }
    let span = found.first().map_or(0.0, |f| duration.seconds() - f.1.seconds()).max(0.0);
    let need = (images_per_minute(settings) * span / 60.0).floor() as usize;
    if pictures < need {
        problems.push(format!(
            "- {pictures} picture rows over {span:.0} s; show at least {need} ({} per minute): a new specific image whenever a new idea comes up",
            images_per_minute(settings)
        ));
    }
    if !problems.is_empty() {
        return Err(rejected("edit plan rows", problems));
    }
    // Soft check: a person named with no portrait row about them.
    let portraits: Vec<String> = file
        .rows
        .iter()
        .filter(|r| r.shows == "portrait" || r.asset.as_ref().is_some_and(|a| a.kind == "portrait"))
        .filter_map(|r| r.asset.as_ref().map(|a| format!("{} {} {}", a.name.as_deref().unwrap_or(""), a.need, a.search).to_lowercase()))
        .collect();
    let warnings: Vec<String> = named(&words)
        .into_iter()
        .filter(|(name, _)| {
            let last = name.rsplit(' ').next().unwrap_or(name).to_lowercase();
            !portraits.iter().any(|p| p.contains(&last))
        })
        .take(20)
        .map(|(name, at)| format!("\"{name}\" is named at {} and no portrait row shows them; add one if a portrait of this person exists", clock(at)))
        .collect();
    let missing: Vec<Value> = rows
        .iter()
        .filter(|r| r["shows"] != "speaker" && r["shows"] != "figure" && r["asset"]["name"].is_null())
        .map(|r| {
            json!({"name":r["id"],"row":r["id"],"time":r["time"],"start_seconds":r["start_seconds"],"end_seconds":r["end_seconds"],
                "need":r["asset"]["need"],"search":r["asset"]["search"],"kind":r["asset"]["kind"]})
        })
        .collect();
    let list = PathBuf::from(format!("{}.missing-assets.json", path.with_extension("").display()));
    let body = json!({"version":1,"plan":path,"plan_sha256":sha256,"assets":missing});
    std::fs::write(&list, serde_json::to_vec_pretty(&body).unwrap_or_default()).map_err(|e| ("plan_io", format!("{}: {e}", list.display())))?;
    let table: Vec<Value> = rows
        .iter()
        .map(|r| {
            let asset = if r["shows"] == "speaker" { "Speaker".into() } else { r["asset"]["need"].clone() };
            json!({"time":r["time"],"quote":r["quote"],"shows":r["shows"],"asset":asset,"motion":r["motion"],"transition":r["transition"]})
        })
        .collect();
    let per_minute = if span > 0.0 { pictures as f64 * 60.0 / span } else { 0.0 };
    let summary = format!("Edit plan: {} rows, {pictures} pictures ({per_minute:.0} per minute), {} assets to gather.", rows.len(), missing.len());
    Ok(json!({"version":1,"binding":binding,"path":path,"sha256":sha256,"fingerprint":settings["decided_for"],"duration_seconds":duration.seconds(),
        "rows":rows,"table":table,"missing_assets":missing,"missing_assets_file":list,"warnings":warnings,"summary":summary}))
}

/// `media.place` with `from_plan`: one item per image or portrait row of the connected plan, at its quote for its
/// length, with its motion (push_to_detail plays as slow_zoom_in) and fit: a portrait row (or portrait asset) plays as
/// motion `portrait` (framed, pushing toward the face), a document whose shape is not the sequence's is framed, else fill. The picture is the imported item named by the row id, else by its asset
/// name. Rows whose picture is not imported yet are refused together, by name, never skipped.
pub fn place_settings(s: &Session, plan: &Value, imported: Option<&Value>, settings: &Value) -> Result<Value, String> {
    let rows = plan["rows"].as_array().ok_or("Connect a decided Plan the edit step to the plan input")?;
    let q = s.active_sequence().ok_or("Open a sequence")?;
    let frame = q.settings.width as f64 / (q.settings.height.max(1) as f64);
    let mut items = vec![];
    let mut missing = vec![];
    for r in rows.iter().filter(|r| r["shows"] == "image" || r["shows"] == "portrait") {
        let id = r["id"].as_str().unwrap_or("");
        let item = [Some(id), r["asset"]["name"].as_str()].into_iter().flatten().find_map(|n| imported.and_then(|m| m["items"][n].as_u64()).map(|i| (n, i)));
        let Some((name, item)) = item else {
            missing.push(format!("{id} at {} ({})", r["time"].as_str().unwrap_or(""), r["asset"]["need"].as_str().unwrap_or("")));
            continue;
        };
        let shaped = assembly_render::source_size(&s.project, assembly_project::ItemId(item))
            .is_some_and(|(w, h)| ((w as f64 / h.max(1) as f64) / frame - 1.0).abs() > 0.05);
        let portrait = r["shows"] == "portrait" || r["asset"]["kind"] == "portrait";
        let framed = portrait || (r["asset"]["kind"] == "document" && shaped);
        // ponytail: the plan carries no face box or person name, so a portrait pushes toward the default face point
        // with no name label; pass them through here once the plan rows gain them.
        let motion = if portrait {
            json!("portrait")
        } else if r["motion"] == "push_to_detail" {
            json!("slow_zoom_in")
        } else {
            r["motion"].clone()
        };
        let seconds = r["end_seconds"].as_f64().unwrap_or(0.0) - r["start_seconds"].as_f64().unwrap_or(0.0);
        items.push(json!({"name":name,"when":r["when"],"duration":seconds,"fit":if framed { "framed" } else { "fill" },"motion":motion}));
    }
    if !missing.is_empty() {
        return Err(format!(
            "{} plan rows have no imported picture yet; gather them (import each under its row id) and run again: {}",
            missing.len(),
            missing.join("; ")
        ));
    }
    let mut out = settings.clone();
    out["items"] = json!(items);
    Ok(out)
}

//! Shared parameter checks run by [`crate::Session::execute`] before any command, driven by the
//! command's `params` doc (`{"clip":id,"amount":0..100?,"linked":bool?}`):
//! - params that are not a JSON object (or null) are refused;
//! - a value whose JSON type matches none of the documented alternatives, a number outside a
//!   documented `lo..hi` range and a key the doc does not mention come back as warnings naming the
//!   param, what the doc says and what was sent (with "did you mean" for keys). They are not errors:
//!   the docs are loose in places (an `id` may be a string, `range` may be an object) and existing
//!   callers rely on that. On success the warnings are the result's `paramWarnings`; on failure they
//!   are appended to the error, where they usually name the cause.
//!
//! A key whose doc type is not understood (free text, `any`, `ExportSettings`) is not checked.

use serde_json::Value;

/// Largest `seconds` a param may name (either sign): 11.5 days, past any timeline.
const MAX_SECONDS: f64 = 1_000_000.0;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Number,
    Int,
    UInt,
    Bool,
    Str,
    Array,
    Object,
    Null,
}

impl Kind {
    fn accepts(self, v: &Value) -> bool {
        match self {
            Kind::Number => v.is_number(),
            Kind::Int => v.is_i64() || v.is_u64(),
            Kind::UInt => v.is_u64(),
            Kind::Bool => v.is_boolean(),
            Kind::Str => v.is_string(),
            Kind::Array => v.is_array(),
            Kind::Object => v.is_object(),
            Kind::Null => v.is_null(),
        }
    }
    fn describe(self) -> &'static str {
        match self {
            Kind::Number => "a number",
            Kind::Int => "a whole number",
            Kind::UInt => "a whole number >= 0",
            Kind::Bool => "true or false",
            Kind::Str => "a string",
            Kind::Array => "an array",
            Kind::Object => "an object",
            Kind::Null => "null",
        }
    }
}

/// One documented key: its type alternatives (`None` = not understood, unchecked), an optional
/// numeric range and the doc text of its type.
struct KeyDoc {
    name: String,
    kinds: Option<Vec<Kind>>,
    range: Option<(f64, f64)>,
    ty: String,
}

fn classify(alt: &str) -> Option<(Vec<Kind>, Option<(f64, f64)>)> {
    let a = alt.trim().trim_end_matches('?');
    let a = a.split('=').next().unwrap_or("").trim().trim_end_matches('?');
    if let Some(lit) = a.strip_prefix('"') {
        // a literal enum; one of numbers ("16|24") also takes the number
        let numeric = lit.trim_end_matches('"').split('|').all(|x| x.parse::<f64>().is_ok());
        return Some((if numeric { vec![Kind::Str, Kind::Number] } else { vec![Kind::Str] }, None));
    }
    if a.starts_with('[') {
        return Some((vec![Kind::Array], None));
    }
    if a.starts_with('{') {
        return Some((vec![Kind::Object], None));
    }
    if let Some((lo, hi)) = a.split_once("..")
        && let (Ok(lo), Ok(hi)) = (lo.trim().parse::<f64>(), hi.trim().parse::<f64>())
    {
        return Some((vec![Kind::Number], Some((lo, hi))));
    }
    let k = match a {
        // `id` is a number for clips and items, a string for commands, effects and presets
        "id" | "index" | "binId" | "itemId" => vec![Kind::UInt, Kind::Str],
        "u32" | "u64" | "usize" => vec![Kind::UInt],
        "i64" | "int" | "frames" | "ticks" | "tick" => vec![Kind::Int],
        "n" | "num" | "number" | "f64" | "f32" | "f" | "px" | "seconds" | "s" => vec![Kind::Number],
        "bool" | "true" | "false" => vec![Kind::Bool],
        "str" | "string" | "word" | "path" | "label" | "name" | "timecode" | "text" => vec![Kind::Str],
        "null" => vec![Kind::Null],
        _ => return None,
    };
    Some((k, None))
}

/// Split `s` at top-level `sep` bytes (outside quotes, brackets and parentheses).
fn split_top(s: &str, stop: impl Fn(&str, usize) -> bool) -> usize {
    let b = s.as_bytes();
    let (mut depth, mut quote) = (0i32, false);
    for i in 0..b.len() {
        match b[i] {
            b'"' => quote = !quote,
            _ if quote => {}
            b'[' | b'{' | b'(' => depth += 1,
            b']' | b'}' | b')' => {
                if depth == 0 {
                    return i;
                }
                depth -= 1;
            }
            _ if depth == 0 && stop(s, i) => return i,
            _ => {}
        }
    }
    b.len()
}

/// `"key":` or `key:` at byte `i` of `s` (a key starts here). Returns (name, index after the colon).
fn key_at(s: &str, i: usize) -> Option<(&str, usize)> {
    let b = s.as_bytes();
    let q = b.get(i) == Some(&b'"');
    let start = i + q as usize;
    let mut j = start;
    while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
        j += 1;
    }
    if j == start || !(b[start].is_ascii_alphabetic() || b[start] == b'_') {
        return None;
    }
    let name = &s[start..j];
    if q {
        if b.get(j) != Some(&b'"') {
            return None;
        }
        j += 1;
    }
    (b.get(j) == Some(&b':')).then_some((name, j + 1))
}

/// The top-level keys of a params doc. Empty when the doc lists none.
fn parse(doc: &str) -> Vec<KeyDoc> {
    let Some(open) = doc.find('{') else { return Vec::new() };
    let body = &doc[open + 1..];
    let mut out: Vec<KeyDoc> = Vec::new();
    let mut i = 0;
    while i < body.len() {
        let rest = &body[i..];
        let skip = rest.len() - rest.trim_start_matches([' ', ',', '|', '\n']).len();
        i += skip;
        let Some((name, after)) = key_at(body, i) else {
            // not a key: move to the next top-level separator
            let n = split_top(&body[i..], |s, k| matches!(s.as_bytes()[k], b',' | b'|'));
            if n == 0 {
                if body[i..].starts_with('}') {
                    break;
                }
                i += 1;
            } else {
                i += n;
            }
            continue;
        };
        // the type runs to the next top-level `,`, `}` or `|` that starts another key, or ` (`
        let tail = &body[after..];
        let end = split_top(tail, |s, k| {
            let b = s.as_bytes();
            b[k] == b','
                || (b[k] == b'|' && key_at(s, k + 1 + (s.len() - k - 1 - s[k + 1..].trim_start().len())).is_some())
                || (b[k] == b' ' && b.get(k + 1) == Some(&b'('))
        });
        let ty = tail[..end].trim().to_string();
        let mut kinds = Some(Vec::new());
        let mut range = None;
        let alts_end = split_top(&ty, |s, k| s.as_bytes()[k] == b' ');
        let mut alts = &ty[..alts_end];
        loop {
            let n = split_top(alts, |s, k| s.as_bytes()[k] == b'|');
            match classify(&alts[..n]) {
                Some((k, r)) => {
                    if let Some(v) = kinds.as_mut() {
                        v.extend(k);
                    }
                    range = range.or(r);
                }
                None => kinds = None,
            }
            if n >= alts.len() {
                break;
            }
            alts = &alts[n + 1..];
        }
        if !out.iter().any(|k| k.name == name) {
            out.push(KeyDoc { name: name.to_string(), kinds, range, ty });
        }
        i = after + end;
        // skip a trailing `(comment)` at the top level; a `| type` after it is another type of the same key
        // (`"removePauses":true (...) | seconds (...)?`), unless it starts the next key
        if body[i..].starts_with(" (") {
            let n = split_top(&body[i + 1..], |s, k| s.as_bytes()[k] == b',');
            let seg = &body[i + 1..i + 1 + n];
            let mut rest = seg.get(2 + split_top(&seg[1..], |_, _| false)..).unwrap_or("").trim_start();
            while let Some(alt) = rest.strip_prefix('|').map(str::trim_start).filter(|a| key_at(a, 0).is_none()) {
                let m = split_top(alt, |s, k| matches!(s.as_bytes()[k], b' ' | b'|'));
                if let Some(k) = out.iter_mut().find(|k| k.name == name) {
                    match (classify(&alt[..m]), k.kinds.as_mut()) {
                        (Some((more, r)), Some(v)) => {
                            v.extend(more);
                            k.range = k.range.or(r);
                        }
                        (None, _) => k.kinds = None,
                        _ => {}
                    }
                }
                rest = alt[m..].trim_start();
                if rest.starts_with('(') {
                    rest = rest.get(2 + split_top(&rest[1..], |_, _| false)..).unwrap_or("").trim_start();
                }
            }
            i += 1 + n;
        }
        if body[i..].starts_with('}') {
            break;
        }
    }
    out
}

/// Whether a params doc lists `key` at the top level.
pub(crate) fn documents(doc: &str, key: &str) -> bool {
    parse(doc).iter().any(|k| k.name == key)
}

fn short(v: &Value) -> String {
    match v {
        Value::String(s) => format!("string {}", Value::String(s.chars().take(40).collect())),
        Value::Array(_) => "an array".into(),
        Value::Object(_) => "an object".into(),
        other => other.to_string(),
    }
}

/// Edit distance (for "did you mean").
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.to_lowercase().chars().collect();
    let b: Vec<char> = b.to_lowercase().chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push((prev[j] + usize::from(ca != cb)).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// The documented name closest to `word` (case-insensitive edit distance at most a third of its
/// length, at least 2), for "did you mean".
pub(crate) fn closest<'a>(word: &str, names: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let limit = (word.chars().count() / 3).max(2);
    names.into_iter().map(|n| (distance(word, n), n)).filter(|(d, _)| *d <= limit).min_by_key(|(d, _)| *d).map(|(_, n)| n)
}

/// Time params take any of `time` (ticks), `seconds`, `frame`, `timecode`, with an optional
/// prefix (`inSeconds` for `inTime`), whether or not the doc names every form.
fn time_alias(key: &str, doc: &str) -> bool {
    for suffix in ["Seconds", "Frame", "Timecode", "Time", "seconds", "frame", "timecode", "time"] {
        if let Some(stem) = key.strip_suffix(suffix) {
            return stem.is_empty() || doc.contains(stem);
        }
    }
    false
}

/// Check `params` against command `cmd`'s doc. `Err` = params that are not an object (a message for
/// [`crate::EngineError::BadParams`]); `Ok` = warnings: unknown keys, and values whose type or
/// range differs from the doc. Those are warnings, not errors: the docs are written for people and
/// agents, and some commands accept more than they say (`id` strings, an object `range`).
pub(crate) fn check(doc: &str, params: &Value) -> Result<Vec<String>, String> {
    let map = match params {
        Value::Null => return Ok(Vec::new()),
        Value::Object(m) => m,
        other => {
            return Err(format!("params must be a JSON object such as {}, got {}", doc_preview(doc), short(other)));
        }
    };
    let keys = parse(doc);
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let mut warnings = Vec::new();
    for (k, v) in map {
        // Seconds are the one time unit no caller uses as a "far away" sentinel (ticks are:
        // `i64::MAX` = to the end), and a time past 11.5 days only ever comes from a bad value.
        // (A documented `maxSeconds`-style limit is the command's to clamp.)
        let position = k == "seconds" || (k.ends_with("Seconds") && !keys.iter().any(|d| d.name == *k));
        if position && v.as_f64().is_some_and(|x| x.abs() > MAX_SECONDS) {
            return Err(format!("`{k}` must be within -{MAX_SECONDS}..{MAX_SECONDS} seconds, got {v}"));
        }
        let Some(d) = keys.iter().find(|d| d.name == *k) else {
            if time_alias(k, doc) {
                let want = if k.ends_with("imecode") {
                    Kind::Str
                } else if k.ends_with("rame") || k.ends_with("ime") {
                    Kind::Int
                } else {
                    Kind::Number
                };
                if !v.is_null() && !want.accepts(v) {
                    warnings.push(format!("`{k}` should be {}, got {}; the command may ignore it", want.describe(), short(v)));
                }
                continue;
            }
            if !doc.contains(k.as_str()) {
                // a ticks param also takes `seconds`, `frame` and `timecode`
                let aliases = if doc.contains("ticks") { ["seconds", "frame", "timecode"].as_slice() } else { &[] };
                let hint = match closest(k, keys.iter().map(|d| d.name.as_str()).chain(aliases.iter().copied())) {
                    Some(n) => format!("did you mean `{n}`?"),
                    None => format!("known: {}", keys.iter().map(|d| d.name.as_str()).collect::<Vec<_>>().join(", ")),
                };
                warnings.push(format!("unknown param `{k}` ignored; {hint}"));
            }
            continue;
        };
        if v.is_null() {
            continue;
        }
        let Some(kinds) = &d.kinds else { continue };
        if !kinds.is_empty() && !kinds.iter().any(|kind| kind.accepts(v)) {
            let mut want: Vec<&str> = kinds.iter().map(|k| k.describe()).collect();
            want.dedup();
            warnings.push(format!("`{k}` should be {} ({}), got {}; the command may ignore it", want.join(" or "), d.ty, short(v)));
            continue;
        }
        if let (Some((lo, hi)), Some(x)) = (d.range, v.as_f64())
            && !(lo..=hi).contains(&x)
        {
            warnings.push(format!("`{k}` is {x}, outside the documented {lo}..{hi}"));
        }
    }
    Ok(warnings)
}

/// An unknown key that is a command of its own in the same family (`captions.setStyle position=top` →
/// `captions.position`): the warning names that command instead of listing the known keys.
pub(crate) fn point_to_commands(id: &str, warnings: &mut [String]) {
    let Some((family, _)) = id.split_once('.') else { return };
    for w in warnings.iter_mut() {
        let Some(k) = w.strip_prefix("unknown param `").and_then(|r| r.split_once("` ignored; known:")).map(|(k, _)| k) else { continue };
        let other = format!("{family}.{k}");
        if other != id && crate::commands::find(&other).is_some() {
            *w = format!("unknown param `{k}` ignored; it is its own command: {other}");
        }
    }
}

/// For a failed command: ids in `params` that name nothing in the project, each with the nearest
/// valid ids and the read that lists them, so a caller fixes the id instead of retrying.
pub(crate) fn unknown_ids(s: &crate::Session, params: &Value) -> Vec<String> {
    let nums = |k: &str| -> Vec<u64> {
        match params.get(k) {
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_u64).collect(),
            Some(v) => v.as_u64().into_iter().collect(),
            None => Vec::new(),
        }
    };
    let nearest = |want: u64, mut all: Vec<u64>| -> String {
        all.sort_by_key(|id| id.abs_diff(want));
        all.truncate(6);
        all.sort_unstable();
        all.iter().map(u64::to_string).collect::<Vec<_>>().join(", ")
    };
    let mut out = Vec::new();
    let clips: Vec<u64> = s
        .project
        .sequences()
        .filter_map(|i| i.as_sequence())
        .flat_map(|q| q.all_tracks().flat_map(|t| t.items.iter().map(|c| c.id.0)).collect::<Vec<_>>())
        .collect();
    for k in ["clip", "clips"] {
        for id in nums(k) {
            if !clips.contains(&id) {
                let active: Vec<u64> = s.active_sequence().map(|q| q.all_tracks().flat_map(|t| t.items.iter().map(|c| c.id.0)).collect()).unwrap_or_default();
                out.push(if active.is_empty() {
                    format!("clip {id} does not exist (the active sequence has no clips)")
                } else {
                    format!("clip {id} does not exist; nearest clip ids: {} (`sequence.inspect {{\"compact\":true}}` lists them)", nearest(id, active))
                });
            }
        }
    }
    let items: Vec<u64> = s.project.items.keys().map(|i| i.0).collect();
    for k in ["item", "items", "fromItem", "master", "sequence"] {
        for id in nums(k) {
            if !items.contains(&id) {
                out.push(if items.is_empty() {
                    format!("{k} {id} does not exist (the project has no items)")
                } else {
                    format!("{k} {id} does not exist; nearest item ids: {} (`project.inspect` lists them)", nearest(id, items.clone()))
                });
            }
        }
    }
    out
}

/// The registered command an unknown `area.verb` id most likely means: the one command with the same verb in
/// another area (`sequence.removePauses` -> `transcript.removePauses`), else the closest id by spelling.
pub fn nearest_command(id: &str) -> Option<&'static str> {
    let specs = crate::commands::command_specs();
    // far longer than any real id: no spelling search (its cost grows with the id's length)
    if id.len() > specs.iter().map(|c| c.id.len()).max().unwrap_or(0) + 32 {
        return None;
    }
    // ids people guess for an everyday job, whose spelling is far from the real one (gym logs 12-05..12-08)
    if let Some((_, to)) = GUESSED.iter().find(|(ws, _)| ws.iter().any(|w| w.eq_ignore_ascii_case(id)))
        && specs.iter().any(|c| c.id == *to)
    {
        return Some(to);
    }
    if let Some((_, verb)) = id.rsplit_once('.') {
        let same: Vec<&'static str> = specs.iter().map(|c| c.id).filter(|c| c.rsplit_once('.').is_some_and(|(_, v)| v.eq_ignore_ascii_case(verb))).collect();
        if let [one] = same[..] {
            return Some(one);
        }
    }
    closest(id, specs.iter().map(|c| c.id))
}

/// (guessed ids, the command that does it).
const GUESSED: &[(&[&str], &str)] = &[
    (&["sequence.create", "sequence.new", "sequence.add", "timeline.create", "timeline.new", "file.createSequence", "project.newSequence"], "file.newSequence"),
    (&["sequence.delete", "sequence.remove", "file.deleteSequence", "project.deleteSequence", "item.delete"], "project.delete"),
    (&["clip.delete", "clip.remove", "timeline.delete", "timeline.remove", "edit.delete"], "edit.rippleDelete"),
    (&["timeline.tracks", "sequence.tracks", "timeline.inspect", "timeline.list"], "sequence.inspect"),
    // sequence.rename / project.rename / project.renameItem / item.rename run clip.rename (deprecated::ALIASES)
    (&["timeline.rename", "sequence.setName"], "clip.rename"),
    // revision bench 12-10: music level / fade guesses
    (
        &[
            "audio.gain",
            "audio.setGain",
            "clip.gain",
            "clip.setGain",
            "audio.volume",
            "clip.volume",
            "audio.fade",
            "audio.fadeIn",
            "audio.fadeOut",
            "clip.fade",
            "timeline.fade",
            "music.level",
        ],
        "sound",
    ),
];

/// After "unknown command `id`": the closest registered id with its params, or how to list an area's commands.
/// A key that is a command of its own (`cut speed=4` → `sequence.speed`): that command with its params, when
/// exactly one command is named `<area>.<key>`.
pub(crate) fn own_command(key: &str) -> Option<String> {
    let mut hits = crate::commands::command_specs().iter().filter(|c| c.id.rsplit('.').next() == Some(key) && c.id.contains('.'));
    let c = hits.next()?;
    if hits.next().is_some() {
        return None;
    }
    let doc = if c.params.chars().count() <= 200 {
        c.params.to_string()
    } else {
        format!("{}… (`describe {}`)", c.params.chars().take(200).collect::<String>(), c.id)
    };
    Some(format!("`{key}` is its own command: `{} {doc}`", c.id))
}

pub(crate) fn unknown_command_hint(id: &str) -> String {
    let specs = crate::commands::command_specs();
    // a bare verb ("inspect"): the commands that end in it
    if !id.contains('.') {
        let ends: Vec<&str> = specs.iter().map(|c| c.id).filter(|c| c.rsplit('.').next() == Some(id)).take(8).collect();
        if !ends.is_empty() {
            return format!("; commands are `area.verb`, e.g. {}", ends.iter().map(|c| format!("`{c}`")).collect::<Vec<_>>().join(", "));
        }
    }
    match nearest_command(id) {
        // its params too, so the caller writes the line without a `describe` round trip
        Some(n) => {
            let doc = specs.iter().find(|c| c.id == n).map_or("", |c| c.params);
            let doc = if doc.chars().count() <= 300 { doc.to_string() } else { format!("{}… (`describe {n}`)", doc.chars().take(300).collect::<String>()) };
            format!("; did you mean `{n}`? params: {doc}")
        }
        None => {
            let area = id.split('.').next().unwrap_or("");
            if specs.iter().any(|c| c.id.split('.').next() == Some(area)) {
                format!("; `command.list {{\"area\":\"{area}\",\"compact\":true}}` lists the `{area}` commands")
            } else {
                "; `command.list {\"compact\":true}` lists every command (start with `guide.editing`)".to_string()
            }
        }
    }
}

fn doc_preview(doc: &str) -> String {
    if doc.chars().count() <= 120 { doc.to_string() } else { format!("{}...}}", doc.chars().take(117).collect::<String>()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A 300 000-character id spent minutes in the spelling search and the error echoed all of it.
    #[test]
    fn a_huge_unknown_id_is_quick_and_echoed_short() {
        let id = "x".repeat(50_000);
        let t0 = std::time::Instant::now();
        assert_eq!(nearest_command(&id), None);
        let msg = crate::EngineError::UnknownCommand(id).to_string();
        assert!(t0.elapsed().as_millis() < 1000 && msg.len() < 1000, "{} ms, {} bytes", t0.elapsed().as_millis(), msg.len());
        assert!(msg.contains("(50000 characters)"), "{msg}");
        assert_eq!(nearest_command("timeline.razr"), Some("timeline.razor"));
    }

    #[test]
    fn parses_docs() {
        let k = parse(
            r#"{"clip":id|"master":item,"effect":"gaussian_blur|Gaussian Blur|…","at":n?,"amount":0..100?,"linked":bool=true, "delta":ticks|"deltaFrames":i64,"index":n | "indices":[n] (several, in one step),"track":"V1"|id?,"bits":"16|24"?}"#,
        );
        let names: Vec<_> = k.iter().map(|k| k.name.as_str()).collect();
        assert_eq!(names, ["clip", "master", "effect", "at", "amount", "linked", "delta", "deltaFrames", "index", "indices", "track", "bits"]);
        assert_eq!(k[0].kinds, Some(vec![Kind::UInt, Kind::Str]));
        assert_eq!(k[1].kinds, None, "`item` is not classified");
        assert_eq!(k[4].range, Some((0.0, 100.0)));
        assert_eq!(k[5].kinds, Some(vec![Kind::Bool]));
        assert_eq!(k[11].kinds, Some(vec![Kind::Str, Kind::Number]));
        let k = parse("{item:id,comp:id?,id:id}");
        assert_eq!(k.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(), ["item", "comp", "id"]);
    }

    /// `sequence.fromTranscript`'s `removePauses=0.6` was warned about: the type after the first one's comment was lost.
    #[test]
    fn a_type_after_a_comment_is_another_type_of_the_key() {
        let doc = r#"{"removePauses":true (by class) | seconds (any class)?,"fit":"fill" (crop)|"follow" (x),"pad":s}"#;
        let k = parse(doc);
        assert_eq!(k.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(), ["removePauses", "fit", "pad"]);
        assert_eq!(k[0].kinds, Some(vec![Kind::Bool, Kind::Number]));
        assert_eq!(k[1].kinds, Some(vec![Kind::Str, Kind::Str]));
        assert!(check(doc, &json!({"removePauses": 0.6, "fit": "follow"})).unwrap().is_empty());
        assert_eq!(check(doc, &json!({"removePauses": "x"})).unwrap().len(), 1);
    }

    #[test]
    fn checks_shape_and_warns_on_types_ranges_and_unknown_keys() {
        let doc = r#"{"clip":id,"amount":0..100?,"linked":bool?,"track":"V1"|id?,"seconds":f64?}"#;
        assert_eq!(check(doc, &json!({"clip":3,"amount":50,"linked":true,"track":"V2"})), Ok(vec![]));
        assert_eq!(check(doc, &Value::Null), Ok(vec![]));
        assert!(check(doc, &json!([1])).unwrap_err().starts_with("params must be a JSON object"));
        assert!(check(doc, &json!("x")).unwrap_err().contains("got string \"x\""));
        let w = check(doc, &json!({"seconds":"3"})).unwrap();
        assert_eq!(w, ["`seconds` should be a number (f64?), got string \"3\"; the command may ignore it"]);
        let w = check(doc, &json!({"linked":"yes"})).unwrap();
        assert!(w[0].starts_with("`linked` should be true or false"), "{w:?}");
        assert_eq!(check(doc, &json!({"amount":250})).unwrap(), ["`amount` is 250, outside the documented 0..100"]);
        assert_eq!(check(doc, &json!({"clp":3})).unwrap(), ["unknown param `clp` ignored; did you mean `clip`?"]);
        // time aliases are not unknown, but are type-checked and suggested
        assert_eq!(check(r#"{"time":ticks?}"#, &json!({"seconds":1.5})), Ok(vec![]));
        assert_eq!(
            check(r#"{"time":ticks?}"#, &json!({"seconds":"1.5"})).unwrap(),
            ["`seconds` should be a number, got string \"1.5\"; the command may ignore it"]
        );
        assert_eq!(check(r#"{"time":ticks?}"#, &json!({"secnds":1.5})).unwrap(), ["unknown param `secnds` ignored; did you mean `seconds`?"]);
        assert!(check(r#"{"time":ticks?}"#, &json!({"seconds":1e300})).unwrap_err().contains("`seconds` must be within"));
        assert!(unknown_command_hint("timeline.razr").starts_with("; did you mean `timeline.razor`? params: {"));
        // the same verb in another area wins over a near spelling (it was `sequence.renderAudio`)
        assert_eq!(nearest_command("sequence.removePauses"), Some("transcript.removePauses"));
        assert!(unknown_command_hint("sequence.removePauses").contains("minSeconds"));
        assert!(unknown_command_hint("zzz.nothing").contains("lists every command"));
    }

    /// Every registered doc that names keys parses to at least one key, and a doc key is never
    /// reported as unknown for the doc itself.
    #[test]
    fn every_registered_doc_parses() {
        let dump = std::env::var("PARAM_CHECK_DUMP").is_ok();
        for c in crate::commands::command_specs() {
            let keys = parse(c.params);
            if dump {
                let ks: Vec<String> = keys.iter().map(|k| format!("{}:{}{}", k.name, if k.kinds.is_some() { "" } else { "?" }, k.ty)).collect();
                eprintln!("PARSE\t{}\t{}", c.id, ks.join("  "));
            }
            let named = c.params.contains("\":");
            assert!(!named || !keys.is_empty() || !c.params.starts_with('{'), "{}: {}", c.id, c.params);
            let all = Value::Object(keys.iter().map(|k| (k.name.clone(), Value::Null)).collect());
            assert_eq!(check(c.params, &all), Ok(vec![]), "{}", c.id);
        }
    }
}

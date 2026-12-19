//! Typical revision notes as one call each, with a compact reply that says exactly what changed (so
//! nothing needs to be read again) and a loud error when nothing matched:
//!
//! - `style.set {target, size?, position?, accent?, from?, font?}`: bigger / smaller / moved captions,
//!   lower thirds, titles or every graphic of the active sequence, and an accent colour swapped
//!   everywhere (graphics and the caption highlight). One undo step.
//! - `text.replace {find, with, in?}`: a spelling fixed in captions, graphics text and the transcript.
//! - `sequence.tighten {target | by, protect?}`: shorter by pauses and the tails of shots without
//!   speech only, measured after the clean-cut snap; ripple on every track (captions, graphics,
//!   music stay in sync). Past that clean floor it offers whole stretches to cut instead of cutting them.
//! - `sequence.move {from, to | quote, at}`: a stretch of the timeline moved to the start, the end,
//!   a time or before a quote, with everything stacked on it. One undo step.
//! - Quotes: `"quote:<words>"` works as a time wherever `"marker:<ref>"` does (the first match in the
//!   sequence transcript, else in a sentence marker's text); `sequence.rippleDelete {quote}` removes
//!   exactly the quoted words.

use assembly_edit as edit;
use assembly_edit::transcript::{self as tx, SeqWord};
use assembly_project::{CaptionAnchor, ClipId, ItemId, Sequence};
use assembly_time::{Tick, TimeRange};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, bool_p, f64_p, has_seq, str_p};
use crate::{EngineError, Result, Session};

const STYLE: &str = "style.set";
const REPLACE: &str = "text.replace";
const TIGHTEN: &str = "sequence.tighten";
const MOVE: &str = "sequence.move";

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

// ------------------------------------------------------------------ quotes

/// Timeline range of the first place `quote` is said (sequence transcript), else of the first
/// sentence marker whose text holds it. `Err` names what was searched.
pub fn quote_range(s: &Session, cmd: &str, quote: &str) -> Result<TimeRange> {
    let words = crate::transcript::sequence_words(s);
    if let Some(r) = tx::search(&words, quote).into_iter().next() {
        return tx::word_range(&words, r.start, r.end - 1, s.sequence_rate()).ok_or_else(|| bad(cmd, "quote out of range"));
    }
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let norm = |t: &str| t.split_whitespace().map(assembly_project::transcript::normalize_word).collect::<Vec<_>>().join(" ");
    let want = norm(quote);
    if !want.is_empty()
        && let Some(m) = q.markers.iter().find(|m| norm(&m.comment).contains(&want) || norm(&m.name).contains(&want))
    {
        let end = if m.duration > Tick::ZERO { m.start + m.duration } else { m.start };
        return Ok(TimeRange::from_bounds(m.start, end));
    }
    Err(bad(
        cmd,
        format!(
            "\"{quote}\" is not said in this sequence{}; quote a few exact words (transcript.search finds them)",
            if words.is_empty() { " (it has no transcript and no marker text holds it)" } else { "" }
        ),
    ))
}

/// `"quote:<words>"` (start of the words) or `"quote:<words>:end"`, else None.
pub fn resolve_quote(s: &Session, cmd: &str, text: &str) -> Option<Result<Tick>> {
    let q = text.strip_prefix("quote:")?;
    let (q, end) = match q.strip_suffix(":end") {
        Some(x) => (x, true),
        None => (q.strip_suffix(":start").unwrap_or(q), false),
    };
    Some(quote_range(s, cmd, q).map(|r| if end { r.end() } else { r.start }))
}

// ------------------------------------------------------------------ style.set

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Captions,
    LowerThirds,
    Titles,
    Graphics,
    All,
}

fn target_p(p: &Value) -> Result<Target> {
    Ok(match str_p(p, "target").unwrap_or("all").to_ascii_lowercase().replace([' ', '_', '-'], "").as_str() {
        // a caption track's name as the timeline shows it (C1, C2...)
        "captions" | "caption" | "subtitles" => Target::Captions,
        t if t.len() > 1 && t.starts_with('c') && t[1..].bytes().all(|b| b.is_ascii_digit()) => Target::Captions,
        "lowerthirds" | "lowerthird" | "namestraps" => Target::LowerThirds,
        "titles" | "title" | "cards" | "hooks" => Target::Titles,
        "graphics" | "graphic" => Target::Graphics,
        "all" | "everything" => Target::All,
        t => return Err(bad(STYLE, format!("target `{t}`: captions, lowerThirds, titles, graphics or all"))),
    })
}

/// What kind of graphic an item name says it is (`graphics.make.*` names them "Lower third: ...",
/// "Title: ...", "End card: ...").
fn graphic_matches(name: &str, t: Target) -> bool {
    let n = name.to_lowercase();
    let lower = n.contains("lower third") || n.contains("lowerthird") || n.contains("name strap");
    match t {
        Target::Captions => false,
        Target::LowerThirds => lower,
        Target::Titles => !lower && ["title", "card", "chapter", "hook", "heading"].iter().any(|k| n.contains(k)),
        Target::Graphics | Target::All => true,
    }
}

/// Size change: "+30%" / "-20%" / "130%" (a factor) or a number (pixels: the caption size, or the
/// biggest text of a graphic).
enum Size {
    Factor(f64),
    Px(f64),
}

fn size_p(p: &Value) -> Result<Option<Size>> {
    let v = match p.get("size") {
        None | Some(Value::Null) => return Ok(None),
        Some(v) => v,
    };
    if let Some(px) = v.as_f64() {
        return if (4.0..=1000.0).contains(&px) { Ok(Some(Size::Px(px))) } else { Err(bad(STYLE, "size in px is 4-1000; for a change use \"+30%\"")) };
    }
    let t = v.as_str().unwrap_or("").trim().replace(' ', "");
    let f = match t.to_lowercase().as_str() {
        "bigger" | "larger" => Some(1.3),
        "smaller" => Some(0.77),
        _ => None,
    };
    let f = f.or_else(|| {
        let n = t.strip_suffix('%')?;
        let x: f64 = n.trim_start_matches('+').parse().ok()?;
        Some(if n.starts_with('+') || n.starts_with('-') { 1.0 + x / 100.0 } else { x / 100.0 })
    });
    match f {
        Some(f) if (0.2..=5.0).contains(&f) && (f - 1.0).abs() > 1e-6 => Ok(Some(Size::Factor(f))),
        _ => Err(bad(STYLE, format!("size `{v}`: \"+30%\", \"-20%\", \"130%\", \"bigger\" or pixels"))),
    }
}

fn color_p(v: &Value) -> Option<[f64; 3]> {
    let t = v.as_str()?.trim().to_lowercase();
    let named = match t.as_str() {
        "green" => Some("#22c55e"),
        "red" => Some("#ef4444"),
        "blue" => Some("#3b82f6"),
        "orange" => Some("#f97316"),
        "yellow" => Some("#facc15"),
        "purple" => Some("#a855f7"),
        "pink" => Some("#ec4899"),
        "teal" => Some("#14b8a6"),
        _ => None,
    };
    hex(named.unwrap_or(&t))
}

fn hex(t: &str) -> Option<[f64; 3]> {
    let h = t.strip_prefix('#')?;
    if h.len() < 6 || !h.is_char_boundary(6) {
        return None;
    }
    let c = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok().map(|x| f64::from(x) / 255.0);
    Some([c(0)?, c(2)?, c(4)?])
}

fn to_hex(c: [f64; 3]) -> String {
    let b = |x: f64| (x.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", b(c[0]), b(c[1]), b(c[2]))
}

/// A colour value of a spec: `[r, g, b(, a)]` 0..1 under a colour-ish key, or `"#rrggbb"`.
fn spec_color(key: &str, v: &Value) -> Option<[f64; 3]> {
    if let Some(s) = v.as_str() {
        return if s.len() == 7 || s.len() == 9 { hex(s) } else { None };
    }
    let k = key.to_lowercase();
    if !(k.contains("color") || k.contains("colour") || k == "fill") {
        return None;
    }
    let a = v.as_array()?;
    let n: Vec<f64> = a.iter().filter_map(Value::as_f64).collect();
    (n.len() == a.len() && (3..=4).contains(&n.len()) && n.iter().all(|x| (0.0..=1.0).contains(x))).then(|| [n[0], n[1], n[2]])
}

/// Saturated enough to be an accent (not white, black or grey).
fn is_accent(c: [f64; 3]) -> bool {
    let (mx, mn) = (c.iter().copied().fold(0.0, f64::max), c.iter().copied().fold(1.0, f64::min));
    mx - mn >= 0.25 && mx >= 0.3
}

fn near(a: [f64; 3], b: [f64; 3]) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 0.06)
}

fn collect_colors(key: &str, v: &Value, out: &mut Vec<[f64; 3]>) {
    if let Some(c) = spec_color(key, v) {
        out.push(c);
        return;
    }
    match v {
        Value::Object(m) => m.iter().for_each(|(k, x)| collect_colors(k, x, out)),
        Value::Array(a) => a.iter().for_each(|x| collect_colors(key, x, out)),
        Value::String(s) => out.extend(hex_tokens(s).into_iter().filter_map(|(_, t)| hex(&t))),
        _ => {}
    }
}

/// `#rrggbb` tokens inside a longer string (code layers, expressions).
fn hex_tokens(s: &str) -> Vec<(usize, String)> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    for (i, _) in s.match_indices('#') {
        if i + 7 <= b.len() && b[i + 1..i + 7].iter().all(u8::is_ascii_hexdigit) && b.get(i + 7).is_none_or(|c| !c.is_ascii_hexdigit()) {
            out.push((i, s[i..i + 7].to_string()));
        }
    }
    out
}

/// Replace every colour near `from` with `to` (alpha kept); returns how many values changed.
fn swap_colors(key: &str, v: &mut Value, from: [f64; 3], to: [f64; 3]) -> usize {
    if let Some(c) = spec_color(key, v) {
        if !near(c, from) {
            return 0;
        }
        match v {
            Value::String(s) => {
                let alpha = if s.len() == 9 { s[7..].to_string() } else { String::new() };
                *s = format!("{}{alpha}", to_hex(to));
            }
            Value::Array(a) => {
                for (i, x) in to.iter().enumerate() {
                    a[i] = json!(r2(*x * 1000.0) / 1000.0);
                }
            }
            _ => return 0,
        }
        return 1;
    }
    match v {
        Value::Object(m) => m.iter_mut().map(|(k, x)| swap_colors(k, x, from, to)).sum(),
        Value::Array(a) => a.iter_mut().map(|x| swap_colors(key, x, from, to)).sum(),
        Value::String(s) => {
            let mut n = 0;
            for (_, t) in hex_tokens(s) {
                if hex(&t).is_some_and(|c| near(c, from)) {
                    *s = s.replace(&t, &to_hex(to));
                    n += 1;
                }
            }
            n
        }
        _ => 0,
    }
}

/// The graphics on the active sequence's video tracks: (item, clip, name), timeline order.
fn sequence_graphics(s: &Session) -> Vec<(ItemId, ClipId, String, f64)> {
    let Some(q) = s.active_sequence() else { return vec![] };
    let mut out: Vec<_> = q
        .video_tracks
        .iter()
        .flat_map(|t| &t.items)
        .filter(|c| s.project.podcast_graphics.contains_key(&c.item))
        .map(|c| (c.item, c.id, s.project.item(c.item).map_or_else(|| c.name.clone(), |i| i.name.clone()), c.start.seconds()))
        .collect();
    out.sort_by(|a, b| a.3.total_cmp(&b.3));
    out.dedup_by_key(|g| g.0);
    out
}

/// Union of the drawn boxes in `qc.motion` layout lines (`Name [x,y wxh] ...`), skipping
/// full-frame layers (backgrounds); the last line (the settled moment) wins.
fn layout_box(lines: &[Value], fw: f64, fh: f64) -> Option<[f64; 4]> {
    let mut best = None;
    for l in lines.iter().filter_map(Value::as_str) {
        let mut u: Option<[f64; 4]> = None;
        let mut rest = l;
        while let Some(i) = rest.find('[') {
            let Some(j) = rest[i..].find(']') else { break };
            let inner = &rest[i + 1..i + j];
            rest = &rest[i + j + 1..];
            let Some((xy, wh)) = inner.split_once(' ') else { continue };
            let (Some((x, y)), Some((w, h))) = (xy.split_once(','), wh.split_once('x')) else { continue };
            let (Ok(x), Ok(y), Ok(w), Ok(h)) = (x.parse::<f64>(), y.parse::<f64>(), w.parse::<f64>(), h.parse::<f64>()) else { continue };
            if w * h <= 1.0 || (w >= fw * 0.95 && h >= fh * 0.95) {
                continue;
            }
            u = Some(match u {
                None => [x, y, x + w, y + h],
                Some(b) => [b[0].min(x), b[1].min(y), b[2].max(x + w), b[3].max(y + h)],
            });
        }
        if u.is_some() {
            best = u;
        }
    }
    best
}

/// Map a point value (`[x, y(, z)]`) or each key of a keyed one.
fn map_point(v: &mut Value, f: &dyn Fn([f64; 2]) -> [f64; 2]) -> bool {
    let apply = |a: &mut Value| -> bool {
        let Some(arr) = a.as_array_mut() else { return false };
        let (Some(x), Some(y)) = (arr.first().and_then(Value::as_f64), arr.get(1).and_then(Value::as_f64)) else { return false };
        let [nx, ny] = f([x, y]);
        arr[0] = json!(r2(nx));
        arr[1] = json!(r2(ny));
        true
    };
    if v.is_array() {
        return apply(v);
    }
    let mut ok = false;
    if let Some(keys) = v.get_mut("keys").and_then(Value::as_array_mut) {
        for k in keys {
            if let Some(val) = k.as_array_mut().and_then(|a| a.get_mut(1)) {
                ok |= apply(val);
            }
        }
    }
    if let Some(val) = v.get_mut("value") {
        ok |= apply(val);
    }
    ok
}

/// Scale and/or move a graphic spec's top layers: point `p` goes to `anchor + k (p - anchor) + shift`.
/// Returns how many layers changed.
fn transform_layers(spec: &mut Value, k: f64, anchor: [f64; 2], shift: [f64; 2], frame: [f64; 2]) -> usize {
    let Some(root) = spec.get("root").and_then(Value::as_str).map(str::to_string) else { return 0 };
    let Some(layers) = spec.pointer_mut(&format!("/comps/{}/layers", root.replace('~', "~0").replace('/', "~1"))).and_then(Value::as_array_mut) else {
        return 0;
    };
    let mut n = 0;
    for l in layers.iter_mut().filter(|l| l.get("parent").is_none()) {
        let f = |p: [f64; 2]| [anchor[0] + k * (p[0] - anchor[0]) + shift[0], anchor[1] + k * (p[1] - anchor[1]) + shift[1]];
        let Some(o) = l.as_object_mut() else { continue };
        let pos = o.entry("position").or_insert_with(|| json!([frame[0] / 2.0, frame[1] / 2.0]));
        map_point(pos, &f);
        if (k - 1.0).abs() > 1e-9 {
            let sc = o.entry("scale").or_insert_with(|| json!([100.0, 100.0]));
            if let Some(x) = sc.as_f64() {
                *sc = json!(r2(x * k));
            } else {
                map_point(sc, &|p| [p[0] * k, p[1] * k]);
            }
        }
        n += 1;
    }
    n
}

/// The biggest text size in a spec (to turn a px size into a factor).
fn max_text_size(v: &Value) -> f64 {
    match v {
        Value::Object(m) => {
            let own = m.get("text").and_then(|t| t.get("size")).and_then(Value::as_f64).unwrap_or(0.0);
            m.values().map(max_text_size).fold(own, f64::max)
        }
        Value::Array(a) => a.iter().map(max_text_size).fold(0.0, f64::max),
        _ => 0.0,
    }
}

enum Pos {
    Up,
    Down,
    Top,
    Middle,
    Bottom,
    /// Clear of the app buttons and caption area of a vertical short (and the title-safe area otherwise).
    Safe,
    /// Centre at this share of the frame height.
    Y(f64),
}

fn pos_p(p: &Value) -> Result<Option<Pos>> {
    let v = match p.get("position") {
        None | Some(Value::Null) => return Ok(None),
        Some(v) => v,
    };
    if let Some(y) = v.as_f64().or_else(|| v.get("y").and_then(Value::as_f64)) {
        return if (0.05..=0.95).contains(&y) { Ok(Some(Pos::Y(y))) } else { Err(bad(STYLE, "position y is a share of the frame height, 0.05-0.95")) };
    }
    Ok(Some(match v.as_str().unwrap_or("").to_lowercase().replace([' ', '-', '_'], "").as_str() {
        "up" | "higher" => Pos::Up,
        "down" | "lower" => Pos::Down,
        "top" => Pos::Top,
        "middle" | "center" | "centre" => Pos::Middle,
        "bottom" => Pos::Bottom,
        "safe" | "aboveui" | "clearui" => Pos::Safe,
        _ => return Err(bad(STYLE, format!("position `{v}`: up, down, top, middle, bottom, safe (clear of a short's app buttons) or a y share 0.05-0.95"))),
    }))
}

/// Bottom of the usable frame as a share of its height (vertical shorts keep the lower quarter for the app).
fn safe_bottom(fw: f64, fh: f64) -> f64 {
    if fh > fw { 1.0 - 0.27 } else { 0.9 }
}

/// `style.set`.
fn style_set(s: &mut Session, p: &Value) -> Result<Value> {
    let target = target_p(p)?;
    let size = size_p(p)?;
    let pos = pos_p(p)?;
    let accent = match p.get("accent") {
        None | Some(Value::Null) => None,
        Some(v) => Some(color_p(v).ok_or_else(|| bad(STYLE, format!("accent `{v}`: \"#rrggbb\" (or green, red, blue, orange, yellow, purple, pink, teal)")))?),
    };
    let from = match p.get("from") {
        None | Some(Value::Null) => None,
        Some(v) => Some(color_p(v).ok_or_else(|| bad(STYLE, "from: the accent to replace, \"#rrggbb\""))?),
    };
    let font = str_p(p, "font").map(str::to_string);
    if size.is_none() && pos.is_none() && accent.is_none() && font.is_none() {
        return Err(bad(STYLE, "nothing to change: pass size (\"+30%\" or px), position, accent (\"#rrggbb\") and/or font"));
    }
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let (fw, fh) = (f64::from(q.settings.width), f64::from(q.settings.height));
    let graphics: Vec<_> = sequence_graphics(s).into_iter().filter(|g| graphic_matches(&g.2, target)).collect();
    let caption_tracks: Vec<_> = q.caption_tracks.iter().filter(|t| !t.captions.is_empty() && !t.locked).map(|t| t.id).collect();
    let do_captions = matches!(target, Target::Captions | Target::All);
    // accent alone on "all" also reaches the caption highlight; size / position on "all" means everything too
    if graphics.is_empty() && (!do_captions || caption_tracks.is_empty()) {
        let names: Vec<String> = sequence_graphics(s).into_iter().map(|g| g.2).take(12).collect();
        return Err(bad(
            STYLE,
            format!(
                "nothing matches target {:?} in this sequence (graphics: {}; caption tracks with captions: {})",
                str_p(p, "target").unwrap_or("all"),
                if names.is_empty() { "none".into() } else { names.join(", ") },
                caption_tracks.len()
            ),
        ));
    }
    // the accent to replace: `from`, else the most used saturated colour over the matched graphics
    let mut specs = Vec::new();
    for g in &graphics {
        let r = s.execute("podcast.graphic.toSpec", json!({"item": g.0.0}))?;
        specs.push((g.clone(), r["spec"].clone(), r["revision"].clone()));
    }
    let detected = accent.and(from.or_else(|| {
        let mut all = Vec::new();
        for (_, spec, _) in &specs {
            collect_colors("", spec, &mut all);
        }
        let mut groups: Vec<([f64; 3], usize)> = Vec::new();
        for c in all.into_iter().filter(|c| is_accent(*c)) {
            match groups.iter_mut().find(|g| near(g.0, c)) {
                Some(g) => g.1 += 1,
                None => groups.push((c, 1)),
            }
        }
        groups.into_iter().max_by_key(|g| g.1).map(|g| g.0)
    }));
    let size_c = match &size {
        Some(Size::Factor(f)) => Some(*f),
        _ => None,
    };
    let out = crate::podcast_sources::atomic(s, "Style", |w| {
        let mut changed = Vec::new();
        let mut skipped = Vec::new();
        let mut colors = 0;
        for ((item, _, name, at), mut spec, rev) in specs {
            let mut what = Vec::new();
            if let (Some(to), Some(fr)) = (accent, detected) {
                let n = swap_colors("", &mut spec, fr, to);
                if n > 0 {
                    colors += n;
                    what.push(format!("{n} colours"));
                }
            }
            let k = match &size {
                Some(Size::Factor(f)) => Some(*f),
                Some(Size::Px(px)) => Some(max_text_size(&spec)).filter(|m| *m > 0.0).map(|m| px / m),
                None => None,
            };
            let mut before = None;
            let mut after = None;
            if k.is_some() || pos.is_some() {
                let lay = w.execute("qc.motion", json!({"item": item.0, "layout": true}))?;
                let bx = lay["layout"].as_array().and_then(|l| layout_box(l, fw, fh));
                if let Some(b) = bx {
                    let k = k.unwrap_or(1.0);
                    // keep the edge the graphic sits against: a bottom-left strap grows up and right
                    let (cx, cy) = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
                    let ax = if cx < fw * 0.4 {
                        b[0]
                    } else if cx > fw * 0.6 {
                        b[2]
                    } else {
                        cx
                    };
                    let ay = if cy < fh * 0.4 {
                        b[1]
                    } else if cy > fh * 0.6 {
                        b[3]
                    } else {
                        cy
                    };
                    let (nh, ny0) = ((b[3] - b[1]) * k, ay + k * (b[1] - ay));
                    let dy = match &pos {
                        None => 0.0,
                        Some(Pos::Up) => -fh * 0.08,
                        Some(Pos::Down) => fh * 0.08,
                        Some(Pos::Top) => fh * 0.08 - ny0,
                        Some(Pos::Middle) => fh / 2.0 - (ny0 + nh / 2.0),
                        Some(Pos::Bottom) => fh * 0.92 - (ny0 + nh),
                        Some(Pos::Safe) => (fh * safe_bottom(fw, fh) - (ny0 + nh)).min(0.0),
                        Some(Pos::Y(y)) => fh * y - (ny0 + nh / 2.0),
                    };
                    transform_layers(&mut spec, k, [ax, ay], [0.0, dy], [fw, fh]);
                    let nb = [ax + k * (b[0] - ax), ny0 + dy, ax + k * (b[2] - ax), ny0 + dy + nh];
                    before = Some(b.map(|x| x.round()));
                    after = Some(nb.map(|x| x.round()));
                    if (k - 1.0).abs() > 1e-6 {
                        what.push(format!("scale x{}", r2(k)));
                    }
                    if dy.abs() >= 1.0 {
                        what.push(format!("moved {:+.0} px", dy));
                    }
                } else {
                    skipped.push(format!("{name}: nothing drawn to measure"));
                }
            }
            if what.is_empty() {
                continue;
            }
            let r = w.execute("podcast.graphic.fromSpec", json!({"item": item.0, "spec": spec, "expectedRevision": rev}))?;
            let mut e = json!({"item": item.0, "at": r2(at), "name": name.chars().take(48).collect::<String>(), "change": what.join(", ")});
            if let (Some(b), Some(a)) = (before, after) {
                e["box"] = json!({"before": b, "after": a});
                if a[0] < 0.0 || a[1] < 0.0 || a[2] > fw || a[3] > fh {
                    e["warning"] = json!("now runs off the frame; use a smaller size");
                }
            }
            if r.get("changed") == Some(&Value::Bool(false)) {
                e["warning"] = json!("the graphic did not change");
            }
            changed.push(e);
        }
        // captions: the track style (and any caption's own size)
        let mut caps = Vec::new();
        if do_captions && !caption_tracks.is_empty() {
            let mut err = None;
            // on a review timeline its copy of the shorts' captions edits each short's own (the copy follows)
            for &tid in &caption_tracks {
                crate::caption_edits::edit_targets(w, tid, "Style", |t, _| {
                    let st = &mut t.style;
                    let b = json!({"size": r2(f64::from(st.size)), "anchor": format!("{:?}", st.anchor), "margin": r2(f64::from(st.margin)), "y": st.y.map(|y| r2(f64::from(y))), "highlight": st.highlight.map(|c| to_hex([c[0], c[1], c[2]].map(|x| f64::from(x) / 255.0)))});
                    let mut what = Vec::new();
                    match &size {
                        Some(Size::Factor(f)) => {
                            st.size = (f64::from(st.size) * f) as f32;
                            for c in &mut t.captions {
                                if let Some(sz) = c.style.size.as_mut() {
                                    *sz = (f64::from(*sz) * f) as f32;
                                }
                            }
                            what.push(format!("size x{}", r2(*f)));
                        }
                        Some(Size::Px(px)) => {
                            st.size = *px as f32;
                            for c in &mut t.captions {
                                c.style.size = None;
                            }
                            what.push(format!("size {px} px"));
                        }
                        None => {}
                    }
                    let st = &mut t.style;
                    if let Some(ps) = &pos {
                        let centre = |st: &assembly_project::CaptionStyle| match (st.y, st.anchor) {
                            (Some(y), _) => f64::from(y),
                            (None, CaptionAnchor::Top) => f64::from(st.margin) + 0.05,
                            (None, CaptionAnchor::Middle) => 0.5,
                            (None, _) => 1.0 - f64::from(st.margin) - 0.05,
                        };
                        let c0 = centre(st);
                        let y = match ps {
                            Pos::Up => c0 - 0.08,
                            Pos::Down => c0 + 0.08,
                            Pos::Top => 0.15,
                            Pos::Middle => 0.5,
                            Pos::Bottom => 0.85,
                            Pos::Safe => c0.min(safe_bottom(fw, fh) - 0.05),
                            Pos::Y(y) => *y,
                        };
                        let y = y.clamp(0.08, 0.92);
                        if (y - c0).abs() < 0.005 {
                            err.get_or_insert_with(|| format!("captions already sit there (centre {c0:.2} of the height)"));
                        } else {
                            st.y = Some(y as f32);
                            // every page there (one moved clear of a face in its shot too)
                            for c in &mut t.captions {
                                c.style.anchor = None;
                                c.style.margin = None;
                                c.style.y = None;
                            }
                            what.push(format!("centre {c0:.2} -> {y:.2} of the height"));
                        }
                    }
                    if let (Some(to), Some(h)) = (accent, st.highlight) {
                        let c = to_hex(to);
                        let to8 = to.map(|x| (x * 255.0).round() as u8);
                        st.highlight = Some([to8[0], to8[1], to8[2], h[3]]);
                        what.push(format!("highlight -> {c}"));
                    }
                    if let Some(f) = &font {
                        st.font = f.clone();
                        what.push(format!("font {f}"));
                    }
                    if what.is_empty() {
                        err.get_or_insert_with(|| "captions have no highlight colour to change".to_string());
                        return Ok(0usize);
                    }
                    caps.push(json!({"track": t.id.0, "captions": t.captions.len(), "change": what.join(", "), "before": b}));
                    Ok(0usize)
                })?;
            }
            if caps.is_empty()
                && let Some(e) = err
            {
                skipped.push(e);
            }
        }
        Ok(json!({"graphics": changed, "captions": caps, "colours": colors, "skipped": skipped}))
    })?;
    let n = out["graphics"].as_array().map_or(0, Vec::len) + out["captions"].as_array().map_or(0, Vec::len);
    // asked for what already holds (a rerun of the same script): done, nothing to change
    if n == 0
        && let Some(sk) =
            out["skipped"].as_array().filter(|k| !k.is_empty() && k.iter().all(|x| x.as_str().is_some_and(|x| x.starts_with("captions already sit there"))))
    {
        return Ok(json!({"changed": 0, "unchanged": sk[0]}));
    }
    if n == 0 {
        let why = if accent.is_some() && detected.is_none() { "; no accent colour found in the matched graphics (pass from: \"#rrggbb\")" } else { "" };
        return Err(bad(STYLE, format!("nothing changed{why}; skipped: {}", out["skipped"])));
    }
    let mut out = out;
    out["changed"] = json!(n);
    if let (Some(to), Some(fr)) = (accent, detected) {
        out["accent"] = json!({"from": to_hex(fr), "to": to_hex(to)});
    }
    if size_c.is_some_and(|f| (f - 1.0).abs() < 0.15) {
        out["note"] = json!("a change under 15% is hard to see; +30% or more reads as clearly bigger");
    }
    if out["skipped"].as_array().is_some_and(Vec::is_empty) {
        out.as_object_mut().map(|o| o.remove("skipped"));
    }
    // a caption size or height change: where they sit now, one line per caption track
    if s.caption_lines && (size.is_some() || pos.is_some()) && out["captions"].as_array().is_some_and(|c| !c.is_empty()) {
        out["report"] = json!(crate::caption_place::where_lines(s, true)?);
    }
    Ok(out)
}

// ------------------------------------------------------------------ text.replace

/// Replace whole-word, case-insensitive matches of `find` in `text`; a capitalised match keeps its capital.
fn replace_words(text: &str, find: &str, with: &str) -> (String, usize) {
    let lt = text.to_lowercase();
    let lf = find.to_lowercase();
    if lf.is_empty() || lt.len() != text.len() {
        // case folding changed byte lengths: exact matches only
        let n = text.matches(find).count();
        return (text.replace(find, with), n);
    }
    let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let mut out = String::new();
    let mut n = 0;
    let mut i = 0;
    while let Some(off) = lt[i..].find(&lf) {
        let a = i + off;
        let b = a + lf.len();
        if word(text[..a].chars().last()) || word(text[b..].chars().next()) {
            out.push_str(&text[i..b]);
            i = b;
            continue;
        }
        out.push_str(&text[i..a]);
        let orig = &text[a..b];
        let cap = orig.chars().next().is_some_and(char::is_uppercase) && with.chars().next().is_some_and(char::is_lowercase);
        let upper = orig.chars().any(char::is_alphabetic) && orig == orig.to_uppercase() && orig.chars().filter(|c| c.is_alphabetic()).count() > 1;
        if upper {
            out.push_str(&with.to_uppercase());
        } else if cap {
            let mut c = with.chars();
            out.extend(c.next().map(|f| f.to_uppercase().collect::<String>()));
            out.push_str(c.as_str());
        } else {
            out.push_str(with);
        }
        n += 1;
        i = b;
    }
    out.push_str(&text[i..]);
    (out, n)
}

#[cfg(test)]
pub(crate) fn replace_words_for_tests(text: &str, find: &str, with: &str) -> (String, usize) {
    replace_words(text, find, with)
}

fn replace_in_spec_text(v: &mut Value, find: &str, with: &str) -> usize {
    match v {
        Value::Object(m) => {
            let mut n = 0;
            if let Some(Value::String(t)) = m.get_mut("text").and_then(|t| t.get_mut("text")) {
                let (x, k) = replace_words(t, find, with);
                *t = x;
                n += k;
            }
            n + m.iter_mut().filter(|(k, _)| *k != "text").map(|(_, x)| replace_in_spec_text(x, find, with)).sum::<usize>()
        }
        Value::Array(a) => a.iter_mut().map(|x| replace_in_spec_text(x, find, with)).sum(),
        _ => 0,
    }
}

/// `text.replace`.
fn text_replace(s: &mut Session, p: &Value) -> Result<Value> {
    let find = str_p(p, "find").map(str::trim).filter(|f| !f.is_empty()).ok_or_else(|| bad(REPLACE, "need `find`"))?.to_string();
    let with = str_p(p, "with").ok_or_else(|| bad(REPLACE, "need `with`"))?.to_string();
    let scope = str_p(p, "in").unwrap_or("all").to_lowercase();
    let (do_c, do_g, do_t) = match scope.as_str() {
        "all" => (true, true, true),
        "captions" => (true, false, false),
        "graphics" | "titles" => (false, true, false),
        "transcript" => (false, false, true),
        _ => return Err(bad(REPLACE, "in: all, captions, graphics or transcript")),
    };
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let mut cap_changes: Vec<(ClipId, String, usize)> = Vec::new();
    if do_c {
        for t in &q.caption_tracks {
            for c in &t.captions {
                let (x, n) = replace_words(&c.text, &find, &with);
                if n > 0 && c.media.is_empty() {
                    cap_changes.push((c.id, x, n));
                }
            }
        }
    }
    let mut specs = Vec::new();
    if do_g {
        for g in sequence_graphics(s) {
            let r = s.execute("podcast.graphic.toSpec", json!({"item": g.0.0}))?;
            let mut spec = r["spec"].clone();
            let n = replace_in_spec_text(&mut spec, &find, &with);
            if n > 0 {
                specs.push((g, spec, r["revision"].clone(), n));
            }
        }
    }
    // transcript: one word for one word (or the same number of words)
    let mut word_changes: Vec<(ItemId, usize, String)> = Vec::new();
    if do_t {
        let fw: Vec<&str> = find.split_whitespace().collect();
        let ww: Vec<&str> = with.split_whitespace().collect();
        if fw.len() == ww.len() {
            let norm: Vec<String> = fw.iter().map(|w| assembly_project::transcript::normalize_word(w)).collect();
            for (item, t) in &s.project.transcripts {
                for i in 0..t.words.len().saturating_sub(fw.len() - 1) {
                    if (0..fw.len()).all(|k| assembly_project::transcript::normalize_word(&t.words[i + k].text) == norm[k]) {
                        for (k, w) in ww.iter().enumerate() {
                            let old = &t.words[i + k].text;
                            let (x, _) = replace_words(old, fw[k], w);
                            word_changes.push((*item, i + k, x));
                        }
                    }
                }
            }
        }
    }
    let nc: usize = cap_changes.iter().map(|c| c.2).sum();
    let ng: usize = specs.iter().map(|g| g.3).sum();
    let nt = word_changes.len();
    if nc + ng + nt == 0 {
        return Err(bad(
            REPLACE,
            format!(
                "\"{find}\" is not in the {} of this sequence (whole words, any case)",
                if scope == "all" { "captions, graphics or transcript" } else { &scope }
            ),
        ));
    }
    let graphics: Vec<Value> =
        specs.iter().map(|(g, _, _, n)| json!({"item": g.0.0, "name": g.2.chars().take(48).collect::<String>(), "replaced": n})).collect();
    crate::podcast_sources::atomic(s, "Replace Text", |w| {
        if !cap_changes.is_empty() {
            w.edit_sequence("Replace Text", |q, _, _| {
                for (id, t, _) in &cap_changes {
                    edit::captions::set_caption(q, *id, Some(t), None)?;
                }
                Ok(())
            })?;
        }
        for (g, spec, rev, _) in specs {
            w.execute("podcast.graphic.fromSpec", json!({"item": g.0.0, "spec": spec, "expectedRevision": rev}))?;
        }
        if !word_changes.is_empty() {
            w.edit("Replace Text", |pr, _| {
                for (item, i, x) in &word_changes {
                    if let Some(t) = pr.transcripts.get_mut(item)
                        && let Some(wd) = std::sync::Arc::make_mut(t).words.get_mut(*i)
                    {
                        wd.text = x.clone();
                    }
                }
                Ok(())
            })?;
        }
        Ok(Value::Null)
    })?;
    Ok(json!({"find": find, "with": with, "captions": nc, "captionsChanged": cap_changes.len(), "graphics": graphics, "transcriptWords": nt}))
}

// ------------------------------------------------------------------ sequence.tighten
//
// Two parts. The clean part shortens pauses only (longest first), each cut snapped to a clean point
// (after the last word's tail, before the next word's breath and onset), and measures what the snap
// leaves: it tries again with more pauses until the real removal reaches the target or every pause
// is in (the clean floor). Shot tails without speech go next. Nothing said is cut. Past that floor
// the rest is a choice of content, so it is not made here: the reply says how far it got and offers
// a few whole stretches that would reach the rest (repeated lines, then the stretches whose words tie
// least to the rest), each with its real seconds and the one call that removes it.

/// Active sequence length (seconds).
fn seq_len(s: &Session) -> f64 {
    s.active_sequence().map_or(0.0, |q| q.duration().seconds())
}

/// Back to a saved state (project + undo history).
fn restore(s: &mut Session, base: &(std::sync::Arc<assembly_project::Project>, crate::History)) {
    s.project = base.0.clone();
    s.history = base.1.clone();
    s.bump();
}

/// From `base`: ripple-delete `ranges` (several calls past 500 ranges, latest first), then snap the
/// joins that are new (not in `keys`; no snap when `keys` is None). Returns seconds the sequence got shorter.
fn try_cut(
    s: &mut Session,
    base: &(std::sync::Arc<assembly_project::Project>, crate::History),
    ranges: &[TimeRange],
    keys: Option<&std::collections::HashSet<crate::audio_snap::Key>>,
) -> Result<(f64, Option<crate::audio_snap::Report>)> {
    restore(s, base);
    let len0 = seq_len(s);
    let ranges = tx::merge_ranges(ranges.to_vec());
    if ranges.is_empty() {
        return Ok((0.0, None));
    }
    for chunk in ranges.rchunks(500) {
        let list: Vec<Value> = chunk.iter().map(|r| json!({"from": r.start.seconds(), "to": r.end().seconds()})).collect();
        s.execute("sequence.rippleDelete", json!({"ranges": list, "sentenceStart": false}))?;
    }
    let mut report = None;
    if let (Some(keys), Some(seq)) = (keys, s.state.active_sequence) {
        crate::audio_snap::NO_AIR.with(|c| c.set(true));
        let r = crate::audio_snap::snap_sequence(s, seq, keys);
        crate::audio_snap::NO_AIR.with(|c| c.set(false));
        report = Some(r?);
    }
    Ok((len0 - seq_len(s), report))
}

/// A whole line of the sequence transcript (after the clean part), as a removable range up to the next line.
struct Line {
    range: TimeRange,
    text: String,
    speaker: Option<usize>,
    norm: Vec<String>,
}

fn words_text(ws: &[SeqWord]) -> String {
    ws.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
}

/// Lines of the sequence: transcript sentences (split at . ? !, a speaker change, a pause over 1 s, 40
/// words), else narration sentence markers (`markers.fromTimings`: s1, s2...).
fn lines_of(s: &Session, words: &[SeqWord], rate: assembly_time::FrameRate) -> Vec<Line> {
    use crate::footage_overview as fo;
    if !words.is_empty() {
        let mut names: Vec<&str> = Vec::new();
        let w: Vec<fo::W> = words
            .iter()
            .map(|x| {
                let sp = x.speaker.as_deref().map(|n| {
                    names.iter().position(|m| *m == n).unwrap_or_else(|| {
                        names.push(n);
                        names.len() - 1
                    })
                });
                fo::W { text: x.text.clone(), s: x.start.seconds(), e: x.end.seconds(), sp }
            })
            .collect();
        return fo::sentences(&w)
            .into_iter()
            .map(|t| {
                let end = words.get(t.b).map_or(words[t.b - 1].end, |n| n.start);
                Line {
                    range: TimeRange::from_bounds(rate.snap(words[t.a].start), rate.snap(end)),
                    text: words_text(&words[t.a..t.b]),
                    speaker: t.sp,
                    norm: t.norm,
                }
            })
            .collect();
    }
    let Some(q) = s.active_sequence() else { return vec![] };
    let sm: Vec<&assembly_project::Marker> =
        q.markers.iter().filter(|m| m.name.len() > 1 && m.name.starts_with('s') && m.name[1..].chars().all(|c| c.is_ascii_digit())).collect();
    sm.iter()
        .enumerate()
        .map(|(i, m)| {
            let end = sm.get(i + 1).map_or(m.start + m.duration, |n| n.start);
            let norm = m.comment.split_whitespace().map(crate::footage_overview::norm).filter(|x| !x.is_empty()).collect();
            Line { range: TimeRange::from_bounds(m.start, end), text: m.comment.clone(), speaker: None, norm }
        })
        .collect()
}

/// Cosine of two weighted word bags.
fn cosine(a: &std::collections::HashMap<&str, f64>, b: &std::collections::HashMap<&str, f64>) -> f64 {
    let (small, big) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let dot: f64 = small.iter().map(|(k, x)| x * big.get(k).copied().unwrap_or(0.0)).sum();
    let n = |m: &std::collections::HashMap<&str, f64>| m.values().map(|x| x * x).sum::<f64>().sqrt();
    let d = n(a) * n(b);
    if d > 0.0 { dot / d } else { 0.0 }
}

/// What could go to reach `rest` more seconds, least loss first: the repeated lines (a retake, a
/// false start or a line said again: the best take stays), then up to two whole stretches of lines
/// that are long enough, ranked by how little their words tie to the rest of the sequence and to the
/// lines around them (an aside or tangent ties least). Never the first or the last line, never a
/// protected one. (kind, what, ranges, indices of the lines)
fn structural_candidates(lines: &[Line], ok: &[bool], rest: f64) -> Vec<(&'static str, String, Vec<TimeRange>, Vec<usize>)> {
    use std::collections::HashMap;
    let n = lines.len();
    let mut out = Vec::new();
    if n < 3 {
        return out;
    }
    let usable = |i: usize| i > 0 && i + 1 < n && ok[i];
    let dur = |i: usize| lines[i].range.duration.seconds();
    // repeated lines
    let fo_sents: Vec<crate::footage_overview::Sent> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| crate::footage_overview::Sent {
            a: i,
            b: i + 1,
            s: l.range.start.seconds(),
            e: l.range.end().seconds(),
            sp: l.speaker,
            norm: l.norm.clone(),
        })
        .collect();
    let mut rep: Vec<usize> = Vec::new();
    for g in crate::footage_overview::retakes(std::slice::from_ref(&fo_sents), 600.0) {
        let takes: Vec<&crate::footage_overview::Sent> = g.iter().map(|&(_, i)| &fo_sents[i]).collect();
        let keep = crate::footage_overview::best_take(&takes);
        rep.extend(g.iter().enumerate().filter(|(k, _)| *k != keep).map(|(_, &(_, i))| i).filter(|&i| usable(i)));
    }
    rep.sort_unstable();
    rep.dedup();
    let rep_s: f64 = rep.iter().map(|&i| dur(i)).sum();
    if rep_s >= 0.3 {
        let what = format!("{} repeated line(s) (a retake, a false start or a line said again; the best take stays)", rep.len());
        out.push(("repeats", what, rep.iter().map(|&i| lines[i].range).collect(), rep.clone()));
    }
    // stretches: word bags weighted by how rare a word is across the lines
    let mut df: HashMap<&str, f64> = HashMap::new();
    for l in lines {
        let mut seen: Vec<&str> = l.norm.iter().map(String::as_str).collect();
        seen.sort_unstable();
        seen.dedup();
        for w in seen {
            *df.entry(w).or_default() += 1.0;
        }
    }
    let idf = |w: &str| ((n as f64 + 1.0) / (df.get(w).copied().unwrap_or(0.0) + 1.0)).ln();
    let bags: Vec<HashMap<&str, f64>> = lines
        .iter()
        .map(|l| {
            let mut m: HashMap<&str, f64> = HashMap::new();
            for w in &l.norm {
                *m.entry(w.as_str()).or_default() += idf(w);
            }
            m
        })
        .collect();
    let mut all: HashMap<&str, f64> = HashMap::new();
    for b in &bags {
        for (k, x) in b {
            *all.entry(k).or_default() += x;
        }
    }
    let max_d = (rest * 1.5).max(rest + 5.0);
    let mut cands: Vec<(f64, usize, usize, f64)> = Vec::new();
    for i in (1..n - 1).filter(|&i| usable(i)) {
        let mut bag: HashMap<&str, f64> = HashMap::new();
        let mut d = 0.0;
        for j in i..n - 1 {
            if !usable(j) {
                break;
            }
            d += dur(j);
            for (k, x) in &bags[j] {
                *bag.entry(k).or_default() += x;
            }
            if d > max_d || j - i >= 120 {
                break;
            }
            if d < rest {
                continue;
            }
            let mut others = all.clone();
            for (k, x) in &bag {
                if let Some(v) = others.get_mut(k) {
                    *v -= x;
                }
            }
            let mut around: HashMap<&str, f64> = HashMap::new();
            for k in i.saturating_sub(4)..i {
                for (w, x) in &bags[k] {
                    *around.entry(w).or_default() += x;
                }
            }
            for k in j + 1..(j + 5).min(n) {
                for (w, x) in &bags[k] {
                    *around.entry(w).or_default() += x;
                }
            }
            // edges where the speaker changes are natural places to cut (a question and its answer)
            let edges = [lines[i - 1].speaker != lines[i].speaker, lines[j].speaker != lines[j + 1].speaker].iter().filter(|x| **x).count() as f64;
            let loss = 0.5 * cosine(&bag, &others) + 0.5 * cosine(&bag, &around) + 0.15 * (d - rest) / (rest + 5.0) - 0.05 * edges;
            cands.push((loss, i, j, d));
        }
    }
    cands.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut picked: Vec<(usize, usize)> = Vec::new();
    for (_, i, j, d) in cands {
        if picked.len() >= 2 {
            break;
        }
        if picked.iter().any(|&(a, b)| i <= b && a <= j) {
            continue;
        }
        picked.push((i, j));
        let range = TimeRange::from_bounds(lines[i].range.start, lines[j].range.end());
        let what = format!(
            "one stretch of {} line(s), {}-{} ({d:.0} s planned): its words tie least to the rest (likely an aside or a tangent)",
            j - i + 1,
            mmss(range.start.seconds()),
            mmss(range.end().seconds())
        );
        out.push(("stretch", what, vec![range], (i..=j).collect()));
    }
    out
}

fn mmss(t: f64) -> String {
    format!("{}:{:02}", (t / 60.0).floor() as i64, (t % 60.0).floor() as i64)
}

/// The first and last few words of lines `idx` (in order).
fn gist(lines: &[Line], idx: &[usize]) -> (String, String) {
    let words: Vec<&str> = idx.iter().flat_map(|&i| lines[i].text.split_whitespace()).collect();
    let head = words.iter().take(12).copied().collect::<Vec<_>>().join(" ");
    let tail = if words.len() > 12 { words[words.len().saturating_sub(8).max(12)..].join(" ") } else { String::new() };
    (head, tail)
}

/// `sequence.tighten`.
fn tighten(s: &mut Session, p: &Value) -> Result<Value> {
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let dur = q.duration();
    let rate = s.sequence_rate();
    // `from`/`to`: only that stretch (a chapter, one short of several) gets shorter
    let scope = match (p.get("from"), p.get("to")) {
        (Some(a), Some(b)) => {
            let a = crate::narration::resolve_time(s, TIGHTEN, a)?;
            let b = match b.as_str().and_then(|t| t.strip_prefix("quote:")).filter(|t| !t.ends_with(":end")) {
                Some(qt) => quote_range(s, TIGHTEN, qt)?.end(),
                None => crate::narration::resolve_time(s, TIGHTEN, b)?,
            };
            if b <= a {
                return Err(bad(TIGHTEN, "`to` must be after `from`"));
            }
            TimeRange::from_bounds(a, b.min(dur))
        }
        _ => TimeRange::from_bounds(Tick::ZERO, dur),
    };
    let len = scope.duration.seconds();
    let need = match (f64_p(p, "target"), f64_p(p, "by")) {
        (Some(t), None) if t > 0.5 && t < len => len - t,
        (None, Some(b)) if b > 0.0 && b < len - 0.5 => b,
        (Some(t), None) if t >= len => return Err(bad(TIGHTEN, format!("it is already {len:.1} s, not longer than {t}"))),
        _ => return Err(bad(TIGHTEN, format!("pass target (seconds to end up with) or by (seconds to remove); now {len:.1} s"))),
    };
    let protect_p: Vec<Value> = p.get("protect").and_then(Value::as_array).cloned().unwrap_or_default();
    let protect_of = |s: &Session, shift: &dyn Fn(Tick) -> Tick| -> Result<Vec<TimeRange>> {
        let mut out = Vec::new();
        for v in &protect_p {
            if let Some(t) = v.as_str() {
                out.push(quote_range(s, TIGHTEN, t)?);
            } else if let (Some(a), Some(b)) = (v.get("from").and_then(Value::as_f64), v.get("to").and_then(Value::as_f64)) {
                out.push(TimeRange::from_bounds(shift(Tick::from_seconds_f64(a)), shift(Tick::from_seconds_f64(b))));
            }
        }
        Ok(out)
    };
    let mut protect = protect_of(s, &|t| t)?;
    // joins Claude set by hand (`cut.join`): their pauses are never shortened
    if let Some(seq) = s.state.active_sequence {
        let mine = crate::cut_framework::set_by_you(s, seq);
        protect.extend(
            crate::cut_framework::joins(s, seq)
                .iter()
                .filter(|j| mine.contains(&j.key()))
                .map(|j| TimeRange::from_bounds(Tick::from_seconds_f64((j.at - 1.0).max(0.0)), Tick::from_seconds_f64(j.at + 1.0))),
        );
    }
    let free_in = |r: &TimeRange, scope: &TimeRange, protect: &[TimeRange]| {
        r.start >= scope.start && r.end() <= scope.end() && !protect.iter().any(|x| x.start < r.end() && r.start < x.end())
    };
    let free = |r: &TimeRange| free_in(r, &scope, &protect);
    let words = crate::transcript::sequence_words(s);
    // shots without speech (V1), for their tails
    let shots: Vec<(Tick, Tick)> = q
        .video_tracks
        .first()
        .into_iter()
        .flat_map(|t| &t.items)
        .filter(|c| c.enabled)
        .map(|c| (c.start, c.end()))
        .filter(|(a, b)| !words.iter().any(|w| w.start < *b && *a < w.end))
        .filter(|(a, b)| (*b - *a).seconds() > 1.6)
        .collect();
    let snap = bool_p(p, "snap").unwrap_or(true);
    let keys = if snap {
        let list = crate::edit_list::edit_list(s, &json!({}))?;
        Some(crate::audio_snap::join_keys(&list))
    } else {
        None
    };
    let base = (s.project.clone(), s.history.clone());
    let dirty0 = s.is_dirty();
    let undo0 = s.history.undo.len();
    // within this much of the target counts as reached (a pause is the smallest step)
    let tol = (need * 0.05).max(0.3);
    // 1) pauses, longest first, as many as the target needs after the snap gives some back
    let mut pauses: Vec<TimeRange> = if words.is_empty() {
        vec![]
    } else {
        tx::find_pauses(&words, Tick::from_seconds_f64(0.35), Tick::from_seconds_f64(0.15), rate).into_iter().filter(free).collect()
    };
    pauses.sort_by(|a, b| b.duration.cmp(&a.duration).then(a.start.cmp(&b.start)));
    let planned = |k: usize| pauses[..k].iter().map(|r| r.duration.seconds()).sum::<f64>();
    let first_k = |want: f64| (1..=pauses.len()).find(|&k| planned(k) >= want).unwrap_or(pauses.len());
    let mut tried: std::collections::BTreeMap<usize, f64> = std::collections::BTreeMap::new();
    let mut k = first_k(need);
    let (mut last, mut last_report) = (0usize, None);
    let (mut lo, mut hi) = (0usize, usize::MAX);
    for _ in 0..8 {
        if k == 0 || tried.contains_key(&k) {
            break;
        }
        let (real, rep) = try_cut(s, &base, &pauses[..k], keys.as_ref())?;
        tried.insert(k, real);
        (last, last_report) = (k, rep);
        if (real - need).abs() <= tol {
            break;
        }
        if real < need {
            lo = k;
            if k == pauses.len() {
                break;
            }
            // what the snap kept of the planned seconds, to guess how many more pauses it takes
            let ratio = (real / planned(k)).clamp(0.2, 1.0);
            k = first_k(need / ratio).max(k + 1).min(hi.saturating_sub(1).max(k + 1));
        } else {
            hi = k;
            if k <= lo + 1 {
                break;
            }
            k = (lo + k).div_ceil(2);
        }
    }
    // the attempt to keep: the smallest one within reach of the target, else the one that removed most
    let pick = tried.iter().filter(|(_, r)| **r >= need - tol).map(|(k, _)| *k).next().or_else(|| tried.keys().next_back().copied()).unwrap_or(0);
    let mut cut: Vec<TimeRange> = pauses[..pick].to_vec();
    let pauses_real = tried.get(&pick).copied().unwrap_or(0.0);
    // 2) tails of shots without speech (V1), evenly, keeping at least 1.5 s of each
    let mut tails = Vec::new();
    let left = need - pauses_real;
    if left > tol {
        let spare: f64 = shots.iter().map(|(a, b)| (*b - *a).seconds() - 1.5).sum();
        if spare > 0.0 {
            let k = (left / spare).min(1.0);
            for (a, b) in shots {
                let c = ((b - a).seconds() - 1.5) * k;
                let tr = TimeRange::from_bounds(rate.snap(b - Tick::from_seconds_f64(c)), b);
                if tr.duration > Tick::ZERO && free(&tr) {
                    cut.push(tr);
                    tails.push(json!([r2(a.seconds()), r2(tr.duration.seconds())]));
                }
            }
        }
    }
    // the state left is the last attempt; cut again only when the kept one is another
    let (removed, report) = if tails.is_empty() && last == pick { (pauses_real, last_report) } else { try_cut(s, &base, &cut, keys.as_ref())? };
    let reached = removed >= need - tol;
    // one undo step for the whole command
    if s.history.undo.len() > undo0 + 1 {
        s.history.undo.truncate(undo0 + 1);
    }
    let mut out = json!({
        "before_s": r2(len),
        "after_s": r2(len - removed),
        "asked_s": r2(need),
        "removed_s": r2(removed),
        "sequence_s": r2(seq_len(s)),
        "pauses": {"count": pick, "of": pauses.len(), "s": r2(pauses_real) + 0.0},
        "shotTails": tails,
        "cuts": tx::merge_ranges(cut.clone()).len(),
    });
    if let Some(r) = report {
        out["snap"] = json!({"cuts": r.cuts, "moved": r.moved, "edges": r.edges, "why": r.why});
    }
    let mut relay: Vec<String> = Vec::new();
    if reached {
        out["summary"] =
            json!(format!("removed {removed:.1} s (asked {need:.1} s): {pick} pauses shortened{}", if tails.is_empty() { "" } else { ", shot tails trimmed" }));
    } else {
        // 3) the rest is a choice of content: offer it, do not make it
        let rest = need - removed;
        out["cleanFloor"] = json!(true);
        let after = (s.project.clone(), s.history.clone());
        let words_now = crate::transcript::sequence_words(s);
        let rate = s.sequence_rate();
        let lines = lines_of(s, &words_now, rate);
        // the scope and protected ranges where they are now (a time moves with the word nearest after it)
        let old_new: Vec<(Tick, Tick)> = {
            let now: std::collections::HashMap<(ItemId, usize), Tick> = words_now.iter().map(|w| ((w.item, w.index), w.start)).collect();
            words.iter().filter_map(|w| now.get(&(w.item, w.index)).map(|t| (w.start, *t))).collect()
        };
        let shift = |t: Tick| match old_new.iter().find(|(o, _)| *o >= t) {
            Some((o, n)) => Tick(n.0 - (o.0 - t.0)).max(Tick::ZERO),
            None => Tick(t.0 - Tick::from_seconds_f64(removed).0).max(Tick::ZERO),
        };
        let scope_now = TimeRange::from_bounds(scope.start, (scope.end() - Tick::from_seconds_f64(removed)).max(scope.start));
        let protect_now = protect_of(s, &shift)?;
        let ok: Vec<bool> = lines.iter().map(|l| l.range.duration > Tick::ZERO && free_in(&l.range, &scope_now, &protect_now)).collect();
        let lines_in: Vec<usize> = (0..lines.len()).filter(|&i| lines[i].range.start >= scope_now.start && lines[i].range.end() <= scope_now.end()).collect();
        let sub: Vec<Line> = lines_in
            .iter()
            .map(|&i| Line { range: lines[i].range, text: lines[i].text.clone(), speaker: lines[i].speaker, norm: lines[i].norm.clone() })
            .collect();
        let sub_ok: Vec<bool> = lines_in.iter().map(|&i| ok[i]).collect();
        let keys_now = keys.as_ref().map(|_| crate::edit_list::edit_list(s, &json!({})).map(|l| crate::audio_snap::join_keys(&l))).transpose()?;
        let mut options = Vec::new();
        for (n, (kind, what, ranges, idx)) in structural_candidates(&sub, &sub_ok, rest).into_iter().enumerate() {
            // what it really saves, measured the same way (cut, snap) and then put back
            let (saved, _) = try_cut(s, &after, &ranges, keys_now.as_ref())?;
            restore(s, &after);
            let id = ["A", "B", "C"][n.min(2)];
            let (starts, ends) = gist(&sub, &idx);
            let list: Vec<Value> = ranges.iter().map(|r| json!({"from": r2(r.start.seconds()), "to": r2(r.end().seconds())})).collect();
            let call = json!(["sequence.rippleDelete", {"ranges": list}]);
            relay.push(format!(
                "{id}) {saved:.1} s: {what}: \"{starts}{}\" -> sequence.rippleDelete ranges={}",
                if ends.is_empty() { String::new() } else { format!(" ... {ends}") },
                serde_json::to_string(&list).unwrap_or_default()
            ));
            options.push(
                json!({"id": id, "kind": kind, "s": r2(saved), "reaches": saved >= rest - tol, "what": what, "starts": starts, "ends": ends, "apply": call}),
            );
        }
        let head = format!(
            "removed {removed:.1} s cleanly (asked {need:.1} s): {pick} of {} pauses shortened{}; this is as tight as it gets without cutting content.",
            pauses.len(),
            if tails.is_empty() { "" } else { ", shot tails trimmed" }
        );
        let ask = if options.is_empty() {
            format!("To lose the other {rest:.1} s, something said has to go, and no whole stretch outside `protect` fits: ask the user what may go.")
        } else {
            format!("To lose the other {rest:.1} s, something said has to go. Ask the user which (do not pick one silently); each is one call:")
        };
        relay.splice(0..0, [head.clone(), ask]);
        out["summary"] = json!(head);
        out["options"] = json!(options);
        out["relay"] = json!(relay);
    }
    if bool_p(p, "dryRun").unwrap_or(false) {
        restore(s, &base);
        if !dirty0 {
            s.saved_revision = s.revision;
        }
        out["dryRun"] = json!(true);
    }
    Ok(out)
}

/// `t`, or the clip edge within two frames of it (so a range typed from rounded seconds never leaves a
/// sliver of a clip behind).
pub(crate) fn snap_edge(q: &Sequence, t: Tick, frame: Tick) -> Tick {
    q.all_tracks()
        .flat_map(|tr| &tr.items)
        .flat_map(|c| [c.start, c.end()])
        .filter(|e| (e.0 - t.0).abs() <= 2 * frame.0)
        .min_by_key(|e| (e.0 - t.0).abs())
        .unwrap_or(t)
}

// ------------------------------------------------------------------ sequence.move

fn range_p(s: &Session, p: &Value) -> Result<TimeRange> {
    if let Some(qt) = str_p(p, "quote") {
        // the quoted words, through to the end of that sentence when `sentence` is true
        return quote_range(s, MOVE, qt);
    }
    let (Some(a), Some(b)) = (p.get("from"), p.get("to")) else {
        return Err(bad(MOVE, "need from and to (seconds, \"marker:<ref>\" or \"quote:<words>\") or quote"));
    };
    let a = crate::narration::resolve_time(s, MOVE, a)?;
    let b = match b.as_str().and_then(|t| t.strip_prefix("quote:")) {
        Some(qt) => quote_range(s, MOVE, qt.trim_end_matches(":end"))?.end(),
        None => crate::narration::resolve_time(s, MOVE, b)?,
    };
    if b <= a {
        return Err(bad(MOVE, "`to` must be after `from`"));
    }
    Ok(TimeRange::from_bounds(a, b))
}

/// Where a moved range goes: "start", "end", seconds, "before:<quote>", "after:<quote>" or a time ref.
fn dest_p(s: &Session, v: &Value, end: Tick) -> Result<Tick> {
    match v.as_str() {
        Some("start") => Ok(Tick::ZERO),
        Some("end") => Ok(end),
        Some(t) if t.starts_with("before:") => Ok(quote_range(s, MOVE, &t[7..])?.start),
        Some(t) if t.starts_with("after:") => Ok(quote_range(s, MOVE, &t[6..])?.end()),
        _ => crate::narration::resolve_time(s, MOVE, v),
    }
}

/// New time of `t` when `[a, b)` moves to `d` (d outside it).
pub(crate) fn remap(t: Tick, a: Tick, b: Tick, d: Tick) -> Tick {
    let len = b - a;
    if d <= a {
        if t >= a && t < b {
            d + (t - a)
        } else if t >= d && t < a {
            t + len
        } else {
            t
        }
    } else if t >= a && t < b {
        d - len + (t - a)
    } else if t >= b && t < d {
        t - len
    } else {
        t
    }
}

pub(crate) fn move_range(q: &mut Sequence, r: TimeRange, d: Tick, ctx: &mut edit::EditCtx) {
    let (a, b) = (r.start, r.end());
    let tracks: Vec<_> = q.all_tracks().filter(|t| !t.locked).map(|t| t.id).collect();
    let ctracks: Vec<_> = q.caption_tracks.iter().filter(|t| !t.locked).map(|t| t.id).collect();
    for t in [a, b, d] {
        edit::razor(q, &tracks, t, ctx);
        edit::captions::split_captions_at(q, &ctracks, t, ctx);
    }
    for t in q.all_tracks_mut().filter(|t| tracks.contains(&t.id)) {
        for it in &mut t.items {
            it.start = remap(it.start, a, b, d);
        }
        t.items.sort_by_key(|i| i.start);
    }
    for t in q.caption_tracks.iter_mut().filter(|t| ctracks.contains(&t.id)) {
        for c in &mut t.captions {
            c.start = remap(c.start, a, b, d);
        }
        t.captions.sort_by_key(|c| c.start);
    }
    for m in &mut q.markers {
        m.start = remap(m.start, a, b, d);
    }
    q.markers.sort_by_key(|m| m.start);
}

/// `sequence.move`.
fn move_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    let r = range_p(s, p)?;
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let end = q.duration();
    let rate = s.sequence_rate();
    // an end inside a word moves to the nearer edge of that word, so no word is cut in half
    let words = crate::transcript::sequence_words(s);
    let edge = |t: Tick| match words.iter().find(|w| w.start < t && t < w.end) {
        Some(w) if t - w.start < w.end - t => w.start,
        Some(w) => w.end,
        None => t,
    };
    let fd = rate.frame_duration();
    let (a, b) = (snap_edge(q, rate.snap_nearest(edge(r.start)), fd), snap_edge(q, rate.snap_nearest(edge(r.end())), fd).min(end));
    // the pause between an edge and its clip's own edge (no words, under half a second) goes with the range: no
    // wordless sliver of the take is left behind to sound at a join
    let quiet = |x: Tick, y: Tick| y - x < Tick::from_seconds_f64(0.5) && !words.iter().any(|w| w.start < y && w.end > x);
    let clips = || q.audio_tracks.iter().flat_map(|tr| &tr.items).filter(|c| c.enabled);
    let a = clips().filter(|c| c.start < a && c.end() > a && quiet(c.start, a)).map(|c| c.start).max().unwrap_or(a);
    let b = clips().filter(|c| c.start < b && c.end() > b && c.end() <= end && quiet(b, c.end())).map(|c| c.end()).min().unwrap_or(b);
    let r = TimeRange::from_bounds(a, b);
    let at = p.get("at").or_else(|| p.get("dest")).ok_or_else(|| bad(MOVE, "need at: \"start\", \"end\", seconds, \"before:<quote>\" or \"after:<quote>\""))?;
    let d = rate.snap(dest_p(s, at, end)?.min(end));
    if d > r.start && d < r.end() {
        return Err(bad(MOVE, format!("`at` ({:.2} s) is inside the moved range {:.2}-{:.2} s", d.seconds(), r.start.seconds(), r.end().seconds())));
    }
    if d == r.start || d == r.end() {
        return Err(bad(MOVE, "the range is already there"));
    }
    s.edit_sequence_copies("Move Range", |q, ctx, _| {
        move_range(q, r, d, ctx);
        Ok(())
    })?;
    let new_start = remap(r.start, r.start, r.end(), d);
    let words = crate::transcript::sequence_words(s);
    let first: Vec<&str> = words.iter().filter(|w| w.start >= new_start).take(10).map(|w| w.text.as_str()).collect();
    // the three joins the move made: either side of the moved range, and where it was taken out
    let gap = if d < r.start { r.end() } else { r.start };
    Ok(json!({
        "seams": [r2(new_start.seconds()), r2((new_start + r.duration).seconds()), r2(gap.seconds())],
        "moved": [r2(r.start.seconds()), r2(r.end().seconds())],
        "now_at": [r2(new_start.seconds()), r2((new_start + r.duration).seconds())],
        "length_s": r2(r.duration.seconds()),
        "duration_s": r2(s.active_sequence().map_or(0.0, |q| q.duration().seconds())),
        "starts_with": first.join(" "),
    }))
}

// ------------------------------------------------------------------ insert gap (cards at the start)

/// Open a gap of `len` at `t` on every unlocked track: clips there are cut, everything from `t` on
/// (clips, graphics, captions, markers) moves later by `len`.
pub(crate) fn insert_gap(q: &mut Sequence, t: Tick, len: Tick, ctx: &mut edit::EditCtx) {
    let tracks: Vec<_> = q.all_tracks().filter(|t| !t.locked).map(|t| t.id).collect();
    let ctracks: Vec<_> = q.caption_tracks.iter().filter(|t| !t.locked).map(|t| t.id).collect();
    edit::razor(q, &tracks, t, ctx);
    edit::captions::split_captions_at(q, &ctracks, t, ctx);
    for tr in q.all_tracks_mut().filter(|x| tracks.contains(&x.id)) {
        for it in tr.items.iter_mut().filter(|i| i.start >= t) {
            it.start += len;
        }
    }
    for tr in q.caption_tracks.iter_mut().filter(|x| ctracks.contains(&x.id)) {
        for c in tr.captions.iter_mut().filter(|c| c.start >= t) {
            c.start += len;
        }
    }
    for m in q.markers.iter_mut().filter(|m| m.start >= t) {
        m.start += len;
    }
}

/// `at` of `graphics.make.*`: "start", "end", "before:<quote>", "after:<quote>", seconds or a time ref.
pub(crate) fn place_time(s: &Session, cmd: &str, v: &Value) -> Result<Tick> {
    let end = s.active_sequence().ok_or(EngineError::NoSequence)?.duration();
    match v.as_str() {
        Some("start") => Ok(Tick::ZERO),
        Some("end") => Ok(end),
        Some(t) if t.starts_with("before:") => Ok(quote_range(s, cmd, &t[7..])?.start),
        Some(t) if t.starts_with("after:") => Ok(quote_range(s, cmd, &t[6..])?.end()),
        _ => crate::narration::resolve_time(s, cmd, v),
    }
}

// ------------------------------------------------------------------ sequence.speed

const SPEED: &str = "sequence.speed";

/// `sequence.speed`: a stretch plays `factor` times faster (or slower); everything after it moves up
/// (or back), captions and graphics inside keep their place in the action.
fn speed_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    let factor = f64_p(p, "factor").or_else(|| f64_p(p, "speed")).filter(|f| (0.1..=20.0).contains(f) && (*f - 1.0).abs() > 1e-6);
    let factor = factor.ok_or_else(|| bad(SPEED, "factor: 0.1-20 (2 = twice as fast), not 1"))?;
    let r = range_p(s, p).map_err(|_| bad(SPEED, "need from and to (seconds, \"marker:<ref>\" or \"quote:<words>\") or quote"))?;
    let rate = s.sequence_rate();
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let before = q.duration();
    let (a, b) = (snap_edge(q, rate.snap_nearest(r.start), rate.frame_duration()), snap_edge(q, rate.snap_nearest(r.end()), rate.frame_duration()).min(before));
    let len = b - a;
    let new_len = rate.snap_nearest(Tick((len.0 as f64 / factor).round() as i64));
    let graphic_items: std::collections::HashSet<ItemId> = s.project.podcast_graphics.keys().copied().collect();
    let map = move |t: Tick| -> Tick {
        if t <= a {
            t
        } else if t < b {
            a + Tick(((t - a).0 as f64 / factor).round() as i64)
        } else {
            t - len + new_len
        }
    };
    let mut sped = 0;
    s.edit_sequence_copies("Change Speed", |q, ctx, _| {
        let tracks: Vec<_> = q.all_tracks().filter(|t| !t.locked).map(|t| t.id).collect();
        let ctracks: Vec<_> = q.caption_tracks.iter().filter(|t| !t.locked).map(|t| t.id).collect();
        for t in [a, b] {
            edit::razor(q, &tracks, t, ctx);
        }
        for tr in q.all_tracks_mut().filter(|x| tracks.contains(&x.id)) {
            for it in &mut tr.items {
                let inside = it.start >= a && it.end() <= b;
                if inside && !graphic_items.contains(&it.item) && it.frame_hold.is_none() && it.speed > 0.0 {
                    let end = map(it.end());
                    it.start = map(it.start);
                    it.duration = end - it.start;
                    it.speed *= factor;
                    sped += 1;
                } else if inside {
                    // a graphic keeps its length, at its new place (shortened to fit)
                    it.start = map(it.start);
                    it.duration = it.duration.min(map(b) - it.start).max(rate.frame_duration());
                } else {
                    it.start = map(it.start);
                }
            }
            tr.items.sort_by_key(|i| i.start);
        }
        for tr in q.caption_tracks.iter_mut().filter(|x| ctracks.contains(&x.id)) {
            for c in &mut tr.captions {
                let end = map(c.start + c.duration);
                c.start = map(c.start);
                c.duration = (end - c.start).max(rate.frame_duration());
            }
        }
        for m in &mut q.markers {
            m.start = map(m.start);
        }
        Ok(())
    })?;
    if sped == 0 {
        return Err(bad(SPEED, format!("no clips in {:.2}-{:.2} s to change", a.seconds(), b.seconds())));
    }
    let after = s.active_sequence().map_or(Tick::ZERO, |q| q.duration());
    Ok(json!({"range": [r2(a.seconds()), r2(b.seconds())], "now": [r2(a.seconds()), r2((a + new_len).seconds())], "factor": factor, "clips": sped,
        "before_s": r2(before.seconds()), "after_s": r2(after.seconds())}))
}

// ------------------------------------------------------------------ multicam.setLayout

const LAYOUT: &str = "multicam.setLayout";

/// `multicam.setLayout`: over a stretch of a camera-switched edit (`multicam.autoSwitch`), show both
/// cameras side by side, one in a corner (pip), or one camera alone. Camera tracks = the video tracks
/// with footage (not graphics) in the range, in track order.
fn set_layout(s: &mut Session, p: &Value) -> Result<Value> {
    let layout = str_p(p, "layout").unwrap_or("").to_lowercase().replace(['-', '_', ' '], "");
    let layout = match layout.as_str() {
        "sidebyside" | "split" | "both" => "split",
        "pip" | "pictureinpicture" => "pip",
        "single" | "one" | "camera" => "single",
        _ => return Err(bad(LAYOUT, "layout: sideBySide, pip or single")),
    };
    let r = range_p(s, p).map_err(|_| bad(LAYOUT, "need from and to (seconds, \"marker:<ref>\" or \"quote:<words>\")"))?;
    let rate = s.sequence_rate();
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let (a, b) =
        (snap_edge(q, rate.snap_nearest(r.start), rate.frame_duration()), snap_edge(q, rate.snap_nearest(r.end()), rate.frame_duration()).min(q.duration()));
    let (w, h) = (f64::from(q.settings.width), f64::from(q.settings.height));
    let graphic_items: std::collections::HashSet<ItemId> = s.project.podcast_graphics.keys().copied().collect();
    let cams: Vec<usize> = q
        .video_tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| !t.locked && t.items.iter().any(|c| c.start < b && a < c.end() && !graphic_items.contains(&c.item)))
        .map(|(i, _)| i)
        .collect();
    if cams.len() < 2 && layout != "single" {
        return Err(bad(LAYOUT, format!("needs two camera tracks with footage in {:.1}-{:.1} s; found {}", a.seconds(), b.seconds(), cams.len())));
    }
    // single: the asked camera (1-based track order), else the one shown most in the range
    let shown = |q: &Sequence, ti: usize| -> i64 {
        q.video_tracks[ti].items.iter().filter(|c| c.enabled && c.start < b && a < c.end()).map(|c| (c.end().min(b) - c.start.max(a)).0).sum()
    };
    let pick = match p.get("camera").and_then(Value::as_u64) {
        Some(n) if n >= 1 && (n as usize) <= cams.len() => cams[n as usize - 1],
        Some(_) => return Err(bad(LAYOUT, format!("camera: 1-{}", cams.len()))),
        None => *cams.iter().max_by_key(|ti| shown(q, **ti)).unwrap_or(&0),
    };
    // side by side / pip with three or more camera tracks: the two cameras the edit shows most over the whole
    // sequence (the people), not the first two tracks (often a program mix / wide and one camera)
    let pair: Vec<usize> = if cams.len() > 2 {
        let whole =
            |ti: usize| -> i64 { q.video_tracks[ti].items.iter().filter(|c| c.enabled && !graphic_items.contains(&c.item)).map(|c| c.duration.0).sum() };
        let mut by: Vec<usize> = cams.clone();
        by.sort_by_key(|ti| (std::cmp::Reverse(whole(*ti)), std::cmp::Reverse(shown(q, *ti)), *ti));
        let mut two = by[..2].to_vec();
        two.sort_unstable();
        two
    } else {
        cams.iter().copied().take(2).collect()
    };
    let mut n = 0;
    s.edit_sequence("Multi-Camera Layout", |q, ctx, _| {
        let ids: Vec<_> = cams.iter().map(|i| q.video_tracks[*i].id).collect();
        for t in [a, b] {
            edit::razor(q, &ids, t, ctx);
        }
        for ti in &cams {
            for it in q.video_tracks[*ti].items.iter_mut().filter(|c| c.start >= a && c.end() <= b && !graphic_items.contains(&c.item)) {
                // back to full frame first (no crop, centred, full size)
                it.effects.retain(|e| e.effect != "crop");
                if let Some(m) = it.effects.iter_mut().find(|e| e.effect == "motion") {
                    if let Some(pp) = m.param_mut("position") {
                        pp.value = assembly_project::ParamValue::Vec2(assembly_geom::Vec2 { x: w / 2.0, y: h / 2.0 });
                    }
                    if let Some(pp) = m.param_mut("scale")
                        && matches!(pp.value, assembly_project::ParamValue::Float(x) if x < 99.0)
                    {
                        pp.value = assembly_project::ParamValue::Float(100.0);
                    }
                }
                match layout {
                    "single" => it.enabled = *ti == pick,
                    _ => {
                        let side = pair.iter().position(|x| x == ti);
                        it.enabled = side.is_some();
                        if let Some(k) = side {
                            crate::multicam_auto::lay_out(it, k == 0, layout == "pip", (w, h));
                        }
                    }
                }
                n += 1;
            }
        }
        Ok(())
    })?;
    if n == 0 {
        return Err(bad(LAYOUT, "no camera clips in that range"));
    }
    let mut out = json!({"range": [r2(a.seconds()), r2(b.seconds())], "layout": layout, "clips": n, "cameraTracks": cams.iter().map(|i| format!("V{}", i + 1)).collect::<Vec<_>>()});
    // graphics over the stretch were placed for the old framing: name them so they get a look
    let over: Vec<String> = sequence_graphics(s)
        .into_iter()
        .filter(|g| s.active_sequence().and_then(|q| q.find_item(g.1)).is_some_and(|(_, c)| c.start < b && a < c.end()))
        .map(|g| format!("{} @{}", g.2.chars().take(40).collect::<String>(), r2(g.3)))
        .collect();
    if !over.is_empty() {
        out["graphicsInRange"] = json!(over);
    }
    if layout == "single" {
        out["camera"] = json!(format!("V{}", pick + 1));
    } else {
        out["shown"] = json!(pair.iter().map(|i| format!("V{}", i + 1)).collect::<Vec<_>>());
    }
    Ok(out)
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: STYLE,
            label: "Set Style Everywhere",
            menu: &[],
            shortcut: None,
            params: r##"{target: "captions"|"lowerThirds"|"titles"|"graphics"|"all" (default all), size?: "+30%"|"-20%"|"130%"|"bigger"|px, position?: "up"|"down"|"top"|"middle"|"bottom"|"safe" (clear of a vertical short's app buttons and caption area)|y share 0.05-0.95, accent?: "#rrggbb"|green|red|blue|orange|yellow|purple|pink|teal (swaps the dominant accent colour of the matched graphics, and the caption highlight), from?: "#rrggbb" (the colour to swap, default detected), font?: str (captions)} every matching caption track and graphic of the active sequence in one undo step; a graphic grows from the frame edge it sits against; returns each item changed with before/after boxes; fails when nothing matched"##,
            enabled: has_seq,
            run: style_set,
            journal: true,
        },
        CommandSpec {
            id: REPLACE,
            label: "Replace Text Everywhere",
            menu: &[],
            shortcut: None,
            params: r##"{find: str, with: str, in?: "all"|"captions"|"graphics"|"transcript"} whole words, any case (a capitalised match stays capitalised), in every caption, every graphic text of the active sequence and the transcript (word for word), one undo step; returns counts per place; fails when nothing matched"##,
            enabled: has_seq,
            run: text_replace,
            journal: true,
        },
        CommandSpec {
            id: TIGHTEN,
            label: "Tighten to Length",
            menu: &[],
            shortcut: None,
            params: r##"{target?: seconds (length to end up with) | by?: seconds (to remove), from?, to? (only that stretch: seconds, "marker:<ref>" or "quote:<words>"), protect?: ["quote words"|{from,to}], dryRun?: bool, snap?: bool (default true)} shorter in one ripple (one undo step) on every track, captions/graphics/music/markers in sync, cutting nothing that is said: pauses (longest first) and tails of shots without speech, every cut snapped to a clean point and measured after the snap; returns before_s, after_s, asked_s, removed_s (real), pauses {count, of, s}, shotTails, snap. When the target is past the clean floor it does not force it: cleanFloor: true, options [{id, kind: repeats|stretch, s (real seconds), reaches, what, starts, ends, apply: ["sequence.rippleDelete", {ranges}]}] (whole repeated lines or stretches that would cover the rest, least loss first) and relay (lines to show the user: ask which option, never apply one silently)"##,
            enabled: has_seq,
            run: tighten,
            journal: true,
        },
        CommandSpec {
            id: MOVE,
            label: "Move Range",
            menu: &[],
            shortcut: None,
            params: r##"{from, to (seconds, "marker:<ref>" or "quote:<words>") | quote: "words", at: "start"|"end"|seconds|"before:<quote>"|"after:<quote>"} moves that stretch of the timeline, with every clip, graphic, caption and marker on it, and closes up behind it; one undo step; returns moved, now_at, starts_with (first words at the new place)"##,
            enabled: has_seq,
            run: move_cmd,
            journal: true,
        },
        CommandSpec {
            id: SPEED,
            label: "Change Speed of Range",
            menu: &[],
            shortcut: None,
            params: r##"{from, to (seconds, "marker:<ref>" or "quote:<words>") | quote, factor: 0.1-20 (2 = twice as fast)} every clip in the stretch plays faster/slower, everything after moves up (or back), captions and markers follow, graphics keep their length; one undo step; returns range, now, before_s, after_s"##,
            enabled: has_seq,
            run: speed_cmd,
            journal: true,
        },
        CommandSpec {
            id: LAYOUT,
            label: "Multi-Camera Layout for Range",
            menu: &[],
            shortcut: None,
            params: r##"{from, to (seconds, "marker:<ref>" or "quote:<words>"), layout: "sideBySide"|"pip"|"single", camera?: 1-based camera track (single; default the one shown most)} on a camera-switched edit (multicam.autoSwitch): both cameras side by side (each cropped to half), one in a corner, or one camera, for that stretch; one undo step"##,
            enabled: has_seq,
            run: set_layout,
            journal: true,
        },
    ]
}

// ------------------------------------------------------------------ cut.shorter (lane A framework)

/// `cut.shorter`: "N seconds shorter" as a menu of clean candidates, each measured from the same state (cut, snapped,
/// put back): long pauses, fillers with a gap, repeated lines and loosely tied stretches, whole sentences. With
/// `pick` the chosen ones are cut together (one undo step). See [`crate::cut_framework`].
pub(crate) fn cut_shorter(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "cut.shorter";
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let dur = q.duration();
    let scope = match (p.get("from"), p.get("to")) {
        (Some(a), Some(b)) => {
            let a = crate::narration::resolve_time(s, CMD, a)?;
            let b = match b.as_str().and_then(|t| t.strip_prefix("quote:")).filter(|t| !t.ends_with(":end")) {
                Some(qt) => quote_range(s, CMD, qt)?.end(),
                None => crate::narration::resolve_time(s, CMD, b)?,
            };
            if b <= a {
                return Err(bad(CMD, "`to` must be after `from`"));
            }
            TimeRange::from_bounds(a, b.min(dur))
        }
        _ => TimeRange::from_bounds(Tick::ZERO, dur),
    };
    let len = scope.duration.seconds();
    let need = match (f64_p(p, "target"), f64_p(p, "by")) {
        (Some(t), None) if t > 0.5 && t < len => len - t,
        (None, Some(b)) if b > 0.0 && b < len - 0.5 => b,
        _ => return Err(bad(CMD, format!("pass by (seconds to remove) or target (seconds to end up with); now {len:.1} s"))),
    };
    let rate = s.sequence_rate();
    let words = crate::transcript::sequence_words(s);
    if words.is_empty() {
        return Err(bad(CMD, "the sequence has no transcript: nothing to measure (media.transcribe first)"));
    }
    // joins Claude set by hand stay as they are: the pauses around them are not candidates
    let mine = crate::cut_framework::set_by_you(s, seq_id);
    let protect: Vec<TimeRange> = crate::cut_framework::joins(s, seq_id)
        .iter()
        .filter(|j| mine.contains(&j.key()))
        .map(|j| TimeRange::from_bounds(Tick::from_seconds_f64((j.at - 1.0).max(0.0)), Tick::from_seconds_f64(j.at + 1.0)))
        .collect();
    let free = |r: &TimeRange| r.start >= scope.start && r.end() <= scope.end() && !protect.iter().any(|x| x.start < r.end() && r.start < x.end());
    // candidates: (kind, ranges, words)
    let mut cands: Vec<(&'static str, Vec<TimeRange>, String)> = Vec::new();
    let mut pauses: Vec<TimeRange> =
        tx::find_pauses(&words, Tick::from_seconds_f64(0.35), Tick::from_seconds_f64(0.15), rate).into_iter().filter(|r| free(r)).collect();
    pauses.sort_by(|a, b| b.duration.cmp(&a.duration).then(a.start.cmp(&b.start)));
    for r in pauses.into_iter().take(6) {
        let before = words.iter().rev().find(|w| w.end <= r.start).map_or(String::new(), |w| w.text.clone());
        cands.push(("pause", vec![r], format!("pause after \"{before}\"")));
    }
    let mut fillers = 0;
    for w in &words {
        if fillers >= 6 || !crate::clean_cut::is_sound_filler(&w.text) {
            continue;
        }
        let r = TimeRange::from_bounds(w.start, w.end);
        if free(&r) {
            cands.push(("filler", vec![r], w.text.clone()));
            fillers += 1;
        }
    }
    let lines = lines_of(s, &words, rate);
    let ok: Vec<bool> = lines.iter().map(|l| l.range.duration > Tick::ZERO && free(&l.range)).collect();
    for (kind, _, ranges, idx) in structural_candidates(&lines, &ok, need) {
        let (a, b) = gist(&lines, &idx);
        cands.push((kind, ranges, if b.is_empty() { a } else { format!("{a} ... {b}") }));
    }
    // single sentences, nearest the seconds asked first (never the first or the last line)
    let mut sent: Vec<usize> = (1..lines.len().saturating_sub(1)).filter(|&i| ok[i] && lines[i].range.duration.seconds() <= need + 4.0).collect();
    sent.sort_by(|&a, &b| (lines[a].range.duration.seconds() - need).abs().total_cmp(&(lines[b].range.duration.seconds() - need).abs()));
    for i in sent.into_iter().take(8) {
        cands.push(("sentence", vec![lines[i].range], lines[i].text.clone()));
    }
    // the same stretch offered twice (a one-line "stretch" is that sentence) is listed once
    let mut seen: Vec<Vec<TimeRange>> = Vec::new();
    cands.retain(|c| {
        let dup = seen.contains(&c.1);
        seen.push(c.1.clone());
        !dup
    });
    // measure each from the same state: cut, snap (no air added), the new joins' physics, then put back
    let keys = crate::audio_snap::join_keys(&crate::edit_list::edit_list(s, &json!({}))?);
    let base = (s.project.clone(), s.history.clone());
    let dirty0 = s.is_dirty();
    let mut menu: Vec<(String, &'static str, Vec<TimeRange>, String, f64, bool)> = Vec::new();
    for (kind, ranges, text) in cands {
        let (real, rep) = try_cut(s, &base, &ranges, Some(&keys))?;
        let clean = rep.as_ref().is_none_or(|r| r.rough.is_empty());
        if real >= 0.05 {
            menu.push((String::new(), kind, ranges, text, real, clean));
        }
    }
    restore(s, &base);
    if !dirty0 {
        s.saved_revision = s.revision;
    }
    for (k, m) in menu.iter_mut().enumerate() {
        m.0 = if k < 26 { ((b'A' + k as u8) as char).to_string() } else { format!("A{}", (b'A' + (k - 26) as u8 % 26) as char) };
    }
    let clean_sum = |pred: &dyn Fn(&str) -> bool| menu.iter().filter(|m| m.5 && pred(m.1)).map(|m| m.4).sum::<f64>();
    let no_words = clean_sum(&|k| k == "pause" || k == "filler");
    let all_clean = clean_sum(&|_| true);
    // with pick: cut those together
    if let Some(pick) = p.get("pick").and_then(Value::as_array) {
        let ids: Vec<&str> = pick.iter().filter_map(Value::as_str).collect();
        let mut ranges = Vec::new();
        for id in &ids {
            let m =
                menu.iter().find(|m| m.0 == *id).ok_or_else(|| bad(CMD, format!("pick: no candidate {id} (call cut.shorter without pick for the menu)")))?;
            ranges.extend(m.2.iter().copied());
        }
        let before = seq_len(s);
        let undo0 = s.history.undo.len();
        let (real, _) = try_cut(s, &base, &ranges, Some(&keys))?;
        crate::audio_snap::crossfade_joins(s, seq_id, &keys);
        if s.history.undo.len() > undo0 + 1 {
            s.history.undo.truncate(undo0 + 1);
        }
        return Ok(json!({
            "picked": ids,
            "removed": r2(real),
            "asked": r2(need),
            "duration": [r2(before), r2(seq_len(s))],
            "joins": crate::cut_framework::report(s, seq_id, false),
        }));
    }
    // the closest pick: pauses and fillers first (nothing said goes), then one content candidate if they fall short
    let pf: Vec<&(String, &'static str, Vec<TimeRange>, String, f64, bool)> = menu.iter().filter(|m| m.5 && (m.1 == "pause" || m.1 == "filler")).collect();
    let fill = |start: f64, chosen: &mut Vec<String>| {
        let mut t = start;
        for m in &pf {
            if t >= need - 0.3 {
                break;
            }
            if t + m.4 <= need + 1.0 {
                t += m.4;
                chosen.push(m.0.clone());
            }
        }
        t
    };
    let mut best: (Vec<String>, f64) = {
        let mut c = Vec::new();
        let t = fill(0.0, &mut c);
        (c, t)
    };
    if (best.1 - need).abs() > 1.0 {
        for m in menu.iter().filter(|m| m.5 && m.1 != "pause" && m.1 != "filler") {
            let mut c = vec![m.0.clone()];
            let t = if m.4 >= need - 0.3 { m.4 } else { fill(m.4, &mut c) };
            if (t - need).abs() < (best.1 - need).abs() {
                best = (c, t);
            }
        }
    }
    let mut total = 0.0;
    let items: Vec<Value> = menu
        .iter()
        .map(|m| {
            if m.5 {
                total += m.4;
            }
            json!({"id": m.0, "kind": m.1, "at": r2(m.2.first().map_or(0.0, |r| r.start.seconds())), "seconds": r2(m.4), "words": m.3, "clean": m.5, "total": r2(total)})
        })
        .collect();
    let mut out = json!({
        "asked": r2(need),
        "menu": items,
        "closest": format!("{} = {:.1} s", if best.0.is_empty() { "nothing".to_string() } else { best.0.join("+") }, best.1),
        "apply": "cut.shorter pick=[\"A\",\"C\"] (same by/target)",
    });
    if (best.1 - need).abs() > 1.0 {
        out["note"] = json!(format!(
            "no clean combination lands within 1 s of {need:.1} s: the closest is {:.1} s; shorter units need a cut inside a sentence (sequence.rippleDelete with quote words)",
            best.1
        ));
    }
    let (all_clean, no_words) = (all_clean.max(0.0), no_words.max(0.0));
    if all_clean < need - 0.5 {
        out["floor"] = json!(format!("floor reached: {all_clean:.1} s clean in all; more = a cut that leaves a rough join, or a line not listed"));
    } else if no_words < need - 0.5 {
        out["floor"] = json!(format!("floor reached: {no_words:.1} s clean from pauses and fillers; more = drop a line (sentence/stretch ids)"));
    }
    Ok(out)
}

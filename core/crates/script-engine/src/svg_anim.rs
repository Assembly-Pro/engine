//! Animated SVG files -> the static SVG at one time (`ctx.svgAt(svg, time)`).
//!
//! Common cases only (the subset is listed in CLIP-CONTRACT.md): CSS `@keyframes` animations
//! and SMIL `<animate>`, `<animateTransform>`, `<animateMotion>` and `<set>`. Anything that would
//! make the frame wrong (event begins, keyPoints, unknown animated properties) is an error naming it.
//!
//! The result is the source text with each animated element's attributes rewritten (the new
//! values go into its `style` / geometry attributes), so everything else in the file stays as
//! written and the rasterizer sees an ordinary static SVG.
//!
//! ponytail: a longhand (`animation-delay`) always beats the shorthand, whatever the cascade
//! order; transform lists that differ in shape switch at the midpoint instead of matrix
//! interpolation; `paced` is linear.

use std::collections::HashMap;

use kurbo::Shape as _;
use roxmltree::{Node, NodeId};

type R<T> = Result<T, String>;

fn bad<T>(msg: impl std::fmt::Display) -> R<T> {
    Err(format!("svg animation: {msg}"))
}

const MAX_SYNC_STEPS: u32 = 256;

/// The static SVG at `t` seconds.
pub fn at_time(src: &str, t: f64) -> R<String> {
    let doc = crate::svg::parse_xml(src).map_err(|e| format!("svg animation: invalid SVG: {e}"))?;
    let mut css = String::new();
    for n in doc.descendants().filter(|n| n.has_tag_name("style")) {
        css.extend(n.children().filter_map(|c| c.text()));
        css.push('\n');
    }
    let sheet = Sheet::parse(&css);
    let mut out: HashMap<NodeId, Over> = HashMap::new();
    for n in doc.descendants().filter(|n| n.is_element()) {
        bake_complex_selectors(&sheet, n, &mut out);
    }
    for n in doc.descendants().filter(|n| n.is_element()) {
        match n.tag_name().name() {
            "animate" | "animateTransform" | "animateColor" | "set" => smil(&doc, &sheet, n, t, &mut out)?,
            "animateMotion" => motion(&doc, n, t, &mut out)?,
            _ => {}
        }
    }
    for n in doc.descendants().filter(|n| n.is_element()) {
        css_animations(src, &sheet, n, t, &mut out)?;
    }
    Ok(splice(src, &doc, &out))
}

// ---------------------------------------------------------------- CSS

type Decls = Vec<(String, String)>;

struct Sheet {
    rules: Vec<Rule>,
    keyframes: HashMap<String, Vec<(f64, Decls)>>,
}

struct Rule {
    /// `None`: a selector this subset cannot match (sibling combinators, attribute selectors).
    sel: Option<Vec<Compound>>,
    text: String,
    spec: u32,
    decls: Decls,
}

#[derive(Default)]
struct Compound {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    /// `:nth-child(An+B)` / `:first-child` as (A, B).
    nth: Vec<(i64, i64)>,
    last: bool,
    /// Interactive states (`:hover`): a video never has them.
    never: bool,
    /// The combinator before this compound is `>`.
    child: bool,
}

/// Top-level `prelude { block }` pairs (blocks may nest).
fn blocks(css: &str) -> Vec<(&str, &str)> {
    let mut out = vec![];
    let mut rest = css;
    while let Some(open) = rest.find('{') {
        let mut depth = 0;
        let close = rest[open..].char_indices().find_map(|(i, c)| {
            depth += match c {
                '{' => 1,
                '}' => -1,
                _ => 0,
            };
            (depth == 0).then_some(open + i)
        });
        let close = close.unwrap_or(rest.len());
        out.push((rest[..open].trim(), &rest[(open + 1).min(close)..close]));
        rest = &rest[(close + 1).min(rest.len())..];
    }
    out
}

/// Split on `sep` outside parentheses.
fn split_top(s: &str, sep: impl Fn(char) -> bool) -> Vec<&str> {
    let (mut out, mut depth, mut start) = (vec![], 0, 0);
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            c if depth == 0 && sep(c) => {
                out.push(&s[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out.into_iter().map(str::trim).filter(|s| !s.is_empty()).collect()
}

fn decls(s: &str) -> Decls {
    split_top(s, |c| c == ';')
        .into_iter()
        .filter_map(|d| {
            let (k, v) = d.split_once(':')?;
            let v = v.trim().trim_end_matches("!important").trim();
            Some((k.trim().to_ascii_lowercase(), v.to_string()))
        })
        .collect()
}

fn strip_comments(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("/*") {
        out.push_str(&rest[..i]);
        rest = rest[i + 2..].find("*/").map_or("", |j| &rest[i + 2 + j + 2..]);
    }
    out + rest
}

impl Sheet {
    fn parse(css: &str) -> Sheet {
        let css = strip_comments(css);
        let mut sheet = Sheet { rules: vec![], keyframes: HashMap::new() };
        for (prelude, body) in blocks(&css) {
            if let Some(name) = prelude.strip_prefix("@keyframes").or_else(|| prelude.strip_prefix("@-webkit-keyframes")) {
                let mut stops = vec![];
                for (sel, d) in blocks(body) {
                    let d = decls(d);
                    for o in sel.split(',') {
                        let o = o.trim();
                        let off = match o {
                            "from" => Some(0.0),
                            "to" => Some(1.0),
                            _ => o.strip_suffix('%').and_then(|p| p.trim().parse::<f64>().ok()).map(|p| p / 100.0),
                        };
                        if let Some(off) = off {
                            stops.push((off.clamp(0.0, 1.0), d.clone()));
                        }
                    }
                }
                sheet.keyframes.insert(name.trim().trim_matches(['"', '\'']).to_string(), stops);
            } else if !prelude.starts_with('@') {
                // Other at-rules (@media, @supports) are skipped: a video renders with no
                // preference (so `prefers-reduced-motion` blocks do not stop the animation).
                let d = decls(body);
                for one in prelude.split(',') {
                    let sel = selector(one.trim());
                    let spec = sel.as_ref().map_or(0, |s| s.iter().map(specificity).sum());
                    sheet.rules.push(Rule { sel, text: one.trim().to_string(), spec, decls: d.clone() });
                }
            }
        }
        sheet
    }

    /// Matching rules, lowest priority first.
    fn matching<'s>(&'s self, n: Node) -> Vec<&'s Rule> {
        let mut m: Vec<(usize, &Rule)> = self.rules.iter().enumerate().filter(|(_, r)| r.sel.as_ref().is_some_and(|s| matches(s, n))).collect();
        m.sort_by_key(|(i, r)| (r.spec, *i));
        m.into_iter().map(|(_, r)| r).collect()
    }
}

fn specificity(c: &Compound) -> u32 {
    c.id.is_some() as u32 * 100 + (c.classes.len() + c.nth.len() + c.last as usize) as u32 * 10 + c.tag.is_some() as u32
}

fn selector(s: &str) -> Option<Vec<Compound>> {
    let mut out = vec![];
    let mut child = false;
    for tok in s.replace('>', " > ").split_whitespace() {
        if tok == ">" {
            child = true;
            continue;
        }
        let mut c = compound(tok)?;
        c.child = std::mem::take(&mut child);
        out.push(c);
    }
    (!out.is_empty()).then_some(out)
}

fn compound(s: &str) -> Option<Compound> {
    if s.contains(['[', '+', '~']) {
        return None;
    }
    let mut c = Compound::default();
    let mut rest = s;
    let word_end = |r: &str| r.find(['.', '#', ':']).unwrap_or(r.len());
    let end = word_end(rest);
    if end > 0 && &rest[..end] != "*" {
        c.tag = Some(rest[..end].to_string());
    }
    rest = &rest[end..];
    while let Some(kind) = rest.chars().next() {
        rest = &rest[kind.len_utf8()..];
        if kind == ':' {
            let (name, arg, after) = match rest.find('(') {
                Some(i) if i < word_end(rest) || !rest[..i].contains(['.', '#', ':']) => {
                    let close = rest.find(')').filter(|c| *c > i)?;
                    (&rest[..i], Some(rest[i + 1..close].trim()), &rest[close + 1..])
                }
                _ => {
                    let e = word_end(rest);
                    (&rest[..e], None, &rest[e..])
                }
            };
            rest = after;
            match (name, arg) {
                ("first-child", None) => c.nth.push((0, 1)),
                ("last-child", None) => c.last = true,
                ("nth-child", Some(a)) => c.nth.push(an_b(a)?),
                ("hover" | "focus" | "active" | "focus-visible" | "focus-within" | "visited" | "target", None) => c.never = true,
                ("root", None) => c.tag = Some("svg".into()),
                _ => return None,
            }
            continue;
        }
        let e = word_end(rest);
        let word = rest[..e].to_string();
        rest = &rest[e..];
        match kind {
            '.' => c.classes.push(word),
            '#' => c.id = Some(word),
            _ => return None,
        }
    }
    Some(c)
}

/// `odd`, `even`, `3`, `2n+1`, `-n+3` as (A, B).
fn an_b(s: &str) -> Option<(i64, i64)> {
    let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    match s.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    let Some(i) = s.find('n') else { return Some((0, s.parse().ok()?)) };
    let a = match &s[..i] {
        "" | "+" => 1,
        "-" => -1,
        a => a.parse().ok()?,
    };
    let b = if s[i + 1..].is_empty() { 0 } else { s[i + 1..].trim_start_matches('+').parse().ok()? };
    Some((a, b))
}

fn matches(sel: &[Compound], n: Node) -> bool {
    let Some((last, rest)) = sel.split_last() else { return true };
    if !compound_matches(last, n) {
        return false;
    }
    if rest.is_empty() {
        return true;
    }
    if last.child {
        return n.parent_element().is_some_and(|p| matches(rest, p));
    }
    n.ancestors().skip(1).filter(|a| a.is_element()).any(|a| matches(rest, a))
}

fn compound_matches(c: &Compound, n: Node) -> bool {
    if c.never || c.tag.as_deref().is_some_and(|t| t != n.tag_name().name()) || c.id.as_deref().is_some_and(|i| Some(i) != n.attribute("id")) {
        return false;
    }
    let classes: Vec<&str> = n.attribute("class").map(|c| c.split_whitespace().collect()).unwrap_or_default();
    if !c.classes.iter().all(|k| classes.contains(&k.as_str())) {
        return false;
    }
    let index = n.prev_siblings().filter(|s| s.is_element()).count() as i64; // includes n: 1-based
    let nth_ok = |&(a, b): &(i64, i64)| if a == 0 { index == b } else { (index - b) % a == 0 && (index - b) / a >= 0 };
    c.nth.iter().all(nth_ok) && (!c.last || n.next_siblings().skip(1).all(|s| !s.is_element()))
}

/// The rasterizer's own stylesheet support is simple selectors only (`.a`, `#b`, `rect`); a
/// property set through a selector it skips (`.bar:nth-child(3)`, `#logo path`) is written
/// inline with its cascaded value, so static styling agrees with the animations.
fn bake_complex_selectors(sheet: &Sheet, n: Node, out: &mut HashMap<NodeId, Over>) {
    let inline: Vec<String> = n.attribute("style").map(|s| decls(s).into_iter().map(|(k, _)| k).collect()).unwrap_or_default();
    for r in sheet.matching(n).into_iter().filter(|r| r.text.contains([' ', '>', ':'])) {
        for (k, _) in &r.decls {
            let o = out.entry(n.id()).or_default();
            if is_property(k)
                && !inline.contains(k)
                && !o.style.iter().any(|(x, _)| x == k)
                && let Some(v) = declared(sheet, n, k)
            {
                o.style.push((k.clone(), v));
            }
        }
    }
}

/// The value of `prop` for `n`: `style` attribute, then the stylesheet, then the attribute.
fn declared(sheet: &Sheet, n: Node, prop: &str) -> Option<String> {
    if let Some(v) = n.attribute("style").and_then(|s| decls(s).into_iter().rev().find(|(k, _)| k == prop)) {
        return Some(v.1);
    }
    let rules = sheet.matching(n);
    if let Some(v) = rules.iter().rev().find_map(|r| r.decls.iter().rev().find(|(k, _)| k == prop)) {
        return Some(v.1.clone());
    }
    n.attribute(prop).map(str::to_string)
}

const ANIMATABLE: &[&str] = &[
    "opacity",
    "fill-opacity",
    "stroke-opacity",
    "stroke-dashoffset",
    "stroke-dasharray",
    "stroke-width",
    "fill",
    "stroke",
    "color",
    "stop-color",
    "stop-opacity",
    "transform",
    "visibility",
    "display",
];

/// CSS initial values of the animatable properties.
fn initial(prop: &str) -> &'static str {
    match prop {
        "opacity" | "fill-opacity" | "stroke-opacity" | "stop-opacity" | "stroke-width" => "1",
        "stroke-dashoffset" => "0",
        "fill" | "color" | "stop-color" => "black",
        "visibility" => "visible",
        "display" => "inline",
        _ => "none",
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Timing {
    Bezier(f64, f64, f64, f64),
    /// steps(n, position): jumps at the start, at the end, at neither or at both.
    Steps(u32, bool, bool),
}

const EASE: Timing = Timing::Bezier(0.25, 0.1, 0.25, 1.0);
const LINEAR: Timing = Timing::Bezier(0.0, 0.0, 1.0, 1.0);

fn timing(s: &str) -> R<Option<Timing>> {
    let s = s.trim();
    let nums = |a: &str| -> Vec<f64> { a.split(',').filter_map(|x| x.trim().parse().ok()).collect() };
    Ok(Some(match s {
        "linear" => LINEAR,
        "ease" => EASE,
        "ease-in" => Timing::Bezier(0.42, 0.0, 1.0, 1.0),
        "ease-out" => Timing::Bezier(0.0, 0.0, 0.58, 1.0),
        "ease-in-out" => Timing::Bezier(0.42, 0.0, 0.58, 1.0),
        "step-start" => Timing::Steps(1, true, false),
        "step-end" => Timing::Steps(1, false, true),
        _ if s.starts_with("cubic-bezier(") => match nums(s.trim_start_matches("cubic-bezier(").trim_end_matches(')')).as_slice() {
            [a, b, c, d] => Timing::Bezier(*a, *b, *c, *d),
            _ => return bad(format!("bad timing function {s:?}")),
        },
        _ if s.starts_with("steps(") => {
            let inner = s.trim_start_matches("steps(").trim_end_matches(')');
            let (n, pos) = inner.split_once(',').unwrap_or((inner, "end"));
            let n = n.trim().parse::<u32>().ok().filter(|n| *n > 0).map_or_else(|| bad(format!("bad timing function {s:?}")), Ok)?;
            let (start, end) = match pos.trim() {
                "start" | "jump-start" => (true, false),
                "end" | "jump-end" => (false, true),
                "jump-none" => (false, false),
                "jump-both" => (true, true),
                p => return bad(format!("steps() position {p:?} is not supported")),
            };
            Timing::Steps(n, start, end)
        }
        _ if s.starts_with("linear(") => return bad("linear() easing with stops is not supported; use cubic-bezier()"),
        _ => return Ok(None),
    }))
}

fn ease(tf: Timing, u: f64) -> f64 {
    match tf {
        Timing::Bezier(x1, y1, x2, y2) => bezier(x1, y1, x2, y2, u),
        Timing::Steps(n, start, end) => {
            let n = f64::from(n);
            let jumps = n - 1.0 + f64::from(u8::from(start)) + f64::from(u8::from(end));
            let mut step = (u * n).floor() + if start { 1.0 } else { 0.0 };
            if u >= 1.0 {
                step = jumps;
            }
            if jumps <= 0.0 { if u >= 1.0 { 1.0 } else { 0.0 } } else { (step / jumps).clamp(0.0, 1.0) }
        }
    }
}

/// Cubic Bezier easing through (0,0) (x1,y1) (x2,y2) (1,1): y at x = `u`.
fn bezier(x1: f64, y1: f64, x2: f64, y2: f64, u: f64) -> f64 {
    let u = u.clamp(0.0, 1.0);
    let at = |a: f64, b: f64, s: f64| 3.0 * a * s * (1.0 - s).powi(2) + 3.0 * b * s * s * (1.0 - s) + s.powi(3);
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..60 {
        let mid = (lo + hi) / 2.0;
        if at(x1, x2, mid) < u { lo = mid } else { hi = mid }
    }
    at(y1, y2, (lo + hi) / 2.0)
}

/// A clock value in seconds: `2s`, `150ms`, `1.5`, `0.5min`, `00:01.5`.
fn clock(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.contains(':') {
        return s.split(':').try_fold(0.0, |acc, p| Some(acc * 60.0 + p.parse::<f64>().ok()?));
    }
    let (num, k) = if let Some(v) = s.strip_suffix("ms") {
        (v, 0.001)
    } else if let Some(v) = s.strip_suffix("min") {
        (v, 60.0)
    } else if let Some(v) = s.strip_suffix('h') {
        (v, 3600.0)
    } else {
        (s.strip_suffix('s').unwrap_or(s), 1.0)
    };
    num.trim().parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| v * k)
}

#[derive(Clone, Debug)]
struct Anim {
    name: String,
    dur: f64,
    timing: Timing,
    delay: f64,
    count: f64,
    /// (reverse odd iterations, reverse even iterations)
    dir: (bool, bool),
    backwards: bool,
    forwards: bool,
    paused: bool,
}

impl Default for Anim {
    fn default() -> Self {
        Anim { name: String::new(), dur: 0.0, timing: EASE, delay: 0.0, count: 1.0, dir: (false, false), backwards: false, forwards: false, paused: false }
    }
}

fn direction(s: &str) -> Option<(bool, bool)> {
    Some(match s {
        "normal" => (false, false),
        "reverse" => (true, true),
        "alternate" => (true, false),
        "alternate-reverse" => (false, true),
        _ => return None,
    })
}

fn fill_mode(a: &mut Anim, s: &str) -> bool {
    let (b, f) = match s {
        "none" => (false, false),
        "forwards" => (false, true),
        "backwards" => (true, false),
        "both" => (true, true),
        _ => return false,
    };
    (a.backwards, a.forwards) = (b, f);
    true
}

fn count(s: &str) -> Option<f64> {
    if s == "infinite" { Some(f64::INFINITY) } else { s.parse::<f64>().ok().filter(|c| *c >= 0.0) }
}

fn time_value(s: &str) -> Option<f64> {
    (s.ends_with('s') && s.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '.' | '-' | '+'))).then(|| clock(s)).flatten()
}

fn shorthand(item: &str) -> R<Anim> {
    let mut a = Anim::default();
    let mut times = 0;
    for tok in split_top(item, char::is_whitespace) {
        if let Some(t) = time_value(tok) {
            if times == 0 {
                a.dur = t.max(0.0)
            } else {
                a.delay = t
            }
            times += 1;
        } else if let Some(tf) = timing(tok)? {
            a.timing = tf;
        } else if let Some(c) = count(tok) {
            a.count = c;
        } else if let Some(d) = direction(tok) {
            a.dir = d;
        } else if tok == "paused" || tok == "running" {
            a.paused = tok == "paused";
        } else if (tok == "none" && !a.name.is_empty()) || (tok != "none" && fill_mode(&mut a, tok)) {
            fill_mode(&mut a, tok);
        } else {
            a.name = tok.trim_matches(['"', '\'']).to_string();
        }
    }
    Ok(a)
}

fn animations(sheet: &Sheet, n: Node) -> R<Vec<Anim>> {
    let get = |p: &str| declared(sheet, n, p);
    let mut list: Vec<Anim> = match get("animation") {
        Some(s) => split_top(&s, |c| c == ',').into_iter().map(shorthand).collect::<R<_>>()?,
        None => vec![],
    };
    if let Some(names) = get("animation-name") {
        let names = split_top(&names, |c| c == ',');
        list.resize(names.len().max(list.len()), Anim::default());
        for (i, a) in list.iter_mut().enumerate() {
            a.name = names[i % names.len()].trim_matches(['"', '\'']).to_string();
        }
    }
    if list.is_empty() {
        return Ok(list);
    }
    let longhand = |p: &str| -> Vec<String> { get(p).map(|v| split_top(&v, |c| c == ',').into_iter().map(str::to_string).collect()).unwrap_or_default() };
    let what = |p: &str, v: &str| format!("bad {p} value {v:?}");
    for (p, vals) in
        ["duration", "delay", "timing-function", "iteration-count", "direction", "fill-mode", "play-state"].map(|p| (p, longhand(&format!("animation-{p}"))))
    {
        if vals.is_empty() {
            continue;
        }
        for (i, a) in list.iter_mut().enumerate() {
            let v = vals[i % vals.len()].as_str();
            let ok = match p {
                "duration" => time_value(v).map(|t| a.dur = t.max(0.0)).is_some(),
                "delay" => time_value(v).map(|t| a.delay = t).is_some(),
                "timing-function" => timing(v)?.map(|t| a.timing = t).is_some(),
                "iteration-count" => count(v).map(|c| a.count = c).is_some(),
                "direction" => direction(v).map(|d| a.dir = d).is_some(),
                "fill-mode" => fill_mode(a, v),
                _ => {
                    a.paused = v == "paused";
                    true
                }
            };
            if !ok {
                if v.contains("var(") || v.contains("calc(") {
                    return bad(format!("animation-{p}: {v:?} uses var()/calc(), which is not supported; write the value out"));
                }
                return bad(what(&format!("animation-{p}"), v));
            }
        }
    }
    Ok(list)
}

/// Keyframe progress (0..1, direction applied) at `t`, or `None` when the animation has no
/// effect then.
fn progress(a: &Anim, t: f64) -> Option<f64> {
    // ponytail: paused = held at its start
    let local = if a.paused { 0.0 } else { t } - a.delay;
    let active = if a.count == 0.0 { 0.0 } else { a.dur * a.count };
    let (iter, frac) = if local < 0.0 {
        if !a.backwards {
            return None;
        }
        (0.0, 0.0)
    } else if local >= active {
        if !a.forwards {
            return None;
        }
        if a.count == 0.0 || a.dur == 0.0 && a.count.is_infinite() {
            (0.0, 0.0)
        } else if a.count.fract() == 0.0 {
            (a.count - 1.0, 1.0)
        } else {
            (a.count.floor(), a.count.fract())
        }
    } else {
        let x = local / a.dur;
        (x.floor(), x.fract())
    };
    let odd = iter % 2.0 == 1.0;
    let reversed = if odd { a.dir.0 } else { a.dir.1 };
    Some(if reversed { 1.0 - frac } else { frac })
}

fn css_animations(src: &str, sheet: &Sheet, n: Node, t: f64, out: &mut HashMap<NodeId, Over>) -> R<()> {
    let rules_with_anim = || sheet.rules.iter().filter(|r| r.sel.is_none() && r.decls.iter().any(|(k, _)| k.starts_with("animation")));
    if let Some(r) = rules_with_anim().next() {
        return bad(format!("selector {:?} is not supported for animations (use classes, ids, tags, descendant/child and :nth-child)", r.text));
    }
    for a in animations(sheet, n)? {
        if a.name.is_empty() || a.name == "none" {
            continue;
        }
        let Some(stops) = sheet.keyframes.get(&a.name) else { continue };
        let mut props: Vec<&str> = vec![];
        for (_, d) in stops {
            for (k, _) in d {
                let k = k.strip_prefix("-webkit-").unwrap_or(k);
                if k == "animation-timing-function" || props.contains(&k) {
                    continue;
                }
                if !ANIMATABLE.contains(&k) {
                    return bad(format!("@keyframes {} animates `{k}`, which is not supported (supported: {})", a.name, ANIMATABLE.join(", ")));
                }
                props.push(k);
            }
        }
        let Some(p) = progress(&a, t) else { continue };
        for prop in props {
            let base = || declared(sheet, n, prop).unwrap_or_else(|| initial(prop).to_string());
            let mut pts: Vec<(f64, String, Timing)> = vec![];
            for (off, d) in stops {
                let v = d.iter().rev().find(|(k, _)| k.strip_prefix("-webkit-").unwrap_or(k) == prop);
                if let Some((_, v)) = v {
                    let tf = d.iter().rev().find(|(k, _)| k == "animation-timing-function").map(|(_, v)| timing(v)).transpose()?.flatten();
                    pts.push((*off, v.clone(), tf.unwrap_or(a.timing)));
                }
            }
            pts.sort_by(|x, y| x.0.total_cmp(&y.0));
            if pts.first().is_none_or(|p| p.0 > 0.0) {
                pts.insert(0, (0.0, base(), a.timing));
            }
            if pts.last().is_none_or(|p| p.0 < 1.0) {
                pts.push((1.0, base(), a.timing));
            }
            let i = pts.iter().rposition(|q| q.0 <= p).unwrap_or(0).min(pts.len() - 2);
            let (o0, v0, tf) = &pts[i];
            let (o1, v1, _) = &pts[i + 1];
            let u = if o1 > o0 { ease(*tf, ((p - o0) / (o1 - o0)).clamp(0.0, 1.0)) } else { 1.0 };
            let o = out.entry(n.id()).or_default();
            if prop == "transform" {
                let fns = lerp_transform(&transform_list(v0)?, &transform_list(v1)?, u);
                let origin = origin(src, sheet, n)?;
                o.attrs.push(("transform".into(), svg_transform(&fns, origin)));
            } else {
                o.style.push((prop.to_string(), lerp(v0, v1, u)));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- transforms

type Fns = Vec<(&'static str, Vec<f64>)>;

/// A CSS (or SVG attribute) transform list, canonical: translate(x y), scale(x y), rotate(a),
/// skewX(a), skewY(a), matrix(a..f); angles in degrees, lengths in px.
fn transform_list(s: &str) -> R<Fns> {
    let s = s.trim();
    let mut out: Fns = vec![];
    if s == "none" || s.is_empty() {
        return Ok(out);
    }
    let mut rest = s;
    while let Some(open) = rest.find('(') {
        let name = rest[..open].trim().trim_start_matches(',').trim();
        let close = rest[open..].find(')').map(|c| open + c).map_or_else(|| bad(format!("bad transform {s:?}")), Ok)?;
        let args: Vec<&str> = rest[open + 1..close].split([',', ' ', '\t', '\n']).filter(|a| !a.is_empty()).collect();
        rest = &rest[close + 1..];
        let angle = |a: &str| -> R<f64> {
            let (v, k) = number_unit(a);
            Ok(v.ok_or_else(|| format!("svg animation: bad angle {a:?} in {s:?}"))?
                * match k {
                    "" | "deg" => 1.0,
                    "rad" => 180.0 / std::f64::consts::PI,
                    "grad" => 0.9,
                    "turn" => 360.0,
                    _ => return bad(format!("unit {k:?} in {s:?} is not supported")),
                })
        };
        let len = |a: &str| -> R<f64> {
            match number_unit(a) {
                (Some(v), "" | "px") => Ok(v),
                _ => bad(format!("length {a:?} in {s:?} is not supported (use px)")),
            }
        };
        let scl = |a: &str| -> R<f64> {
            match number_unit(a) {
                (Some(v), "") => Ok(v),
                (Some(v), "%") => Ok(v / 100.0),
                _ => bad(format!("bad scale {a:?} in {s:?}")),
            }
        };
        let arg = |i: usize| args.get(i).copied();
        let need = |i: usize| arg(i).map_or_else(|| bad(format!("missing argument in {s:?}")), Ok);
        match name {
            "translate" => out.push(("translate", vec![len(need(0)?)?, arg(1).map_or(Ok(0.0), len)?])),
            "translateX" => out.push(("translate", vec![len(need(0)?)?, 0.0])),
            "translateY" => out.push(("translate", vec![0.0, len(need(0)?)?])),
            "scale" => {
                let x = scl(need(0)?)?;
                out.push(("scale", vec![x, arg(1).map_or(Ok(x), scl)?]));
            }
            "scaleX" => out.push(("scale", vec![scl(need(0)?)?, 1.0])),
            "scaleY" => out.push(("scale", vec![1.0, scl(need(0)?)?])),
            "rotate" | "rotateZ" if args.len() == 3 => {
                let (cx, cy) = (len(args[1])?, len(args[2])?);
                out.push(("translate", vec![cx, cy]));
                out.push(("rotate", vec![angle(args[0])?]));
                out.push(("translate", vec![-cx, -cy]));
            }
            "rotate" | "rotateZ" => out.push(("rotate", vec![angle(need(0)?)?])),
            "skewX" => out.push(("skewX", vec![angle(need(0)?)?])),
            "skewY" => out.push(("skewY", vec![angle(need(0)?)?])),
            "skew" => {
                let (ax, ay) = (angle(need(0)?)?.to_radians(), arg(1).map_or(Ok(0.0), angle)?.to_radians());
                out.push(("matrix", vec![1.0, ay.tan(), ax.tan(), 1.0, 0.0, 0.0]));
            }
            "matrix" if args.len() == 6 => out.push(("matrix", args.iter().map(|a| number_unit(a).0.unwrap_or(0.0)).collect())),
            _ => return bad(format!("transform function {name}() is not supported (2D translate/scale/rotate/skew/matrix only)")),
        }
    }
    Ok(out)
}

fn number_unit(s: &str) -> (Option<f64>, &str) {
    let s = s.trim();
    let end = s.find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E'))).unwrap_or(s.len());
    let (mut num, mut unit) = (&s[..end], &s[end..]);
    if num.parse::<f64>().is_err() && (num.ends_with('e') || num.ends_with('E')) {
        (num, unit) = (&s[..end - 1], &s[end - 1..]);
    }
    (num.parse().ok(), unit)
}

fn identity(name: &'static str) -> (&'static str, Vec<f64>) {
    (
        name,
        match name {
            "translate" => vec![0.0, 0.0],
            "scale" => vec![1.0, 1.0],
            "matrix" => vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            _ => vec![0.0],
        },
    )
}

/// Function-by-function interpolation; a shorter list is padded with identities (so `none`
/// animates to anything). Lists of different shape switch at the midpoint.
fn lerp_transform(a: &Fns, b: &Fns, u: f64) -> Fns {
    let (mut a, mut b) = (a.clone(), b.clone());
    let n = a.len().min(b.len());
    if a[..n].iter().zip(&b[..n]).any(|(x, y)| x.0 != y.0) {
        return if u < 0.5 { a } else { b };
    }
    let pad: Vec<_> = if a.len() > b.len() { a[n..].iter().map(|f| identity(f.0)).collect() } else { b[n..].iter().map(|f| identity(f.0)).collect() };
    if a.len() < b.len() {
        a.extend(pad)
    } else {
        b.extend(pad)
    }
    a.iter().zip(&b).map(|(x, y)| (x.0, x.1.iter().zip(&y.1).map(|(p, q)| p + (q - p) * u).collect())).collect()
}

fn svg_transform(fns: &Fns, (ox, oy): (f64, f64)) -> String {
    let mut parts = vec![];
    let wrap = ox != 0.0 || oy != 0.0;
    if wrap {
        parts.push(format!("translate({} {})", num(ox), num(oy)));
    }
    for (name, args) in fns {
        parts.push(format!("{name}({})", args.iter().map(|v| num(*v)).collect::<Vec<_>>().join(" ")));
    }
    if wrap {
        parts.push(format!("translate({} {})", num(-ox), num(-oy)));
    }
    parts.join(" ")
}

/// `transform-origin` in user units, against `transform-box` (view-box by default, as CSS
/// specifies for SVG; fill-box = the element's own bounding box).
fn origin(src: &str, sheet: &Sheet, n: Node) -> R<(f64, f64)> {
    let o = declared(sheet, n, "transform-origin").unwrap_or_else(|| "0 0".into());
    let fill_box = declared(sheet, n, "transform-box").is_some_and(|b| b.trim() != "view-box");
    let (x0, y0, w, h) = if fill_box { bbox(src, n)? } else { view_box(n) };
    let mut toks: Vec<&str> = o.split_whitespace().take(2).collect();
    if toks.len() == 1 {
        toks.push("center");
    }
    if matches!(toks[0], "top" | "bottom") || matches!(toks[1], "left" | "right") {
        toks.swap(0, 1);
    }
    let one = |t: &str, size: f64| -> R<f64> {
        Ok(match t {
            "left" | "top" => 0.0,
            "center" => size / 2.0,
            "right" | "bottom" => size,
            _ => match number_unit(t) {
                (Some(v), "%") => v / 100.0 * size,
                (Some(v), "" | "px") => v,
                _ => return bad(format!("transform-origin {o:?} is not supported (keywords, % or px)")),
            },
        })
    };
    Ok((x0 + one(toks[0], w)?, y0 + one(toks[1], h)?))
}

/// The nearest `<svg>` viewport's viewBox (x, y, w, h).
fn view_box(n: Node) -> (f64, f64, f64, f64) {
    let svg = n.ancestors().find(|a| a.has_tag_name("svg"));
    let vb = svg.and_then(|s| s.attribute("viewBox")).map(|v| v.split([' ', ',']).filter_map(|x| x.parse::<f64>().ok()).collect::<Vec<_>>());
    if let Some([x, y, w, h]) = vb.as_deref() {
        return (*x, *y, *w, *h);
    }
    let dim = |k: &str, d: f64| svg.and_then(|s| s.attribute(k)).and_then(|v| number_unit(v).0).unwrap_or(d);
    (0.0, 0.0, dim("width", 300.0), dim("height", 150.0))
}

/// The element's fill bounding box in its own user space (its `transform` left out).
fn bbox(src: &str, n: Node) -> R<(f64, f64, f64, f64)> {
    let r = n.range();
    let mut el = src[r.clone()].to_string();
    if let Some(a) = n.attributes().find(|a| a.name() == "transform" && a.namespace().is_none()) {
        el.replace_range(a.range().start - r.start..a.range().end - r.start, "");
    }
    let snippet = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\">{el}</svg>");
    let what = || format!("svg animation: transform-box: fill-box could not measure <{}>", n.tag_name().name());
    let doc = assembly_motion_svg::parse(snippet.as_bytes()).map_err(|_| what())?;
    let b = doc.flatten().iter().map(|(m, _, s)| (*m * s.geom.to_path()).bounding_box()).reduce(|a, b| a.union(b)).ok_or_else(what)?;
    Ok((b.x0, b.y0, b.width(), b.height()))
}

// ---------------------------------------------------------------- SMIL

/// Presentation properties: SMIL results for these go into `style` (above stylesheet values).
fn is_property(name: &str) -> bool {
    ANIMATABLE.contains(&name) && name != "transform" || matches!(name, "fill-rule" | "stroke-linecap" | "stroke-linejoin" | "stroke-miterlimit" | "font-size")
}

/// An animation's begin times: clock offsets and syncbases (`other.begin` / `other.end`, with an
/// optional `+`/`-` offset, resolved against the other animation's first interval). `steps` counts
/// the syncbases resolved for one animation: a loop, or `a.begin;a.end` fan-out (2^depth paths),
/// stops after [`MAX_SYNC_STEPS`] instead of running inside the op past every time limit.
fn begins(doc: &roxmltree::Document, a: Node, steps: &mut u32) -> R<Vec<f64>> {
    let tag = a.tag_name().name();
    let mut out = vec![];
    for b in a.attribute("begin").unwrap_or("0s").split(';').map(str::trim).filter(|b| !b.is_empty()) {
        if let Some(v) = clock(b) {
            out.push(v);
            continue;
        }
        let sync = [".begin", ".end"].into_iter().find_map(|edge| b.find(edge).map(|i| (&b[..i], edge == ".end", b[i + edge.len()..].replace(' ', ""))));
        let Some((id, end, off)) = sync else {
            return bad(format!("<{tag} begin={b:?}>: only time offsets and syncbases (id.begin / id.end) are supported (a video has no clicks or events)"));
        };
        let off = match off.strip_prefix('-') {
            _ if off.is_empty() => 0.0,
            Some(o) => -clock(o).ok_or_else(|| format!("svg animation: <{tag} begin={b:?}>: bad offset"))?,
            None => clock(off.trim_start_matches('+')).ok_or_else(|| format!("svg animation: <{tag} begin={b:?}>: bad offset"))?,
        };
        *steps += 1;
        if *steps > MAX_SYNC_STEPS {
            return bad(format!("<{tag} begin={b:?}>: syncbase references loop (or chain more than {MAX_SYNC_STEPS} times)"));
        }
        let Some(r) = doc.descendants().find(|n| n.attribute("id") == Some(id)) else {
            return bad(format!("<{tag} begin={b:?}>: no animation has id {id:?}"));
        };
        let Some(start) = begins(doc, r, steps)?.into_iter().reduce(f64::min) else { continue };
        out.push(start + off + if end { smil_dur(r)?.2 } else { 0.0 });
    }
    Ok(out)
}

/// (dur, repeatCount, active duration) of a SMIL animation.
fn smil_dur(a: Node) -> R<(Option<f64>, Option<f64>, f64)> {
    let tag = a.tag_name().name();
    let dur = match a.attribute("dur") {
        None | Some("indefinite") | Some("media") => None,
        Some(d) => Some(clock(d).filter(|d| *d > 0.0).map_or_else(|| bad(format!("<{tag} dur={d:?}> is not a valid duration")), Ok)?),
    };
    let rc = match a.attribute("repeatCount") {
        None => None,
        Some(c) => Some(count(if c == "indefinite" { "infinite" } else { c }).map_or_else(|| bad(format!("<{tag} repeatCount={c:?}> is not valid")), Ok)?),
    };
    let active = match (dur, rc) {
        (Some(d), Some(c)) => d * c,
        (Some(d), None) => d,
        (None, _) => f64::INFINITY,
    };
    Ok((dur, rc, active))
}

/// Progress 0..1 through the current repeat of a SMIL animation at `t`; `None` when inactive.
fn smil_progress(doc: &roxmltree::Document, a: Node, t: f64) -> R<Option<f64>> {
    let Some(begin) = begins(doc, a, &mut 0)?.into_iter().filter(|b| *b <= t).reduce(f64::max) else { return Ok(None) };
    let (dur, rc, active) = smil_dur(a)?;
    let elapsed = t - begin;
    Ok(Some(if elapsed >= active {
        if a.attribute("fill") != Some("freeze") {
            return Ok(None);
        }
        match rc {
            Some(c) if c.fract() != 0.0 => c.fract(),
            _ => 1.0,
        }
    } else {
        dur.map_or(0.0, |d| (elapsed / d).fract())
    }))
}

/// `<animateMotion>`: the target moves along `path` (or `<mpath href>`, or `values` / `from`
/// `to` points) at constant speed (`paced`), turned with `rotate="auto|auto-reverse|<deg>"`.
/// The motion goes outside the element's own transform, as SMIL specifies.
/// ponytail: `calcMode="linear"` is paced too; keyPoints and other calc modes are refused.
fn motion(doc: &roxmltree::Document, a: Node, t: f64, out: &mut HashMap<NodeId, Over>) -> R<()> {
    use kurbo::{ParamCurve, ParamCurveArclen};
    let attr = |k: &str| a.attribute(k);
    for k in ["keyPoints", "keyTimes", "keySplines", "end", "repeatDur", "by"] {
        if attr(k).is_some() {
            return bad(format!("<animateMotion {k}=…> is not supported (path or mpath or values or from/to, begin, dur, repeatCount, fill, rotate)"));
        }
    }
    if !matches!(attr("calcMode"), None | Some("paced") | Some("linear")) {
        return bad("<animateMotion> supports calcMode paced (and linear, treated as paced)");
    }
    if attr("additive") == Some("sum") || attr("accumulate") == Some("sum") {
        return bad("<animateMotion> accumulate/additive=\"sum\" is not supported here");
    }
    let target = a.parent_element().ok_or_else(|| "svg animation: <animateMotion> has no target".to_string())?;
    let mpath = a
        .children()
        .find(|c| c.has_tag_name("mpath"))
        .and_then(|m| m.attributes().find(|x| x.name() == "href"))
        .map(|h| h.value().trim().trim_start_matches('#').to_string());
    let points = |v: &str| -> String {
        let pts: Vec<&str> = v.split(';').map(str::trim).filter(|p| !p.is_empty()).collect();
        pts.iter().enumerate().map(|(i, p)| format!("{}{}", if i == 0 { "M" } else { "L" }, p.replace(',', " "))).collect::<Vec<_>>().join(" ")
    };
    let d = match (attr("path"), mpath, attr("values"), attr("from"), attr("to")) {
        (_, Some(id), ..) => doc
            .descendants()
            .find(|n| n.attribute("id") == Some(id.as_str()))
            .and_then(|n| n.attribute("d"))
            .ok_or_else(|| format!("svg animation: <mpath> points at #{id}, which is not a path"))?
            .to_string(),
        (Some(p), ..) => p.to_string(),
        (_, _, Some(v), ..) => points(v),
        (_, _, _, Some(f), Some(to)) => points(&format!("{f};{to}")),
        _ => return bad("<animateMotion> needs path=, <mpath>, values= or from=/to="),
    };
    let Some(p) = smil_progress(doc, a, t)? else { return Ok(()) };
    let path = assembly_motion_svg::parse_path_data(&d);
    let segs: Vec<kurbo::PathSeg> = path.segments().collect();
    let lens: Vec<f64> = segs.iter().map(|s| s.arclen(1e-3)).collect();
    let total: f64 = lens.iter().sum();
    let (pt, dir) = match segs.first() {
        None => (
            path.elements().iter().find_map(|e| if let kurbo::PathEl::MoveTo(p) = e { Some(*p) } else { None }).unwrap_or_default(),
            kurbo::Vec2::new(1.0, 0.0),
        ),
        Some(_) => {
            let mut left = (p.clamp(0.0, 1.0) * total).max(0.0);
            let mut at = (segs.len() - 1, 1.0);
            for (i, (s, l)) in segs.iter().zip(&lens).enumerate() {
                if left <= *l || i + 1 == segs.len() {
                    at = (i, if *l > 0.0 { s.inv_arclen(left.min(*l), 1e-3) } else { 0.0 });
                    break;
                }
                left -= l;
            }
            let s = segs[at.0];
            let (a, b) = (s.eval((at.1 - 1e-4).max(0.0)), s.eval((at.1 + 1e-4).min(1.0)));
            (s.eval(at.1), b - a)
        }
    };
    let angle = match attr("rotate").map(str::trim) {
        None | Some("") | Some("0") => 0.0,
        Some("auto") => dir.y.atan2(dir.x).to_degrees(),
        Some("auto-reverse") => dir.y.atan2(dir.x).to_degrees() + 180.0,
        Some(r) => r
            .trim_end_matches("deg")
            .parse::<f64>()
            .map_err(|_| format!("svg animation: <animateMotion rotate={r:?}> is not auto, auto-reverse or a number"))?,
    };
    let rot = if angle == 0.0 { String::new() } else { format!(" rotate({})", num(angle)) };
    out.entry(target.id()).or_default().motion = Some(format!("translate({} {}){rot}", num(pt.x), num(pt.y)));
    Ok(())
}

fn smil(doc: &roxmltree::Document, sheet: &Sheet, a: Node, t: f64, out: &mut HashMap<NodeId, Over>) -> R<()> {
    let tag = a.tag_name().name();
    let attr = |k: &str| a.attribute(k);
    let href = a.attributes().find(|x| x.name() == "href").map(|x| x.value());
    let target = match href {
        Some(h) => {
            let id = h.trim().trim_start_matches('#');
            doc.descendants().find(|n| n.attribute("id") == Some(id)).ok_or_else(|| format!("svg animation: <{tag}> targets #{id}, which does not exist"))?
        }
        None => a.parent_element().ok_or_else(|| format!("svg animation: <{tag}> has no target"))?,
    };
    let Some(name) = attr("attributeName") else { return bad(format!("<{tag}> needs attributeName")) };
    for k in ["end", "repeatDur", "min", "max", "by"] {
        if attr(k).is_some() {
            return bad(format!("<{tag} {k}=…> is not supported (begin, dur, repeatCount, fill, values, from/to, keyTimes, keySplines, calcMode)"));
        }
    }
    if attr("accumulate") == Some("sum") || (tag != "animateTransform" && attr("additive") == Some("sum")) {
        return bad(format!("<{tag}> accumulate/additive=\"sum\" is not supported here"));
    }
    let Some(p) = smil_progress(doc, a, t)? else { return Ok(()) };
    let base = || -> Option<String> { if is_property(name) { declared(sheet, target, name) } else { target.attribute(name).map(str::to_string) } };
    let values: Vec<String> = if tag == "set" {
        vec![attr("to").ok_or_else(|| "svg animation: <set> needs to=".to_string())?.to_string()]
    } else if let Some(v) = attr("values") {
        v.split(';').map(str::trim).filter(|v| !v.is_empty()).map(str::to_string).collect()
    } else {
        match (attr("from"), attr("to")) {
            (Some(f), Some(to)) => vec![f.to_string(), to.to_string()],
            (None, Some(to)) => {
                vec![
                    base()
                        .or_else(|| is_property(name).then(|| initial(name).to_string()))
                        .ok_or_else(|| format!("svg animation: <{tag} to=…> needs from= ({name} has no value to start from)"))?,
                    to.to_string(),
                ]
            }
            _ => return bad(format!("<{tag}> needs values= or from=/to=")),
        }
    };
    if values.is_empty() {
        return bad(format!("<{tag}> has no values"));
    }
    let n = values.len();
    let mode = attr("calcMode").unwrap_or(if tag == "set" { "discrete" } else { "linear" });
    let key_times: Option<Vec<f64>> = attr("keyTimes").map(|k| k.split(';').filter_map(|x| x.trim().parse().ok()).collect());
    let value = if mode == "discrete" || n == 1 {
        let kt = key_times.filter(|k| k.len() == n).unwrap_or_else(|| (0..n).map(|i| i as f64 / n as f64).collect());
        values[kt.iter().rposition(|k| *k <= p).unwrap_or(0)].clone()
    } else {
        let kt = key_times.filter(|k| k.len() == n).unwrap_or_else(|| (0..n).map(|i| i as f64 / (n - 1) as f64).collect());
        let i = kt.iter().rposition(|k| *k <= p).unwrap_or(0).min(n - 2);
        let mut u = if kt[i + 1] > kt[i] { ((p - kt[i]) / (kt[i + 1] - kt[i])).clamp(0.0, 1.0) } else { 1.0 };
        if mode == "spline" {
            let splines: Vec<Vec<f64>> =
                attr("keySplines").unwrap_or("").split(';').map(|s| s.split([',', ' ']).filter_map(|x| x.trim().parse().ok()).collect()).collect();
            match splines.get(i).map(Vec::as_slice) {
                Some([x1, y1, x2, y2]) => u = bezier(*x1, *y1, *x2, *y2, u),
                _ => return bad(format!("<{tag} calcMode=\"spline\"> needs one keySplines entry (4 numbers) per interval")),
            }
        } else if mode != "linear" && mode != "paced" {
            return bad(format!("<{tag} calcMode={mode:?}> is not supported"));
        }
        lerp(&values[i], &values[i + 1], u)
    };
    let o = out.entry(target.id()).or_default();
    if tag == "animateTransform" {
        let kind = attr("type").unwrap_or("translate");
        let f = format!("{kind}({value})");
        let prev = o.attrs.iter().rev().find(|(k, _)| k == "transform").map(|(_, v)| v.clone());
        let v = if attr("additive") == Some("sum") {
            let under = prev.or_else(|| target.attribute("transform").map(str::to_string)).unwrap_or_default();
            format!("{under} {f}").trim().to_string()
        } else {
            f
        };
        o.attrs.push(("transform".into(), v));
    } else if is_property(name) {
        o.style.push((name.to_string(), value));
    } else {
        o.attrs.push((name.to_string(), value));
    }
    Ok(())
}

// ---------------------------------------------------------------- values

/// Interpolate two values: colours in RGB, anything with the same shape number by number
/// (lengths, dash arrays, path data, point lists, transform arguments); otherwise the value
/// switches at the midpoint.
fn lerp(a: &str, b: &str, u: f64) -> String {
    if u <= 0.0 {
        return a.to_string();
    }
    if u >= 1.0 {
        return b.to_string();
    }
    let numeric = |s: &str| s.trim().starts_with(|c: char| c.is_ascii_digit() || matches!(c, '.' | '-' | '+'));
    if !numeric(a)
        && !numeric(b)
        && let (Some(x), Some(y)) = (assembly_motion_svg::parse_color(a), assembly_motion_svg::parse_color(b))
    {
        let c: Vec<f64> = (0..4).map(|i| x[i] + (y[i] - x[i]) * u).collect();
        let ch = |v: f64| (v * 255.0).round().clamp(0.0, 255.0);
        return format!("rgba({}, {}, {}, {})", ch(c[0]), ch(c[1]), ch(c[2]), num(c[3]));
    }
    let (ta, tb) = (tokens(a), tokens(b));
    let shape = |t: &[Tok]| t.iter().map(|x| if let Tok::Text(s) = x { s.replace([' ', ',', '\t', '\n'], "") } else { "#".into() }).collect::<String>();
    let count = |t: &[Tok]| t.iter().filter(|x| matches!(x, Tok::Num(_))).count();
    if count(&ta) == 0 || shape(&ta) != shape(&tb) || count(&ta) != count(&tb) {
        return (if u < 0.5 { a } else { b }).to_string();
    }
    let mut nb = tb.iter().filter_map(|x| if let Tok::Num(v) = x { Some(*v) } else { None });
    ta.iter()
        .map(|x| match x {
            Tok::Text(s) => s.clone(),
            Tok::Num(v) => num(v + (nb.next().unwrap_or(*v) - v) * u),
        })
        .collect()
}

enum Tok {
    Num(f64),
    Text(String),
}

/// Numbers and the text between them; a `px` unit after a number is dropped (SVG user units).
fn tokens(s: &str) -> Vec<Tok> {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut text = String::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let mut j = i;
        if matches!(b[j], b'+' | b'-') {
            j += 1;
        }
        let digits = |j: &mut usize| {
            let s = *j;
            while *j < b.len() && b[*j].is_ascii_digit() {
                *j += 1;
            }
            *j > s
        };
        let int = digits(&mut j);
        let frac = j < b.len() && b[j] == b'.' && {
            j += 1;
            digits(&mut j)
        };
        // A number is not the tail of a word (`translate3d`, `#ff0000`).
        let in_word = start > 0
            && (b[start - 1].is_ascii_alphabetic() || b[start - 1] == b'#' || b[start - 1].is_ascii_digit() && !matches!(b[start], b'+' | b'-' | b'.'));
        if (int || frac) && !in_word {
            if j < b.len() && matches!(b[j], b'e' | b'E') {
                let mut k = j + 1;
                if k < b.len() && matches!(b[k], b'+' | b'-') {
                    k += 1;
                }
                if k < b.len() && b[k].is_ascii_digit() {
                    j = k;
                    digits(&mut j);
                }
            }
            if let Ok(v) = s[start..j].parse::<f64>() {
                if !text.is_empty() {
                    out.push(Tok::Text(std::mem::take(&mut text)));
                }
                out.push(Tok::Num(v));
                if s[j..].starts_with("px") {
                    j += 2;
                }
                i = j;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap_or(' ');
        text.push(ch);
        i += ch.len_utf8();
    }
    if !text.is_empty() {
        out.push(Tok::Text(text));
    }
    out
}

fn num(v: f64) -> String {
    let s = format!("{:.4}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

// ---------------------------------------------------------------- output

#[derive(Default)]
struct Over {
    attrs: Vec<(String, String)>,
    style: Vec<(String, String)>,
    /// `<animateMotion>`'s transform, outside the element's own `transform`.
    motion: Option<String>,
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;").replace('\'', "&apos;")
}

fn splice(src: &str, doc: &roxmltree::Document, out: &HashMap<NodeId, Over>) -> String {
    let mut edits: Vec<(std::ops::Range<usize>, String)> = vec![];
    for (id, o) in out {
        let Some(n) = doc.get_node(*id) else { continue };
        let start = n.range().start + 1;
        let qname_end = start + src[start..].find(|c: char| c.is_whitespace() || c == '/' || c == '>').unwrap_or(0);
        let mut set = |name: &str, value: String| match n.attributes().find(|a| a.name() == name && a.namespace().is_none()) {
            Some(a) => edits.push((a.range_value(), esc(&value))),
            None => edits.push((qname_end..qname_end, format!(" {name}=\"{}\"", esc(&value)))),
        };
        let mut attrs: Vec<(&str, &str)> = vec![];
        for (k, v) in &o.attrs {
            attrs.retain(|(x, _)| x != k);
            attrs.push((k, v));
        }
        if let Some(m) = &o.motion {
            let own = attrs.iter().find(|(k, _)| *k == "transform").map(|(_, v)| *v).or(n.attribute("transform")).unwrap_or("");
            let v = format!("{m} {own}").trim().to_string();
            attrs.retain(|(k, _)| *k != "transform");
            set("transform", v);
        }
        for (k, v) in attrs {
            set(k, v.to_string());
        }
        if !o.style.is_empty() {
            let mut st = n.attribute("style").unwrap_or("").trim().trim_end_matches(';').to_string();
            for (k, v) in &o.style {
                st.push_str(&format!(";{k}:{v}"));
            }
            set("style", st.trim_start_matches(';').to_string());
        }
    }
    // Insertions at the same point keep their order; apply back to front.
    edits.sort_by_key(|(r, _)| (r.start, r.end));
    let mut s = src.to_string();
    for (r, text) in edits.into_iter().rev() {
        s.replace_range(r, &text);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attr(svg: &str, id: &str, name: &str) -> String {
        let d = roxmltree::Document::parse(svg).expect("valid output");
        let n = d.descendants().find(|n| n.attribute("id") == Some(id)).expect("element");
        n.attribute(name).unwrap_or("").to_string()
    }

    #[test]
    fn css_dashoffset_line_draw_with_implicit_end() {
        let src = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><style>
            .line { stroke-dasharray: 300; stroke-dashoffset: 300; animation: draw 2s linear forwards; }
            @keyframes draw { to { stroke-dashoffset: 0; } }
            .after { fill: red }</style><path id="p" class="line" d="M0 0L100 100"/></svg>"#;
        assert_eq!(attr(&at_time(src, 0.0).unwrap(), "p", "style"), "stroke-dashoffset:300");
        assert_eq!(attr(&at_time(src, 1.0).unwrap(), "p", "style"), "stroke-dashoffset:150");
        assert_eq!(attr(&at_time(src, 5.0).unwrap(), "p", "style"), "stroke-dashoffset:0");
    }

    #[test]
    fn css_fill_modes_delay_iterations_direction() {
        let a = |extra: &str| shorthand(&format!("x 1s linear {extra}")).unwrap();
        assert_eq!(progress(&a("0.5s"), 0.2), None);
        assert_eq!(progress(&a("0.5s both"), 0.2), Some(0.0));
        assert_eq!(progress(&a("0.5s"), 1.0), Some(0.5));
        assert_eq!(progress(&a(""), 1.5), None);
        assert_eq!(progress(&a("forwards"), 1.5), Some(1.0));
        assert_eq!(progress(&a("infinite alternate"), 1.25), Some(0.75));
        assert_eq!(progress(&a("2.5 forwards"), 9.0), Some(0.5));
        assert!((ease(timing("ease-in-out").unwrap().unwrap(), 0.5) - 0.5).abs() < 1e-6);
        assert_eq!(ease(timing("steps(4)").unwrap().unwrap(), 0.6), 0.5);
    }

    #[test]
    fn css_transform_scale_from_bottom_of_fill_box_with_nth_child_delay() {
        let src = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><style>
            .bar { transform-box: fill-box; transform-origin: bottom; animation: grow 1s linear both; }
            .bar:nth-child(3) { animation-delay: 1s; }
            @keyframes grow { from { transform: scaleY(0) } to { transform: scaleY(1) } }</style>
            <g><rect id="a" class="bar" x="10" y="20" width="10" height="80"/><rect id="b" class="bar" x="30" y="50" width="10" height="50"/>
            <rect id="c" class="bar" x="50" y="0" width="10" height="100"/></g></svg>"#;
        let out = at_time(src, 0.5).unwrap();
        assert_eq!(attr(&out, "a", "transform"), "translate(15 100) scale(1 0.5) translate(-15 -100)");
        assert_eq!(attr(&out, "c", "transform"), "translate(55 100) scale(1 0) translate(-55 -100)");
    }

    #[test]
    fn smil_path_morph_rotate_and_set() {
        let src = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
            <path id="p" d="M10 10 L90 10 L50 90 Z"><animate attributeName="d" dur="2s" repeatCount="indefinite"
              values="M10 10 L90 10 L50 90 Z;M10,50L90,50L50,10Z"/></path>
            <g id="g"><animateTransform attributeName="transform" type="rotate" from="0 50 50" to="360 50 50" dur="4s" fill="freeze"/></g>
            <circle id="c" r="5" opacity="0"><set attributeName="opacity" to="1" begin="1s"/></circle></svg>"#;
        let out = at_time(src, 0.5).unwrap();
        assert_eq!(attr(&out, "p", "d"), "M10 20 L90 20 L50 70 Z");
        assert_eq!(attr(&out, "g", "transform"), "rotate(45 50 50)");
        assert_eq!(attr(&out, "c", "style"), "");
        assert_eq!(attr(&at_time(src, 1.5).unwrap(), "c", "style"), "opacity:1");
        assert_eq!(attr(&at_time(src, 9.0).unwrap(), "g", "transform"), "rotate(360 50 50)");
    }

    #[test]
    fn smil_animate_motion_paced_rotate_mpath_and_own_transform() {
        let src = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 200">
            <path id="route" d="M0 0 H100 V100"/>
            <circle id="a" r="5"><animateMotion path="M0 0 H100 V100" dur="2s" rotate="auto" fill="freeze"/></circle>
            <rect id="b" transform="scale(2)"><animateMotion dur="2s" repeatCount="indefinite"><mpath href="#route"/></animateMotion></rect>
            <circle id="c" r="5"><animateMotion values="0,0;10,0;10,30" dur="4s"/></circle></svg>"##;
        let out = at_time(src, 0.5).unwrap();
        assert_eq!(attr(&out, "a", "transform"), "translate(50 0)");
        assert_eq!(attr(&out, "b", "transform"), "translate(50 0) scale(2)");
        assert_eq!(attr(&out, "c", "transform"), "translate(5 0)");
        assert_eq!(attr(&at_time(src, 1.5).unwrap(), "a", "transform"), "translate(100 50) rotate(90)");
        assert_eq!(attr(&at_time(src, 9.0).unwrap(), "a", "transform"), "translate(100 100) rotate(90)");
        assert_eq!(attr(&at_time(src, 9.0).unwrap(), "c", "transform"), "");
    }

    #[test]
    fn smil_syncbase_begins_chain() {
        let src = r#"<svg xmlns="http://www.w3.org/2000/svg"><circle id="c" cx="0" r="1">
            <animate id="a" attributeName="cx" from="0" to="100" dur="1s" begin="0.5s" fill="freeze"/>
            <animate id="b" attributeName="r" from="0" to="10" dur="2s" begin="a.end + 0.5s" fill="freeze"/>
            <set attributeName="opacity" to="0.5" begin="b.begin-1s"/></circle></svg>"#;
        assert_eq!(attr(&at_time(src, 1.9).unwrap(), "c", "r"), "1");
        assert_eq!(attr(&at_time(src, 3.0).unwrap(), "c", "r"), "5");
        assert_eq!(attr(&at_time(src, 1.0).unwrap(), "c", "style"), "opacity:0.5");
    }

    #[test]
    fn colors_and_selectors() {
        assert_eq!(lerp("#ff0000", "blue", 0.5), "rgba(128, 0, 128, 1)");
        assert_eq!(lerp("10px 20", "20 40", 0.5), "15 30");
        assert_eq!(lerp("butt", "round", 0.6), "round");
        let sheet = Sheet::parse("svg > g .a:last-child { animation: x 1s } .b:hover { animation: y 1s }");
        let doc = roxmltree::Document::parse("<svg><g><i/><i class='a'/></g><i class='b'/></svg>").unwrap();
        let hits: Vec<usize> = doc.descendants().filter(|n| n.is_element()).map(|n| sheet.matching(n).len()).collect();
        assert_eq!(hits, vec![0, 0, 0, 1, 0]);
    }

    #[test]
    fn unsupported_is_a_clear_error() {
        let e = |s: &str| at_time(&format!("<svg xmlns='http://www.w3.org/2000/svg'>{s}</svg>"), 1.0).unwrap_err();
        assert!(e("<rect><animate attributeName='x' begin='click' dur='1s' to='5'/></rect>").contains("only time offsets"));
        assert!(e("<rect><animate id='a' attributeName='x' begin='b.end' dur='1s' to='5'/><animate id='b' attributeName='y' begin='a.end' dur='1s' to='5'/></rect>").contains("loop"));
        assert!(e("<rect><animateMotion path='M0 0L1 1' dur='1s' keyPoints='0;1'/></rect>").contains("keyPoints"));
        assert!(e("<style>.a{animation:k 1s}@keyframes k{to{filter:blur(2px)}}</style><rect class='a'/>").contains("`filter`"));
        assert!(e("<style>.a + .b{animation:k 1s}</style><rect/>").contains("not supported for animations"));
        assert!(at_time("<svg", 0.0).unwrap_err().starts_with("svg animation: invalid SVG"));
    }
}

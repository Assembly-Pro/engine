//! Advanced SubStation Alpha (`.ass`) and SubStation Alpha (`.ssa`).
//!
//! ```text
//! [Script Info]
//! ScriptType: v4.00+
//! PlayResX: 1920
//! PlayResY: 1080
//!
//! [V4+ Styles]
//! Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, ...
//! Style: Default,Inter,54,&H0000D4FF,&H00FFFFFF,&H00000000,&H80000000,-1,0,0,0,100,100,0,0,1,3,0,2,96,96,86,1
//!
//! [Events]
//! Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
//! Dialogue: 0,0:00:01.00,0:00:03.50,Default,Ann,0,0,0,,{\k20}Hello {\k35}world
//! ```
//!
//! **Write** ([`write`]): one `Default` style from the track look and one `Dialogue` per caption.
//! Sizes are in pixels at 1080 lines, so `PlayResY` is 1080 (`PlayResX` follows the frame aspect).
//! Colours are `&HAABBGGRR` (alpha 00 = opaque). With word timing on, every word gets a karaoke
//! tag (`\k`, or `\kf` for a fill) lasting until the next word starts. ASS karaoke draws a word in
//! `SecondaryColour` before it is spoken and in `PrimaryColour` from then on, so Primary = the
//! look's active-word colour and Secondary = the upcoming-word colour (the text colour, dimmed by
//! `upcoming.opacity`). Key words get an inline colour (`\1c` and `\2c`, so they show in every
//! state). The look's case is applied to the text. A box look (`background`) becomes
//! `BorderStyle=3` (an opaque box in `OutlineColour`); otherwise the outline and shadow carry over.
//! A weight other than 400/700 is a `\b<weight>` tag on each line, a `y` position a `\pos`, an
//! uneven shadow offset `\xshad`/`\yshad`.
//!
//! **Read** ([`parse`]): `[Script Info]` (PlayResX/Y, ScaledBorderAndShadow), `[V4+ Styles]` or
//! `[V4 Styles]` (SSA), `[Events]` Dialogue lines (Comment lines skipped). The style most lines use
//! becomes the look (font, size scaled to 1080 lines, colours with alpha, bold/italic, spacing,
//! outline, shadow, box, alignment and margin). Karaoke tags (`\k`, `\K`, `\kf`, `\ko`) time the
//! words; a line without them gets evenly spread words (untimed). In a karaoke file the look draws
//! upcoming words in SecondaryColour and the spoken word (and those before it) in PrimaryColour,
//! the way ASS players do. Override tags: `\b \i \u` become `<b>`/`<i>`/`<u>` markup (or a word
//! weight/italic), `\c`/`\1c`, `\fs`, `\fn` become per-word looks (a word coloured with both `\1c`
//! and `\2c` the same is a key word); `\an`, `\a`, `\pos`, `\bord`, `\shad`, `\xshad`, `\yshad`, and
//! leading `\b \i \c \fn \fs` used by most lines change the look; `\N` and `\n` break lines, `\h`
//! is a space, `\p` drawings are dropped. Everything else is stripped and listed in the document's
//! warnings, never an error.

use std::collections::{BTreeMap, BTreeSet};

use assembly_project::caption_words::{untimed_words, word_spans};
use assembly_project::{CaptionAlign, CaptionAnchor, CaptionStyle, CaptionWord, CaptionWordStyle, styled_text};
use assembly_time::{TICKS_PER_SECOND, Tick};

use crate::draw::apply_case;
use crate::{Cue, Document, Error, Result, WordTiming, WriteOptions, parse_clock};

/// Ticks per centisecond (the ASS time and karaoke unit).
const CS: i128 = TICKS_PER_SECOND as i128 / 100;

/// Whether text looks like an ASS/SSA script (`[Script Info]` first, after comments).
pub fn sniff(head: &str) -> bool {
    head.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with(';')).is_some_and(|l| l.eq_ignore_ascii_case("[script info]"))
}

fn cs_of(t: Tick) -> i64 {
    ((i128::from(t.0.max(0)) + CS / 2) / CS) as i64
}

fn tick_of_cs(cs: i64) -> Tick {
    Tick(i64::try_from(i128::from(cs) * CS).unwrap_or(i64::MAX))
}

/// `H:MM:SS.cc`.
fn fmt_time(cs: i64) -> String {
    let cs = cs.max(0);
    format!("{}:{:02}:{:02}.{:02}", cs / 360_000, (cs / 6000) % 60, (cs / 100) % 60, cs % 100)
}

/// Style colour `&HAABBGGRR` (ASS alpha: 00 = opaque).
fn style_color(c: [u8; 4]) -> String {
    format!("&H{:02X}{:02X}{:02X}{:02X}", 255 - c[3], c[2], c[1], c[0])
}

/// Inline colour `&HBBGGRR&`.
fn inline_color(c: [u8; 4]) -> String {
    format!("&H{:02X}{:02X}{:02X}&", c[2], c[1], c[0])
}

/// A style or inline colour: `&HAABBGGRR`, `&HBBGGRR&`, `H…`, or decimal (SSA). Our alpha.
fn parse_color(s: &str) -> Option<[u8; 4]> {
    let s = s.trim().trim_end_matches('&');
    let v: u32 = if let Some(h) = s.strip_prefix("&H").or_else(|| s.strip_prefix("&h")).or_else(|| s.strip_prefix('H')).or_else(|| s.strip_prefix('h')) {
        let h = h.trim_start_matches('&');
        if h.is_empty() || h.len() > 8 {
            return None;
        }
        u32::from_str_radix(h, 16).ok()?
    } else {
        let d: i64 = s.parse().ok()?;
        d as u32
    };
    Some([(v & 0xff) as u8, ((v >> 8) & 0xff) as u8, ((v >> 16) & 0xff) as u8, 255 - (v >> 24) as u8])
}

fn with_alpha(c: [u8; 4], a: u8) -> [u8; 4] {
    [c[0], c[1], c[2], a]
}

/// A word style's colour (a gradient's first colour stands for it).
fn word_color(w: &CaptionWordStyle) -> Option<[u8; 4]> {
    w.color.or(w.gradient.map(|g| g.from))
}

/// Numpad alignment (1-3 bottom, 4-6 middle, 7-9 top).
fn numpad(align: CaptionAlign, anchor: CaptionAnchor) -> i32 {
    let col = match align {
        CaptionAlign::Left => 1,
        CaptionAlign::Center => 2,
        CaptionAlign::Right => 3,
    };
    col + match anchor {
        CaptionAnchor::Bottom => 0,
        CaptionAnchor::Middle => 3,
        CaptionAnchor::Top => 6,
    }
}

fn from_numpad(n: i32) -> Option<(CaptionAlign, CaptionAnchor)> {
    if !(1..=9).contains(&n) {
        return None;
    }
    let align = match (n - 1) % 3 {
        0 => CaptionAlign::Left,
        1 => CaptionAlign::Center,
        _ => CaptionAlign::Right,
    };
    let anchor = match (n - 1) / 3 {
        0 => CaptionAnchor::Bottom,
        1 => CaptionAnchor::Middle,
        _ => CaptionAnchor::Top,
    };
    Some((align, anchor))
}

/// SSA (`\a`, V4 style) alignment to numpad: 1-3 bottom, 5-7 top, 9-11 middle.
fn ssa_to_numpad(n: i32) -> i32 {
    match n {
        5..=7 => n + 2,
        9..=11 => n - 5,
        _ => n,
    }
}

fn num(v: f32) -> String {
    let r = (v * 100.0).round() / 100.0;
    if r == r.trunc() { format!("{}", r as i64) } else { format!("{r}") }
}

/// The style's Bold field: `-1` for 700 and heavier, else `0` (other weights go in a `\b` tag).
fn bold_field(weight: u16) -> i32 {
    if weight >= 700 { -1 } else { 0 }
}

// ------------------------------------------------------------------------------------------------
// write

/// Write an ASS script from a document (its look, or the default look).
pub fn write(doc: &Document, opts: WriteOptions) -> String {
    let look = doc.look.clone().unwrap_or_default();
    let (w, h) = opts.frame.filter(|(w, h)| *w > 0 && *h > 0).unwrap_or((1920, 1080));
    let play_x = ((1080.0 * w as f64 / h as f64).round() as i64).max(1);
    let karaoke = opts.word_timing != WordTiming::Off && doc.cues.iter().any(|c| !c.untimed && !c.words.is_empty());
    let kname = if opts.word_timing == WordTiming::Fill { "kf" } else { "k" };
    let base = look.gradient.map(|g| g.from).unwrap_or(look.color);
    let (primary, secondary) = if karaoke {
        let up = word_color(&look.upcoming).unwrap_or(base);
        let dim = look.upcoming.opacity.unwrap_or(1.0).clamp(0.0, 1.0);
        (word_color(&look.active_look()).unwrap_or(base), with_alpha(up, (up[3] as f32 * dim).round() as u8))
    } else {
        (base, base)
    };
    let size = look.size.max(1.0);
    let boxed = look.background;
    let (border_style, outline_c, outline) =
        if boxed { (3, look.background_color, look.background_pad.map_or(0.2, |p| p[0]) * size) } else { (1, look.outline_color, look.outline) };
    let (shadow, xy_shadow) = match look.shadow_offset {
        Some([x, y]) if x == y && x >= 0.0 => (x, None),
        Some([x, y]) => (0.0, Some((x, y))),
        None => (look.shadow * std::f32::consts::FRAC_1_SQRT_2, None),
    };
    let shadow = if boxed { 0.0 } else { shadow };
    let mut an = numpad(look.align, look.anchor);
    let margin_lr = (play_x as f32 * 0.05).round() as i64;
    let margin_v = (look.margin.clamp(0.0, 0.45) * 1080.0).round() as i64;
    // line-level tags every line carries
    let mut prefix = String::new();
    if !matches!(look.weight, 400 | 700) {
        prefix.push_str(&format!("\\b{}", look.weight));
    }
    if let Some(y) = look.y {
        an = numpad(look.align, CaptionAnchor::Middle);
        let x = match look.align {
            CaptionAlign::Left => margin_lr,
            CaptionAlign::Center => play_x / 2,
            CaptionAlign::Right => play_x - margin_lr,
        };
        prefix.push_str(&format!("\\pos({x},{})", num(y.clamp(0.0, 1.0) * 1080.0)));
    }
    if let Some((x, y)) = xy_shadow.filter(|_| !boxed) {
        prefix.push_str(&format!("\\xshad{}\\yshad{}", num(x), num(y)));
    }
    let font = look.font.replace(',', " ");
    let mut out = String::new();
    out.push_str("[Script Info]\n; Written by Assembly Pro\nScriptType: v4.00+\n");
    out.push_str(&format!("PlayResX: {play_x}\nPlayResY: 1080\nWrapStyle: 0\nScaledBorderAndShadow: yes\nYCbCr Matrix: None\n\n"));
    out.push_str("[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n");
    out.push_str(&format!(
        "Style: Default,{font},{},{},{},{},{},{},{},0,0,100,100,{},0,{border_style},{},{},{an},{margin_lr},{margin_lr},{margin_v},1\n\n",
        num(size),
        style_color(primary),
        style_color(secondary),
        style_color(outline_c),
        style_color(look.shadow_color),
        bold_field(look.weight),
        if look.italic { -1 } else { 0 },
        num(look.letter_spacing * size),
        num(outline),
        num(shadow),
    ));
    out.push_str("[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n");
    let key =
        word_color(&look.key).map(|k| (format!("\\1c{0}\\2c{0}", inline_color(k)), format!("\\1c{}\\2c{}", inline_color(primary), inline_color(secondary))));
    for c in &doc.cues {
        let (s, e) = (cs_of(c.start), cs_of(c.end));
        let e = e.max(s + 1);
        let name = c.speaker.as_deref().unwrap_or("").replace(',', " ");
        let mut text = String::new();
        if !prefix.is_empty() {
            text.push_str(&format!("{{{prefix}}}"));
        }
        text.push_str(&line_text(c, &look, karaoke.then_some(kname), key.as_ref()));
        out.push_str(&format!("Dialogue: 0,{},{},Default,{name},0,0,0,,{text}\n", fmt_time(s), fmt_time(e)));
    }
    out
}

/// One Dialogue text: markup as `\b \i \u`, karaoke tags at word starts, key-word colours, the
/// look's case, `\N` line breaks.
fn line_text(c: &Cue, look: &CaptionStyle, karaoke: Option<&str>, key: Option<&(String, String)>) -> String {
    let (plain, runs) = styled_text(&c.text);
    let spans = word_spans(&plain);
    let aligned =
        !c.words.is_empty() && spans.len() == c.words.len() && spans.iter().zip(&c.words).all(|((r, _), w)| plain.get(r.clone()) == Some(w.text.as_str()));
    let plain = apply_case(&plain, look.text_case());
    // karaoke: a lead-in gap, then per word (duration, gap after it), from rounded boundaries (no
    // drift); a gap is an empty syllable, so word ends survive a round trip
    let (lead, ktag): (i64, Vec<(i64, i64)>) = match karaoke {
        Some(_) if aligned && !c.untimed => {
            let (s, e) = (cs_of(c.start), cs_of(c.end).max(cs_of(c.start) + 1));
            let mut starts: Vec<i64> = Vec::with_capacity(c.words.len());
            for w in &c.words {
                let t = cs_of(w.start.clamp(c.start, c.end)).clamp(s, e);
                starts.push(t.max(starts.last().copied().unwrap_or(s)));
            }
            let d = c
                .words
                .iter()
                .enumerate()
                .map(|(k, w)| {
                    let (a, next) = (starts.get(k).copied().unwrap_or(s), starts.get(k + 1).copied().unwrap_or(e));
                    let end = cs_of(w.end.clamp(c.start, c.end)).clamp(a, next);
                    let end = if end == a { next } else { end };
                    (end - a, next - end)
                })
                .collect();
            (starts.first().map_or(0, |f| f - s), d)
        }
        _ => (0, Vec::new()),
    };
    let bold_off = match look.weight {
        400 => "\\b0".to_string(),
        700 => "\\b1".to_string(),
        w => format!("\\b{w}"),
    };
    let mut out = String::new();
    let kn = karaoke.unwrap_or("k");
    if lead > 0 {
        out.push_str(&format!("{{\\{kn}{lead}}}"));
    }
    let mut k: usize = 0;
    let mut in_key = false;
    let mut mk = assembly_project::Markup::default();
    for (i, ch) in plain.char_indices() {
        let mut tags = String::new();
        // closes first: a key word ends, markup ends
        if k > 0 && spans.get(k - 1).is_some_and(|(r, _)| r.end == i) {
            if in_key && let Some((_, close)) = key {
                tags.push_str(close);
            }
            in_key = false;
            if let Some((_, gap)) = ktag.get(k - 1).filter(|g| g.1 > 0) {
                tags.push_str(&format!("\\{kn}{gap}"));
            }
        }
        let want = runs.iter().find(|(r, _)| r.contains(&i)).map_or(Default::default(), |r| r.1);
        if want != mk {
            if want.bold != mk.bold {
                tags.push_str(if want.bold { "\\b1" } else { &bold_off });
            }
            if want.italic != mk.italic {
                tags.push_str(if want.italic || look.italic { "\\i1" } else { "\\i0" });
            }
            if want.underline != mk.underline {
                tags.push_str(if want.underline { "\\u1" } else { "\\u0" });
            }
            mk = want;
        }
        if spans.get(k).is_some_and(|(r, _)| r.start == i) {
            if let Some((d, _)) = ktag.get(k) {
                tags.push_str(&format!("\\{kn}{d}"));
            }
            if aligned
                && c.words[k].key
                && let Some((open, _)) = key
            {
                tags.push_str(open);
                in_key = true;
            }
            k += 1;
        }
        if !tags.is_empty() {
            out.push_str(&format!("{{{tags}}}"));
        }
        match ch {
            '\n' => out.push_str("\\N"),
            '{' => out.push('('),
            '}' => out.push(')'),
            _ => out.push(ch),
        }
    }
    if let Some((_, gap)) = ktag.last().filter(|g| g.1 > 0 && spans.last().is_some_and(|(r, _)| r.end == plain.len())) {
        out.push_str(&format!("{{\\{kn}{gap}}}"));
    }
    out
}

// ------------------------------------------------------------------------------------------------
// read

/// One style (all sizes in script pixels).
#[derive(Clone, Debug)]
struct AssStyle {
    font: String,
    size: f32,
    primary: [u8; 4],
    secondary: [u8; 4],
    outline_c: [u8; 4],
    back: [u8; 4],
    bold: i32,
    italic: bool,
    underline: bool,
    strike: bool,
    scale: (f32, f32),
    spacing: f32,
    angle: f32,
    border_style: i32,
    outline: f32,
    shadow: f32,
    an: i32,
    margin_v: f32,
}

impl Default for AssStyle {
    fn default() -> Self {
        Self {
            font: "Arial".into(),
            size: 20.0,
            primary: [255, 255, 255, 255],
            secondary: [255, 0, 0, 255],
            outline_c: [0, 0, 0, 255],
            back: [0, 0, 0, 255],
            bold: 0,
            italic: false,
            underline: false,
            strike: false,
            scale: (100.0, 100.0),
            spacing: 0.0,
            angle: 0.0,
            border_style: 1,
            outline: 2.0,
            shadow: 2.0,
            an: 2,
            margin_v: 10.0,
        }
    }
}

/// Override state inside a line (None = the style's).
#[derive(Clone, Debug, Default, PartialEq)]
struct State {
    weight: Option<u16>,
    italic: Option<bool>,
    underline: Option<bool>,
    color: Option<[u8; 4]>,
    color2: Option<[u8; 4]>,
    size: Option<f32>,
    font: Option<String>,
}

/// Line-level tags (the first of each wins, as in ASS players).
#[derive(Clone, Debug, Default)]
struct LineTags {
    an: Option<i32>,
    pos: Option<(f32, f32)>,
    bord: Option<f32>,
    shad: Option<f32>,
    xshad: Option<f32>,
    yshad: Option<f32>,
}

/// A word being read: text, karaoke times (cs from the line start), line break, state.
#[derive(Clone, Debug)]
struct RWord {
    text: String,
    start: i64,
    end: i64,
    br: bool,
    st: State,
}

#[derive(Clone, Debug)]
struct RLine {
    start: Tick,
    end: Tick,
    style: String,
    name: String,
    words: Vec<RWord>,
    timed: bool,
    tags: LineTags,
    first: State,
}

/// What was skipped while reading, for the warnings.
#[derive(Default)]
struct Notes {
    ignored: BTreeSet<String>,
    ko: bool,
    effects: BTreeSet<String>,
    bad_lines: usize,
    empty: usize,
}

fn weight_of(arg: &str) -> Option<u16> {
    let v: i64 = arg.trim().parse().ok()?;
    Some(match v {
        0 => 400,
        1 | -1 => 700,
        100..=900 => v as u16,
        _ => return None,
    })
}

fn f(arg: &str) -> Option<f32> {
    arg.trim().parse::<f32>().ok().filter(|v| v.is_finite())
}

/// Override tag names, longest first (so `\fsp` is not read as `\fs`).
const TAGS: [&str; 56] = [
    "xbord", "ybord", "xshad", "yshad", "alpha", "iclip", "blur", "bord", "shad", "fscx", "fscy", "fade", "move", "clip", "fsp", "fax", "fay", "frx", "fry",
    "frz", "fad", "pos", "org", "pbo", "fn", "fs", "fe", "fr", "an", "be", "kf", "ko", "kt", "1c", "2c", "3c", "4c", "1a", "2a", "3a", "4a", "b", "i", "u",
    "s", "c", "k", "K", "a", "p", "q", "r", "t", "N", "n", "h",
];

/// Split an override block into `(name, arg)` tags.
fn tags(block: &str) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    let mut rest = block;
    while let Some(i) = rest.find('\\') {
        rest = &rest[i + 1..];
        let Some(name) = TAGS.iter().copied().find(|t| rest.starts_with(t)) else {
            // unknown: skip its name
            let n = rest.find('\\').unwrap_or(rest.len());
            let word: String = rest[..n].chars().take_while(|c| c.is_ascii_alphabetic()).collect();
            if !word.is_empty() {
                out.push(("?", word));
            }
            rest = &rest[n..];
            continue;
        };
        rest = &rest[name.len()..];
        let arg = if rest.starts_with('(') {
            // to the matching parenthesis
            let mut depth = 0;
            let mut end = rest.len();
            for (j, ch) in rest.char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            end = j + 1;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let a = rest[..end].to_string();
            rest = &rest[end..];
            a
        } else {
            let n = rest.find('\\').unwrap_or(rest.len());
            let a = rest[..n].to_string();
            rest = &rest[n..];
            a
        };
        out.push((name, arg));
    }
    out
}

fn args(a: &str) -> Vec<f32> {
    a.trim().trim_start_matches('(').trim_end_matches(')').split(',').filter_map(f).collect()
}

/// Read one Dialogue text into words.
fn read_text(text: &str, notes: &mut Notes) -> (Vec<RWord>, bool, LineTags, State) {
    let mut st = State::default();
    let mut tags_line = LineTags::default();
    let mut words: Vec<RWord> = Vec::new();
    let mut cur: Option<RWord> = None;
    let (mut cursor, mut syl_start, mut syl_end) = (0i64, 0i64, 0i64);
    let mut timed = false;
    let mut drawing = false;
    let mut br = false;
    let mut first: Option<State> = None;
    let flush = |cur: &mut Option<RWord>, words: &mut Vec<RWord>| {
        if let Some(w) = cur.take() {
            words.push(w);
        }
    };
    let mut rest = text;
    while let Some(ch) = rest.chars().next() {
        if ch == '{'
            && let Some(close) = rest.find('}')
        {
            for (name, arg) in tags(&rest[1..close]) {
                match name {
                    "k" | "K" | "kf" | "ko" => {
                        let d = f(&arg).unwrap_or(0.0).max(0.0) as i64;
                        syl_start = cursor;
                        cursor = cursor.saturating_add(d);
                        syl_end = cursor;
                        timed = true;
                        notes.ko |= name == "ko";
                    }
                    "b" => st.weight = weight_of(&arg),
                    "i" => st.italic = f(&arg).map(|v| v != 0.0),
                    "u" => st.underline = f(&arg).map(|v| v != 0.0),
                    "c" | "1c" => st.color = parse_color(&arg).map(|c| with_alpha(c, 255)),
                    "2c" => st.color2 = parse_color(&arg).map(|c| with_alpha(c, 255)),
                    "fs" => st.size = f(&arg).filter(|v| *v > 0.0),
                    "fn" => st.font = Some(arg.trim().to_string()).filter(|s| !s.is_empty()),
                    "r" => st = State::default(),
                    "an" => tags_line.an = tags_line.an.or(f(&arg).map(|v| v as i32)),
                    "a" => tags_line.an = tags_line.an.or(f(&arg).map(|v| ssa_to_numpad(v as i32))),
                    "pos" => {
                        if let [x, y] = args(&arg)[..] {
                            tags_line.pos = tags_line.pos.or(Some((x, y)));
                        }
                    }
                    "bord" => tags_line.bord = tags_line.bord.or(f(&arg)),
                    "shad" => tags_line.shad = tags_line.shad.or(f(&arg)),
                    "xshad" => tags_line.xshad = tags_line.xshad.or(f(&arg)),
                    "yshad" => tags_line.yshad = tags_line.yshad.or(f(&arg)),
                    "p" => drawing = f(&arg).is_some_and(|v| v > 0.0),
                    "N" | "n" | "h" => {}
                    "?" => {
                        notes.ignored.insert(arg);
                    }
                    other => {
                        notes.ignored.insert(other.to_string());
                    }
                }
            }
            rest = &rest[close + 1..];
            continue;
        }
        if ch == '\\' && (rest[1..].starts_with('N') || rest[1..].starts_with('n') || rest[1..].starts_with('h')) {
            flush(&mut cur, &mut words);
            if !rest[1..].starts_with('h') && !drawing {
                br = !words.is_empty();
            }
            rest = &rest[2..];
            continue;
        }
        rest = &rest[ch.len_utf8()..];
        if drawing {
            continue;
        }
        if ch.is_whitespace() {
            flush(&mut cur, &mut words);
            continue;
        }
        if first.is_none() {
            first = Some(st.clone());
        }
        match cur.as_mut() {
            Some(w) => {
                w.text.push(ch);
                w.end = syl_end.max(w.start);
            }
            None => {
                cur = Some(RWord { text: ch.to_string(), start: syl_start, end: syl_end.max(syl_start), br, st: st.clone() });
                br = false;
            }
        }
    }
    flush(&mut cur, &mut words);
    (words, timed, tags_line, first.unwrap_or_default())
}

/// Split a `Format:` / `Style:` / `Dialogue:` value into `n` comma fields (the last keeps commas).
fn fields(v: &str, n: usize) -> Vec<&str> {
    v.splitn(n.max(1), ',').map(str::trim_start).collect()
}

fn columns(v: &str) -> Vec<String> {
    v.split(',').map(|c| c.trim().to_ascii_lowercase()).collect()
}

/// The value most lines share (more than half of `n`).
fn vote<T: Clone + PartialEq>(vals: impl Iterator<Item = Option<T>>, n: usize) -> Option<T> {
    let mut counts: Vec<(T, usize)> = Vec::new();
    for v in vals.flatten() {
        match counts.iter_mut().find(|(c, _)| *c == v) {
            Some(c) => c.1 += 1,
            None => counts.push((v, 1)),
        }
    }
    counts.into_iter().max_by_key(|c| c.1).filter(|c| c.1 * 2 > n).map(|c| c.0)
}

/// Parse an ASS/SSA script.
pub fn parse(text: &str) -> Result<Document> {
    let mut doc = Document::default();
    let mut notes = Notes::default();
    let mut section = String::new();
    let mut info: BTreeMap<String, String> = BTreeMap::new();
    let mut styles: BTreeMap<String, AssStyle> = BTreeMap::new();
    let mut style_cols: Vec<String> = Vec::new();
    let mut event_cols: Vec<String> = Vec::new();
    let mut ssa = false;
    let mut lines: Vec<RLine> = Vec::new();
    let mut seen_info = false;
    for (ln, raw) in text.lines().enumerate() {
        let l = raw.trim_start_matches('\u{feff}').trim();
        if l.is_empty() || l.starts_with(';') || l.starts_with("!:") {
            continue;
        }
        if l.starts_with('[') && l.ends_with(']') {
            section = l[1..l.len() - 1].trim().to_ascii_lowercase();
            seen_info |= section == "script info";
            if section == "v4 styles" {
                ssa = true;
            }
            continue;
        }
        let Some((key, value)) = l.split_once(':') else { continue };
        let (key, value) = (key.trim(), value.trim());
        match section.as_str() {
            "script info" => {
                info.insert(key.to_ascii_lowercase(), value.to_string());
            }
            "v4+ styles" | "v4 styles" | "v4 styles+" => {
                if key.eq_ignore_ascii_case("format") {
                    style_cols = columns(value);
                } else if key.eq_ignore_ascii_case("style") {
                    if style_cols.is_empty() {
                        style_cols = columns(if ssa {
                            "Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, TertiaryColour, BackColour, Bold, Italic, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, AlphaLevel, Encoding"
                        } else {
                            "Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding"
                        });
                    }
                    let vals = fields(value, style_cols.len());
                    let get = |name: &str| style_cols.iter().position(|c| c == name).and_then(|i| vals.get(i)).map(|v| v.trim());
                    let mut s = AssStyle::default();
                    let name = get("name").unwrap_or("Default").trim_start_matches('*').to_string();
                    if let Some(v) = get("fontname").filter(|v| !v.is_empty()) {
                        s.font = v.trim_start_matches('@').to_string();
                    }
                    let fl = |n: &str, d: f32| get(n).and_then(f).unwrap_or(d);
                    s.size = fl("fontsize", s.size).max(1.0);
                    let col = |n: &str| get(n).and_then(parse_color);
                    s.primary = col("primarycolour").or(col("primarycolor")).unwrap_or(s.primary);
                    // no SecondaryColour column: karaoke words do not change colour
                    s.secondary = col("secondarycolour").or(col("secondarycolor")).unwrap_or(s.primary);
                    s.outline_c = col("outlinecolour").or(col("outlinecolor")).or(col("tertiarycolour")).unwrap_or(s.outline_c);
                    s.back = col("backcolour").or(col("backcolor")).unwrap_or(s.back);
                    s.bold = fl("bold", 0.0) as i32;
                    s.italic = fl("italic", 0.0) != 0.0;
                    s.underline = fl("underline", 0.0) != 0.0;
                    s.strike = fl("strikeout", 0.0) != 0.0;
                    s.scale = (fl("scalex", 100.0), fl("scaley", 100.0));
                    s.spacing = fl("spacing", 0.0);
                    s.angle = fl("angle", 0.0);
                    s.border_style = fl("borderstyle", 1.0) as i32;
                    s.outline = fl("outline", s.outline).max(0.0);
                    s.shadow = fl("shadow", s.shadow).max(0.0);
                    let a = fl("alignment", 2.0) as i32;
                    s.an = if ssa { ssa_to_numpad(a) } else { a };
                    s.margin_v = fl("marginv", s.margin_v).max(0.0);
                    if ssa && let Some(alpha) = get("alphalevel").and_then(f).filter(|a| *a > 0.0) {
                        // SSA: one transparency for every colour
                        let a = 255 - (alpha.clamp(0.0, 255.0) as u8);
                        for c in [&mut s.primary, &mut s.secondary, &mut s.outline_c, &mut s.back] {
                            c[3] = a;
                        }
                    }
                    styles.insert(name.to_ascii_lowercase(), s);
                }
            }
            "events" => {
                if key.eq_ignore_ascii_case("format") {
                    event_cols = columns(value);
                    continue;
                }
                if !key.eq_ignore_ascii_case("dialogue") {
                    continue;
                }
                if event_cols.is_empty() {
                    event_cols = columns(if ssa {
                        "Marked, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text"
                    } else {
                        "Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text"
                    });
                }
                let vals = fields(value, event_cols.len());
                let get = |name: &str| event_cols.iter().position(|c| c == name).and_then(|i| vals.get(i)).copied();
                let (Some(start), Some(end), Some(body)) = (get("start").and_then(parse_clock), get("end").and_then(parse_clock), get("text")) else {
                    notes.bad_lines += 1;
                    doc.warnings.push(format!("line {}: bad Dialogue line", ln + 1));
                    continue;
                };
                if end <= start {
                    notes.bad_lines += 1;
                    continue;
                }
                if let Some(e) = get("effect").map(str::trim).filter(|e| !e.is_empty()) {
                    notes.effects.insert(e.split(';').next().unwrap_or(e).to_string());
                }
                let (words, timed, tags, first) = read_text(body, &mut notes);
                if words.is_empty() {
                    notes.empty += 1;
                    continue;
                }
                lines.push(RLine {
                    start,
                    end,
                    style: get("style").unwrap_or("Default").trim().trim_start_matches('*').to_ascii_lowercase(),
                    name: get("name").unwrap_or("").trim().to_string(),
                    words,
                    timed,
                    tags,
                    first,
                });
            }
            _ => {}
        }
    }
    if !seen_info && lines.is_empty() {
        return Err(Error::NotFormat("ASS/SSA"));
    }

    // script resolution
    let px = info.get("playresx").and_then(|v| f(v)).filter(|v| *v > 0.0);
    let py = info.get("playresy").and_then(|v| f(v)).filter(|v| *v > 0.0);
    let play_y = match (px, py) {
        (_, Some(y)) => y,
        (Some(1280.0), None) => 1024.0,
        (Some(x), None) => x * 3.0 / 4.0,
        (None, None) => 288.0,
    };
    let k = 1080.0 / play_y;
    let scaled_border = info.get("scaledborderandshadow").is_some_and(|v| v.trim().eq_ignore_ascii_case("yes"));
    // unscaled borders are in video pixels (taken as 1080-line pixels)
    let bk = if scaled_border { k } else { 1.0 };

    // the main style
    let mut uses: BTreeMap<&str, usize> = BTreeMap::new();
    for l in &lines {
        *uses.entry(l.style.as_str()).or_default() += 1;
    }
    let main_name = uses.iter().max_by_key(|(n, c)| (**c, std::cmp::Reverse(**n))).map(|(n, _)| n.to_string()).unwrap_or_else(|| "default".into());
    let sty = styles.get(&main_name).cloned().unwrap_or_else(|| {
        if !lines.is_empty() && !styles.is_empty() {
            doc.warnings.push(format!("style \"{main_name}\" is not defined; using defaults"));
        }
        AssStyle::default()
    });
    let others: Vec<&str> = uses.keys().copied().filter(|n| *n != main_name).collect();
    if !others.is_empty() {
        let n: usize = others.iter().map(|o| uses.get(o).copied().unwrap_or(0)).sum();
        doc.warnings.push(format!("{n} lines use other styles ({}); they use the \"{main_name}\" look", others.join(", ")));
    }
    let main: Vec<&RLine> = lines.iter().filter(|l| l.style == main_name).collect();
    let n = main.len();

    // line-level tags most lines carry change the look
    let an = vote(main.iter().map(|l| l.tags.an), n).unwrap_or(sty.an);
    let pos = vote(main.iter().map(|l| l.tags.pos.map(|p| (p.0.to_bits(), p.1.to_bits()))), n).map(|(x, y)| (f32::from_bits(x), f32::from_bits(y)));
    let bord = vote(main.iter().map(|l| l.tags.bord.map(f32::to_bits)), n).map(f32::from_bits).unwrap_or(sty.outline);
    let shad = vote(main.iter().map(|l| l.tags.shad.map(f32::to_bits)), n).map(f32::from_bits).unwrap_or(sty.shadow);
    let xshad = vote(main.iter().map(|l| l.tags.xshad.map(f32::to_bits)), n).map(f32::from_bits);
    let yshad = vote(main.iter().map(|l| l.tags.yshad.map(f32::to_bits)), n).map(f32::from_bits);
    let weight = vote(main.iter().map(|l| l.first.weight), n).unwrap_or(match sty.bold {
        0 => 400,
        b if (100..=900).contains(&b) => b as u16,
        _ => 700,
    });
    let italic = vote(main.iter().map(|l| l.first.italic), n).unwrap_or(sty.italic);
    let primary = vote(main.iter().map(|l| l.first.color), n).map(|c| with_alpha(c, sty.primary[3])).unwrap_or(sty.primary);
    let secondary = vote(main.iter().map(|l| l.first.color2), n).map(|c| with_alpha(c, sty.secondary[3])).unwrap_or(sty.secondary);
    let font = vote(main.iter().map(|l| l.first.font.clone()), n).unwrap_or(sty.font.clone());
    let fsize = vote(main.iter().map(|l| l.first.size.map(f32::to_bits)), n).map(f32::from_bits).unwrap_or(sty.size);
    let tagged = |pick: fn(&LineTags) -> bool| main.iter().filter(|l| pick(&l.tags)).count();
    let odd = tagged(|t| t.an.is_some() || t.pos.is_some() || t.bord.is_some() || t.shad.is_some() || t.xshad.is_some() || t.yshad.is_some());
    if odd > 0 && odd * 2 <= n {
        doc.warnings.push(format!("{odd} lines set their own position, outline or shadow; they use the track look"));
    }

    let karaoke = main.iter().any(|l| l.timed);
    let mut look = CaptionStyle { font: font.clone(), size: round2(fsize * k), weight, italic, ..CaptionStyle::default() };
    if karaoke && secondary != primary {
        look.color = secondary;
        look.active = CaptionWordStyle { color: Some(primary), ..Default::default() };
        look.spoken = CaptionWordStyle { color: Some(primary), ..Default::default() };
    } else {
        look.color = primary;
    }
    look.letter_spacing = round2(sty.spacing / sty.size.max(1.0));
    if sty.border_style == 3 {
        look.background = true;
        look.background_color = sty.outline_c;
        look.outline = 0.0;
        look.shadow = 0.0;
    } else {
        look.background = false;
        look.outline = round2(bord * bk);
        look.outline_color = sty.outline_c;
        look.shadow_color = sty.back;
        match (xshad, yshad) {
            (None, None) => look.shadow = round2(shad * bk * std::f32::consts::SQRT_2),
            (x, y) => {
                look.shadow = 0.0;
                look.shadow_offset = Some([round2(x.unwrap_or(shad) * bk), round2(y.unwrap_or(shad) * bk)]);
            }
        }
    }
    let (align, anchor) = from_numpad(an).unwrap_or_default();
    look.align = align;
    look.anchor = anchor;
    match (pos, anchor) {
        (Some((_, y)), CaptionAnchor::Middle) => look.y = Some(round4(y / play_y)),
        (Some((_, y)), CaptionAnchor::Bottom) => look.margin = round4(((play_y - y) / play_y).clamp(0.0, 0.45)),
        (Some((_, y)), CaptionAnchor::Top) => look.margin = round4((y / play_y).clamp(0.0, 0.45)),
        (None, CaptionAnchor::Middle) => {}
        (None, _) => look.margin = round4((sty.margin_v / play_y).clamp(0.0, 0.45)),
    }
    if sty.underline || sty.strike {
        doc.warnings.push("underline / strikeout style ignored".into());
    }
    if sty.scale != (100.0, 100.0) || sty.angle != 0.0 {
        doc.warnings.push("style scale / angle ignored".into());
    }

    // key words: words coloured with \1c and \2c alike, all one colour
    let key_colour = {
        let mut ks = main.iter().flat_map(|l| &l.words).filter_map(|w| w.st.color.filter(|c| Some(*c) == w.st.color2));
        let first = ks.next();
        first.filter(|c| ks.all(|o| o == *c))
    };
    if let Some(kc) = key_colour {
        look.key = CaptionWordStyle { color: Some(with_alpha(kc, primary[3])), ..Default::default() };
    }

    for l in &lines {
        doc.cues.push(cue_of(l, &look, fsize, key_colour));
    }
    if karaoke && notes.ko {
        doc.warnings.push("\\ko (outline karaoke) is drawn as a plain word highlight".into());
    }
    if !notes.ignored.is_empty() {
        doc.warnings.push(format!("ignored effects: {}", notes.ignored.iter().map(|t| format!("\\{t}")).collect::<Vec<_>>().join(", ")));
    }
    if !notes.effects.is_empty() {
        doc.warnings.push(format!("ignored line effects: {}", notes.effects.iter().cloned().collect::<Vec<_>>().join(", ")));
    }
    if notes.empty > 0 {
        doc.warnings.push(format!("{} lines without text (drawings or empty) skipped", notes.empty));
    }
    if notes.bad_lines > 0 && !doc.warnings.iter().any(|w| w.contains("bad Dialogue")) {
        doc.warnings.push(format!("{} lines with bad times skipped", notes.bad_lines));
    }
    let mut sorted: Vec<(Tick, Tick)> = doc.cues.iter().map(|c| (c.start, c.end)).collect();
    sorted.sort();
    let overlaps = sorted.windows(2).filter(|w| w[1].0 < w[0].1).count();
    if overlaps > 0 {
        doc.warnings.push(format!("{overlaps} lines overlap the one before; captions show one at a time"));
    }
    doc.look = Some(look);
    Ok(doc)
}

fn round2(v: f32) -> f32 {
    (v * 100.0).round() / 100.0
}

fn round4(v: f32) -> f32 {
    (v * 10_000.0).round() / 10_000.0
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// A read line as a cue: text with `<b>/<i>/<u>` markup, words (absolute times, key flags, own
/// looks for what differs from the look).
fn cue_of(l: &RLine, look: &CaptionStyle, fsize: f32, key_colour: Option<[u8; 4]>) -> Cue {
    let dur = l.end - l.start;
    let mut text = String::new();
    let mut mk = assembly_project::Markup::default();
    let mut words = Vec::with_capacity(l.words.len());
    let open = |w: &RWord| assembly_project::Markup {
        bold: w.st.weight.is_some_and(|x| x >= 700 && look.weight < 700),
        italic: w.st.italic == Some(true) && !look.italic,
        underline: w.st.underline == Some(true),
    };
    for (i, w) in l.words.iter().enumerate() {
        let want = open(w);
        if want != mk {
            text.push_str(&close_tags(mk, want));
        }
        if i > 0 {
            text.push(if w.br { '\n' } else { ' ' });
        }
        if want != mk {
            text.push_str(&open_tags(mk, want));
            mk = want;
        }
        text.push_str(&esc(&w.text));
        let mut own = CaptionWordStyle::default();
        if let Some(x) = w.st.weight.filter(|x| *x != look.weight && !(want.bold && *x >= 700)) {
            own.weight = Some(x);
        }
        if w.st.italic == Some(false) && look.italic {
            own.italic = Some(false);
        }
        if let Some(fnt) = w.st.font.as_ref().filter(|x| **x != look.font) {
            own.font = Some(fnt.clone());
        }
        if let Some(s) = w.st.size {
            let sc = round2(s / fsize.max(1.0));
            if (sc - 1.0).abs() > 0.01 {
                own.scale = Some(sc);
            }
        }
        let is_key = key_colour.is_some() && w.st.color.is_some() && w.st.color == w.st.color2 && w.st.color == key_colour;
        if !is_key
            && let Some(c) = w.st.color
            && with_alpha(c, 255) != with_alpha(look.color, 255)
            && Some(with_alpha(c, 255)) != word_color(&look.active).map(|a| with_alpha(a, 255))
        {
            own.color = Some(c);
        }
        let (start, end) = if l.timed {
            let s = (l.start + tick_of_cs(w.start)).min(l.end);
            (s, (l.start + tick_of_cs(w.end)).clamp(s, l.end))
        } else {
            (l.start, l.start)
        };
        words.push(CaptionWord { text: w.text.clone(), start, end, key: is_key, br: w.br && i > 0, style: own, uncensored: None });
    }
    text.push_str(&close_tags(mk, Default::default()));
    if !l.timed {
        // evenly spread, like any untimed caption
        for (w, u) in words.iter_mut().zip(untimed_words(&text, dur)) {
            w.start = l.start + u.start;
            w.end = l.start + u.end;
        }
    }
    Cue {
        start: l.start,
        end: l.end,
        text,
        speaker: Some(l.name.clone()).filter(|n| !n.is_empty()),
        id: None,
        settings: String::new(),
        words,
        untimed: !l.timed,
    }
}

fn close_tags(from: assembly_project::Markup, to: assembly_project::Markup) -> String {
    let mut s = String::new();
    for (on, off, tag) in [(from.underline, to.underline, "u"), (from.italic, to.italic, "i"), (from.bold, to.bold, "b")] {
        if on && !off {
            s.push_str(&format!("</{tag}>"));
        }
    }
    s
}

fn open_tags(from: assembly_project::Markup, to: assembly_project::Markup) -> String {
    let mut s = String::new();
    for (on, off, tag) in [(to.bold, from.bold, "b"), (to.italic, from.italic, "i"), (to.underline, from.underline, "u")] {
        if on && !off {
            s.push_str(&format!("<{tag}>"));
        }
    }
    s
}

#[cfg(test)]
#[path = "ass_tests.rs"]
mod tests;

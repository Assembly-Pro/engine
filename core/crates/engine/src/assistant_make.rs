//! Make actions: new things the assistant can create in one step ("make an end card with the meat cost", "add
//! simple captions", "put the market photo in"). Each is one command and one Undo step (product decision, 2026-11-08).
//!
//! A new title, lower third, end card or caption track starts from the project's own style: the font, weight,
//! text color and backing box of the latest graphic on the open sequence, else the caption style of any caption
//! track in the project. Nothing is invented: with neither, the command refuses with [`NO_STYLE`] and the assistant
//! shows the starter looks ([`LOOKS`]) as a picker; the one the user picks comes back as `look`. Positions and
//! sizes are fixed layouts per kind, scaled to the frame (layout, not a look).
//!
//! The words and numbers on a graphic are the AI's (an explicit authoring point); `source` says where they came
//! from ("the transcript at 2:14") and comes back in the result for the chat line.
use assembly_edit::transcript::{self as tx, CaptionRules};
use assembly_project::{CaptionFormat, CaptionStyle, CaptionTrack, ItemId, ItemKind, MediaRef, TrackId};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, bool_p, f64_p, has_seq, str_p, time_p, u64_p};
use crate::{EngineError, Result, Session};

/// The refusal when the project has no style to start from. The assistant harness matches this text and shows the
/// starter looks instead of the error (assistant-harness.js).
pub const NO_STYLE: &str = "This project has no graphics or captions yet, so there is no style to start from";

/// A text style taken from the project (or a starter look the user picked).
#[derive(Clone, Debug, PartialEq)]
struct Style {
    font: String,
    weight: String,
    fill: [f64; 4],
    /// A box behind the text, when the reference has one.
    plate: Option<[f64; 4]>,
    /// The caption font family (captions draw with the text crate's fonts, graphics with the scene fonts).
    caption_font: String,
    /// Where it came from, in plain words, for the chat line.
    from: String,
}

/// Starter looks, offered only when the project has none (the picker in assistant-routes.js SOURCES.starter_look
/// mirrors these names). (name, graphic font, weight, caption font, box behind the text)
pub const LOOKS: [(&str, &str, &str, &str, bool); 3] = [
    ("Clean", "DM Sans", "SemiBold", "Inter", false),
    ("Boxed", "DM Sans", "SemiBold", "Inter", true),
    ("Serif", "Playfair Display", "SemiBold", "Noto Serif", false),
];
const WHITE: [f64; 4] = [1.0, 1.0, 1.0, 1.0];
const PLATE: [f64; 4] = [0.0, 0.0, 0.0, 0.75];

fn look(name: &str) -> Option<Style> {
    LOOKS.iter().find(|l| l.0.eq_ignore_ascii_case(name.trim())).map(|&(n, font, weight, caption, boxed)| Style {
        font: font.into(),
        weight: weight.into(),
        fill: WHITE,
        plate: boxed.then_some(PLATE),
        caption_font: caption.into(),
        from: format!("the {n} look you picked"),
    })
}

fn color(v: &Value) -> Option<[f64; 4]> {
    let a = v.as_array()?;
    let c = |i: usize| a.get(i).and_then(Value::as_f64).filter(|x| x.is_finite()).map(|x| x.clamp(0.0, 1.0));
    Some([c(0)?, c(1)?, c(2)?, a.get(3).map_or(Some(1.0), |_| c(3))?])
}
fn to_u8(c: [f64; 4]) -> [u8; 4] {
    c.map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8)
}
fn to_f(c: [u8; 4]) -> [f64; 4] {
    c.map(|x| f64::from(x) / 255.0)
}

/// The latest graphic on the open sequence that has text: its biggest text's font and color, and the fill of its
/// first non-text layer as the box. Read through the assistant's own graphic lookup.
fn graphic_style(s: &mut Session) -> Option<Style> {
    let seq = s.active_sequence()?;
    let mut clips: Vec<(Tick, u64)> = seq
        .video_tracks
        .iter()
        .flat_map(|t| t.items.iter())
        .filter(|c| s.project.item(c.item).is_some_and(|i| matches!(i.kind, ItemKind::Graphic { .. })) || s.project.podcast_graphics.contains_key(&c.item))
        .map(|c| (c.start, c.id.0))
        .collect();
    clips.sort();
    // ponytail: the 8 latest graphics at most; an older one only matters when all of those lack text.
    for (_, id) in clips.into_iter().rev().take(8) {
        let Ok(g) = crate::podcast_assistant::lookup::lookup(s, "inspect_graphic", &json!({ "id": id })) else { continue };
        let layers = g["layers"].as_array().cloned().unwrap_or_default();
        let text = layers
            .iter()
            .filter(|l| l["font"].as_str().is_some_and(|f| !f.is_empty()))
            .max_by(|a, b| a["size"].as_f64().unwrap_or(0.0).total_cmp(&b["size"].as_f64().unwrap_or(0.0)));
        let Some(text) = text else { continue };
        let font = text["font"].as_str().unwrap_or_default().to_string();
        return Some(Style {
            caption_font: crate::podcast_scene::font_family(&font).to_string(),
            font,
            weight: text["style"].as_str().filter(|w| !w.is_empty()).unwrap_or("Regular").into(),
            fill: color(&text["fill"]).unwrap_or(WHITE),
            plate: layers.iter().filter(|l| l.get("text").is_none()).find_map(|l| color(&l["fill"])),
            from: format!("the graphic \"{}\"", g["name"].as_str().unwrap_or("on the timeline")),
        });
    }
    None
}

/// The colors of the project's latest graphic (its text, then its box), for the caption playbook's color swatches
/// (assistant_lookup.rs caption_style): project colors come before the basics.
pub(crate) fn graphic_colors(s: &mut Session) -> Vec<[u8; 4]> {
    graphic_style(s).map(|g| std::iter::once(g.fill).chain(g.plate).map(to_u8).collect()).unwrap_or_default()
}

/// The first caption track in any sequence of the project.
fn caption_track_style(s: &Session) -> Option<(CaptionStyle, String)> {
    let active = s.active_sequence().into_iter();
    let others = s.project.sequences().filter_map(|i| i.as_sequence());
    active.chain(others).flat_map(|q| q.caption_tracks.iter()).next().map(|t| (t.style.clone(), t.name.clone()))
}

/// The style a new graphic starts from: the picked `look`, else the project's graphics, else its captions.
fn graphic_start(s: &mut Session, p: &Value, id: &str) -> Result<Style> {
    let asked = str_p(p, "look").or_else(|| str_p(p, "style"));
    // "auto": the project's own style when it has one, else the neutral Clean look (the caller asked for it).
    let auto = asked.is_some_and(|n| n.trim().eq_ignore_ascii_case("auto"));
    if let Some(name) = asked.filter(|_| !auto) {
        return look(name).ok_or_else(|| bad(id, format!("there is no look \"{name}\"; the looks are Clean, Boxed, Serif or auto")));
    }
    if let Some(style) = graphic_style(s) {
        return Ok(style);
    }
    if let Some((c, name)) = caption_track_style(s) {
        return Ok(Style {
            font: c.font.clone(),
            weight: "SemiBold".into(),
            fill: to_f(c.color),
            plate: c.background.then(|| to_f(c.background_color)),
            caption_font: c.font,
            from: format!("the captions \"{name}\""),
        });
    }
    if auto && let Some(clean) = look("Clean") {
        return Ok(Style { from: "the Clean look (auto: the project had no style yet)".into(), ..clean });
    }
    Err(no_style(id, p))
}

/// [`NO_STYLE`], the looks to pick from, and the same call with `look` added to copy.
fn no_style(id: &str, p: &Value) -> EngineError {
    let mut q = if p.is_object() { p.clone() } else { json!({}) };
    q["look"] = json!("Clean");
    bad(id, format!("{NO_STYLE}. Ask the user to pick a look (Clean, Boxed or Serif) and pass it as look, e.g. {{\"id\":\"{id}\",\"params\":{q}}}"))
}

/// Text inputs: trimmed, at most 200 characters, `max` lines at most.
fn text(p: &Value, key: &str) -> Option<String> {
    str_p(p, key).map(str::trim).filter(|t| !t.is_empty()).map(|t| t.chars().take(200).collect())
}
fn lines(p: &Value, key: &str, max: usize) -> Vec<String> {
    p[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .take(max)
        .map(|t| t.chars().take(200).collect())
        .collect()
}

/// Estimated text width: 0.55 em per character, capitals and digits 0.68 em (an all-caps hook is wider than the
/// workflow estimate, and its box must hold it).
fn width(t: &str, size: f64) -> f64 {
    t.lines().map(|l| l.chars().map(|c| if c.is_uppercase() || c.is_ascii_digit() { 0.68 } else { 0.55 }).sum::<f64>()).fold(0.0, f64::max) * size
}

fn text_layer(key: &str, t: &str, style: &Style, size: f64, at: [f64; 2]) -> Value {
    json!({"key":key,"name":key,"kind":"text","text":t,"font":style.font,"style":style.weight,"size":size,"position":at,"fill":style.fill})
}
/// A box behind a block of text, `b` = [x, y, w, h] (the rectangle layer sits at its centre), rounded by `radius`.
fn plate_layer(key: &str, fill: [f64; 4], b: [f64; 4], radius: f64) -> Value {
    json!({"key":key,"name":key,"kind":"rect","rect":[b[2].max(1.0),b[3].max(1.0)],"position":[b[0]+b[2]/2.0,b[1]+b[3]/2.0],"fill":fill,"radius":radius})
}

/// Greedy word wrap of `t` at `size` into lines no wider than `max`, at most `n` lines (the last takes the rest).
fn wrap(t: &str, size: f64, max: f64, n: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in t.split_whitespace() {
        let full = out.len() >= n;
        match out.last_mut() {
            Some(line) if full || width(&format!("{line} {word}"), size) <= max => {
                line.push(' ');
                line.push_str(word);
            }
            _ => out.push(word.to_string()),
        }
    }
    if out.is_empty() {
        out.push(t.to_string());
    }
    out
}

/// Which graphic a make command builds.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Title,
    LowerThird,
    EndCard,
}

/// Where a graphic sits inside the safe area: vertical (top / middle / bottom) and horizontal (left / centre / right).
#[derive(Clone, Copy, PartialEq, Debug)]
struct Pos {
    v: i8,
    h: i8,
}

/// The default spot: a lower third sits bottom left, except on vertical video, where the bottom of the safe area
/// belongs to the captions, so it sits top left. On vertical video a title (a hook) sits at the top of the safe
/// area, clear of the speaker's face in the middle and of the captions below it, and so does an end card (the
/// captions may run on over it); landscape titles and end cards sit in the middle.
fn position_p(p: &Value, kind: Kind, vertical: bool, id: &str) -> Result<Pos> {
    let default = match kind {
        Kind::LowerThird if vertical => Pos { v: -1, h: -1 },
        // the captions run on over the end of a short: keep its end card above them
        Kind::Title | Kind::EndCard if vertical => Pos { v: -1, h: 0 },
        Kind::LowerThird => Pos { v: 1, h: -1 },
        _ => Pos { v: 0, h: 0 },
    };
    let Some(name) = str_p(p, "position") else { return Ok(default) };
    let pos = match name.trim().to_ascii_lowercase().replace(['_', ' '], "-").as_str() {
        "bottom-left" => Pos { v: 1, h: -1 },
        "bottom-right" => Pos { v: 1, h: 1 },
        "bottom" | "bottom-center" | "bottom-centre" => Pos { v: 1, h: 0 },
        "top-left" => Pos { v: -1, h: -1 },
        "top-right" => Pos { v: -1, h: 1 },
        "top" | "top-center" | "top-centre" => Pos { v: -1, h: 0 },
        "center" | "centre" | "middle" => Pos { v: 0, h: 0 },
        _ => return Err(bad(id, format!("unknown position `{name}` (bottom-left, bottom-right, bottom, top-left, top-right, top, center)"))),
    };
    Ok(pos)
}

/// The dark box a lower third or title sits on when the project style has none (legibility, not a look).
const DEFAULT_PLATE: [f64; 4] = [0.04, 0.04, 0.05, 0.82];

/// The scene layers for `kind` on a `w` x `h` frame. Text positions are the baseline start of a left-aligned line.
///
/// Sizes follow the frame's short side, so a graphic reads the same at 1080p and in 9:16, and every graphic stays
/// inside the all-platforms safe area (title safe on landscape; clear of the app buttons and caption lines on
/// vertical video). A line too long for the safe width shrinks. Lower thirds and titles sit on a box (the project's
/// box colour, else a dark one) unless `plate` is false; an end card fills the frame with a backdrop (the project's
/// box colour, else a dark one) unless `background` is false.
// ponytail: centred text is placed by the 0.55 em width estimate; measure glyphs if long titles look off-centre.
fn layout(kind: Kind, style: &Style, head: &str, rest: &[String], w: f64, h: f64, pos: Pos, boxed: bool) -> Vec<Value> {
    let short = w.min(h);
    let safe = assembly_project::safe_zone::SafePlatform::All.insets(w as u32, h as u32).rect(w as f32, h as f32).map(f64::from);
    // On a tall frame the short side is the width, so text sized by it alone reads small: a vertical hook,
    // name strap or end card gets a fifth more (a title line is about 6.4 % of the frame height).
    let k = if h > w * 1.25 { 1.2 } else { 1.0 };
    let (big0, small0) = match kind {
        Kind::LowerThird => (short * 0.058 * k, short * 0.036 * k),
        Kind::Title => (short * 0.095 * k, short * 0.048 * k),
        Kind::EndCard => (short * 0.085 * k, short * 0.045 * k),
    };
    let pad0 = big0 * 0.45;
    let avail = safe[2] - safe[0] - pad0 * 2.0;
    // A title or end card wraps a long head over up to 3 lines (a hook reads big); a lower third keeps one line.
    // (up to 4 lines on a tall frame, where the width is short).
    let heads = if kind == Kind::LowerThird { vec![head.to_string()] } else { wrap(head, big0, avail, if h > w * 1.25 { 4 } else { 3 }) };
    let k_big = heads.iter().map(|l| avail / width(l, big0).max(1.0)).fold(1.0, f64::min);
    let k_small = rest.iter().map(|l| avail / width(l, small0).max(1.0)).fold(1.0, f64::min);
    let (big, small, pad) = (big0 * k_big, small0 * k_small, pad0);
    let lines: Vec<(&str, String, f64)> = heads
        .into_iter()
        .enumerate()
        .map(|(i, l)| (if i == 0 { "Title" } else { "Title more" }, l, big))
        .chain(rest.iter().take(if kind == Kind::LowerThird { 1 } else { 8 }).enumerate().map(|(i, l)| {
            (
                if kind == Kind::LowerThird {
                    "Subtitle"
                } else if i == 0 {
                    "Line 1"
                } else {
                    "Line"
                },
                l.clone(),
                small,
            )
        }))
        .collect();
    let line_h = |size: f64| size * 1.3;
    let text_h: f64 = lines.iter().map(|l| line_h(l.2)).sum();
    let text_w = lines.iter().map(|l| width(&l.1, l.2)).fold(0.0, f64::max);
    let (bw, bh) = (text_w + pad * 2.0, text_h + pad * 1.4);
    // centred in the safe area, not the frame: on a tall frame the button rail makes the right inset the larger one
    let mid = (safe[0] + safe[2]) / 2.0;
    let bx = match pos.h {
        -1 => safe[0],
        1 => safe[2] - bw,
        _ => mid - bw / 2.0,
    };
    let by = match pos.v {
        -1 => safe[1],
        1 => safe[3] - bh,
        _ => (h - bh) / 2.0,
    };
    let mut out = Vec::new();
    let backdrop = kind == Kind::EndCard && boxed;
    if backdrop {
        out.push(plate_layer("Background", style.plate.unwrap_or([DEFAULT_PLATE[0], DEFAULT_PLATE[1], DEFAULT_PLATE[2], 0.92]), [0.0, 0.0, w, h], 0.0));
    } else if boxed {
        out.push(plate_layer("Box", style.plate.unwrap_or(DEFAULT_PLATE), [bx, by, bw, bh], pad * 0.35));
    }
    let mut y = by + pad * 0.7;
    for (i, (name, t, size)) in lines.iter().enumerate() {
        let x = match pos.h {
            -1 => bx + pad,
            1 => bx + bw - pad - width(t, *size),
            _ => mid - width(t, *size) / 2.0,
        };
        // baseline: the line box is 1.3 x the size, cap height about 0.72 of it
        let baseline = y + line_h(*size) / 2.0 + size * 0.24;
        y += line_h(*size);
        // Keys are unique per layer ("Line" repeats).
        let key = if *name == "Line" || *name == "Title more" { format!("{name} {i}") } else { (*name).to_string() };
        let mut layer = text_layer(&key, t, style, *size, [x, baseline]);
        layer["name"] = json!(name.replace("Line 1", "Line"));
        if *size < big {
            let f = style.fill;
            layer["fill"] = json!([f[0], f[1], f[2], f[3] * 0.85]);
        }
        out.push(layer);
    }
    out
}

fn sequence_frame(s: &Session) -> Result<(u32, u32, f64, Tick)> {
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let r = q.settings.frame_rate;
    Ok((q.settings.width, q.settings.height, r.num as f64 / r.den.max(1) as f64, q.duration()))
}

/// Place a scene as a new graphic at `time` for `seconds`: one Undo step (podcast.graphic.importScene).
fn place(s: &mut Session, id: &str, name: &str, layers: Vec<Value>, time: Tick, seconds: f64) -> Result<Value> {
    let (w, h, fps, _) = sequence_frame(s)?;
    let scene = json!({"version":1,"width":w,"height":h,"fps":fps,"duration":seconds,"source":{"make":id},"layers":layers});
    s.execute("podcast.graphic.importScene", json!({"scene":scene,"name":name,"time":time.0}))
}

fn seconds_p(p: &Value, default: f64, id: &str) -> Result<f64> {
    match f64_p(p, "duration") {
        None => Ok(default),
        Some(d) if d.is_finite() && (0.5..=120.0).contains(&d) => Ok(d),
        Some(_) => Err(bad(id, "duration must be 0.5 to 120 seconds")),
    }
}
fn source_p(p: &Value) -> Value {
    text(p, "source").map_or(Value::Null, Value::from)
}

fn make_graphic(s: &mut Session, p: &Value, kind: Kind) -> Result<Value> {
    let (id, name, default) = match kind {
        Kind::Title => ("graphics.make.title", "Title", 5.0),
        Kind::LowerThird => ("graphics.make.lowerThird", "Lower third", 6.0),
        Kind::EndCard => ("graphics.make.endCard", "End card", 6.0),
    };
    // `label`: the clip's name ("Intro", "Chapter" for full-frame cards that are not the end)
    let label_p = text(p, "label");
    let name = label_p.as_deref().unwrap_or(name);
    // A lower third takes {name, title (their role)?}; everything also takes {title, subtitle?}.
    let named = (kind == Kind::LowerThird).then(|| text(p, "name")).flatten();
    let head = named
        .clone()
        .or_else(|| text(p, "title"))
        .or_else(|| text(p, "text"))
        .ok_or_else(|| bad(id, if kind == Kind::LowerThird { "needs name (or title): the words to show" } else { "needs title: the words to show" }))?;
    let mut rest = lines(p, "lines", 8);
    let role = if named.is_some() { text(p, "subtitle").or_else(|| text(p, "title")).or_else(|| text(p, "role")) } else { text(p, "subtitle") };
    if let Some(sub) = role {
        rest.insert(0, sub);
    }
    let (w, h, _, length) = sequence_frame(s)?;
    // An end card's default length: 6 s; on a piece under 30 s at most a fifth of it (at least 2 s).
    let default =
        if kind == Kind::EndCard && length > Tick::ZERO && length.seconds() < 30.0 { f64::min(default, (length.seconds() * 0.2).max(2.0)) } else { default };
    let seconds = seconds_p(p, default, id)?;
    let pos = position_p(p, kind, h > w, id)?;
    let style = graphic_start(s, p, id)?;
    let boxed = bool_p(p, if kind == Kind::EndCard { "background" } else { "plate" }).unwrap_or(true);
    // `start` (seconds) or the usual time params; an end card ends with the sequence; the others start at the playhead.
    // `at`: "start", "end", "before:<quote>", "after:<quote>", seconds or "marker:<ref>"
    let at = match p.get("at") {
        Some(v) => Some(crate::notes::place_time(s, id, v)?),
        None => None,
    };
    let asked = at.or_else(|| f64_p(p, "start").filter(|x| x.is_finite() && *x >= 0.0).map(Tick::from_seconds_f64)).or_else(|| time_p(s, p, ""));
    let time = match asked {
        Some(t) => t,
        // an end card ends with the sequence, but never covers speech or captions: it starts after the last word
        None if kind == Kind::EndCard => Tick((length.0 - Tick::from_seconds_f64(seconds).0).max(0)).max(spoken_end(s)),
        None => s.playhead(),
    };
    let layers = layout(kind, &style, &head, &rest, f64::from(w), f64::from(h), pos, boxed);
    let label = format!("{name}: {head}").chars().take(60).collect::<String>();
    // `insert: true`: everything from `time` on moves later to make room (one undo step with the graphic)
    let mut out = if bool_p(p, "insert").unwrap_or(false) {
        let len = s.sequence_rate().snap_nearest(Tick::from_seconds_f64(seconds));
        let r = crate::podcast_sources::atomic(s, &format!("Insert {name}"), |work| {
            work.edit_sequence_copies("Insert Gap", |q, ctx, _| {
                crate::notes::insert_gap(q, time, len, ctx);
                Ok(())
            })?;
            place(work, id, &label, layers, time, seconds)
        })?;
        let mut r = r;
        r["inserted_s"] = json!(len.seconds());
        r
    } else if kind == Kind::EndCard && ends_at(s, time, seconds) {
        // past the end of the footage: the last shot plays on under the card (its own sound, not silence), one undo step
        let over = (time + Tick::from_seconds_f64(seconds) - footage_end(s).0).seconds();
        crate::podcast_sources::atomic(s, &format!("Add {name}"), |work| {
            let run = run_on_under(work, time, seconds)?;
            let mut r = place(work, id, &label, layers, time, seconds)?;
            r["runOn_s"] = json!((run * 100.0).round() / 100.0);
            if run + 0.05 < over {
                r["silent_s"] = json!(((over - run) * 100.0).round() / 100.0);
            }
            Ok(r)
        })?
    } else {
        place(s, id, &label, layers, time, seconds)?
    };
    out["style_from"] = json!(style.from);
    out["source"] = source_p(p);
    out["at"] = json!(time.seconds());
    Ok(out)
}

/// The end of the last word or caption on the active sequence (zero without either).
fn spoken_end(s: &Session) -> Tick {
    let words = crate::transcript::sequence_words(s).last().map_or(Tick::ZERO, |w| w.end);
    let caps = s.active_sequence().map_or(Tick::ZERO, |q| q.caption_tracks.iter().map(CaptionTrack::end).max().unwrap_or(Tick::ZERO));
    words.max(caps)
}

/// The footage (picture and sound clips, not graphics) of the active sequence: where it ends, and the clips
/// that end there played at normal speed (id, item, source out).
fn footage_end(s: &Session) -> (Tick, Vec<(assembly_project::ClipId, ItemId, Tick)>) {
    let Some(q) = s.active_sequence() else { return (Tick::ZERO, vec![]) };
    let frame = q.settings.frame_rate.frame_duration();
    let footage: Vec<&assembly_project::TrackItem> = q
        .video_tracks
        .iter()
        .chain(&q.audio_tracks)
        .flat_map(|t| &t.items)
        .filter(|c| !s.project.podcast_graphics.contains_key(&c.item) && s.project.item(c.item).is_some_and(|i| !matches!(i.kind, ItemKind::Graphic { .. })))
        .collect();
    let end = footage.iter().map(|c| c.end()).max().unwrap_or(Tick::ZERO);
    let ending =
        footage.iter().filter(|c| (c.end() - end).abs() <= frame && c.speed == 1.0 && !c.reverse).map(|c| (c.id, c.item, c.source_in + c.duration)).collect();
    (end, ending)
}

/// True when a card at `at` for `seconds` covers the end of the footage and runs on past it.
fn ends_at(s: &Session, at: Tick, seconds: f64) -> bool {
    let (end, ending) = footage_end(s);
    let frame = s.sequence_rate().frame_duration();
    !ending.is_empty() && at <= end + frame && at + Tick::from_seconds_f64(seconds) > end + frame
}

/// An end card at `at` that runs on past the footage: the clips that end with the footage play on under it, all by
/// the same amount, to the card's end at most: as far as the spoken source has no next word (a breath before it)
/// and every source has media. Without a transcribed clip there is no telling whether talk follows, so nothing
/// moves. Returns the seconds added.
fn run_on_under(s: &mut Session, at: Tick, seconds: f64) -> Result<f64> {
    let (end, ending) = footage_end(s);
    let mut room = at + Tick::from_seconds_f64(seconds) - end;
    let mut spoken = false;
    for (_, item, out) in &ending {
        let media = crate::transcript::media_item(s, *item).unwrap_or(*item);
        if let Some(tr) = s.project.transcripts.get(&media) {
            spoken = true;
            let next =
                tr.words.iter().find(|w| w.end > *out + Tick::from_seconds_f64(0.02)).map_or(Tick(i64::MAX / 4), |w| w.start - Tick::from_seconds_f64(0.15));
            room = room.min(next - *out);
        }
        let len = s.project.item(*item).map_or(Tick::ZERO, |i| i.duration());
        room = room.min(len - *out);
    }
    let rate = s.sequence_rate();
    let room = rate.snap_nearest(room.max(Tick::ZERO));
    if !spoken || room.0 < rate.frame_duration().0 * 2 {
        return Ok(0.0);
    }
    let ids: Vec<assembly_project::ClipId> = ending.iter().map(|c| c.0).collect();
    s.edit_sequence("Play On Under End Card", |q, _, _| {
        for t in q.video_tracks.iter_mut().chain(q.audio_tracks.iter_mut()) {
            for c in t.items.iter_mut().filter(|c| ids.contains(&c.id)) {
                c.duration += room;
            }
        }
        Ok(())
    })?;
    Ok(room.seconds())
}

/// A project still by `item` id, else by (part of) its name.
fn photo_item(s: &Session, p: &Value, id: &str) -> Result<(ItemId, String, String)> {
    let stills: Vec<(ItemId, String, String)> = s
        .project
        .items
        .values()
        .filter_map(|i| match &i.kind {
            ItemKind::Media(m) if m.info.kind == assembly_media::MediaKind::Still => match &m.media {
                MediaRef::File { path } => Some((i.id, i.name.clone(), path.clone())),
                MediaRef::Generator(_) => None,
            },
            _ => None,
        })
        .collect();
    let want = u64_p(p, "item").map(ItemId);
    let named = str_p(p, "photo").or_else(|| str_p(p, "name")).map(str::to_lowercase);
    let hit = stills.iter().find(|(i, n, _)| want == Some(*i) || named.as_deref().is_some_and(|w| !w.is_empty() && n.to_lowercase().contains(w)));
    hit.cloned().ok_or_else(|| {
        let names: Vec<&str> = stills.iter().take(12).map(|s| s.1.as_str()).collect();
        if names.is_empty() {
            bad(id, "this project has no photos; import one first")
        } else {
            bad(id, format!("no photo matches; the photos in this project are: {}", names.join(", ")))
        }
    })
}

fn make_photo(s: &mut Session, p: &Value) -> Result<Value> {
    const ID: &str = "graphics.make.photo";
    let (item, name, path) = photo_item(s, p, ID)?;
    if !std::path::Path::new(&path).is_absolute() {
        return Err(bad(ID, "this photo has no file on disk"));
    }
    let size = assembly_render::source_size(&s.project, item).filter(|(a, b)| *a > 0 && *b > 0).ok_or_else(|| bad(ID, "this photo has no size"))?;
    let seconds = seconds_p(p, 5.0, ID)?;
    let (w, h, _, _) = sequence_frame(s)?;
    let (fw, fh, iw, ih) = (f64::from(w), f64::from(h), f64::from(size.0), f64::from(size.1));
    let inset = str_p(p, "layout") == Some("inset");
    // Full frame covers the picture (b-roll); an inset fits it in a box a third of the frame wide, bottom right.
    let (dims, at) = if inset {
        let k = (fw * 0.34 / iw).min(fh * 0.34 / ih);
        let (dw, dh) = (iw * k, ih * k);
        ([dw, dh], [fw - fw * 0.04 - dw / 2.0, fh - fh * 0.06 - dh / 2.0])
    } else {
        let k = (fw / iw).max(fh / ih);
        ([iw * k, ih * k], [fw / 2.0, fh / 2.0])
    };
    let time = time_p(s, p, "").unwrap_or_else(|| s.playhead());
    let layer = json!({"key":"Photo","name":name,"kind":"image","asset":path,"dimensions":dims,"position":at});
    let mut out = place(s, ID, &name, vec![layer], time, seconds)?;
    out["photo"] = json!(name);
    out["at"] = json!(time.seconds());
    Ok(out)
}

/// Captions from the sequence transcript as a new caption track, styled like the project's captions or graphics
/// (or the picked look). One Undo step. Refuses when there is no transcript (it is imported from outside)
/// or when the sequence already has captions.
fn make_captions(s: &mut Session, p: &Value) -> Result<Value> {
    const ID: &str = "captions.make";
    let mut words = crate::transcript::sequence_words(s);
    // a timeline of nested sequences (shorts, scenes) is captioned from the words heard through its nests
    if words.is_empty() {
        words = crate::transcript::nested_words(s);
    }
    if words.is_empty() {
        return Err(bad(
            ID,
            "this sequence has no transcript yet. Assembly Pro does not transcribe: import a transcript of the dialogue (transcript.import) from an outside service, then make the captions",
        ));
    }
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    if let Some(t) = seq.caption_tracks.iter().find(|t| !t.captions.is_empty()) {
        return Err(bad(ID, format!("this sequence already has captions (\"{}\", {} captions); change those instead", t.name, t.captions.len())));
    }
    let (style, from) = match str_p(p, "look") {
        Some(name) => {
            let l = look(name).ok_or_else(|| bad(ID, format!("there is no look \"{name}\"; the looks are Clean, Boxed and Serif")))?;
            let mut c = CaptionStyle { font: l.caption_font.clone(), background: l.plate.is_some(), ..CaptionStyle::default() };
            if l.plate.is_none() {
                c.outline = 3.0;
            }
            (c, l.from)
        }
        None => match caption_track_style(s) {
            Some((c, name)) => (c, format!("the captions \"{name}\"")),
            None => {
                let g = graphic_style(s).ok_or_else(|| no_style(ID, p))?;
                let mut c = CaptionStyle { font: g.caption_font, color: to_u8(g.fill), background: g.plate.is_some(), ..CaptionStyle::default() };
                if let Some(b) = g.plate {
                    c.background_color = to_u8(b);
                } else {
                    c.outline = 3.0;
                }
                (c, g.from)
            }
        },
    };
    let blocks = tx::caption_blocks(&words, &CaptionRules::default(), s.sequence_rate());
    let n = blocks.len();
    let tid = s.edit_sequence("Make Captions", |q, ctx, st| {
        let tid = TrackId(ctx.alloc());
        let mut t = CaptionTrack::new(tid, "Captions".into(), CaptionFormat::default());
        t.style = style;
        t.captions = tx::blocks_to_captions(&blocks, &words, false, ctx);
        q.caption_tracks.insert(0, t);
        st.caption_selection.clear();
        Ok(tid)
    })?;
    Ok(json!({"track":tid.0,"captions":n,"style_from":from}))
}

fn spec(id: &'static str, label: &'static str, params: &'static str, run: fn(&mut Session, &Value) -> Result<Value>) -> CommandSpec {
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled: has_seq, run, journal: true }
}

/// "#RRGGBB", with " at N%" when not opaque.
fn hex(c: [f64; 4]) -> String {
    let [r, g, b, a] = to_u8(c);
    let out = format!("#{r:02X}{g:02X}{b:02X}");
    if a < 255 { format!("{out} at {}%", (f64::from(a) / 2.55).round()) } else { out }
}

/// `graphics.style`: the style a new graphic starts from (the picked `look`, else the project's graphics, else its
/// captions), for Chat to write a graphic's code in (graphic_code.rs). With none, `none: true` and the starter looks:
/// Chat asks the user to pick one, it never picks a look itself.
fn style_read(s: &mut Session, p: &Value) -> Result<Value> {
    match graphic_start(s, p, "graphics.style") {
        Ok(st) => Ok(
            json!({"font": crate::podcast_scene::font_family(&st.font), "weight": st.weight, "color": hex(st.fill), "box": st.plate.map(hex), "from": st.from}),
        ),
        Err(e) if e.to_string().contains(NO_STYLE) => Ok(
            json!({"none": true, "looks": LOOKS.iter().map(|l| format!("{}: {} {}, white text{}", l.0, l.1, l.2, if l.4 { " on a black box at 75%" } else { "" })).collect::<Vec<_>>()}),
        ),
        Err(e) => Err(e),
    }
}

/// `look?` is Clean, Boxed or Serif, only when the user picked one because the project has no style yet; `source?` is
/// where the words or numbers came from ("the transcript at 2:14").
pub fn commands() -> Vec<CommandSpec> {
    vec![
        spec(
            "graphics.make.title",
            "Make a Title",
            "{title, subtitle?, lines? [str] (up to 8 more lines: a list card), at? \"start\"|\"end\"|\"before:<quote>\"|\"after:<quote>\"|seconds|\"marker:<ref>\", insert? bool (true: everything from there on moves later to make room; the card plays on its own), start? seconds (default the playhead), duration? seconds (5), position? center|top|bottom (center; top on vertical video, clear of the face and the captions), plate? bool (true: a box behind it), look?|style? Clean|Boxed|Serif|auto (needed on a fresh project; auto = the project's style, else Clean), source?} a title or hook in the project's style, sized to the frame, inside the safe area; one Undo",
            |s, p| make_graphic(s, p, Kind::Title),
        ),
        spec(
            "graphics.make.lowerThird",
            "Make a Lower Third",
            "{name, title? (their role), start? seconds (default the playhead), duration? seconds (6), position? bottom-left|bottom-right|bottom|top-left|top-right|top (bottom-left; top-left on vertical video, clear of the captions), plate? bool (true), look?|style? Clean|Boxed|Serif|auto (needed on a fresh project; auto = the project's style, else Clean), source?} a readable name strap on a box, sized to the frame (1080p or 9:16), inside the safe area; one Undo",
            |s, p| make_graphic(s, p, Kind::LowerThird),
        ),
        spec(
            "graphics.make.endCard",
            "Make an End Card",
            "{title, lines?:[text] up to 8, start? seconds (default: ends with the sequence), duration? seconds (6; on a piece under 30 s, a fifth of it), position? center|top|bottom (center; top on vertical video, above the captions), background? bool (true: a dark full-frame backdrop), look?|style? Clean|Boxed|Serif|auto (needed on a fresh project; auto = the project's style, else Clean), source?, label? (clip name, default \"End card\")} in the project's style; one Undo",
            |s, p| make_graphic(s, p, Kind::EndCard),
        ),
        spec(
            "graphics.make.photo",
            "Add a Photo",
            "{photo: part of a project photo's name, or item: its id; layout? full|inset (full); seconds? start (default the playhead), duration? seconds (5)} on a free track above; one Undo",
            make_photo,
        ),
        CommandSpec {
            id: "graphics.style",
            label: "Project Graphic Style",
            menu: &[],
            shortcut: None,
            params: "{look? Clean|Boxed|Serif (the one the user picked)} the font, weight, text color and box color a new graphic starts from, and where they come from (the latest graphic, else the captions); none: true with the starter looks when the project has no style yet",
            enabled: has_seq,
            run: style_read,
            journal: false,
        },
        spec(
            "captions.make",
            "Add Captions",
            "{look?} new captions made of the sequence transcript, in the project's caption or graphic style; one Undo",
            make_captions,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The engine fixture with a two-word transcript on the first A1 clip, a 1920x1080 sequence.
    fn session() -> Session {
        let mut s = Session::default();
        s.open_test_fixture().expect("fixture");
        let mut project = (*s.project).clone();
        let audio = s.active_sequence().and_then(|q| q.audio_tracks.first()?.items.first().cloned()).expect("A1 clip");
        let at = |x: f64| audio.source_in + Tick::from_seconds_f64(x);
        let words = vec![assembly_project::Word::new("Pork", at(0.2), at(0.6)), assembly_project::Word::new("neck", at(0.7), at(1.1))];
        project.transcripts.insert(audio.item, std::sync::Arc::new(assembly_project::Transcript { words, ..Default::default() }));
        s.project = std::sync::Arc::new(project);
        s
    }
    fn styled_graphic(s: &mut Session) {
        s.execute(
            "podcast.graphic.importScene",
            json!({"scene":{"version":1,"width":1920,"height":1080,"fps":30,"duration":3,"source":{"overlay":{"id":"t"}},"layers":[
            {"key":"plate","name":"Plate","kind":"rect","rect":[400,120],"position":[320,240],"fill":[0.25,0.5,0.75,1]},
            {"key":"text","name":"Name","kind":"text","text":"Maya Chen","font":"Playfair Display","style":"Bold","size":40,"position":[140,250],"fill":[1,0.5,0,1]}]},"time":0}),
        )
        .expect("a styled graphic");
    }
    fn text_layers(s: &mut Session, out: &Value) -> Vec<Value> {
        let clip = out["clip"].as_u64().expect("clip");
        let g = crate::podcast_assistant::lookup::lookup(s, "inspect_graphic", &json!({ "id": clip })).expect("graphic");
        g["layers"].as_array().cloned().unwrap_or_default()
    }

    #[test]
    fn an_end_card_takes_the_project_style_sits_at_the_end_and_is_one_undo() {
        let mut s = session();
        styled_graphic(&mut s);
        let length = s.active_sequence().map(|q| q.duration()).expect("sequence");
        let undo = s.history.undo.len();
        let out = s
            .execute(
                "graphics.make.endCard",
                json!({"title":"Meat cost","lines":["Pork neck bone: 3.87 lb at $1.88/lb = $7.28","Pork boneless picnic: 4.76 lb = $10.38","Total: 8.63 lb, $17.66"],"source":"the transcript at 2:14"}),
            )
            .expect("end card");
        assert_eq!(s.history.undo.len(), undo + 1, "one Undo step");
        assert!(out["style_from"].as_str().is_some_and(|f| f.starts_with("the graphic \"")), "{out}");
        assert_eq!(out["source"], "the transcript at 2:14");
        let d = if length.seconds() < 30.0 { (length.seconds() * 0.2).clamp(2.0, 6.0) } else { 6.0 };
        assert!((out["at"].as_f64().unwrap_or(0.0) - (length.seconds() - d).max(0.0)).abs() < 0.05, "{out}");
        let layers = text_layers(&mut s, &out);
        let texts: Vec<&str> = layers.iter().filter_map(|l| l["text"].as_str()).collect();
        assert!(texts.contains(&"Total: 8.63 lb, $17.66") && texts.contains(&"Meat cost"), "{texts:?}");
        let title = layers.iter().find(|l| l["text"] == "Meat cost").expect("title");
        assert_eq!((title["font"].as_str(), title["style"].as_str()), (Some("PlayfairDisplay-Bold"), Some("Bold")), "{title}");
        assert_eq!(title["fill"], json!([1.0, 0.5, 0.0, 1.0]), "the project's text color");
        assert!(layers.iter().any(|l| l.get("text").is_none() && color(&l["fill"]) == Some([0.25, 0.5, 0.75, 1.0])), "the project's box color");
        s.execute("edit.undo", json!({})).expect("undo");
        assert_eq!(s.history.undo.len(), undo);
    }

    fn texts(layers: &[Value]) -> Vec<(String, f64, [f64; 2])> {
        layers
            .iter()
            .filter(|l| l["kind"] == "text")
            .map(|l| {
                (
                    l["text"].as_str().unwrap_or_default().to_string(),
                    l["size"].as_f64().unwrap_or(0.0),
                    [l["position"][0].as_f64().unwrap(), l["position"][1].as_f64().unwrap()],
                )
            })
            .collect()
    }

    #[test]
    fn lower_thirds_are_legible_on_a_box_inside_the_safe_area_at_1080p_and_9_16() {
        let clean = look("Clean").expect("look");
        for (w, h) in [(1920.0, 1080.0), (1080.0, 1920.0)] {
            let safe = assembly_project::safe_zone::SafePlatform::All.insets(w as u32, h as u32).rect(w as f32, h as f32).map(f64::from);
            for pos in [Pos { v: 1, h: -1 }, Pos { v: 1, h: 1 }, Pos { v: -1, h: 0 }] {
                let layers = layout(Kind::LowerThird, &clean, "Maya Chen", &["Head of Product".into()], w, h, pos, true);
                let boxes: Vec<&Value> = layers.iter().filter(|l| l["kind"] == "rect").collect();
                assert_eq!(boxes.len(), 1, "a box even when the look has none: {layers:?}");
                let t = texts(&layers);
                assert!(t[0].1 >= 1080.0 * 0.055, "the name reads at {w}x{h}: {t:?}");
                assert!(t[1].1 >= 1080.0 * 0.033 && t[1].1 < t[0].1, "{t:?}");
                for (text, size, at) in &t {
                    assert!(at[0] >= safe[0] && at[0] + width(text, *size) <= safe[2] + 0.5, "{text} inside the safe width at {w}x{h}");
                    assert!(at[1] - size >= safe[1] && at[1] <= safe[3], "{text} inside the safe height at {w}x{h}: {at:?} {safe:?}");
                }
            }
        }
        // a long name shrinks to the safe width instead of running off the frame
        let long = layout(Kind::LowerThird, &clean, &"Alexandra ".repeat(6), &[], 1080.0, 1920.0, Pos { v: 1, h: -1 }, true);
        let t = texts(&long);
        assert!(t[0].2[0] + width(&t[0].0, t[0].1) <= 1080.0 * 0.85 + 0.5, "{t:?}");
        // no box when asked; an end card gets a full-frame backdrop
        assert!(layout(Kind::LowerThird, &clean, "A", &[], 1920.0, 1080.0, Pos { v: 1, h: -1 }, false).iter().all(|l| l["kind"] == "text"));
        let card = layout(Kind::EndCard, &clean, "Thanks", &["See you next week".into()], 1080.0, 1920.0, Pos { v: 0, h: 0 }, true);
        assert_eq!(card[0]["rect"], json!([1080.0, 1920.0]), "{card:?}");
    }

    #[test]
    fn a_lower_third_takes_name_title_start_and_position() {
        let mut s = session();
        let out = s
            .execute(
                "graphics.make.lowerThird",
                json!({"name":"Maya Chen","title":"Head of Product","start":1.5,"duration":4,"position":"bottom-right","style":"Clean"}),
            )
            .expect("lower third");
        assert!((out["at"].as_f64().unwrap_or(0.0) - 1.5).abs() < 0.01, "{out}");
        assert!(out["clip"].as_u64().is_some(), "{out}");
        let layers = text_layers(&mut s, &out);
        let words: Vec<&str> = layers.iter().filter_map(|l| l["text"].as_str()).collect();
        assert!(words.contains(&"Maya Chen") && words.contains(&"Head of Product"), "{words:?}");
        let err = s.execute("graphics.make.lowerThird", json!({"name":"A","position":"middle-ish","look":"Clean"})).expect_err("bad position").to_string();
        assert!(err.contains("bottom-left"), "{err}");
        let card = s.execute("graphics.make.endCard", json!({"title":"Thanks","start":0.5,"look":"Clean"})).expect("end card at a time");
        assert!((card["at"].as_f64().unwrap_or(0.0) - 0.5).abs() < 0.01, "{card}");
    }

    #[test]
    fn vertical_captions_are_one_call_with_one_key_word_per_caption() {
        let keys = |s: &Session| -> Vec<usize> {
            let q = s.active_sequence().expect("sequence");
            q.caption_tracks[0].captions.iter().map(|c| c.words.iter().filter(|w| w.key).count()).collect()
        };
        let mut s = session();
        s.execute("transcript.createCaptions", json!({"preset":"vertical"})).expect("captions");
        let k = keys(&s);
        assert!(!k.is_empty() && k.iter().all(|n| *n == 1), "one key word per caption: {k:?}");
        let style = s.active_sequence().unwrap().caption_tracks[0].style.clone();
        assert!(style.y.is_some_and(|y| y > 0.6 && y < 0.72), "low, but above the bottom quarter the app covers: {:?}", style.y);
        assert!(style.active.is_empty() && style.highlight.is_none(), "one highlight colour: the key word only");
        let mut s = session();
        s.execute("transcript.createCaptions", json!({"preset":"vertical","keyWords":"none"})).expect("captions");
        assert!(keys(&s).iter().all(|n| *n == 0));
        s.execute("captions.setKeyWords", json!({"auto":true})).expect("auto keys");
        assert!(keys(&s).iter().all(|n| *n == 1));
        assert!(s.execute("transcript.createCaptions", json!({"keyWords":"maybe"})).is_err());
    }

    #[test]
    fn style_reads_the_project_style_else_offers_the_looks_never_picks_one() {
        let mut s = session();
        let none = s.execute("graphics.style", json!({})).expect("a read");
        assert_eq!(none["none"], true);
        assert_eq!(none["looks"].as_array().map(Vec::len), Some(3));
        assert_eq!(s.execute("graphics.style", json!({"look":"Boxed"})).expect("picked")["box"], "#000000 at 75%");
        styled_graphic(&mut s);
        let st = s.execute("graphics.style", json!({})).expect("project style");
        assert_eq!((st["font"].as_str(), st["color"].as_str(), st["box"].as_str()), (Some("Playfair Display"), Some("#FF8000"), Some("#4080BF")), "{st}");
        assert_eq!(st["weight"], "Bold");
        assert!(st["from"].as_str().is_some_and(|f| f.contains("graphic")));
    }

    #[test]
    fn with_no_style_it_refuses_with_the_picker_text_and_a_picked_look_works() {
        let mut s = session();
        let err = s.execute("graphics.make.title", json!({"title":"Soup"})).expect_err("no style yet").to_string();
        assert!(err.contains(NO_STYLE), "{err}");
        let out = s.execute("graphics.make.title", json!({"title":"Soup","look":"boxed"})).expect("a picked look");
        assert_eq!(out["style_from"], "the Boxed look you picked");
        let layers = text_layers(&mut s, &out);
        assert!(layers.iter().any(|l| l.get("text").is_none()), "Boxed has a box");
        assert!(s.execute("graphics.make.title", json!({"title":"x","look":"Neon"})).is_err());
        assert!(s.execute("graphics.make.title", json!({"look":"Clean"})).is_err(), "no words, no title");
        assert!(s.execute("graphics.make.title", json!({"title":"x","look":"Clean","duration":-1})).is_err());
        assert!(s.execute("graphics.make.lowerThird", json!({"title":"Bob","subtitle":"Chef","look":"Clean","seconds":1.0})).is_ok());
    }

    #[test]
    fn captions_come_from_the_transcript_in_one_step_and_refuse_without_one() {
        let mut s = session();
        let err = s.execute("captions.make", json!({})).expect_err("no style").to_string();
        assert!(err.contains(NO_STYLE), "{err}");
        styled_graphic(&mut s);
        let undo = s.history.undo.len();
        let out = s.execute("captions.make", json!({})).expect("captions");
        assert_eq!(s.history.undo.len(), undo + 1);
        assert_eq!(out["captions"], 1);
        let track = s.active_sequence().and_then(|q| q.caption_tracks.first().cloned()).expect("track");
        assert_eq!((track.style.font.as_str(), track.style.color, track.style.background), ("Playfair Display", [255, 128, 0, 255], true));
        assert_eq!(track.captions.first().map(|c| c.text.as_str()), Some("Pork neck"));
        assert!(s.execute("captions.make", json!({})).expect_err("already captioned").to_string().contains("already has captions"));

        let mut bare = Session::default();
        bare.open_test_fixture().expect("fixture");
        let err = bare.execute("captions.make", json!({"look":"Clean"})).expect_err("no transcript").to_string();
        assert!(err.contains("transcript.import"), "{err}");
    }

    #[test]
    fn a_photo_needs_a_real_project_photo_and_hostile_inputs_never_panic() {
        let mut s = session();
        let err = s.execute("graphics.make.photo", json!({"photo":"market"})).expect_err("no photos").to_string();
        assert!(err.contains("no photos"), "{err}");
        for p in [json!(null), json!([]), json!({"title":7}), json!({"title":"x".repeat(5000),"lines":[1,2,{}],"duration":f64::MAX}), json!({"photo":""})] {
            for id in ["graphics.make.title", "graphics.make.lowerThird", "graphics.make.endCard", "graphics.make.photo", "captions.make"] {
                let _ = s.execute(id, p.clone());
            }
        }
    }

    #[test]
    fn auto_look_takes_the_project_style_else_clean() {
        let mut s = session();
        let out = s.execute("graphics.make.title", json!({"title":"Hook","look":"auto"})).expect("auto on a fresh project");
        assert!(out["style_from"].as_str().is_some_and(|f| f.contains("Clean")), "{out}");
        let mut s = session();
        styled_graphic(&mut s);
        let out = s.execute("graphics.make.title", json!({"title":"Hook","style":"auto"})).expect("auto");
        assert!(out["style_from"].as_str().is_some_and(|f| f.starts_with("the graphic")), "{out}");
    }

    #[test]
    fn a_vertical_hook_title_is_big_and_at_the_top_clear_of_face_and_captions() {
        let clean = look("Clean").expect("look");
        let pos = position_p(&json!({}), Kind::Title, true, "t").expect("default");
        assert_eq!(pos, Pos { v: -1, h: 0 });
        assert_eq!(position_p(&json!({}), Kind::Title, false, "t").expect("landscape"), Pos { v: 0, h: 0 });
        assert_eq!(position_p(&json!({}), Kind::EndCard, true, "t").expect("vertical end card"), Pos { v: -1, h: 0 });
        let layers = layout(Kind::Title, &clean, "Nobody tells you this about editing", &[], 1080.0, 1920.0, pos, true);
        let t = texts(&layers);
        assert!(t.iter().all(|l| l.1 >= 1920.0 * 0.05), "a hook line is at least 5 % of the frame height: {t:?}");
        let bottom = t.iter().map(|l| l.2[1]).fold(0.0, f64::max);
        assert!(bottom <= 1920.0 * 0.5, "the hook ends in the upper half of the frame, above the captions: {bottom}");
    }

    #[test]
    fn a_centred_hook_or_card_stays_clear_of_the_right_button_rail_on_9_16() {
        let clean = look("Clean").expect("look");
        let (w, h) = (1080.0, 1920.0);
        // the button rail makes the right inset (15 %) bigger than the left one (10 %)
        let safe = assembly_project::safe_zone::SafePlatform::All.insets(1080, 1920).rect(1080.0, 1920.0).map(f64::from);
        assert!(w - safe[2] > safe[0], "{safe:?}");
        for kind in [Kind::Title, Kind::EndCard] {
            let layers = layout(kind, &clean, "WATCH THIS BEFORE YOU BUY ANOTHER ONE", &["Follow for part two".into()], w, h, Pos { v: -1, h: 0 }, true);
            for (text, size, at) in texts(&layers) {
                assert!(at[0] >= safe[0] - 0.5 && at[0] + width(&text, size) <= safe[2] + 0.5, "{text} inside the safe width: {at:?} {safe:?}");
            }
            for b in layers.iter().filter(|l| l["kind"] == "rect" && l["name"] != "Background") {
                let (x, bw) = (b["position"][0].as_f64().unwrap(), b["rect"][0].as_f64().unwrap());
                assert!(x - bw / 2.0 >= safe[0] - 0.5 && x + bw / 2.0 <= safe[2] + 0.5, "the box stays clear of the rail: {b}");
            }
        }
        // landscape is unchanged: centred in the frame (the safe area is centred there)
        let t = texts(&layout(Kind::Title, &clean, "Hook", &[], 1920.0, 1080.0, Pos { v: 0, h: 0 }, true));
        assert!((t[0].2[0] + width(&t[0].0, t[0].1) / 2.0 - 960.0).abs() < 0.5, "{t:?}");
    }
}

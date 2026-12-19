//! Chat's look gallery (vision 2026-11-30 point 1, "Chat previews; the timeline commits"). People driving an editor
//! with an AI ask for options ("give me a couple of options in fonts and sizes") and pick from a grid of screenshots.
//!
//! - `assistant.lookGallery` (read-only): stills of the real Program frame, each with one look applied on a trial copy
//!   (the project never changes): a few fonts x sizes x positions for a text graphic (the one selected or under the
//!   playhead, or a new one), the caption track the same way, or caption styles. Each tile carries the plain label
//!   ("Bold sans, large, top") and the params its Apply runs.
//! - `looks.text` (one Undo step): puts a text look on the timeline. With `clip`, restyles and moves that motion
//!   graphic's text (font, size, colour on its text layers; position moves the whole graphic, animation kept); without,
//!   makes a new text graphic at the playhead. Chat's Apply runs it; Chat's live preview runs it on a throwaway copy.
//!   Captions apply with `captions.setStyle` (its `y` is the fine control's height).

use assembly_project::{ClipId, ItemId, ParamValue};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, f64_p, has_seq, str_p, u64_p};
use crate::{EngineError, Result, Session};

const GALLERY: &str = "assistant.lookGallery";
const TEXT: &str = "looks.text";
/// Tiles in one gallery.
const MAX_TILES: usize = 9;
/// The longest side of a tile still.
const TILE_PX: f32 = 360.0;
/// Fonts offered when none are asked for, after the current one: distinct shapes that ship with the app.
const FONT_ORDER: [&str; 4] = ["Inter", "Playfair Display", "Poppins", "Space Grotesk"];
/// Plain words for the bundled fonts (tile labels never show internal names when a description fits).
const FONT_WORDS: [(&str, &str); 11] = [
    ("Inter", "Bold sans"),
    ("Poppins", "Round sans"),
    ("Playfair Display", "Elegant serif"),
    ("Space Grotesk", "Modern sans"),
    ("DM Sans", "Soft sans"),
    ("Spectral", "Book serif"),
    ("Figtree", "Friendly sans"),
    ("Noto Serif", "Classic serif"),
    ("Space Mono", "Typewriter"),
    ("JetBrains Mono", "Code"),
    ("Assembly Cutout", "Cut-out"),
];
const SIZES: [&str; 3] = ["small", "medium", "large"];
const POSITIONS: [&str; 3] = ["top", "middle", "bottom"];

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: GALLERY,
            label: "Show text looks in Chat",
            menu: &[],
            shortcut: None,
            params: "{target?: \"captions\"|\"text\"|\"new\"|clip id (default: the text graphic selected or under the playhead, else captions when asked, else a new text), text? (a new text's words), kind?: \"styles\" (caption styles instead of fonts x sizes x positions), fonts?:[font name], sizes?:[small|medium|large|px], positions?:[top|middle|bottom], keep?:[font|size|position] (stay as they are; only the rest varies)} up to 9 stills of the program frame, each with one look tried on a copy, with plain labels and the params Apply runs (looks.text or captions.setStyle); read-only",
            enabled: always,
            run: gallery,
            journal: false,
        },
        CommandSpec {
            id: TEXT,
            label: "Text Look",
            menu: &[],
            shortcut: None,
            params: "{clip?: id (a motion graphic to restyle; none = a new text at the playhead), text? (new text's words), font?, style? (font style, e.g. Bold), size? px (the main text; other text layers keep their proportion), color? \"#rrggbb\", x?, y? (0..1 of the frame: where the main text's centre goes), seconds? (new text, default 5)} one Undo",
            enabled: has_seq,
            run: text_look,
            journal: true,
        },
    ]
}

// ---------- shared ----------

fn font_word(label: &str) -> String {
    FONT_WORDS.iter().find(|(f, _)| f.eq_ignore_ascii_case(label)).map_or_else(|| label.to_string(), |(_, w)| (*w).to_string())
}

/// "Spectral SemiBold" -> "Spectral", "DM Sans 9pt" -> "DM Sans".
fn font_label(family: &str) -> String {
    const TAIL: [&str; 9] = ["Thin", "Light", "Regular", "Medium", "SemiBold", "Bold", "ExtraBold", "Black", "9pt"];
    let mut words: Vec<&str> = family.split_whitespace().collect();
    while words.len() > 1 && words.last().is_some_and(|w| TAIL.contains(w)) {
        words.pop();
    }
    words.join(" ")
}

/// A bundled font by its shown name: (label, caption family, graphic family, graphic style). Graphics take the
/// boldest upright face up to Bold; captions the family name the text crate draws (SemiBold preferred).
fn bundled_font(name: &str) -> Option<(String, String, String, String)> {
    let want = font_label(name.trim());
    let faces = assembly_text::fonts::all_faces();
    let mut matching: Vec<&assembly_text::fonts::FaceInfo> =
        faces.iter().filter(|f| f.info.origin != "system" && font_label(&f.info.family).eq_ignore_ascii_case(&want)).map(|f| &f.info).collect();
    if matching.is_empty() {
        return None;
    }
    let label = font_label(&matching[0].family);
    let caption = matching
        .iter()
        .find(|f| f.family == label)
        .or_else(|| matching.iter().find(|f| f.family.ends_with("SemiBold")))
        .map_or_else(|| matching[0].family.clone(), |f| f.family.clone());
    matching.sort_by_key(|f| (f.italic, (f.weight as i32 - 700).abs()));
    let g = matching[0];
    Some((label, caption, g.family.clone(), g.style.clone()))
}

fn hex_rgb(c: [f64; 3]) -> String {
    let b = |x: f64| (x.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", b(c[0]), b(c[1]), b(c[2]))
}

fn parse_hex(v: &str) -> Option<[f64; 3]> {
    let h = v.trim().trim_start_matches('#');
    if h.len() < 6 || !h.is_char_boundary(6) {
        return None;
    }
    let n = u32::from_str_radix(&h[..6], 16).ok()?;
    Some([((n >> 16) & 255) as f64 / 255.0, ((n >> 8) & 255) as f64 / 255.0, (n & 255) as f64 / 255.0])
}

fn round2(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// The motion graphic clip with text that `p.clip` names, else the selected one, else the topmost under the playhead.
fn text_clip(s: &Session, p: &Value) -> Option<(ClipId, ItemId)> {
    let seq = s.active_sequence()?;
    let graphic = |c: ClipId| seq.find_item(c).map(|(_, it)| it.item).filter(|i| s.project.podcast_graphics.contains_key(i)).map(|i| (c, i));
    if let Some(c) = u64_p(p, "clip") {
        return graphic(ClipId(c));
    }
    if let Some(found) = s.state.selection.iter().copied().find_map(graphic) {
        return Some(found);
    }
    let t = s.playhead();
    seq.video_tracks.iter().rev().filter(|tr| tr.enabled).filter_map(|tr| tr.item_at(t)).find_map(|it| graphic(it.id))
}

/// A motion graphic's text layers in its top composition: (layer id, size, position [x, y]) and the main one's look
/// (the largest text): font, style, fill.
struct TextLayers {
    layers: Vec<(u64, f64, [f64; 2])>,
    main: usize,
    font: String,
    style: String,
    fill: [f64; 3],
}

fn text_layers(s: &Session, clip: ClipId, item: ItemId) -> Result<TextLayers> {
    let described = crate::podcast_graphics::describe(s, item)?;
    let root = described["comp"].as_u64();
    let mut layers = Vec::new();
    for l in described["layers"].as_array().into_iter().flatten() {
        if l["comp"].as_u64() != root || l["text"].as_str().is_none() {
            continue;
        }
        let (Some(id), Some(size)) = (l["id"].as_u64(), l["size"].as_f64()) else { continue };
        let pos = &l["position"];
        layers.push((id, size, [pos[0].as_f64().unwrap_or(0.0), pos[1].as_f64().unwrap_or(0.0)]));
    }
    let main =
        layers.iter().enumerate().max_by(|a, b| a.1.1.total_cmp(&b.1.1)).map(|(i, _)| i).ok_or_else(|| bad(TEXT, "This graphic has no text to restyle"))?;
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let c = seq.find_item(clip).map(|(_, c)| c).ok_or_else(|| bad(TEXT, "That clip is not on the open sequence"))?;
    let at = Tick(c.source_in.0.saturating_add(c.duration.0 / 2));
    let doc = crate::podcast_graphics::text_document(s, item, at, &[], layers[main].0).unwrap_or(Value::Null);
    let st = &doc["style"];
    let f = |i: usize| st["fill"][i].as_f64().unwrap_or(1.0);
    Ok(TextLayers {
        font: st["font"].as_str().unwrap_or("Inter").to_string(),
        style: st["style"].as_str().unwrap_or("Regular").to_string(),
        fill: [f(0), f(1), f(2)],
        layers,
        main,
    })
}

/// Where the clip's Motion moves its picture (frame pixels; an unset position is the frame centre).
fn motion_offset(s: &Session, clip: ClipId) -> [f64; 2] {
    let Some(seq) = s.active_sequence() else { return [0.0, 0.0] };
    let (w, h) = (seq.settings.width as f64, seq.settings.height as f64);
    let Some((_, c)) = seq.find_item(clip) else { return [0.0, 0.0] };
    let Some(m) = c.effect("motion") else { return [0.0, 0.0] };
    let p = m.vec2_at("position", Tick::ZERO);
    if p.x.is_nan() || p.y.is_nan() { [0.0, 0.0] } else { [p.x - w / 2.0, p.y - h / 2.0] }
}

/// The visual centre of a text line whose baseline sits at `baseline` (frame pixels).
fn centre_of(baseline: f64, size: f64) -> f64 {
    baseline - size * 0.35
}

// ---------- looks.text ----------

fn text_look(s: &mut Session, p: &Value) -> Result<Value> {
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let (w, h) = (seq.settings.width as f64, seq.settings.height as f64);
    let font = str_p(p, "font").map(str::trim).filter(|f| !f.is_empty()).map(str::to_string);
    let style = str_p(p, "style").map(str::trim).filter(|f| !f.is_empty()).map(str::to_string);
    let size = f64_p(p, "size").filter(|v| v.is_finite()).map(|v| v.clamp(6.0, 2000.0));
    let color = match p.get("color").filter(|v| !v.is_null()) {
        Some(v) => Some(v.as_str().and_then(parse_hex).ok_or_else(|| bad(TEXT, "`color` must be \"#rrggbb\""))?),
        None => None,
    };
    let frac = |k: &str| f64_p(p, k).filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 1.0));
    let (x, y) = (frac("x"), frac("y"));
    if p.get("clip").is_some_and(|v| !v.is_null()) || p.get("text").is_none() && text_clip(s, p).is_some() && p.get("new") != Some(&json!(true)) {
        let (clip, item) = text_clip(s, p).ok_or_else(|| bad(TEXT, "That clip is not a text graphic on the open sequence"))?;
        let t = text_layers(s, clip, item)?;
        let scale = size.map(|v| v / t.layers[t.main].1.max(0.1));
        let mut commands = Vec::new();
        for (id, old, _) in &t.layers {
            let mut q = json!({"layer": id});
            if let Some(f) = &font {
                q["font"] = json!(f);
            }
            if let Some(st) = &style {
                q["style"] = json!(st);
            }
            if let Some(k) = scale {
                q["size"] = json!(round2((old * k).clamp(6.0, 2000.0)));
            }
            if let Some(c) = color {
                q["fill"] = json!(c);
            }
            if q.as_object().is_some_and(|o| o.len() > 1) {
                commands.push(json!({"id": "layer.setText", "params": q}));
            }
        }
        if !commands.is_empty() {
            crate::podcast_composition::command(s, &json!({"item": item.0, "commands": commands}))?;
        }
        if x.is_some() || y.is_some() {
            // The main text's centre now (its size may just have changed), then the whole graphic moves by the difference.
            let main_size = size.unwrap_or(t.layers[t.main].1);
            let off = motion_offset(s, clip);
            let [lx, ly] = t.layers[t.main].2;
            let now = [lx + off[0], centre_of(ly, main_size) + off[1]];
            let d = [x.map_or(0.0, |x| x * w - now[0]), y.map_or(0.0, |y| y * h - now[1])];
            if d[0].abs() > 0.01 || d[1].abs() > 0.01 {
                let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
                s.edit("Move Text", |pr, _| {
                    let q = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
                    let (_, c) = q.find_item_mut(clip).ok_or_else(|| bad(TEXT, "missing clip"))?;
                    let m = c.effect_mut("motion").ok_or_else(|| bad(TEXT, "this clip has no Motion"))?;
                    let param = m.params.get_mut("position").ok_or_else(|| bad(TEXT, "this clip has no position"))?;
                    let shift = |v: &mut ParamValue| {
                        if let ParamValue::Vec2(p) = v {
                            if p.x.is_nan() || p.y.is_nan() {
                                *p = assembly_geom::Vec2::new(w / 2.0, h / 2.0);
                            }
                            p.x += d[0];
                            p.y += d[1];
                        }
                    };
                    shift(&mut param.value);
                    for k in &mut param.keyframes {
                        shift(&mut k.value);
                    }
                    Ok(())
                })?;
            }
        }
        return Ok(json!({"clip": clip.0, "item": item.0, "changed": true}));
    }
    // A new text graphic at the playhead, centred on (x, y).
    let text = str_p(p, "text").map(str::trim).filter(|t| !t.is_empty()).unwrap_or("Your text here");
    let text: String = text.chars().take(200).collect();
    let size = size.unwrap_or_else(|| w.min(h) * 0.075);
    let (cx, cy) = (x.unwrap_or(0.5) * w, y.unwrap_or(0.5) * h);
    let mut layer = json!({"text": text, "position": [round2(cx), round2(cy + size * 0.35)], "size": round2(size), "justify": "center",
        "fill": color.unwrap_or([1.0, 1.0, 1.0]), "font": font.unwrap_or_else(|| "Inter".into()), "style": style.unwrap_or_else(|| "Bold".into())});
    if let Some(n) = layer["text"].as_str().map(|t| t.lines().next().unwrap_or("").chars().take(40).collect::<String>()) {
        layer["name"] = json!(n);
    }
    let mut q = json!({"commands": [{"id": "layer.newText", "params": layer}], "duration": f64_p(p, "seconds").unwrap_or(5.0).clamp(0.1, 120.0)});
    if let Some(t) = p.get("time").filter(|t| !t.is_null()) {
        q["time"] = t.clone();
    }
    let mut out = crate::podcast_graphics::new_empty(s, &q)?;
    out["new"] = json!(true);
    Ok(out)
}

// ---------- assistant.lookGallery ----------

struct Tile {
    label: String,
    params: Value,
}

fn gallery(s: &mut Session, p: &Value) -> Result<Value> {
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let (w, h) = (seq.settings.width, seq.settings.height);
    if w == 0 || h == 0 {
        return Err(bad(GALLERY, "sequence dimensions must be nonzero"));
    }
    let has_captions = seq.caption_tracks.iter().any(|t| t.captions.iter().any(|c| c.media.is_empty()));
    let target = p.get("target").cloned().unwrap_or(Value::Null);
    let captions = target == "captions" || p["kind"] == "styles" && target.is_null();
    if captions {
        if !has_captions {
            return Err(bad(GALLERY, "This sequence has no captions yet"));
        }
        return caption_gallery(s, p);
    }
    let existing = if target == "new" {
        None
    } else {
        text_clip(s, &json!({"clip": target.as_u64()})).or_else(|| if target.is_u64() { None } else { text_clip(s, &json!({})) })
    };
    if target.is_u64() && existing.is_none() {
        return Err(bad(GALLERY, "That clip is not a text graphic on the open sequence"));
    }
    text_gallery(s, p, existing)
}

/// Fonts for the tiles: asked ones, else the current one then distinct defaults; (label, caption family, graphic family, style).
fn pick_fonts(p: &Value, current: Option<&str>, n: usize) -> Vec<(String, String, String, String)> {
    let asked: Vec<String> = p["fonts"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    let mut out: Vec<(String, String, String, String)> = Vec::new();
    let pool: Vec<String> =
        if asked.is_empty() { current.into_iter().map(str::to_string).chain(FONT_ORDER.iter().map(|f| (*f).to_string())).collect() } else { asked };
    for name in pool {
        if out.len() >= n {
            break;
        }
        if let Some(f) = bundled_font(&name).filter(|f| !out.iter().any(|g| g.0 == f.0)) {
            out.push(f);
        }
    }
    out
}

fn keeps(p: &Value, what: &str) -> bool {
    p["keep"].as_array().is_some_and(|a| a.iter().any(|v| v.as_str() == Some(what)))
}

/// "Bold sans, large, top" without the parts that stay as they are.
fn tile_label(p: &Value, font: &str, size: &str, pos: &str) -> String {
    let parts: Vec<String> = [("font", font_word(font)), ("size", size.to_string()), ("position", pos.to_string())]
        .into_iter()
        .filter(|(k, _)| !keeps(p, k))
        .map(|(_, v)| v)
        .collect();
    let mut label = parts.join(", ");
    if let Some(first) = label.get(..1) {
        label = first.to_uppercase() + label.get(1..).unwrap_or("");
    }
    if label.is_empty() { "As it is".into() } else { label }
}

/// The size words asked for (or all three) mapped to pixels with `px`; a number stays a number.
fn pick_sizes(p: &Value, px: impl Fn(&str) -> f64) -> Option<Vec<(String, f64)>> {
    let a = p["sizes"].as_array()?;
    let out: Vec<(String, f64)> = a
        .iter()
        .filter_map(|v| match v {
            Value::Number(n) => n.as_f64().filter(|x| x.is_finite() && *x > 0.0).map(|x| (format!("{} px", x.round()), x)),
            Value::String(s) => SIZES.iter().find(|w| w.eq_ignore_ascii_case(s.trim())).map(|w| ((*w).to_string(), px(w))),
            _ => None,
        })
        .take(3)
        .collect();
    (!out.is_empty()).then_some(out)
}

fn pick_positions(p: &Value) -> Vec<String> {
    let asked: Vec<String> = p["positions"]
        .as_array()
        .map(|a| {
            a.iter().filter_map(Value::as_str).filter_map(|s| POSITIONS.iter().find(|w| w.eq_ignore_ascii_case(s.trim()))).map(|w| (*w).to_string()).collect()
        })
        .unwrap_or_default();
    if asked.is_empty() { POSITIONS.iter().map(|w| (*w).to_string()).collect() } else { asked }
}

/// fonts x positions with sizes alternating large / medium, or the full fonts x sizes x positions when sizes are asked
/// for, spread evenly over at most nine tiles.
fn combos<F: Clone, S: Clone>(fonts: &[F], sizes: Option<&[S]>, alt: [S; 2], positions: &[String]) -> Vec<(F, S, String)> {
    let mut all = Vec::new();
    for (i, f) in fonts.iter().enumerate() {
        match sizes {
            Some(sz) => {
                for z in sz {
                    for pos in positions {
                        all.push((f.clone(), z.clone(), pos.clone()));
                    }
                }
            }
            None => {
                for (j, pos) in positions.iter().enumerate() {
                    all.push((f.clone(), alt[(i + j) % 2].clone(), pos.clone()));
                }
            }
        }
    }
    if all.len() <= MAX_TILES {
        return all;
    }
    let step = all.len() as f64 / MAX_TILES as f64;
    (0..MAX_TILES).filter_map(|k| all.get((k as f64 * step).floor() as usize).cloned()).collect()
}

fn text_gallery(s: &mut Session, p: &Value, existing: Option<(ClipId, ItemId)>) -> Result<Value> {
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let (w, h) = (seq.settings.width as f64, seq.settings.height as f64);
    let vertical = h > w;
    let base = w.min(h);
    let px = |word: &str| {
        base * if word == "small" {
            0.05
        } else if word == "large" {
            0.11
        } else {
            0.075
        }
    };
    let y_of = |pos: &str| {
        if pos == "top" {
            0.16
        } else if pos == "middle" {
            0.5
        } else if vertical {
            0.7
        } else {
            0.8
        }
    };
    // The current look: an existing graphic's main text, else a new text's defaults.
    let (current, at, text, base_params) = match existing {
        Some((clip, item)) => {
            let t = text_layers(s, clip, item)?;
            let off = motion_offset(s, clip);
            let (size, [lx, ly]) = (t.layers[t.main].1, t.layers[t.main].2);
            let c = seq.find_item(clip).map(|(_, c)| c).ok_or_else(|| bad(GALLERY, "missing clip"))?;
            let ph = s.playhead();
            let at = if ph >= c.start && ph < c.end() { ph } else { c.start + Tick(c.duration.0 / 2) };
            let cur = json!({"font": t.font, "style": t.style, "size": round2(size), "color": hex_rgb(t.fill),
                "x": round2(((lx + off[0]) / w).clamp(0.0, 1.0)), "y": round2((centre_of(ly, size) + off[1]) / h).clamp(0.0, 1.0)});
            (cur, at, c.name.clone(), json!({"clip": clip.0}))
        }
        None => {
            let text = str_p(p, "text").map(str::trim).filter(|t| !t.is_empty()).unwrap_or("Your text here").chars().take(200).collect::<String>();
            let cur = json!({"font": "Inter", "style": "Bold", "size": round2(px("medium")), "color": "#ffffff", "x": 0.5, "y": 0.5});
            (cur, s.playhead(), text.clone(), json!({"text": text, "time": s.playhead().0}))
        }
    };
    let cur_x = current["x"].as_f64().unwrap_or(0.5);
    let fonts = pick_fonts(p, current["font"].as_str().map(font_label).as_deref(), if keeps(p, "font") { 1 } else { 3 });
    if fonts.is_empty() {
        return Err(bad(GALLERY, "No fonts to show"));
    }
    let cur_size = current["size"].as_f64().unwrap_or_else(|| px("medium"));
    let sizes = if keeps(p, "size") { Some(vec![("same size".to_string(), cur_size)]) } else { pick_sizes(p, px) };
    let positions = if keeps(p, "position") { vec!["same place".to_string()] } else { pick_positions(p) };
    let cur_y = current["y"].as_f64().unwrap_or(0.5);
    let picks = combos(&fonts, sizes.as_deref(), [("large".to_string(), px("large")), ("medium".to_string(), px("medium"))], &positions);
    let tiles: Vec<Tile> = picks
        .into_iter()
        .map(|(f, (word, size), pos)| Tile {
            label: tile_label(p, &f.0, &word, &pos),
            params: json!({"font": f.2, "style": f.3, "size": round2(size), "x": round2(cur_x), "y": if pos == "same place" { cur_y } else { y_of(&pos) }}),
        })
        .collect();
    // Each tile: the look applied on a copy of the session, the program frame drawn from the copy (shared decoders).
    let mut copy = crate::workflow::graph_jobs::WorkerSession::capture(s).session();
    let provider_pool = s.media.clone();
    let scale = (TILE_PX / w.max(h) as f32).min(1.0);
    let mut out = Vec::new();
    for tile in &tiles {
        copy.project = s.project.clone();
        copy.state = s.state.clone();
        let mut params = base_params.clone();
        for (k, v) in tile.params.as_object().into_iter().flatten() {
            params[k] = v.clone();
        }
        copy.execute(TEXT, params).map_err(|e| bad(GALLERY, format!("Could not try a look: {e}")))?;
        let provider = provider_pool.provider(copy.project.clone(), copy.services.clone());
        let img = assembly_render::render_sequence(
            &copy.project,
            seq_id,
            at,
            assembly_render::RenderOptions { scale, captions: true, ..Default::default() },
            &provider,
        );
        out.push(json!({"label": tile.label, "params": tile.params, "image": still(img)?}));
    }
    let mut apply = json!({"id": TEXT, "params": base_params});
    if existing.is_none() {
        apply["new"] = json!(true);
    }
    Ok(json!({
        "target": if existing.is_some() { "text" } else { "new" }, "name": text, "time": at.seconds(), "aspect": format!("{}/{}", w as u32, h as u32),
        "current": current, "apply": apply, "tiles": out,
        "fonts": font_choices(&fonts),
    }))
}

/// The font picker's list for the fine controls: the tiles' fonts first, then the other bundled ones.
fn font_choices(first: &[(String, String, String, String)]) -> Vec<Value> {
    let mut list: Vec<(String, String, String, String)> = first.to_vec();
    for (name, _) in FONT_WORDS {
        if let Some(f) = bundled_font(name).filter(|f| !list.iter().any(|g| g.0 == f.0)) {
            list.push(f);
        }
    }
    list.into_iter().map(|f| json!({"label": font_word(&f.0), "name": f.0, "caption": f.1, "font": f.2, "style": f.3})).collect()
}

fn still(img: assembly_render::Image) -> Result<Value> {
    if img.w < 2 || img.h < 2 || img.w > 4096 || img.h > 4096 {
        return Err(bad(GALLERY, "the frame could not be drawn"));
    }
    let (w, h) = (img.w as u32, img.h as u32);
    let jpg = assembly_export::encode_still(assembly_export::Format::JpegSequence, img.over_black_rgba8(), w, h)
        .map_err(|e| bad(GALLERY, format!("could not encode the still: {e}")))?;
    Ok(json!({"media_type": "image/jpeg", "width": w, "height": h, "data": assembly_project::gtemplate::base64_encode(&jpg)}))
}

/// Caption styles (kind "styles"): whole looks, every field set so each tile shows only itself.
fn caption_styles(caption_font: &dyn Fn(&str) -> String, size: f64) -> Vec<Tile> {
    let none = Value::Null;
    let s = |label: &str, v: Value| Tile { label: label.to_string(), params: v };
    vec![
        s(
            "Clean white",
            json!({"font": caption_font("Inter"), "size": size, "color": "#ffffff", "background": false, "outline": 0, "shadow": 4, "uppercase": false, "highlightColor": none}),
        ),
        s(
            "Black box",
            json!({"font": caption_font("Inter"), "size": size, "color": "#ffffff", "background": true, "backgroundColor": "#000000c0", "outline": 0, "shadow": 0, "uppercase": false, "highlightColor": none}),
        ),
        s(
            "Bold outline, all caps",
            json!({"font": caption_font("Poppins"), "size": (size * 1.15).round(), "color": "#ffffff", "background": false, "outline": 4, "outlineColor": "#000000", "shadow": 0, "uppercase": true, "highlightColor": none}),
        ),
        s(
            "Yellow with outline",
            json!({"font": caption_font("Inter"), "size": size, "color": "#ffd400", "background": false, "outline": 3, "outlineColor": "#000000", "shadow": 0, "uppercase": false, "highlightColor": none}),
        ),
        s(
            "Spoken word in yellow",
            json!({"font": caption_font("Poppins"), "size": size, "color": "#ffffff", "background": false, "outline": 3, "outlineColor": "#000000", "shadow": 0, "uppercase": true, "highlightColor": "#ffd400"}),
        ),
        s(
            "Soft serif",
            json!({"font": caption_font("Playfair Display"), "size": size, "color": "#ffffff", "background": false, "outline": 0, "shadow": 6, "uppercase": false, "highlightColor": none}),
        ),
    ]
}

fn caption_gallery(s: &mut Session, p: &Value) -> Result<Value> {
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let track_id = crate::captions::track_param(s, p).ok_or_else(|| bad(GALLERY, "This sequence has no caption track"))?;
    let track = seq.caption_track(track_id).ok_or_else(|| bad(GALLERY, "This sequence has no caption track"))?.clone();
    if track.captions.iter().any(|c| !c.media.is_empty()) {
        return Err(bad(GALLERY, "These captions were made by the Captions/Picture workflow; rerun it to change their look"));
    }
    let index = seq.caption_tracks.iter().position(|t| t.id == track_id).unwrap_or(0) + 1;
    let ph = s.playhead();
    let caption = track
        .caption_at(ph)
        .or_else(|| track.captions.iter().find(|c| c.start >= ph))
        .or_else(|| track.captions.first())
        .ok_or_else(|| bad(GALLERY, "This caption track has no captions"))?;
    let at = caption.start + Tick(caption.duration.0 / 2);
    let (w, h) = (seq.settings.width, seq.settings.height);
    let style = track.style.clone();
    let px = |word: &str| {
        if word == "small" {
            44.0
        } else if word == "large" {
            84.0
        } else {
            60.0
        }
    };
    let caption_font = |name: &str| bundled_font(name).map_or_else(|| name.to_string(), |f| f.1);
    let current_font = font_label(&style.font);
    let fonts = pick_fonts(p, Some(&current_font), if keeps(p, "font") { 1 } else { 3 });
    let tiles: Vec<Tile> = if p["kind"] == "styles" {
        caption_styles(&caption_font, style.size as f64)
    } else {
        let sizes = if keeps(p, "size") { Some(vec![("same size".to_string(), style.size as f64)]) } else { pick_sizes(p, px) };
        let positions = if keeps(p, "position") { vec!["same place".to_string()] } else { pick_positions(p) };
        combos(&fonts, sizes.as_deref(), [("large".to_string(), px("large")), ("medium".to_string(), px("medium"))], &positions)
            .into_iter()
            .map(|(f, (word, size), pos)| {
                let mut params = json!({"font": f.1, "size": size});
                if pos != "same place" {
                    params["anchor"] = json!(pos);
                }
                Tile { label: tile_label(p, &f.0, &word, &pos), params }
            })
            .collect()
    };
    // One frame without captions; each tile composites its tried caption track on a copy of it.
    let scale = (TILE_PX / w.max(h) as f32).min(1.0);
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let frame =
        assembly_render::render_sequence(&s.project, seq_id, at, assembly_render::RenderOptions { scale, captions: false, ..Default::default() }, &provider);
    let mut out = Vec::new();
    for tile in &tiles {
        let mut tried = track.clone();
        tried.enabled = true;
        crate::captions::apply_style(&mut tried.style, &tile.params)?;
        let mut img = assembly_render::Image { w: frame.w, h: frame.h, px: frame.px.clone() };
        if let Some(o) = assembly_captions::burn::track_overlay(&tried, at, img.w, img.h) {
            o.composite_onto(&mut img.px, img.w, img.h);
        }
        out.push(json!({"label": tile.label, "params": tile.params, "image": still(img)?}));
    }
    let align = match style.align {
        assembly_project::CaptionAlign::Left => "left",
        assembly_project::CaptionAlign::Right => "right",
        _ => "center",
    };
    let current = json!({"font": style.font, "size": style.size, "color": crate::captions::hex(style.color).get(..7).unwrap_or("#ffffff"),
        "align": align, "y": style.y.map(|y| round2(y as f64))});
    Ok(json!({
        "target": "captions", "track": format!("C{index}"), "name": track.name, "count": track.captions.len(), "time": at.seconds(),
        "aspect": format!("{w}/{h}"), "current": current, "apply": {"id": "captions.setStyle", "params": {"track": format!("C{index}")}},
        "tiles": out, "fonts": font_choices(&fonts),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combos_alternate_sizes_and_cap_at_nine() {
        let fonts = ["a", "b", "c"];
        let pos: Vec<String> = POSITIONS.iter().map(|p| (*p).to_string()).collect();
        let c = combos(&fonts, None, ["L", "M"], &pos);
        assert_eq!(c.len(), 9);
        assert_eq!((c[0].1, c[1].1, c[3].1), ("L", "M", "M"));
        let sizes = ["S", "M", "L"];
        assert_eq!(combos(&fonts, Some(&sizes[..]), ["L", "M"], &pos).len(), 9);
    }

    #[test]
    fn hex_round_trips() {
        assert_eq!(parse_hex("#ff5c38").map(hex_rgb).as_deref(), Some("#ff5c38"));
        assert!(parse_hex("nope").is_none());
    }
}

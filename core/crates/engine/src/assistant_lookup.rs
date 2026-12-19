//! The assistant's read-only lookups as registry commands (everything is a command): `assistant.inspectGraphic`,
//! `assistant.transcript`, `assistant.timelineOutline`, `assistant.frameGrab`, `assistant.captionFonts` and
//! `assistant.captionStyle` (the caption playbook's current style and preview). The AI reaches them through the
//! same registry path as every other command (ui-egui `assistant_command_run`, risk class "read"), so they pass the
//! vetted-read gate (`assistant_capabilities.rs` QUERIES) like any other read. Each returns compact structured data
//! with ids and a size cap; the page turns it into the text the model reads (assistant-harness.js). Nothing here
//! changes the project. Errors say how to fix the call.
use crate::{EngineError, Session, commands::CommandSpec, commands::always};
use assembly_project::{ItemKind, Project, Sequence, TrackItem};
use assembly_time::{TICKS_PER_SECOND, Tick};
use serde_json::{Value, json};

const MAX_LAYERS: usize = 12;
const MAX_ANIMATIONS: usize = 12;
const MAX_KEYS: usize = 6;
const MAX_TEXT: usize = 300;
const MAX_VALUE: usize = 80;
const WINDOW: i64 = 60 * TICKS_PER_SECOND;
const MAX_WORDS: usize = 400;
const MAX_HITS: usize = 8;
const MAX_CLIPS: usize = 40;
/// A small program still keeps the image tokens low; the model only needs to see framing and text.
const FRAME: (u32, u32) = (640, 360);
const MAX_FRAME_BASE64: usize = 3 * 1024 * 1024;
const ID_HINT: &str = "ids are in the 'User is looking at' line and in timeline_outline";

/// Lookup tool name (what the AI calls) -> registry command id.
pub const TOOLS: [(&str, &str); 6] = [
    ("inspect_graphic", "assistant.inspectGraphic"),
    ("transcript", "assistant.transcript"),
    ("timeline_outline", "assistant.timelineOutline"),
    ("frame_grab", "assistant.frameGrab"),
    ("caption_fonts", "assistant.captionFonts"),
    ("caption_style", "assistant.captionStyle"),
];

pub fn lookup(session: &mut Session, tool: &str, input: &Value) -> Result<Value, String> {
    match tool {
        "inspect_graphic" => inspect_graphic(session, input),
        "transcript" => transcript(session, input),
        "timeline_outline" => timeline_outline(session, input),
        "frame_grab" => frame_grab(session, input),
        "caption_fonts" => caption_fonts(session, input),
        "caption_style" => caption_style(session, input),
        _ => Err(format!("There is no lookup named {tool:?}; use inspect_graphic, transcript, timeline_outline, frame_grab, caption_fonts or caption_style")),
    }
}

macro_rules! lookup_command {
    ($id:literal, $tool:literal, $label:literal, $params:literal) => {
        CommandSpec {
            id: $id,
            label: $label,
            menu: &[],
            shortcut: None,
            params: $params,
            enabled: always,
            run: |s, p| lookup(s, $tool, p).map_err(EngineError::Other),
            journal: false,
        }
    };
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        lookup_command!(
            "assistant.inspectGraphic",
            "inspect_graphic",
            "Inspect a graphic for the assistant",
            "{id:clip id} one graphic or title on the active sequence: layers with text, font, size, colors, position and keyframes; read-only"
        ),
        lookup_command!(
            "assistant.transcript",
            "transcript",
            "Read the transcript for the assistant",
            "{around_time?:seconds|\"12:34\",from?,to?,search?:string} words with speaker and time, at most 60 s per call; read-only"
        ),
        lookup_command!(
            "assistant.timelineOutline",
            "timeline_outline",
            "Outline the timeline for the assistant",
            "{from?:seconds|\"12:34\",to?} clips of the active sequence in range, top track first, with ids; default the minute around the playhead; read-only"
        ),
        lookup_command!(
            "assistant.frameGrab",
            "frame_grab",
            "Grab a program frame for the assistant",
            "{time?:seconds|\"12:34\", id?:clip id, view?:top|front|left|right|back|bottom} a 640x360 PNG of the program at time (default the playhead); with `view` and a motion graphic clip `id`, that graphic's 3D layers seen from the side view (layout and depth check); read-only"
        ),
        lookup_command!(
            "assistant.captionFonts",
            "caption_fonts",
            "Show the caption in other fonts for the assistant",
            "{track?:id|\"C1\",families?:[font name]} the fonts captions can use, and the caption at the playhead drawn over its frame in each (the current font first); read-only"
        ),
        lookup_command!(
            "assistant.captionStyle",
            "caption_style",
            "Preview the caption style for the assistant",
            "{track?:id|\"C1\",style?:{captions.setStyle fields}} the caption track's style, caption count and project colors, and the frame under a caption drawn with the style plus the given changes; read-only"
        ),
    ]
}

fn seconds(t: Tick) -> f64 {
    (t.0 as f64 / TICKS_PER_SECOND as f64 * 100.0).round() / 100.0
}

/// Seconds (754, 754.5, "754") or a timecode ("12:34", "1:02:03.5") as sequence ticks. None = absent or unreadable.
fn time(value: &Value) -> Option<Tick> {
    let s = match value {
        Value::Number(n) => n.as_f64()?,
        Value::String(text) => text.trim().split(':').try_fold(0.0_f64, |acc, part| part.trim().parse::<f64>().ok().map(|v| acc * 60.0 + v))?,
        _ => return None,
    };
    (s.is_finite() && (0.0..=360_000.0).contains(&s)).then(|| Tick((s * TICKS_PER_SECOND as f64).round() as i64))
}

fn time_arg(input: &Value, key: &str) -> Result<Option<Tick>, String> {
    match input.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => time(v).map(Some).ok_or_else(|| format!("{key} must be seconds (754) or a timecode (\"12:34\")")),
    }
}

fn clip_text(text: &str, max: usize) -> String {
    if text.chars().count() <= max { text.to_string() } else { text.chars().take(max.saturating_sub(1)).collect::<String>() + "…" }
}

/// A keyframe or property value, kept short: big values (paths, text documents) become a cut string.
fn small(value: Value) -> Value {
    let text = value.to_string();
    if text.len() <= MAX_VALUE { value } else { json!(clip_text(&text, MAX_VALUE)) }
}

fn active(session: &Session) -> Result<&Sequence, String> {
    session.active_sequence().ok_or_else(|| "No sequence is open; open one in the editor first".to_string())
}

fn is_graphic(project: &Project, clip: &TrackItem) -> bool {
    project.podcast_graphics.contains_key(&clip.item) || matches!(project.items.get(&clip.item).map(|i| &i.kind), Some(ItemKind::Graphic { .. }))
}

/// Every clip with its track label, video from the top track down, then audio.
fn clips(seq: &Sequence) -> Vec<(&TrackItem, String, bool)> {
    tracks(seq).into_iter().flat_map(|(t, label, audio)| t.items.iter().map(move |c| (c, label.clone(), audio))).collect()
}

/// Tracks with their label ("V2"), video from the top track down, then audio.
fn tracks(seq: &Sequence) -> Vec<(&assembly_project::Track, String, bool)> {
    let video = seq.video_tracks.iter().enumerate().rev().map(|(i, t)| (t, format!("V{}", i + 1), false));
    video.chain(seq.audio_tracks.iter().enumerate().map(|(i, t)| (t, format!("A{}", i + 1), true))).collect()
}

/// A track's own name ("A: Bob webcam"), or None for a default one ("Video 2").
fn track_name(track: &assembly_project::Track) -> Option<&str> {
    let name = track.name.trim();
    let default = ["Video ", "Audio "].iter().any(|p| name.strip_prefix(p).is_some_and(|n| n.parse::<u32>().is_ok()));
    (!name.is_empty() && !default).then_some(name)
}

fn keys(frames: impl Iterator<Item = (f64, Value, String)>) -> Value {
    json!(frames.take(MAX_KEYS).map(|(t, value, easing)| json!({"t":t,"value":small(value),"easing":easing})).collect::<Vec<_>>())
}

/// Animated params of one effect (a title layer, or the clip's own Motion / Opacity).
fn effect_animations(e: &assembly_project::EffectInstance, owner: &str, out: &mut Vec<Value>) {
    for (id, param) in e.params.iter().filter(|(_, p)| !p.keyframes.is_empty()) {
        let frames = param.keyframes.iter().map(|k| (seconds(k.time), serde_json::to_value(&k.value).unwrap_or(Value::Null), format!("{:?}", k.interp)));
        out.push(json!({"property":format!("{owner} {id}"),"keys":keys(frames),"count":param.keyframes.len()}));
    }
}

fn inspect_graphic(session: &Session, input: &Value) -> Result<Value, String> {
    let id = input["id"].as_u64().ok_or_else(|| format!("inspect_graphic needs {{\"id\": <clip id>}}; {ID_HINT}"))?;
    let seq = active(session)?;
    let (clip, track, _) =
        clips(seq).into_iter().find(|(c, _, _)| c.id.0 == id).ok_or_else(|| format!("No clip with id {id} in the active sequence; {ID_HINT}"))?;
    let project = &session.project;
    if !is_graphic(project, clip) {
        return Err(format!("Clip {id} \"{}\" is not a graphic; inspect_graphic reads graphics and titles only", clip.name));
    }
    let mut layers = Vec::new();
    let kind = if project.podcast_graphics.contains_key(&clip.item) {
        motion_layers(session, clip, &mut layers)?;
        "motion graphic"
    } else {
        title_layers(clip, (seq.settings.width, seq.settings.height), &mut layers);
        "title"
    };
    let mut animations = Vec::new();
    for e in clip.effects.iter().filter(|e| !assembly_project::graphic::is_layer(e)) {
        effect_animations(e, &e.effect, &mut animations);
    }
    let total = layers.len();
    layers.truncate(MAX_LAYERS);
    animations.truncate(MAX_ANIMATIONS);
    // `item` is the project item: podcast.graphic.command and friends take it.
    Ok(json!({"id":id,"item":clip.item.0,"name":clip.name,"kind":kind,"track":track,"start":seconds(clip.start),"end":seconds(clip.end()),
        "frame":[seq.settings.width,seq.settings.height],"layers":layers,"layer_count":total,"clip_animations":animations}))
}

/// The motion engine composition layers (podcast graphics): text with its character style, transform, keyed properties.
fn motion_layers(session: &Session, clip: &TrackItem, out: &mut Vec<Value>) -> Result<(), String> {
    use crate::podcast_graphics::{describe, text_document};
    let described = describe(session, clip.item).map_err(|e| format!("Could not read this graphic: {e}"))?;
    let root = described["comp"].as_u64();
    // Text is read in the middle of the clip, where an animated-in title has settled.
    let at = Tick(clip.source_in.0.saturating_add(clip.duration.0 / 2));
    for layer in described["layers"].as_array().into_iter().flatten().take(MAX_LAYERS * 2) {
        let mut row = json!({"id":layer["id"],"name":layer["name"],"kind":layer["kind"],"position":small(layer["position"].clone()),
            "scale":small(layer["scale"].clone()),"opacity":small(layer["opacity"].clone())});
        if let Some(text) = layer["text"].as_str() {
            row["text"] = json!(clip_text(text, MAX_TEXT));
            row["size"] = layer["size"].clone();
            // ponytail: font and colors for layers of the top composition only; nested ones would need the comp path.
            if layer["comp"].as_u64() == root
                && let Some(lid) = layer["id"].as_u64()
                && let Ok(doc) = text_document(session, clip.item, at, &[], lid)
            {
                let style = &doc["style"];
                for key in ["font", "style", "size", "fill", "tracking"] {
                    row[key] = style[key].clone();
                }
                if style["apply_stroke"] == true {
                    row["stroke"] = style["stroke"].clone();
                    row["stroke_width"] = style["stroke_width"].clone();
                }
            }
        }
        // Shape layers keep their look in the contents group.
        // ponytail: the first `color` and `size` property by match name; a shape with a stroke before its fill reads the stroke.
        for p in layer["properties"].as_array().into_iter().flatten() {
            if row.get("fill").is_none() && p["match"] == "color" {
                row["fill"] = small(p["value"].clone());
            }
            if row.get("box").is_none() && p["match"] == "size" {
                row["box"] = small(p["value"].clone());
            }
        }
        let animations: Vec<Value> = layer["properties"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["keys"].as_array().is_some_and(|k| !k.is_empty()))
            .take(MAX_ANIMATIONS)
            .map(|p| {
                let list = p["keys"].as_array().map(Vec::as_slice).unwrap_or_default();
                let frames = list.iter().map(|k| (k["time"].as_f64().map_or(0.0, |t| (t * 100.0).round() / 100.0), k["value"].clone(), k["interpolation"].as_str().unwrap_or("").to_string()));
                // Paths are uid based (@161/@154); the property's own name reads better ("Position").
                json!({"property":p["name"].as_str().filter(|n| !n.is_empty()).map_or_else(|| p["path"].clone(), |n| json!(n)),"keys":keys(frames),"count":list.len()})
            })
            .collect();
        if !animations.is_empty() {
            row["animations"] = json!(animations);
        }
        out.push(row);
    }
    Ok(())
}

/// Native title layers (text and shape layers in the clip's effect list), evaluated in the middle of the clip.
fn title_layers(clip: &TrackItem, frame: (u32, u32), out: &mut Vec<Value>) {
    use assembly_project::graphic::{LayerContent, eval_layer, is_layer, layer_display_name};
    let at = Tick(clip.duration.0 / 2);
    for (index, e) in clip.effects.iter().enumerate().filter(|(_, e)| is_layer(e)) {
        let Some(spec) = eval_layer(e, at, frame) else { continue };
        let name = layer_display_name(e, index);
        let mut row = json!({"name":name,"position":[spec.transform.position.x.round(),spec.transform.position.y.round()],
            "opacity":spec.transform.opacity,"fill":spec.appearance.fill});
        match &spec.content {
            LayerContent::Text(text) => {
                row["kind"] = json!("text");
                row["text"] = json!(clip_text(&text.text, MAX_TEXT));
                row["font"] = json!(text.font);
                row["style"] = json!(text.style);
                row["size"] = json!(text.size);
                row["tracking"] = json!(text.tracking);
            }
            LayerContent::Shape(shape) => {
                row["kind"] = json!("shape");
                row["box"] = json!([shape.size.0.round(), shape.size.1.round()]);
            }
            LayerContent::Media(_) => row["kind"] = json!("media"),
        }
        if let Some((color, width, _)) = spec.appearance.strokes.first() {
            row["stroke"] = json!(color);
            row["stroke_width"] = json!(width);
        }
        let mut animations = Vec::new();
        effect_animations(e, "", &mut animations);
        if !animations.is_empty() {
            animations.truncate(MAX_ANIMATIONS);
            row["animations"] = json!(animations);
        }
        out.push(row);
    }
}

fn transcript(session: &Session, input: &Value) -> Result<Value, String> {
    let seq = active(session)?;
    let words = assembly_edit::transcript::sequence_words(seq, &session.project.transcripts);
    if words.is_empty() {
        let none = if session.project.transcripts.is_empty() {
            "This project has no transcript yet. Transcripts come from footage analysis or the episode import."
        } else {
            "No transcribed audio is on the active sequence's tracks."
        };
        return Ok(json!({"none":none}));
    }
    if let Some(query) = input["search"].as_str().map(str::trim).filter(|q| !q.is_empty()) {
        let found = assembly_edit::transcript::search(&words, &clip_text(query, 120));
        let hits: Vec<Value> = found
            .iter()
            .take(MAX_HITS)
            .filter_map(|range| {
                let (a, b) = (range.start.saturating_sub(8), range.end.saturating_add(8).min(words.len()));
                let first = words.get(range.start)?;
                let last = words.get(range.end.saturating_sub(1)).unwrap_or(first);
                let text = words.get(a..b)?.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
                Some(json!({"t":seconds(first.start),"end":seconds(last.end.max(first.start)),"speaker":first.speaker,"text":text}))
            })
            .collect();
        return Ok(json!({"search":query,"hits":hits,"total":found.len()}));
    }
    let around = time_arg(input, "around_time")?;
    let (from, to) = match (around, time_arg(input, "from")?, time_arg(input, "to")?) {
        (Some(t), _, _) => (Tick(t.0.saturating_sub(WINDOW / 2).max(0)), Tick(t.0.saturating_add(WINDOW / 2))),
        (None, Some(from), Some(to)) if to > from => (from, to),
        (None, Some(from), None) => (from, Tick(from.0.saturating_add(WINDOW))),
        _ => return Err("transcript needs around_time, or from and to (to after from), or search; times are seconds or \"12:34\"".into()),
    };
    let cut = to.0.saturating_sub(from.0) > WINDOW;
    let to = if cut { Tick(from.0.saturating_add(WINDOW)) } else { to };
    let mut list: Vec<Value> = words.iter().filter(|w| w.end > from && w.start < to).map(|w| json!({"t":seconds(w.start),"w":w.text,"sp":w.speaker})).collect();
    let more = list.len() > MAX_WORDS;
    list.truncate(MAX_WORDS);
    Ok(json!({"from":seconds(from),"to":seconds(to),"words":list,"cut":cut||more}))
}

fn timeline_outline(session: &Session, input: &Value) -> Result<Value, String> {
    let seq = active(session)?;
    let playhead = session.playhead();
    let from = time_arg(input, "from")?.unwrap_or(Tick(playhead.0.saturating_sub(WINDOW / 2).max(0)));
    let to = time_arg(input, "to")?.unwrap_or(Tick(from.0.saturating_add(WINDOW)));
    if to <= from {
        return Err("timeline_outline needs to after from; times are seconds or \"12:34\"".into());
    }
    let project = &session.project;
    let mut rows: Vec<(Tick, Value)> = tracks(seq)
        .into_iter()
        .flat_map(|(t, track, audio)| t.items.iter().map(move |c| (c, track.clone(), track_name(t), audio)))
        .filter(|(c, _, _, _)| c.start < to && c.end() > from)
        .map(|(c, track, track_name, audio)| {
            let source = project.items.get(&c.item).map(|i| i.name.as_str()).filter(|n| *n != c.name);
            let kind = if is_graphic(project, c) {
                "graphic"
            } else if audio {
                "audio"
            } else {
                "clip"
            };
            // Motion scale in percent, so "make it smaller" can scale from the clip's real size.
            let scale = (!audio).then(|| c.effects.iter().find(|e| e.effect == "motion")).flatten().and_then(|e| e.params.get("scale")).and_then(|p| p.value.as_f64());
            (c.start, json!({"start":seconds(c.start),"end":seconds(c.end()),"track":track,"track_name":track_name,"kind":kind,"name":c.name,"source":source,"id":c.id.0,"enabled":c.enabled,"scale":scale}))
        })
        .collect();
    rows.sort_by_key(|(start, _)| *start);
    let total = rows.len();
    let name = session.state.active_sequence.and_then(|id| project.items.get(&id)).map(|i| i.name.clone());
    Ok(
        json!({"sequence":name,"from":seconds(from),"to":seconds(to),"length":seconds(seq.duration()),"clips":rows.into_iter().take(MAX_CLIPS).map(|(_, v)| v).collect::<Vec<_>>(),"total":total}),
    )
}

fn frame_grab(session: &mut Session, input: &Value) -> Result<Value, String> {
    let length = active(session)?.duration();
    let at = time_arg(input, "time")?.unwrap_or_else(|| session.playhead());
    if at > length {
        return Err(format!("time is past the end; the active sequence is {} seconds long", seconds(length)));
    }
    if let Some(view) = input.get("view").filter(|v| !v.is_null()) {
        return graphic_view(session, input, at, view);
    }
    if input.get("id").is_some_and(|v| !v.is_null()) {
        return Err(
            "`id` picks the motion graphic for a 3D `view`; pass a view (top, front, left, right, back, bottom) or drop `id` for the program frame".into()
        );
    }
    let rendered = session
        .execute("podcast.assistant.render", json!({"time":at.0,"width":FRAME.0,"height":FRAME.1}))
        .map_err(|e| format!("Could not render that frame: {e}"))?;
    let frame = &rendered["frames"][0];
    let data = frame["data"].as_str().filter(|d| !d.is_empty() && d.len() <= MAX_FRAME_BASE64).ok_or("The rendered frame was empty or too large")?;
    Ok(json!({"time":seconds(at),"width":frame["width"],"height":frame["height"],"media_type":frame["mimeType"],"data":data}))
}

/// A motion graphic's 3D layers seen from an orthographic side view (the reference motion graphics app' 3D views), so the AI can check
/// depth and layout it cannot see through the composition camera.
fn graphic_view(session: &Session, input: &Value, at: Tick, view: &Value) -> Result<Value, String> {
    const VIEWS: [&str; 6] = ["top", "front", "left", "right", "back", "bottom"];
    let view = view.as_str().filter(|v| VIEWS.contains(v)).ok_or_else(|| format!("view is one of {}", VIEWS.join(", ")))?;
    let id = input["id"].as_u64().ok_or_else(|| format!("a 3D view needs the motion graphic {{\"id\": <clip id>}}; {ID_HINT}"))?;
    let seq = active(session)?;
    let (clip, _, _) =
        clips(seq).into_iter().find(|(c, _, _)| c.id.0 == id).ok_or_else(|| format!("No clip with id {id} in the active sequence; {ID_HINT}"))?;
    if !session.project.podcast_graphics.contains_key(&clip.item) {
        return Err(format!("Clip {id} \"{}\" is not a motion graphic; 3D views show motion graphics", clip.name));
    }
    // No `time` and the playhead off the clip: show (and report) the clip's first frame.
    let inside = |t: Tick| t >= clip.start && t < clip.end();
    let at = if !inside(at) && input.get("time").is_none_or(Value::is_null) { clip.start } else { at };
    if !inside(at) {
        return Err(format!("time is outside clip {id}: it runs from {} to {} seconds", seconds(clip.start), seconds(clip.end())));
    }
    let source = Tick(clip.source_in.0.saturating_add(at.0 - clip.start.0));
    let img = crate::podcast_graphics::view_frame(session, clip.item, source, view, None, FRAME).map_err(|e| e.to_string())?;
    let png = assembly_export::encode_png(img.2, img.0, img.1).map_err(|e| format!("Could not encode the view: {e}"))?;
    Ok(json!({"time":seconds(at),"view":view,"width":img.0,"height":img.1,"media_type":"image/png","data":assembly_project::gtemplate::base64_encode(&png)}))
}

/// Fonts that ship with the app (bundled and registered at startup), so a caption font works on every machine.
/// The default offer when none is asked for: distinct shapes, in this order, after the current font.
const CAPTION_FONT_ORDER: [&str; 11] = [
    "Inter",
    "Poppins",
    "Playfair Display",
    "Space Grotesk",
    "DM Sans",
    "Spectral",
    "Figtree",
    "Noto Serif",
    "Space Mono",
    "JetBrains Mono",
    "Assembly Cutout",
];
const MAX_FONTS: usize = 6;
/// Tiles are a band of the program frame around the caption; the frame renders at most this many pixels high.
const FONT_FRAME_H: u32 = 640;

/// The caption a preview shows: the one at the playhead, else the next one, else the first; real text the user knows.
fn shown_caption(track: &assembly_project::CaptionTrack, playhead: Tick) -> Result<&assembly_project::Caption, String> {
    track
        .caption_at(playhead)
        .or_else(|| track.captions.iter().find(|c| c.start >= playhead))
        .or_else(|| track.captions.first())
        .filter(|c| c.media.is_empty())
        .ok_or_else(|| "This caption track has no text captions to show".to_string())
}

/// The program frame at `at` without captions, at most `max_h` pixels high (captions are drawn on it by the caller).
fn frame_under(session: &Session, at: Tick, max_h: u32) -> Result<assembly_render::Image, String> {
    let seq = active(session)?;
    let sh = seq.settings.height.max(1);
    let scale = (max_h as f32 / sh as f32).min(1.0);
    let provider = session.media.provider(session.project.clone(), session.services.clone());
    let seq_id = session.state.active_sequence.ok_or("No sequence is open; open one in the editor first")?;
    let frame = assembly_render::render_sequence(
        &session.project,
        seq_id,
        at,
        assembly_render::RenderOptions { scale, captions: false, ..Default::default() },
        &provider,
    );
    if frame.w < 2 || frame.h < 2 || frame.w * frame.h > 4096 * 4096 {
        return Err("Could not render the frame under the caption".into());
    }
    Ok(frame)
}

/// The playbook preview is the whole frame (position matters), small enough for the chat.
const STYLE_FRAME_H: u32 = 480;
/// Base64 grows a PNG by 4/3; this keeps the whole read under the 1 MiB assistant read limit.
const MAX_STYLE_PNG: usize = 640 * 1024;
const MAX_COLORS: usize = 8;

/// The caption playbook (assistant-routes.js PLAYBOOKS.captions): the track's style in captions.setStyle's own
/// field names, how many captions it has, the project's colors, and the frame under a caption drawn with the style
/// plus `style` (the changes being tried). Nothing changes; Apply in the chat runs captions.setStyle.
fn caption_style(session: &mut Session, input: &Value) -> Result<Value, String> {
    let colors_from_graphics = crate::assistant_make::graphic_colors(session);
    let seq = active(session)?;
    let track_id = crate::captions::track_param(session, input).ok_or("This sequence has no caption track")?;
    let track = seq.caption_track(track_id).ok_or("This sequence has no caption track")?;
    if track.captions.iter().any(|c| !c.media.is_empty()) {
        return Err("These captions were made by the Captions/Picture workflow; rerun it to change their look".into());
    }
    let index = seq.caption_tracks.iter().position(|t| t.id == track_id).unwrap_or(0) + 1;
    let caption = shown_caption(track, session.playhead())?;
    let at = caption.start + Tick(caption.duration.0 / 2);
    let mut tried = track.clone();
    tried.enabled = true;
    if let Some(style) = input.get("style").filter(|v| v.is_object()) {
        crate::captions::apply_style(&mut tried.style, style).map_err(|e| e.to_string())?;
    }
    // Project colors first (the latest graphic, then every caption track's own), then white and black.
    let mut colors: Vec<String> = Vec::new();
    let tracks = session.project.sequences().filter_map(|i| i.as_sequence()).flat_map(|q| q.caption_tracks.iter());
    let caption_colors = tracks.flat_map(|t| [t.style.color, t.style.background_color, t.style.outline_color]);
    for c in colors_from_graphics.into_iter().chain(caption_colors).chain([[255, 255, 255, 255], [0, 0, 0, 255]]) {
        let hex = crate::captions::hex([c[0], c[1], c[2], 255]).get(..7).unwrap_or_default().to_string();
        if colors.len() < MAX_COLORS && !colors.contains(&hex) {
            colors.push(hex);
        }
    }
    let (name, count, text, style) = (track.name.clone(), track.captions.len(), clip_text(&caption.text, MAX_TEXT), crate::captions::style_json(&track.style));
    // A busy frame can make a 480-line PNG too big for the chat's 1 MiB read limit; then it is drawn smaller.
    let mut drawn = None;
    for max_h in [STYLE_FRAME_H, STYLE_FRAME_H / 2] {
        let mut img = frame_under(session, at, max_h)?;
        let (w, h) = (img.w, img.h);
        if let Some(o) = assembly_captions::burn::track_overlay(&tried, at, w, h) {
            o.composite_onto(&mut img.px, w, h);
        }
        let png = assembly_export::encode_png(img.over_black_rgba8(), w as u32, h as u32).map_err(|e| format!("Could not encode the preview: {e}"))?;
        let small = png.len() <= MAX_STYLE_PNG;
        drawn = Some((png, w, h));
        if small {
            break;
        }
    }
    let (png, w, h) = drawn.ok_or("Could not draw the preview")?;
    Ok(json!({
        "track": format!("C{index}"), "name": name, "count": count, "text": text, "time": seconds(at),
        "style": style, "tried": crate::captions::style_json(&tried.style), "colors": colors,
        "preview": {"media_type": "image/png", "width": w, "height": h, "data": assembly_project::gtemplate::base64_encode(&png)},
    }))
}

fn caption_fonts(session: &mut Session, input: &Value) -> Result<Value, String> {
    let seq = active(session)?;
    let track_id = crate::captions::track_param(session, input).ok_or("This sequence has no caption track")?;
    let track = seq.caption_track(track_id).ok_or("This sequence has no caption track")?;
    let index = seq.caption_tracks.iter().position(|t| t.id == track_id).unwrap_or(0) + 1;
    let caption = shown_caption(track, session.playhead())?;
    let at = caption.start + Tick(caption.duration.0 / 2);
    let current = track.style.font.clone();
    // Name tables give families like "Spectral SemiBold" or "DM Sans 9pt": the shown name drops the weight or size
    // word, the value stays the real family (what captions.setStyle stores). One per shown name, SemiBold preferred,
    // since captions draw SemiBold.
    let mut available: Vec<(String, String)> = Vec::new();
    for face in assembly_text::fonts::all_faces().iter().filter(|f| f.info.origin != "system") {
        let family = face.info.family.clone();
        let label = font_label(&family);
        match available.iter_mut().find(|(l, _)| *l == label) {
            Some(slot) if slot.1 != label && (family == label || family.ends_with("SemiBold")) => slot.1 = family,
            Some(_) => {}
            None => available.push((label, family)),
        }
    }
    let known = |name: &str| available.iter().find(|(l, f)| l.eq_ignore_ascii_case(name.trim()) || f.eq_ignore_ascii_case(name.trim())).cloned();
    let asked: Vec<(String, String)> =
        input.get("families").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).filter_map(known).collect()).unwrap_or_default();
    let mut families = vec![known(&current).unwrap_or_else(|| (current.clone(), current.clone()))];
    let pool: Vec<(String, String)> = if asked.is_empty() { CAPTION_FONT_ORDER.iter().filter_map(|f| known(f)).collect() } else { asked };
    for f in pool {
        if families.len() >= MAX_FONTS {
            break;
        }
        if !families.iter().any(|g| g.1 == f.1) {
            families.push(f);
        }
    }
    let frame = frame_under(session, at, FONT_FRAME_H)?;
    let (w, h) = (frame.w, frame.h);
    let overlays: Vec<_> = families
        .iter()
        .map(|family| {
            let mut t = track.clone();
            t.enabled = true;
            t.style.font = family.1.clone();
            assembly_captions::burn::track_overlay(&t, at, w, h)
        })
        .collect();
    // One band for every tile (the union of the captions, with room around them), so the tiles line up.
    let (top, bottom) = overlays.iter().flatten().fold((h as i32, 0_i32), |(a, b), o| (a.min(o.y), b.max(o.y.saturating_add(o.h as i32))));
    if bottom <= top {
        return Err("The caption did not draw".into());
    }
    let pad = ((bottom - top) / 2).max(8);
    let (y0, y1) = ((top - pad).max(0) as usize, ((bottom + pad) as usize).min(h));
    let mut fonts = Vec::new();
    for (family, overlay) in families.iter().zip(&overlays) {
        let mut img = assembly_render::Image { w, h, px: frame.px.clone() };
        if let Some(o) = overlay {
            o.composite_onto(&mut img.px, w, h);
        }
        let rgba = img.over_black_rgba8();
        let band = rgba.get(y0 * w * 4..y1 * w * 4).ok_or("The caption band is outside the frame")?.to_vec();
        let png = assembly_export::encode_png(band, w as u32, (y1 - y0) as u32).map_err(|e| format!("Could not encode the preview: {e}"))?;
        fonts.push(json!({"family":family.1,"label":family.0,"current":family.1.eq_ignore_ascii_case(&current),"media_type":"image/png","data":assembly_project::gtemplate::base64_encode(&png)}));
    }
    Ok(
        json!({"track":format!("C{index}"),"text":clip_text(&caption.text, MAX_TEXT),"time":seconds(at),"current":current,"width":w,"height":y1 - y0,"fonts":fonts,"available":available.into_iter().map(|(l, _)| l).collect::<Vec<_>>()}),
    )
}

/// "Spectral SemiBold" -> "Spectral", "DM Sans 9pt" -> "DM Sans", "Space Grotesk Light" -> "Space Grotesk".
fn font_label(family: &str) -> String {
    const TAIL: [&str; 9] = ["Thin", "Light", "Regular", "Medium", "SemiBold", "Bold", "ExtraBold", "Black", "9pt"];
    let mut words: Vec<&str> = family.split_whitespace().collect();
    while words.len() > 1 && words.last().is_some_and(|w| TAIL.contains(w)) {
        words.pop();
    }
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use assembly_project::transcript::{Speaker, Transcript, Word};

    fn secs(s: f64) -> Tick {
        Tick::from_seconds_f64(s)
    }

    /// The test fixture, plus: a two-speaker transcript on the first A1 clip's media and a title on a new top
    /// video track, 2 s to 6 s, whose text layer slides in (two position keys).
    fn session() -> (Session, u64, u64) {
        let mut s = Session::default();
        s.open_test_fixture().expect("fixture");
        let mut project = (*s.project).clone();
        let seq_id = s.state.active_sequence.expect("active");
        let audio = s.active_sequence().and_then(|q| q.audio_tracks.first()?.items.first().cloned()).expect("A1 clip");
        let words = (0..30)
            .map(|i| {
                let at = audio.source_in + secs(f64::from(i) * 0.5);
                Word { speaker: Some(u32::from(i >= 15)), ..Word::new(format!("w{i}"), at, at + secs(0.4)) }
            })
            .collect();
        project.transcripts.insert(
            audio.item,
            std::sync::Arc::new(Transcript { speakers: vec![Speaker { name: "Bob".into() }, Speaker { name: "Ann".into() }], words, ..Default::default() }),
        );
        let rate = assembly_time::FrameRate::new(30, 1);
        let title = project.add_item("Lower third", assembly_project::Label::Blue, ItemKind::Graphic { width: 1920, height: 1080, rate }, None);
        let mut text = assembly_project::graphic::new_text_layer("Bob Smith", assembly_geom::Vec2::new(160.0, 900.0), 64.0);
        let key = |t, x| assembly_project::keyframe::Keyframe::new(t, assembly_project::keyframe::ParamValue::Vec2(assembly_geom::Vec2::new(x, 900.0)));
        if let Some(position) = text.params.get_mut("position") {
            position.keyframes = vec![key(Tick::ZERO, 0.0), key(secs(0.5), 160.0)];
        }
        let lower = TrackItem {
            id: assembly_project::ClipId(9002),
            item: title,
            name: "Lower third · Bob".into(),
            start: audio.start + secs(2.0),
            duration: secs(4.0),
            source_in: Tick::ZERO,
            link: None,
            effects: vec![text],
            ..audio.clone()
        };
        let seq = project.sequence_mut(seq_id).expect("sequence");
        let id = assembly_project::TrackId(9100);
        let mut top = assembly_project::Track::new(id, assembly_project::TrackKind::Video, "Titles".into());
        top.items.push(lower);
        seq.video_tracks.push(top);
        s.project = std::sync::Arc::new(project);
        (s, audio.id.0, 9002)
    }

    #[test]
    fn times_read_seconds_and_timecodes_and_refuse_garbage() {
        assert_eq!(time(&json!(754)), Some(secs(754.0)));
        assert_eq!(time(&json!("12:34")), Some(secs(754.0)));
        assert_eq!(time(&json!("1:00:00")), Some(secs(3600.0)));
        for bad in [json!("soon"), json!(-1), json!(f64::MAX), json!("1::2x"), json!(null), json!([1])] {
            assert_eq!(time(&bad), None, "{bad}");
        }
    }

    #[test]
    fn inspect_graphic_reads_text_font_and_keyframes() {
        let (mut s, clip, title) = session();
        let found = lookup(&mut s, "inspect_graphic", &json!({"id":title})).expect("graphic");
        assert_eq!(found["kind"], "title");
        assert_eq!(found["track"], format!("V{}", s.active_sequence().map_or(0, |q| q.video_tracks.len())));
        let layer = &found["layers"][0];
        assert_eq!(layer["text"], "Bob Smith");
        assert_eq!(layer["size"], 64.0);
        assert!(layer["font"].as_str().is_some_and(|f| !f.is_empty()));
        assert_eq!(layer["animations"][0]["keys"].as_array().map(Vec::len), Some(2));
        assert!(lookup(&mut s, "inspect_graphic", &json!({"id":clip})).is_err_and(|e| e.contains("not a graphic")));
        assert!(lookup(&mut s, "inspect_graphic", &json!({"id":4})).is_err_and(|e| e.contains("timeline_outline")));
        assert!(lookup(&mut s, "inspect_graphic", &json!({})).is_err_and(|e| e.contains("\"id\"")));
    }

    #[test]
    fn inspect_graphic_reads_a_motion_graphic_font_weight_and_color() {
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30})).expect("sequence");
        s.execute(
            "podcast.graphic.importScene",
            json!({"scene":{"version":1,"width":640,"height":360,"fps":30,"duration":4,"source":{"overlay":{"id":"test"}},"layers":[
            {"key":"plate","name":"Plate","kind":"rect","rect":[400,120],"position":[320,240],"fill":[0.1,0.3,0.4,1]},
            {"key":"text","name":"Speaker","kind":"text","text":"Maya Chen","font":"Inter","style":"Bold","size":32,"position":[140,250],"fill":[1,1,1,1]}]}}),
        )
        .expect("scene");
        let outline = lookup(&mut s, "timeline_outline", &json!({"from":0,"to":10})).expect("outline");
        let id = outline["clips"].as_array().and_then(|c| c.iter().find(|r| r["kind"] == "graphic")).and_then(|r| r["id"].as_u64()).expect("graphic clip");
        let found = lookup(&mut s, "inspect_graphic", &json!({"id":id})).expect("graphic");
        assert_eq!(found["kind"], "motion graphic");
        let text = found["layers"].as_array().and_then(|l| l.iter().find(|l| l["text"] == "Maya Chen")).expect("text layer");
        assert_eq!((text["font"].as_str(), text["style"].as_str(), text["size"].as_f64()), (Some("Inter"), Some("Bold"), Some(32.0)), "{text}");
        assert_eq!(text["fill"], json!([1.0, 1.0, 1.0, 1.0]));
    }

    #[test]
    fn transcript_windows_searches_and_says_when_there_is_none() {
        let (mut s, clip, _) = session();
        let t0 = s.active_sequence().and_then(|q| q.audio_tracks.first()?.items.iter().find(|c| c.id.0 == clip)).map(|c| seconds(c.start)).expect("clip");
        let window = lookup(&mut s, "transcript", &json!({"from":t0,"to":t0 + 3.0})).expect("window");
        let words = window["words"].as_array().expect("words");
        assert_eq!(words.len(), 6, "{window}");
        assert_eq!(words[0]["sp"], "Bob");
        let wide = lookup(&mut s, "transcript", &json!({"from":t0,"to":t0 + 600.0})).expect("wide");
        assert_eq!((wide["to"].as_f64(), wide["cut"].as_bool()), (Some(t0 + 60.0), Some(true)));
        let found = lookup(&mut s, "transcript", &json!({"search":"w5"})).expect("search");
        assert_eq!((found["total"].as_u64(), found["hits"][0]["speaker"].as_str()), (Some(1), Some("Bob")));
        let hit = &found["hits"][0];
        assert!(hit["end"].as_f64().zip(hit["t"].as_f64()).is_some_and(|(end, t)| end > t), "a hit carries the matched words' end: {hit}");
        assert!(lookup(&mut s, "transcript", &json!({})).is_err_and(|e| e.contains("around_time")));
        let mut empty = Session::default();
        empty.open_test_fixture().expect("fixture");
        assert!(lookup(&mut empty, "transcript", &json!({"around_time":5})).is_ok_and(|v| v["none"].as_str().is_some_and(|t| t.contains("no transcript"))));
    }

    #[test]
    fn outline_lists_clips_in_range_top_track_first_and_caps() {
        let (mut s, _, title) = session();
        let outline = lookup(&mut s, "timeline_outline", &json!({"from":0,"to":"1:00:00"})).expect("outline");
        let rows = outline["clips"].as_array().expect("clips");
        assert!(rows.len() <= MAX_CLIPS && outline["total"].as_u64().is_some_and(|t| t as usize >= rows.len()));
        assert!(rows.windows(2).all(|w| w[0]["start"].as_f64() <= w[1]["start"].as_f64()), "sorted by start");
        let lower = rows.iter().find(|r| r["id"] == title).expect("title listed");
        assert_eq!((lower["kind"].as_str(), lower["source"].as_str()), (Some("graphic"), Some("Lower third")));
        assert!(lookup(&mut s, "timeline_outline", &json!({"from":"50:00:00","to":"50:01:00"})).is_ok_and(|o| o["total"] == 0));
        assert!(lookup(&mut s, "timeline_outline", &json!({"from":5,"to":2})).is_err());
        assert!(lookup(&mut s, "nope", &json!({})).is_err_and(|e| e.contains("frame_grab")));
    }

    #[test]
    fn outline_shows_a_video_clips_motion_scale_and_none_for_audio() {
        let (mut s, audio, title) = session();
        let mut project = (*s.project).clone();
        let seq_id = s.state.active_sequence.expect("active");
        let q = project.sequence_mut(seq_id).expect("sequence");
        let photo = q.video_tracks.iter_mut().flat_map(|t| t.items.iter_mut()).find(|c| c.id.0 != title).expect("video clip");
        photo.effects = assembly_project::effect::intrinsic_video();
        photo.effects[0].params.get_mut("scale").expect("scale").value = assembly_project::keyframe::ParamValue::Float(60.0);
        let id = photo.id.0;
        s.project = std::sync::Arc::new(project);
        let outline = lookup(&mut s, "timeline_outline", &json!({"from":0,"to":"1:00:00"})).expect("outline");
        let row = |c: u64| outline["clips"].as_array().and_then(|rows| rows.iter().find(|r| r["id"] == c)).cloned().unwrap_or_default();
        assert_eq!(row(id)["scale"].as_f64(), Some(60.0));
        assert!(row(audio)["scale"].is_null());
    }

    #[test]
    fn frame_grab_returns_a_small_png_and_refuses_times_past_the_end() {
        let (mut s, _, _) = session();
        let frame = lookup(&mut s, "frame_grab", &json!({"time":1})).expect("frame");
        assert_eq!(frame["media_type"], "image/png");
        assert!(frame["width"].as_u64().is_some_and(|w| w <= u64::from(FRAME.0)) && frame["data"].as_str().is_some_and(|d| !d.is_empty()));
        assert!(lookup(&mut s, "frame_grab", &json!({"time":"9:00"})).is_err_and(|e| e.contains("past the end")));
        assert!(lookup(&mut s, "frame_grab", &json!({"time":"soon"})).is_err_and(|e| e.contains("timecode")));
    }

    /// Round 4 (product decision, 2026-11-08): "i dont like the caption font" shows the user's own caption in real fonts, never
    /// a font the engine cannot draw. The current font comes first, asked-for names that do not exist are dropped, and
    /// nothing changes.
    #[test]
    fn caption_fonts_draw_the_real_caption_in_fonts_the_app_ships() {
        let (mut s, _, _) = session();
        assert!(lookup(&mut s, "caption_fonts", &json!({})).is_err_and(|e| e.contains("no caption track")));
        s.execute("captions.newTrack", json!({})).expect("track");
        s.execute("playhead.set", json!({"seconds": 1.0})).expect("playhead");
        s.execute("captions.add", json!({"text": "Real simple soup.", "durationSeconds": 2.0})).expect("caption");
        let revision = s.revision;
        let out = lookup(&mut s, "caption_fonts", &json!({})).expect("fonts");
        assert_eq!((out["track"].as_str(), out["text"].as_str(), out["current"].as_str()), (Some("C1"), Some("Real simple soup."), Some("Inter")));
        let fonts = out["fonts"].as_array().expect("fonts");
        assert!(fonts.len() >= 4 && fonts.len() <= MAX_FONTS, "{}", fonts.len());
        assert_eq!((fonts[0]["family"].as_str(), fonts[0]["current"].as_bool()), (Some("Inter"), Some(true)));
        assert!(fonts.iter().all(|f| f["data"].as_str().is_some_and(|d| d.len() > 100)));
        let available: Vec<&str> = out["available"].as_array().expect("available").iter().filter_map(Value::as_str).collect();
        assert!(
            available.contains(&"Poppins") && available.contains(&"Playfair Display") && available.contains(&"Spectral"),
            "the app's bundled fonts: {available:?}"
        );
        assert!(!available.iter().any(|f| f.ends_with("SemiBold") || f.ends_with("9pt")), "one clean name per family: {available:?}");
        let spectral = lookup(&mut s, "caption_fonts", &json!({"families": ["Spectral"]})).expect("spectral");
        assert_eq!(
            (spectral["fonts"][1]["label"].as_str(), spectral["fonts"][1]["family"].as_str()),
            (Some("Spectral"), Some("Spectral SemiBold")),
            "the value is the real family"
        );
        assert!(!assembly_text::resolve("Spectral SemiBold", "SemiBold").missing, "and captions can draw it");
        let picked = lookup(&mut s, "caption_fonts", &json!({"families": ["playfair display", "Comic Nonsense", "Poppins"]})).expect("picked");
        let names: Vec<&str> = picked["fonts"].as_array().expect("fonts").iter().filter_map(|f| f["family"].as_str()).collect();
        assert_eq!(names, ["Inter", "Playfair Display", "Poppins"], "the current font first, unknown names dropped");
        assert_ne!(fonts[0]["data"], fonts[1]["data"], "each tile is drawn in its own font");
        assert_eq!(s.revision, revision, "read-only");
    }

    /// Round 6 (product decision, 2026-11-08): the caption playbook reads the real track style and draws a tried style over the
    /// real frame; nothing changes until captions.setStyle runs (one Undo for the whole track).
    #[test]
    fn caption_style_reads_the_track_and_previews_a_tried_style_without_changing_it() {
        let (mut s, _, _) = session();
        assert!(lookup(&mut s, "caption_style", &json!({})).is_err_and(|e| e.contains("no caption track")));
        s.execute("captions.newTrack", json!({})).expect("track");
        s.execute("playhead.set", json!({"seconds": 1.0})).expect("playhead");
        s.execute("captions.add", json!({"text": "Real simple soup.", "durationSeconds": 2.0})).expect("caption");
        let revision = s.revision;
        let out = lookup(&mut s, "caption_style", &json!({})).expect("style");
        assert_eq!((out["track"].as_str(), out["count"].as_u64()), (Some("C1"), Some(1)));
        assert_eq!(
            (out["style"]["font"].as_str(), out["style"]["color"].as_str(), out["style"]["anchor"].as_str()),
            (Some("Inter"), Some("#ffffffff"), Some("bottom"))
        );
        let colors: Vec<&str> = out["colors"].as_array().expect("colors").iter().filter_map(Value::as_str).collect();
        assert!(colors.contains(&"#ffffff") && colors.contains(&"#000000") && colors.len() <= MAX_COLORS, "{colors:?}");
        let tried = lookup(&mut s, "caption_style", &json!({"style": {"color": "#ffd400", "size": 90, "anchor": "top", "uppercase": true}})).expect("tried");
        assert_eq!(
            (tried["tried"]["color"].as_str(), tried["tried"]["anchor"].as_str(), tried["tried"]["uppercase"].as_bool()),
            (Some("#ffd400ff"), Some("top"), Some(true))
        );
        assert_eq!(tried["style"], out["style"], "the track keeps its style");
        assert_ne!(tried["preview"]["data"], out["preview"]["data"], "the preview draws the tried style");
        assert!(lookup(&mut s, "caption_style", &json!({"style": {"anchor": "sideways"}})).is_err_and(|e| e.contains("anchor")));
        assert!(lookup(&mut s, "caption_style", &json!({"style": {"size": "huge", "color": 7, "outline": -1e300}})).is_ok(), "hostile values never panic");
        assert_eq!(s.revision, revision, "read-only");
        // Apply is one captions.setStyle: one undo step for every caption on the track.
        s.execute("captions.setStyle", json!({"track": "C1", "color": "#ffd400", "size": 90, "uppercase": true})).expect("apply");
        assert_eq!(lookup(&mut s, "caption_style", &json!({})).expect("after")["style"]["color"], "#ffd400ff");
        s.execute("edit.undo", json!({})).expect("undo");
        assert_eq!(lookup(&mut s, "caption_style", &json!({})).expect("undone")["style"], out["style"], "one Undo puts it all back");
    }

    /// The Assistant Lab's caption font tiles are this lookup's own output:
    /// `APPA_CAPTION_FONTS_FIXTURE=<out.json> [APPA_CAPTION_FONTS_PROJECT=<.assembly> APPA_CAPTION_FONTS_AT=<seconds>]
    /// cargo test -p assembly-engine --lib caption_fonts_lab_fixture -- --ignored` (a project opens on its newest sequence with captions).
    #[test]
    #[ignore = "writes the Assistant Lab fixture when APPA_CAPTION_FONTS_FIXTURE is set"]
    fn caption_fonts_lab_fixture() {
        let Some(out) = std::env::var_os("APPA_CAPTION_FONTS_FIXTURE") else { return };
        let mut s = Session::default();
        if let Some(project) = std::env::var_os("APPA_CAPTION_FONTS_PROJECT") {
            s.execute("file.open", json!({"path": project.to_string_lossy()})).expect("open");
            // The newest sequence with captions (the latest version).
            let newest = s.project.items.values().filter(|i| matches!(&i.kind, ItemKind::Sequence(q) if !q.caption_tracks.is_empty())).map(|i| i.id).max();
            s.state.active_sequence = newest.or(s.state.active_sequence);
        } else {
            s.open_test_fixture().expect("fixture");
            s.execute("captions.newTrack", json!({})).expect("track");
            s.execute("captions.add", json!({"text": "Real simple soup.", "durationSeconds": 2.0})).expect("caption");
        }
        let at: f64 = std::env::var("APPA_CAPTION_FONTS_AT").ok().and_then(|v| v.parse().ok()).unwrap_or(0.5);
        s.execute("playhead.set", json!({"seconds": at})).expect("playhead");
        let mut value = lookup(&mut s, "caption_fonts", &json!({})).expect("fonts");
        value["_fixture"] = json!("Generated by assistant_lookup.rs caption_fonts_lab_fixture: the engine's caption_fonts output.");
        std::fs::write(out, serde_json::to_string(&value).expect("json")).expect("write");
    }

    /// The Assistant Lab's caption playbook previews are this lookup's own output, for the styles the lab's scenario
    /// tries (keys: the style as sorted JSON):
    /// `APPA_CAPTION_STYLE_FIXTURE=<out.json> APPA_CAPTION_FONTS_PROJECT=<.assembly> [APPA_CAPTION_FONTS_AT=<seconds>]
    /// cargo test -p assembly-engine --lib caption_style_lab_fixture -- --ignored`.
    #[test]
    #[ignore = "writes the Assistant Lab fixture when APPA_CAPTION_STYLE_FIXTURE is set"]
    fn caption_style_lab_fixture() {
        let Some(out) = std::env::var_os("APPA_CAPTION_STYLE_FIXTURE") else { return };
        let mut s = Session::default();
        let project = std::env::var_os("APPA_CAPTION_FONTS_PROJECT").expect("APPA_CAPTION_FONTS_PROJECT");
        s.execute("file.open", json!({"path": project.to_string_lossy()})).expect("open");
        let newest = s.project.items.values().filter(|i| matches!(&i.kind, ItemKind::Sequence(q) if !q.caption_tracks.is_empty())).map(|i| i.id).max();
        s.state.active_sequence = newest.or(s.state.active_sequence);
        let at: f64 = std::env::var("APPA_CAPTION_FONTS_AT").ok().and_then(|v| v.parse().ok()).unwrap_or(0.5);
        s.execute("playhead.set", json!({"seconds": at})).expect("playhead");
        let mut styles = serde_json::Map::new();
        for style in [json!({}), json!({"color": "#ffd400ff", "size": 72}), json!({"anchor": "top"})] {
            let value = lookup(&mut s, "caption_style", &json!({ "style": style })).expect("style");
            styles.insert(serde_json::to_string(&style).expect("key"), value);
        }
        let value = json!({"_fixture": "Generated by assistant_lookup.rs caption_style_lab_fixture: the engine's caption_style output per tried style.", "styles": styles});
        std::fs::write(out, serde_json::to_string(&value).expect("json")).expect("write");
    }
}

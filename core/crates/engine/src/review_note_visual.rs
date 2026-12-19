//! Pictures for a note's answer in Chat (product decision 2026-11-28: "I want to see preview images in the chat ... not just
//! text, if visuals can help the text").
//!
//! - The camera: the dialogue camera clips in a note's range (a video clip whose source also plays on an audio
//!   track then), who talks during each (transcript speakers) and how each is framed (crop, motion). It goes in the
//!   note's request so the AI can reframe onto a person who is in the camera picture, with the whole camera picture
//!   attached (the current framing boxed in white) when the connection sees images.
//! - Stills: a picture for an option that has no commands (the AI's `still` hint: the whole camera picture with the
//!   proposed framing boxed in the brand orange, or the program frame; `missing` says plainly when the footage does
//!   not have it) and for the reply itself (what is on screen at the note). Deterministic renders, no AI call.

use assembly_project::{ItemId, ItemKind, Project, Sequence, TrackItem};
use assembly_time::{TICKS_PER_SECOND, Tick};
use serde_json::{Value, json};

use crate::Session;

/// The proposed framing on a still: the brand orange (theme `assistant_line`).
const PROPOSED: [u8; 4] = [0xff, 0x5c, 0x38, 0xff];
/// What the program shows now, on the whole camera picture.
const CURRENT: [u8; 4] = [0xff, 0xff, 0xff, 0xff];
/// Camera clips listed in a request.
const MAX_CAMERA_CLIPS: usize = 24;
/// The longest side of the camera picture sent to the AI.
const CAMERA_FRAME: f32 = 768.0;

fn secs(t: Tick) -> f64 {
    (t.seconds() * 100.0).round() / 100.0
}

/// The source's frame size, for a media item with video.
fn source_size(p: &Project, item: ItemId) -> Option<(u32, u32)> {
    match &p.item(item)?.kind {
        ItemKind::Media(m) => m.info.video.as_ref().map(|v| (v.width, v.height)).filter(|(w, h)| *w > 0 && *h > 0),
        _ => None,
    }
}

/// The dialogue camera clips of `q` overlapping `from`..`to` (top track first per time): enabled video clips of a
/// media item with video whose source also plays on an audio track at the same time (the clip the dialogue comes
/// from). Falls back to every enabled media video clip when no audio is linked that way.
pub fn camera_clips<'a>(p: &Project, q: &'a Sequence, from: Tick, to: Tick) -> Vec<&'a TrackItem> {
    let overlaps = |c: &TrackItem| c.enabled && c.start < to && from < c.end();
    let video: Vec<&TrackItem> =
        q.video_tracks.iter().rev().filter(|t| t.enabled).flat_map(|t| t.items.iter().filter(|c| overlaps(c) && source_size(p, c.item).is_some())).collect();
    let heard = |c: &TrackItem| {
        q.audio_tracks.iter().filter(|t| t.enabled).flat_map(|t| &t.items).any(|a| a.enabled && a.item == c.item && a.start < c.end() && c.start < a.end())
    };
    let dialogue: Vec<&TrackItem> = video.iter().copied().filter(|c| heard(c)).collect();
    let mut out = if dialogue.is_empty() { video } else { dialogue };
    out.sort_by_key(|c| c.start);
    out.truncate(MAX_CAMERA_CLIPS);
    out
}

/// The camera clip showing at `t` (else the nearest one in the range).
pub fn camera_at<'a>(p: &Project, q: &'a Sequence, from: Tick, to: Tick, t: Tick) -> Option<&'a TrackItem> {
    let clips = camera_clips(p, q, from, to);
    clips
        .iter()
        .copied()
        .find(|c| c.start <= t && t < c.end())
        .or_else(|| clips.iter().copied().min_by_key(|c| (c.start - t).0.abs().min((c.end() - t).0.abs())))
}

/// A clip's crop (left, top, right, bottom in percent of the source) when it has one that cuts anything.
fn crop_of(c: &TrackItem, t: Tick) -> Option<[f64; 4]> {
    let e = c.effect("crop").filter(|e| e.enabled)?;
    let et = c.effect_time_at(t);
    let v = ["left", "top", "right", "bottom"].map(|k| e.f64_at(k, et).clamp(0.0, 100.0));
    v.iter().any(|x| *x > 0.0).then_some(v)
}

/// How a clip is framed at `t`: crop (percent of the camera picture), motion anchor (camera pixels), position
/// (sequence pixels) and scale (percent).
fn framing(c: &TrackItem, t: Tick) -> Value {
    let et = c.effect_time_at(t);
    let mut v = json!({});
    if let Some([l, tp, r, b]) = crop_of(c, t) {
        v["crop"] = json!({"left":l,"top":tp,"right":r,"bottom":b});
    }
    if let Some(m) = c.effect("motion").filter(|e| e.enabled) {
        let (a, pos) = (m.vec2_at("anchor", et), m.vec2_at("position", et));
        v["anchor"] = json!([(a.x * 10.0).round() / 10.0, (a.y * 10.0).round() / 10.0]);
        v["position"] = json!([(pos.x * 10.0).round() / 10.0, (pos.y * 10.0).round() / 10.0]);
        v["scale"] = json!((m.f64_at("scale", et) * 100.0).round() / 100.0);
    }
    v
}

/// Who talks during `from`..`to`, most words first, from a transcript lookup's words ({sp, t}).
fn speakers(words: &[Value], from: f64, to: f64) -> Vec<String> {
    let mut count: Vec<(String, usize)> = Vec::new();
    for w in words {
        let (Some(sp), Some(t)) = (w["sp"].as_str(), w["t"].as_f64()) else { continue };
        if t < from || t >= to || sp.is_empty() {
            continue;
        }
        match count.iter_mut().find(|(n, _)| n == sp) {
            Some(c) => c.1 += 1,
            None => count.push((sp.to_string(), 1)),
        }
    }
    count.sort_by_key(|c| std::cmp::Reverse(c.1));
    count.into_iter().map(|(n, _)| n).collect()
}

/// The request's `camera` block for a note's range: the camera's size and its clips with speakers and framing, or
/// Null when the range shows no camera footage. `words` are the transcript lookup's words.
pub fn camera_json(p: &Project, q: &Sequence, from: Tick, to: Tick, words: &[Value]) -> Value {
    let clips = camera_clips(p, q, from, to);
    let Some(first) = clips.first() else { return Value::Null };
    let size = source_size(p, first.item).unwrap_or((0, 0));
    let rows: Vec<Value> = clips
        .iter()
        .map(|c| {
            let mid = Tick(c.start.0 + c.duration.0 / 2);
            json!({"clip":c.id.0,"name":c.name,"start_s":secs(c.start),"end_s":secs(c.end()),"talking":speakers(words, c.start.seconds(), c.end().seconds()),
                "framing":framing(c, mid),"same_camera":c.item == first.item})
        })
        .collect();
    json!({"size":[size.0,size.1],"clips":rows})
}

/// Draw a rectangle outline (0..1 corners across and down) on an RGBA picture, a few pixels thick.
pub fn draw_box(px: &mut [u8], w: usize, h: usize, b: [f32; 4], colour: [u8; 4]) {
    if w == 0 || h == 0 || b.iter().any(|v| !v.is_finite()) {
        return;
    }
    let thick = ((w.max(h) as f32) / 160.0).clamp(2.0, 5.0) as usize;
    let x0 = (b[0].min(b[2]).clamp(0.0, 1.0) * w as f32) as usize;
    let x1 = ((b[0].max(b[2]).clamp(0.0, 1.0) * w as f32) as usize).min(w);
    let y0 = (b[1].min(b[3]).clamp(0.0, 1.0) * h as f32) as usize;
    let y1 = ((b[1].max(b[3]).clamp(0.0, 1.0) * h as f32) as usize).min(h);
    let mut set = |x: usize, y: usize| {
        if let Some(c) = px.get_mut((y * w + x) * 4..(y * w + x) * 4 + 4) {
            c.copy_from_slice(&colour);
        }
    };
    for y in y0..y1 {
        for x in x0..x1 {
            let edge = x < x0 + thick || x + thick >= x1 || y < y0 + thick || y + thick >= y1;
            if edge {
                set(x, y);
            }
        }
    }
}

/// The part of the camera picture a clip shows (its crop), as 0..1 corners.
fn current_box(c: &TrackItem, t: Tick) -> Option<[f32; 4]> {
    let [l, tp, r, b] = crop_of(c, t)?;
    let f = |v: f64| (v / 100.0) as f32;
    Some([f(l), f(tp), 1.0 - f(r), 1.0 - f(b)])
}

/// The whole camera picture at sequence time `t` (fitted in `size`) with the current framing in white and
/// `proposed` (0..1 corners) in the brand orange. None when no camera clip is near `t`.
fn camera_picture(s: &Session, seq: ItemId, from: Tick, to: Tick, t: Tick, size: f32, proposed: Option<[f32; 4]>) -> Option<(Vec<u8>, usize, usize, Tick)> {
    let q = s.project.sequence(seq)?;
    let c = camera_at(&s.project, q, from, to, t)?;
    let at = t.max(c.start).min(Tick(c.end().0.saturating_sub(1).max(c.start.0)));
    let (w, h) = source_size(&s.project, c.item)?;
    let scale = (size / w.max(h) as f32).min(1.0);
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let mut image = assembly_render::render_item(&s.project, c.item, c.frame_time_at(at), scale, &provider)?;
    // The decoder may hand back more than asked (its nearest size): fit it.
    let (tw, th) = (((w as f32 * scale).round() as usize).max(1), ((h as f32 * scale).round() as usize).max(1));
    if image.w > tw + 1 && image.h > 0 {
        image = image.transformed(tw, th, &assembly_geom::Affine::scale(tw as f64 / image.w as f64, th as f64 / image.h as f64));
    }
    let (iw, ih) = (image.w, image.h);
    if iw == 0 || ih == 0 || iw > 4096 || ih > 4096 {
        return None;
    }
    let mut px = image.over_black_rgba8();
    if let Some(b) = current_box(c, at) {
        draw_box(&mut px, iw, ih, b, CURRENT);
    }
    if let Some(b) = proposed {
        draw_box(&mut px, iw, ih, b, PROPOSED);
    }
    Some((px, iw, ih, at))
}

/// The whole camera picture for the AI, as a PNG {media_type, data, width, height, at_s}: only when the program
/// shows part of it (a crop) so the AI can see who else is in the shot.
pub fn camera_image(s: &Session, seq: ItemId, from: Tick, to: Tick, t: Tick) -> Option<Value> {
    let q = s.project.sequence(seq)?;
    let c = camera_at(&s.project, q, from, to, t)?;
    crop_of(c, t.max(c.start).min(c.end().max(c.start)))?;
    let (px, w, h, at) = camera_picture(s, seq, from, to, t, CAMERA_FRAME, None)?;
    let png = assembly_export::encode_png(px, w as u32, h as u32).ok()?;
    Some(json!({"media_type":"image/png","data":assembly_project::gtemplate::base64_encode(&png),"width":w,"height":h,"at_s":secs(at),"clip":c.id.0}))
}

/// An option's `still` hint from the AI, cleaned: {at_s?, show: camera|program, box?: [x0,y0,x1,y1] 0..1,
/// missing?: plain words}. Null when there is nothing usable.
pub fn clean_still(v: &Value) -> Value {
    if !v.is_object() {
        return Value::Null;
    }
    let mut out = json!({});
    if let Some(t) = v["at_s"].as_f64().filter(|t| t.is_finite() && *t >= 0.0) {
        out["at_s"] = json!(t);
    }
    let b: Option<Vec<f64>> = v["box"].as_array().map(|a| a.iter().filter_map(Value::as_f64).filter(|x| x.is_finite()).map(|x| x.clamp(0.0, 1.0)).collect());
    if let Some(b) = b.filter(|b| b.len() == 4 && (b[2] - b[0]).abs() > 0.01 && (b[3] - b[1]).abs() > 0.01) {
        out["box"] = json!([b[0].min(b[2]), b[1].min(b[3]), b[0].max(b[2]), b[1].max(b[3])]);
    }
    let camera = v["show"] == "camera" || out["box"].is_array();
    out["show"] = json!(if camera { "camera" } else { "program" });
    if let Some(m) = v["missing"].as_str().map(str::trim).filter(|m| !m.is_empty()) {
        out["missing"] = json!(m.chars().take(90).collect::<String>());
    }
    out
}

/// One still (JPEG {mimeType, data, time, width, height, view, missing?}) for a note option or the reply, fitted in
/// `size` pixels: per `still` (see [`clean_still`]) the whole camera picture with the proposed framing, else the
/// program frame, at `still.at_s` or `at`. Slow (it renders): callers off the UI thread.
pub fn still(s: &Session, from: Tick, to: Tick, at: Tick, still: &Value, size: u32) -> crate::Result<Value> {
    const CMD: &str = "review.note.still";
    let seq = s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?;
    let q = s.project.sequence(seq).ok_or(crate::EngineError::NoSequence)?;
    let size = size.clamp(16, 1280);
    let t = still["at_s"].as_f64().map_or(at, |x| Tick((x * TICKS_PER_SECOND as f64).min(i64::MAX as f64) as i64)).min(q.duration()).max(Tick::ZERO);
    let proposed = still["box"].as_array().and_then(|a| {
        let v: Vec<f32> = a.iter().filter_map(Value::as_f64).map(|x| x as f32).collect();
        (v.len() == 4).then(|| [v[0], v[1], v[2], v[3]])
    });
    let mut out = if still["show"] == "camera"
        && let Some((px, w, h, at)) = camera_picture(s, seq, from, to, t, size as f32, proposed)
    {
        let jpg = assembly_export::encode_still(assembly_export::Format::JpegSequence, px, w as u32, h as u32)
            .map_err(|e| crate::commands::bad(CMD, format!("could not encode the still: {e}")))?;
        json!({"mimeType":"image/jpeg","data":assembly_project::gtemplate::base64_encode(&jpg),"time":at.0,"width":w,"height":h,"view":"camera"})
    } else {
        let (w, h) = (q.settings.width, q.settings.height);
        if w == 0 || h == 0 {
            return Err(crate::commands::bad(CMD, "sequence dimensions must be nonzero"));
        }
        let scale = (size as f32 / w.max(h) as f32).min(1.0);
        let provider = s.media.provider(s.project.clone(), s.services.clone());
        let image =
            assembly_render::render_sequence(&s.project, seq, t, assembly_render::RenderOptions { scale, captions: true, ..Default::default() }, &provider);
        if image.w == 0 || image.h == 0 || image.w > 4096 || image.h > 4096 {
            return Err(crate::commands::bad(CMD, "the frame could not be drawn"));
        }
        let jpg = assembly_export::encode_still(assembly_export::Format::JpegSequence, image.over_black_rgba8(), image.w as u32, image.h as u32)
            .map_err(|e| crate::commands::bad(CMD, format!("could not encode the still: {e}")))?;
        json!({"mimeType":"image/jpeg","data":assembly_project::gtemplate::base64_encode(&jpg),"time":t.0,"width":image.w,"height":image.h,"view":"program"})
    };
    if let Some(m) = still["missing"].as_str() {
        out["missing"] = json!(m);
    }
    Ok(out)
}

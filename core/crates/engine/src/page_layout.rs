//! Footage layout as code (`page.place`, docs/page-layout.md): the agent writes ONE HTML page at the frame size with
//! named footage slots (`<video data-slot="camera">`), an optional caption region (`data-captions="camera"`) and
//! its graphics, plus a slot map that says what plays in each slot, in seconds or words. The page is recorded by the
//! built-in renderer (assembly-html) like any replayed graphic, but the slots are never drawn: the snapshot records
//! each slot's box every frame (snap.rs `slot_record`), and here every slot becomes ordinary video clips with Motion,
//! Crop, Opacity (and a rounded mask, a blur) keyed from that box, keys only where it moves. The page's own drawing
//! becomes native graphic layers, split into graphics under / between / over the slots by stacking order, and the
//! caption region becomes a real caption track styled from the page's CSS.
//!
//! Physics the engine guarantees (taste stays in the page): a spoken-word colour that would not show (same as the
//! other words, or as what is behind it) is changed just enough to show, and a caption region over a face or outside
//! the platform safe zone is moved clear; the reply says so. Things with no native form on footage (a URL / SVG
//! filter, a mask or clip-path, CSS 3D) are refused with the reason, never drawn over the footage.
//!
//! The page and its slot map are stored on the sequence (`assembly.page.<id>`) and every clip, graphic and caption
//! track it made is listed in `assembly.pageLayout.clips` ([`page_of_clip`]: other tools treat those as
//! intentional layout). Running the same page again replaces what it made; what was changed by hand since is kept
//! (disabled for added clips, untouched for the cut's own clips) and named in the reply.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use assembly_geom::Vec2;
use assembly_project::effect::EffectInstance;
use assembly_project::keyframe::{Keyframe, Param, ParamValue};
use assembly_project::mask::{Mask, MaskPath, MaskVertex};
use assembly_project::{CaptionStyle, ClipId, ItemId, ItemKind, Project, Track, TrackId, TrackItem, TrackKind};
use assembly_time::Tick;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::commands::{CommandSpec, bad, f64_p, has_seq, str_p};
use crate::{EngineError, Result, Session};

pub const PLACE: &str = "page.place";
pub const FONTS_USED: &str = "fonts.used";
/// Sequence item metadata: every clip / graphic / caption track a page made, `{"<clip id>": {"page", "kind", "hash"}}`
/// (a caption track's key is `captions:<track id>`).
pub const META_CLIPS: &str = "assembly.pageLayout.clips";
/// Sequence item metadata prefix: `assembly.page.<page id>` = the page, its slot map and where it was placed.
pub const META_PAGE: &str = "assembly.page.";
/// The bin a layout page's graphic layers go in (out of the way of the footage and the edits).
pub const LAYERS_BIN: &str = "Page layers";

/// The page a clip of sequence `seq` was made by (its layout is intentional), if any.
pub fn page_of_clip(project: &Project, seq: ItemId, clip: ClipId) -> Option<String> {
    let map = clip_map(project, seq);
    map.get(&clip.0.to_string()).and_then(|v| v["page"].as_str()).map(str::to_string)
}

/// Whether a clip of sequence `seq` belongs to a page layout ([`page_of_clip`]).
pub fn is_page_clip(project: &Project, seq: ItemId, clip: ClipId) -> bool {
    page_of_clip(project, seq, clip).is_some()
}

fn clip_map(project: &Project, seq: ItemId) -> Map<String, Value> {
    project
        .item(seq)
        .and_then(|i| i.metadata.get(META_CLIPS))
        .and_then(|t| serde_json::from_str::<Value>(t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn short_hash(v: &impl serde::Serialize) -> String {
    let text = serde_json::to_string(v).unwrap_or_default();
    Sha256::digest(text.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect()
}

// ------------------------------------------------------------------ the capture's slot records

/// One frame of a slot's box (snap.rs `slot_record`).
#[derive(Clone, Debug, PartialEq)]
struct SlotFrame {
    w: f64,
    h: f64,
    /// Box-local -> frame affine `[a, b, c, d, e, f]`.
    m: [f64; 6],
    op: f64,
    rad: [f64; 4],
    fit: String,
    pos: String,
    clip: Option<[f64; 4]>,
    blur: f64,
}

fn slot_frame(it: &Value) -> SlotFrame {
    let arr = |v: &Value, n: usize| -> Vec<f64> { v.as_array().map(|a| a.iter().map(|x| x.as_f64().unwrap_or(0.0)).collect()).unwrap_or_else(|| vec![0.0; n]) };
    let m = arr(&it["m"], 6);
    let rad = arr(&it["rad"], 4);
    let blur = it["filter"]
        .as_str()
        .and_then(|f| f.trim().strip_prefix("blur("))
        .map(|r| r.trim_end_matches(')').trim_end_matches("px").trim().parse::<f64>().unwrap_or(0.0))
        .unwrap_or(0.0);
    SlotFrame {
        w: it["w"].as_f64().unwrap_or(0.0),
        h: it["h"].as_f64().unwrap_or(0.0),
        m: [
            m.first().copied().unwrap_or(1.0),
            m.get(1).copied().unwrap_or(0.0),
            m.get(2).copied().unwrap_or(0.0),
            m.get(3).copied().unwrap_or(1.0),
            m.get(4).copied().unwrap_or(0.0),
            m.get(5).copied().unwrap_or(0.0),
        ],
        op: it["op"].as_f64().unwrap_or(1.0),
        rad: [rad.first().copied().unwrap_or(0.0), rad.get(1).copied().unwrap_or(0.0), rad.get(2).copied().unwrap_or(0.0), rad.get(3).copied().unwrap_or(0.0)],
        fit: it["fit"].as_str().unwrap_or("contain").to_string(),
        pos: it["pos"].as_str().unwrap_or("50% 50%").to_string(),
        clip: it["clip"].as_array().map(|a| {
            let v: Vec<f64> = a.iter().map(|x| x.as_f64().unwrap_or(0.0)).collect();
            [v.first().copied().unwrap_or(0.0), v.get(1).copied().unwrap_or(0.0), v.get(2).copied().unwrap_or(0.0), v.get(3).copied().unwrap_or(0.0)]
        }),
        blur,
    }
}

/// Every slot of the capture: name -> (its box on each frame, median stacking order, focus attribute).
struct Slots {
    frames: BTreeMap<String, Vec<Option<SlotFrame>>>,
    z: BTreeMap<String, f64>,
    focus: BTreeMap<String, String>,
    zoom: BTreeMap<String, f64>,
    /// Caption regions: one record per frame (None when not shown).
    captions: Vec<Option<Value>>,
    captions_z: Option<f64>,
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

fn read_slots(cap: &Value) -> std::result::Result<Slots, String> {
    let frames = cap["frames"].as_array().ok_or("the capture has no frames")?;
    let n = frames.len();
    let mut out =
        Slots { frames: BTreeMap::new(), z: BTreeMap::new(), focus: BTreeMap::new(), zoom: BTreeMap::new(), captions: vec![None; n], captions_z: None };
    let mut zs: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut cz = Vec::new();
    let mut refused: Vec<String> = Vec::new();
    for (fi, f) in frames.iter().enumerate() {
        for it in f["items"].as_array().into_iter().flatten().filter(|it| it["k"] == "slot") {
            if it["tag"] == "captions" {
                if let Some(slot) = out.captions.get_mut(fi).filter(|c| c.is_none()) {
                    cz.push(it["z"].as_f64().unwrap_or(0.0));
                    *slot = Some(it.clone());
                }
                continue;
            }
            let name = it["slot"].as_str().unwrap_or_default().to_string();
            if let Some(r) = it["refuse"].as_array() {
                for x in r.iter().filter_map(Value::as_str) {
                    let line = format!("slot \"{name}\": {x}");
                    if !refused.contains(&line) {
                        refused.push(line);
                    }
                }
            }
            if let Some(fl) = it["filter"].as_str().filter(|f| !f.trim().starts_with("blur(") || f.contains(") ")) {
                let line = format!("slot \"{name}\": filter `{}` (only blur() has a native form on footage)", fl.chars().take(40).collect::<String>());
                if !refused.contains(&line) {
                    refused.push(line);
                }
            }
            let sf = slot_frame(it);
            let (a, b, c, d) = (sf.m[0], sf.m[1], sf.m[2], sf.m[3]);
            if (a * c + b * d).abs() > 1e-3 * (a * a + b * b).max(1e-9) {
                let line = format!("slot \"{name}\": a skew transform");
                if !refused.contains(&line) {
                    refused.push(line);
                }
            }
            if let Some(fx) = it["focus"].as_str() {
                out.focus.insert(name.clone(), fx.to_string());
            }
            zs.entry(name.clone()).or_default().push(it["z"].as_f64().unwrap_or(0.0));
            if let Some(x) = out.frames.entry(name).or_insert_with(|| vec![None; n]).get_mut(fi) {
                *x = Some(sf);
            }
        }
    }
    if !refused.is_empty() {
        return Err(format!("these have no native form on footage, so the page was not placed (nothing is drawn over footage): {}", refused.join("; ")));
    }
    out.z = zs.into_iter().map(|(k, v)| (k, median(v))).collect();
    out.captions_z = (!cz.is_empty()).then(|| median(cz));
    let _ = &out.zoom;
    Ok(out)
}

// ------------------------------------------------------------------ geometry: a slot box -> Motion / Crop / mask

/// What one frame of a slot looks like on a clip of a `src`-sized picture.
#[derive(Clone, Debug, PartialEq)]
struct Framing {
    pos: [f64; 2],
    anchor: [f64; 2],
    scale: [f64; 2],
    rot: f64,
    /// Crop left / top / right / bottom, percent of the source.
    crop: [f64; 4],
    op: f64,
    /// Rounded box in source pixels `[x0, y0, x1, y1]` and corner radii (source pixels), when the box is rounded.
    mask: Option<([f64; 4], [f64; 4])>,
    blur: f64,
}

/// `object-position` as fractions (0.5 0.5 = centred).
fn object_position(pos: &str) -> (f64, f64) {
    let parts: Vec<&str> = pos.split_whitespace().collect();
    let frac = |p: &str, horizontal: bool| -> f64 {
        match p {
            "left" | "top" => 0.0,
            "right" | "bottom" => 1.0,
            "center" => 0.5,
            _ if p.ends_with('%') => p.trim_end_matches('%').parse::<f64>().map_or(0.5, |v| v / 100.0),
            _ => {
                let _ = horizontal;
                0.5
            }
        }
    };
    (parts.first().map_or(0.5, |p| frac(p, true)), parts.get(1).map_or(0.5, |p| frac(p, false)))
}

/// The framing of `f` for a source of `src` pixels, cover crops centred on `focus` (source fractions) when given.
fn framing(f: &SlotFrame, src: (f64, f64), focus: Option<(f64, f64)>, zoom: f64) -> Option<Framing> {
    let (sw, sh) = src;
    if f.w <= 0.0 || f.h <= 0.0 || sw <= 0.0 || sh <= 0.0 {
        return None;
    }
    let [a, b, c, d, e, ff] = f.m;
    let sx = a.hypot(b);
    let sy = if sx > 0.0 { (a * d - b * c) / sx } else { 0.0 };
    if sx <= 1e-6 || sy.abs() <= 1e-6 {
        return None;
    }
    let rot = b.atan2(a).to_degrees();
    // content scale (box pixels per source pixel) and where the source's (0, 0) lands in the box
    let (kx, ky) = match f.fit.as_str() {
        "fill" => (f.w / sw, f.h / sh),
        "none" => (1.0, 1.0),
        "cover" => {
            let k = (f.w / sw).max(f.h / sh);
            (k, k)
        }
        "scale-down" => {
            let k = (f.w / sw).min(f.h / sh).min(1.0);
            (k, k)
        }
        _ => {
            let k = (f.w / sw).min(f.h / sh);
            (k, k)
        }
    };
    let (kx, ky) = (kx * zoom, ky * zoom);
    let (px, py) = object_position(&f.pos);
    let (ox, oy) = match focus {
        // the focus point at the box centre, without showing past the picture's edges
        Some((fx, fy)) if kx * sw >= f.w && ky * sh >= f.h => {
            let ox = (f.w / 2.0 - fx * sw * kx).clamp(f.w - sw * kx, 0.0);
            let oy = (f.h / 2.0 - fy * sh * ky).clamp(f.h - sh * ky, 0.0);
            (ox, oy)
        }
        _ => ((f.w - sw * kx) * px, (f.h - sh * ky) * py),
    };
    // the visible part of the box (box-local): the box, the picture, and an overflow clip (axis-aligned boxes only)
    let mut vis = [0.0f64, 0.0, f.w, f.h];
    vis[0] = vis[0].max(ox);
    vis[1] = vis[1].max(oy);
    vis[2] = vis[2].min(ox + sw * kx);
    vis[3] = vis[3].min(oy + sh * ky);
    if let Some(cl) = f.clip
        && b.abs() < 1e-9
        && c.abs() < 1e-9
    {
        // frame -> box-local: (x - e) / a
        vis[0] = vis[0].max((cl[0] - e) / a);
        vis[1] = vis[1].max((cl[1] - ff) / d);
        vis[2] = vis[2].min((cl[2] - e) / a);
        vis[3] = vis[3].min((cl[3] - ff) / d);
    }
    let empty = vis[2] <= vis[0] || vis[3] <= vis[1];
    // box-local -> source pixels
    let to_src = |x: f64, y: f64| ((x - ox) / kx, (y - oy) / ky);
    let (s0, s1) = (to_src(vis[0], vis[1]), to_src(vis[2], vis[3]));
    let crop = if empty {
        [50.0, 50.0, 50.0, 50.0]
    } else {
        [
            r3((s0.0 / sw * 100.0).clamp(0.0, 100.0)),
            r3((s0.1 / sh * 100.0).clamp(0.0, 100.0)),
            r3(((sw - s1.0) / sw * 100.0).clamp(0.0, 100.0)),
            r3(((sh - s1.1) / sh * 100.0).clamp(0.0, 100.0)),
        ]
    };
    // Motion: the source point at the box centre (anchor) lands on the box centre in the frame (position)
    let anchor = to_src(f.w / 2.0, f.h / 2.0);
    let pos = (a * f.w / 2.0 + c * f.h / 2.0 + e, b * f.w / 2.0 + d * f.h / 2.0 + ff);
    let rounded = f.rad.iter().any(|r| *r > 0.5);
    let mask = rounded.then(|| {
        let (b0, b1) = (to_src(0.0, 0.0), to_src(f.w, f.h));
        ([r3(b0.0), r3(b0.1), r3(b1.0), r3(b1.1)], f.rad.map(|r| r3(r / kx)))
    });
    Some(Framing {
        pos: [r3(pos.0), r3(pos.1)],
        anchor: [r3(anchor.0), r3(anchor.1)],
        scale: [r3(sx * kx * 100.0), r3(sy * ky * 100.0)],
        rot: r3(rot),
        crop,
        op: r3(f.op.clamp(0.0, 1.0) * 100.0),
        mask,
        blur: r3(f.blur / kx),
    })
}

/// A rounded rectangle (corner radii top-left, top-right, bottom-right, bottom-left) as a mask path.
fn rounded_rect(b: [f64; 4], rad: [f64; 4]) -> MaskPath {
    const K: f64 = 0.552_284_75;
    let (x0, y0, x1, y1) = (b[0], b[1], b[2], b[3]);
    let lim = ((x1 - x0) / 2.0).min((y1 - y0) / 2.0).max(0.0);
    let r = rad.map(|r| r.clamp(0.0, lim));
    let v =
        |x: f64, y: f64, tin: (f64, f64), tout: (f64, f64)| MaskVertex { p: Vec2::new(x, y), t_in: Vec2::new(tin.0, tin.1), t_out: Vec2::new(tout.0, tout.1) };
    let vertices = vec![
        v(x0 + r[0], y0, (-r[0] * K, 0.0), (0.0, 0.0)),
        v(x1 - r[1], y0, (0.0, 0.0), (r[1] * K, 0.0)),
        v(x1, y0 + r[1], (0.0, -r[1] * K), (0.0, 0.0)),
        v(x1, y1 - r[2], (0.0, 0.0), (0.0, r[2] * K)),
        v(x1 - r[2], y1, (r[2] * K, 0.0), (0.0, 0.0)),
        v(x0 + r[3], y1, (0.0, 0.0), (-r[3] * K, 0.0)),
        v(x0, y1 - r[3], (0.0, r[3] * K), (0.0, 0.0)),
        v(x0, y0 + r[0], (0.0, 0.0), (0.0, -r[0] * K)),
    ];
    MaskPath { vertices, closed: true }
}

/// Keys for per-frame values: only where something changes (the first and last frame of every run of equal values,
/// and frames a straight line through their neighbours would not give). Empty = the value never changes.
fn keys_of<T: Clone + PartialEq>(vals: &[(Tick, T)], lerp_ok: impl Fn(&T, &T, &T, f64) -> bool) -> Vec<(Tick, T)> {
    let (Some(first), Some(last)) = (vals.first(), vals.last()) else { return Vec::new() };
    if vals.iter().all(|v| v.1 == first.1) {
        return Vec::new();
    }
    let mut keep: Vec<(Tick, T)> = vec![first.clone()];
    // every inner frame with the one after it
    for (c, n) in vals.iter().skip(1).zip(vals.iter().skip(2)) {
        let ((cur_t, cur), (next_t, next)) = (c.clone(), n.clone());
        let Some((pt, prev)) = keep.last().cloned() else { continue };
        let span = (next_t - pt).0 as f64;
        let at = if span > 0.0 { (cur_t - pt).0 as f64 / span } else { 0.0 };
        // a run of equal values keeps its ends; a straight move keeps only its ends
        if (cur == prev && cur == next) || (cur != prev && cur != next && lerp_ok(&prev, &cur, &next, at)) {
            continue;
        }
        keep.push((cur_t, cur));
    }
    if vals.len() > 1 {
        keep.push(last.clone());
    }
    keep
}

fn f_ok(tol: f64) -> impl Fn(&f64, &f64, &f64, f64) -> bool {
    move |a, b, c, t| (a + (c - a) * t - b).abs() <= tol
}

fn v_ok(tol: f64) -> impl Fn(&[f64; 2], &[f64; 2], &[f64; 2], f64) -> bool {
    move |a, b, c, t| (0..2).all(|i| (a[i] + (c[i] - a[i]) * t - b[i]).abs() <= tol)
}

pub(crate) fn set_param_f(e: &mut EffectInstance, id: &str, vals: &[(Tick, f64)], tol: f64) {
    let Some(first) = vals.first() else { return };
    let keys = keys_of(vals, f_ok(tol));
    let p = e.params.entry(id.to_string()).or_insert_with(|| Param::new(ParamValue::Float(first.1)));
    p.value = ParamValue::Float(first.1);
    p.keyframes = keys.into_iter().map(|(t, v)| Keyframe::new(t, ParamValue::Float(v))).collect();
}

pub(crate) fn set_param_v(e: &mut EffectInstance, id: &str, vals: &[(Tick, [f64; 2])], tol: f64) {
    let Some(first) = vals.first() else { return };
    let keys = keys_of(vals, v_ok(tol));
    let p = e.params.entry(id.to_string()).or_insert_with(|| Param::new(ParamValue::Vec2(Vec2::new(first.1[0], first.1[1]))));
    p.value = ParamValue::Vec2(Vec2::new(first.1[0], first.1[1]));
    p.keyframes = keys.into_iter().map(|(t, v)| Keyframe::new(t, ParamValue::Vec2(Vec2::new(v[0], v[1])))).collect();
}

pub(crate) fn effect(c: &mut TrackItem, id: &str) -> usize {
    if let Some(i) = c.effects.iter().position(|e| e.effect == id) {
        return i;
    }
    let mut e = assembly_project::find_effect(id).map(|d| d.instance()).unwrap_or(EffectInstance {
        effect: id.into(),
        enabled: true,
        params: BTreeMap::new(),
        masks: vec![],
        post_fader: false,
        essential: false,
        layer: None,
    });
    e.enabled = true;
    c.effects.push(e);
    c.effects.len() - 1
}

/// Write per-frame framings (`(media time, framing)`) onto a clip: Motion, Opacity, Crop, the rounded mask (on the
/// Crop), Gaussian Blur. Effects the page does not need are removed (a re-run that dropped the blur).
fn apply_framing(c: &mut TrackItem, frames: &[(Tick, Framing)]) {
    if frames.is_empty() {
        return;
    }
    let col = |f: &dyn Fn(&Framing) -> f64| frames.iter().map(|(t, x)| (*t, f(x))).collect::<Vec<_>>();
    let colv = |f: &dyn Fn(&Framing) -> [f64; 2]| frames.iter().map(|(t, x)| (*t, f(x))).collect::<Vec<_>>();
    c.scale_to_frame = false;
    c.effects.retain(|e| e.effect != "reframe");
    let mi = effect(c, "motion");
    {
        let m = &mut c.effects[mi];
        set_param_v(m, "position", &colv(&|f| f.pos), 0.05);
        set_param_v(m, "anchor", &colv(&|f| f.anchor), 0.05);
        let uniform = frames.iter().all(|(_, f)| (f.scale[0] - f.scale[1]).abs() < 0.01);
        m.params.insert("uniform_scale".into(), Param::new(ParamValue::Bool(uniform)));
        set_param_f(m, "scale", &col(&|f| f.scale[1]), 0.01);
        if uniform {
            m.params.remove("scale_width");
        } else {
            set_param_f(m, "scale_width", &col(&|f| f.scale[0]), 0.01);
        }
        set_param_f(m, "rotation", &col(&|f| f.rot), 0.01);
    }
    let oi = effect(c, "opacity");
    set_param_f(&mut c.effects[oi], "opacity", &col(&|f| f.op), 0.1);
    let cropped = frames.iter().any(|(_, f)| f.crop.iter().any(|x| *x > 0.0)) || frames.iter().any(|(_, f)| f.mask.is_some());
    if cropped {
        let ci = effect(c, "crop");
        let cr = &mut c.effects[ci];
        for (k, id) in ["left", "top", "right", "bottom"].into_iter().enumerate() {
            set_param_f(cr, id, &col(&|f| f.crop[k]), 0.01);
        }
        cr.params.insert("zoom".into(), Param::new(ParamValue::Bool(false)));
        // a rounded box: one mask on the crop, keyed when the box changes in the source
        cr.masks.clear();
        if let Some((_, (b, r))) = frames.iter().find_map(|(t, f)| f.mask.map(|m| (t, m))) {
            let mut mask = Mask::new("Rounded box", rounded_rect(b, r));
            mask.feather = Param::new(ParamValue::Float(0.0));
            let paths: Vec<(Tick, MaskPath)> =
                frames.iter().map(|(t, f)| (*t, f.mask.map_or_else(|| rounded_rect(b, r), |(b, r)| rounded_rect(b, r)))).collect();
            if paths.windows(2).any(|w| w[0].1 != w[1].1) {
                let keys = keys_of(&paths, |_, _, _, _| false);
                mask.path.keyframes = keys.into_iter().map(|(t, v)| Keyframe::new(t, ParamValue::Path(v))).collect();
            }
            cr.masks.push(mask);
        }
    } else {
        c.effects.retain(|e| e.effect != "crop");
    }
    if frames.iter().any(|(_, f)| f.blur > 0.0) {
        let bi = effect(c, "gaussian_blur");
        set_param_f(&mut c.effects[bi], "blurriness", &col(&|f| f.blur), 0.05);
        c.effects[bi].params.insert("repeat_edge".into(), Param::new(ParamValue::Bool(true)));
    } else {
        c.effects.retain(|e| e.effect != "gaussian_blur");
    }
}

// ------------------------------------------------------------------ what plays in a slot

/// Where a clip's picture is centred when the slot crops it.
#[derive(Clone, Debug, PartialEq)]
enum Focus {
    /// `object-position` decides (CSS).
    Css,
    /// The biggest face in the picture (Apple Vision on Mac), followed over the clip.
    Face,
    /// A point of the picture (fractions).
    At(f64, f64),
}

/// One piece of a slot: a media item at a sequence time.
#[derive(Clone, Debug)]
struct Piece {
    item: ItemId,
    at: Tick,
    dur: Tick,
    src_in: Tick,
    focus: Focus,
    /// A clip of the cut, framed in place (not added).
    existing: Option<ClipId>,
}

fn focus_p(v: &Value, default: &Focus) -> Focus {
    match v {
        Value::String(s) if s == "face" => Focus::Face,
        Value::String(s) if s == "center" || s == "centre" => Focus::At(0.5, 0.5),
        Value::Array(a) if a.len() == 2 => {
            let at = |i: usize| a.get(i).and_then(Value::as_f64).unwrap_or(0.5).clamp(0.0, 1.0);
            Focus::At(at(0), at(1))
        }
        _ => default.clone(),
    }
}

/// A time: seconds (from the page start), `"quote:<words>"` / `"quote:<words>:end"` (where it is said in the sequence)
/// or `"end"` / `"end+3"` (from where the footage ends).
fn time_of(s: &Session, v: &Value, page_at: Tick) -> Result<Tick> {
    match v {
        Value::Number(n) => Ok(page_at + Tick::from_seconds_f64(n.as_f64().unwrap_or(0.0).max(0.0))),
        Value::String(t) if crate::page_follow::end_form(s, t).is_some() => crate::page_follow::end_form(s, t).unwrap_or(Ok(0.0)).map(Tick::from_seconds_f64),
        Value::String(t) => match crate::notes::resolve_quote(s, PLACE, t) {
            Some(r) => r,
            None => t
                .trim()
                .parse::<f64>()
                .map(|x| page_at + Tick::from_seconds_f64(x.max(0.0)))
                .map_err(|_| bad(PLACE, format!("`{t}`: a time is seconds or \"quote:<words>\""))),
        },
        _ => Err(bad(PLACE, "a time is seconds or \"quote:<words>\"")),
    }
}

/// A media item for `@name` or a path (relative to the page's folder), imported when the project does not have it.
fn media_of(s: &mut Session, name: &str, page_dir: &Path) -> Result<ItemId> {
    let bare = name.trim().trim_start_matches('@');
    let by_name = s.project.items.iter().filter(|(_, i)| matches!(i.kind, ItemKind::Media(_))).find(|(_, i)| {
        let path = i.as_media().and_then(|m| match &m.media {
            assembly_project::MediaRef::File { path } => Some(path.clone()),
            _ => None,
        });
        i.name == bare || path.as_deref().is_some_and(|p| p == bare || p.ends_with(&format!("/{bare}")))
    });
    if let Some((id, _)) = by_name {
        return Ok(*id);
    }
    let p = PathBuf::from(bare);
    let p = if p.is_absolute() { p } else { page_dir.join(p) };
    if !p.is_file() {
        return Err(bad(PLACE, format!("`{name}`: no media item of that name in the project and no file at {}", p.display())));
    }
    let r = s.execute("file.import", json!({"paths": [p.to_string_lossy()]}))?;
    r["items"].as_array().and_then(|a| a.first()).and_then(Value::as_u64).map(ItemId).ok_or_else(|| bad(PLACE, format!("{} did not import", p.display())))
}

/// A slot-map entry that shows the cut: the sequence it names ("" = the open one).
fn cut_of(v: &Value) -> Option<String> {
    match v {
        Value::String(t) if t == "cut" => Some(String::new()),
        Value::String(t) => t.strip_prefix("cut:").map(str::to_string),
        Value::Object(o) => o.get("cut").and_then(Value::as_str).map(|t| if t == "cut" { String::new() } else { t.to_string() }),
        _ => None,
    }
}

/// The pieces of one slot from its slot-map entry.
fn pieces(
    s: &mut Session,
    slot: &str,
    v: &Value,
    page_at: Tick,
    page_end: Tick,
    page_dir: &Path,
    focus: &Focus,
    page_tracks: &[TrackId],
) -> Result<Vec<Piece>> {
    let rate = s.sequence_rate();
    let mut out = Vec::new();
    if let Some(name) = cut_of(v) {
        let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
        let here = name.is_empty() || s.project.item(seq).is_some_and(|i| i.name == name);
        if !here {
            return Err(bad(
                PLACE,
                format!("slot \"{slot}\": \"cut:{name}\" names another sequence; run page.place on that sequence (or put its clips here first)"),
            ));
        }
        let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
        // the cut = the clips of the lowest video track with footage clips (page tracks excepted, unless the cut was moved there)
        let own = |t: &Track| page_tracks.contains(&t.id) && t.name.ends_with(&format!(" · {slot}"));
        let footage = |c: &TrackItem| {
            c.enabled
                && !s.project.podcast_graphics.contains_key(&c.item)
                && matches!(s.project.item(c.item).map(|i| &i.kind), Some(ItemKind::Media(m)) if m.info.video.is_some())
        };
        let track = q
            .video_tracks
            .iter()
            .find(|t| own(t) && t.items.iter().any(footage))
            .or_else(|| q.video_tracks.iter().find(|t| !page_tracks.contains(&t.id) && t.items.iter().any(footage)));
        let Some(track) = track else { return Err(bad(PLACE, format!("slot \"{slot}\": the sequence has no cut (no footage clips) to show"))) };
        let overrides: Vec<(Tick, Tick, Focus)> = match v.get("focus").and_then(Value::as_array) {
            Some(a) => a
                .iter()
                .filter_map(|r| {
                    let r = r.as_array()?;
                    let (from, to) = (r.first()?.as_f64()?, r.get(1)?.as_f64()?);
                    Some((page_at + Tick::from_seconds_f64(from), page_at + Tick::from_seconds_f64(to), Focus::At(r.get(2)?.as_f64()?, r.get(3)?.as_f64()?)))
                })
                .collect(),
            None => vec![],
        };
        for c in track.items.iter().filter(|c| footage(c) && c.end() > page_at && c.start < page_end) {
            let f = overrides.iter().find(|(a, b, _)| c.start < *b && *a < c.end()).map_or(focus.clone(), |o| o.2.clone());
            out.push(Piece { item: c.item, at: c.start, dur: c.duration, src_in: c.source_in, focus: f, existing: Some(c.id) });
        }
        return Ok(out);
    }
    let list: Vec<Value> = match v {
        Value::String(_) | Value::Number(_) => vec![json!({"media": v, "at": 0, "for": (page_end - page_at).seconds()})],
        Value::Object(o) if o.contains_key("media") => vec![v.clone()],
        Value::Array(a) => a.clone(),
        _ => return Err(bad(PLACE, format!("slot \"{slot}\": \"cut\", \"@media\" or a list of {{media, at, for}}"))),
    };
    for (i, e) in list.iter().enumerate() {
        // `@name` / a path, or the item id the CLI's `run` already resolved `@name` to
        let (media, item) = match &e["media"] {
            Value::Number(n) => {
                let id = n
                    .as_u64()
                    .map(ItemId)
                    .filter(|id| s.project.item(*id).is_some())
                    .ok_or_else(|| bad(PLACE, format!("slot \"{slot}\"[{i}]: no media item {n}")))?;
                (s.project.item(id).map(|x| x.name.clone()).unwrap_or_default(), id)
            }
            Value::String(m) => (m.clone(), media_of(s, m, page_dir)?),
            _ => return Err(bad(PLACE, format!("slot \"{slot}\"[{i}]: needs media (\"@name\" or a path)"))),
        };
        let at = time_of(s, e.get("at").unwrap_or(&json!(0)), page_at)?;
        let end = match (e.get("for").and_then(Value::as_f64), e.get("to")) {
            (Some(d), _) => at + Tick::from_seconds_f64(d.max(0.0)),
            (None, Some(t)) => time_of(s, t, page_at)?,
            // until the next piece starts, else the page's end
            (None, None) => match list.get(i + 1).and_then(|n| n.get("at")) {
                Some(n) => time_of(s, n, page_at)?,
                None => page_end,
            },
        };
        let (at, end) = (rate.snap_nearest(at.max(page_at)), rate.snap_nearest(end.min(page_end)));
        if end <= at {
            return Err(bad(PLACE, format!("slot \"{slot}\"[{i}] ({media}): it ends before it starts, or outside the page")));
        }
        let src_in = Tick::from_seconds_f64(e.get("from").and_then(Value::as_f64).unwrap_or(0.0).max(0.0));
        out.push(Piece { item, at, dur: end - at, src_in, focus: focus_p(e.get("focus").unwrap_or(&Value::Null), focus), existing: None });
    }
    Ok(out)
}

/// The face to centre on in `item` over `[src_in, src_in + dur)` (source fractions), sampled about twice a second; a
/// new spot only when the face moves clearly (a shot change), so the framing holds still otherwise.
fn face_track(s: &Session, item: ItemId, src_in: Tick, dur: Tick, src: (f64, f64)) -> Vec<(Tick, (f64, f64))> {
    if !assembly_media::faces::has_face_finder() {
        return vec![];
    }
    let Some(media) = s.media.source_for(&s.project, item, &*s.services) else { return vec![] };
    let n = ((dur.seconds() * 2.0).ceil() as usize).clamp(1, 240);
    let scale = (640.0 / src.0.max(1.0)).min(1.0) as f32;
    let mut out: Vec<(Tick, (f64, f64))> = Vec::new();
    for i in 0..n {
        let t = src_in + Tick::from_seconds_f64(dur.seconds() * (i as f64 + 0.5) / n as f64);
        let Ok(f) = media.video_frame(assembly_media::FrameRequest { time: t, scale }) else { continue };
        if f.width == 0 || f.height == 0 {
            continue;
        }
        let faces = assembly_media::faces::find_faces(&f.to_rgba8(), f.width, f.height).unwrap_or_default();
        // the biggest face; near the last pick when sizes are close (the same person through the shot)
        let last = out.last().map(|x| x.1);
        let big = faces.iter().map(|b| b[3]).fold(0.0f32, f32::max);
        let pick = faces
            .iter()
            .filter(|b| b[3] >= big * 0.8)
            .min_by(|a, b| {
                let d = |x: &[f32; 4]| last.map_or(0.0, |l: (f64, f64)| ((x[0] + x[2] / 2.0) as f64 - l.0).abs());
                d(a).total_cmp(&d(b))
            })
            .map(|b| (f64::from(b[0] + b[2] / 2.0), f64::from(b[1] + b[3] / 2.0)));
        let Some(p) = pick else { continue };
        match last {
            Some(l) if (p.0 - l.0).abs() < 0.06 && (p.1 - l.1).abs() < 0.06 => {}
            _ => out.push((t, p)),
        }
    }
    out
}

// ------------------------------------------------------------------ captions from the page's CSS

fn parse_css_color(c: &str) -> Option<[u8; 4]> {
    let c = c.trim();
    if let Some(h) = c.strip_prefix('#') {
        let v = u32::from_str_radix(h, 16).ok()?;
        return match h.len() {
            6 => Some([(v >> 16) as u8, (v >> 8) as u8, v as u8, 255]),
            8 => Some([(v >> 24) as u8, (v >> 16) as u8, (v >> 8) as u8, v as u8]),
            _ => None,
        };
    }
    let inner = c.strip_prefix("rgba(").or_else(|| c.strip_prefix("rgb("))?.trim_end_matches(')');
    let n: Vec<f64> = inner.split([',', ' ', '/']).filter(|x| !x.is_empty()).filter_map(|x| x.trim().trim_end_matches('%').parse().ok()).collect();
    if n.len() < 3 {
        return None;
    }
    Some([
        n[0].clamp(0.0, 255.0) as u8,
        n[1].clamp(0.0, 255.0) as u8,
        n[2].clamp(0.0, 255.0) as u8,
        (n.get(3).copied().unwrap_or(1.0).clamp(0.0, 1.0) * 255.0).round() as u8,
    ])
}

fn luminance(c: [u8; 4]) -> f64 {
    let ch = |v: u8| {
        let x = f64::from(v) / 255.0;
        if x <= 0.039_28 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * ch(c[0]) + 0.7152 * ch(c[1]) + 0.0722 * ch(c[2])
}

fn contrast(a: [u8; 4], b: [u8; 4]) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// CIE L*a*b* of an sRGB colour (D65).
fn lab(c: [u8; 4]) -> [f64; 3] {
    let lin = |v: u8| {
        let x = f64::from(v) / 255.0;
        if x <= 0.040_45 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
    };
    let (r, g, b) = (lin(c[0]), lin(c[1]), lin(c[2]));
    let x = (0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.950_47;
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let z = (0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.088_83;
    let f = |t: f64| if t > 0.008_856 { t.cbrt() } else { 7.787 * t + 16.0 / 116.0 };
    [116.0 * f(y) - 16.0, 500.0 * (f(x) - f(y)), 200.0 * (f(y) - f(z))]
}

/// How far apart two colours look (CIE76 delta E: about 2 = just noticeable, 25+ = clearly another colour).
fn delta_e(a: [u8; 4], b: [u8; 4]) -> f64 {
    let (p, q) = (lab(a), lab(b));
    ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt()
}

/// A colour shows against another: enough lightness contrast, or clearly another colour.
fn shows(a: [u8; 4], b: [u8; 4], want: f64) -> bool {
    contrast(a, b) >= want || delta_e(a, b) >= 25.0
}

fn hex(c: [u8; 4]) -> String {
    format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

/// `c` made lighter or darker (keeping its hue) until it reaches `want` contrast against every colour in `against`;
/// the smaller change wins. None when no lightness gets there.
fn shift_to_show(c: [u8; 4], against: &[[u8; 4]], want: f64) -> Option<[u8; 4]> {
    let ok = |x: [u8; 4]| against.iter().all(|a| shows(x, *a, want));
    for step in 1..=40 {
        let k = f64::from(step) * 0.025;
        let darker = c.map(|v| (f64::from(v) * (1.0 - k)).round() as u8);
        let lighter = c.map(|v| (f64::from(v) + (255.0 - f64::from(v)) * k).round() as u8);
        for x in [darker, lighter] {
            let x = [x[0], x[1], x[2], c[3]];
            if ok(x) {
                return Some(x);
            }
        }
    }
    None
}

/// The first family of a CSS `font-family` list (generic families: the engine's default).
fn first_family(list: &str) -> String {
    let f = list.split(',').next().unwrap_or("").trim().trim_matches(['"', '\'']).to_string();
    match f.as_str() {
        "" | "sans-serif" | "serif" | "monospace" | "system-ui" | "ui-sans-serif" | "cursive" | "fantasy" => assembly_text::fonts::DEFAULT_FAMILY.to_string(),
        "-apple-system" | "BlinkMacSystemFont" if !assembly_text::fonts::apple_system_fonts().is_empty() => "SF Pro".into(),
        "ui-rounded" if !assembly_text::fonts::apple_system_fonts().is_empty() => "SF Pro Rounded".into(),
        _ => f,
    }
}

fn css_px(v: &str) -> f64 {
    v.trim().trim_end_matches("px").trim().parse().unwrap_or(0.0)
}

/// The caption look the page's CSS gives the region (`word`: a word; `active`: the spoken word) at frame height `h`,
/// with the physics notes of what had to change for the highlight to show.
fn caption_style(rec: &Value, w: u32, h: u32, notes: &mut Vec<String>) -> CaptionStyle {
    let k = 1080.0 / f64::from(h.max(1));
    let word = &rec["word"];
    let mut st = CaptionStyle { preset: String::new(), ..CaptionStyle::default() };
    st.font = first_family(word["family"].as_str().unwrap_or(""));
    let size = word["size"].as_f64().unwrap_or(40.0).max(1.0);
    st.size = (size * k) as f32;
    let color_of = |v: &Value| -> Option<[u8; 4]> {
        let fill = v["fill"].as_str().and_then(parse_css_color);
        fill.filter(|c| c[3] > 0).or_else(|| v["color"].as_str().and_then(parse_css_color))
    };
    let base = color_of(word).unwrap_or([255, 255, 255, 255]);
    st.color = base;
    st.weight = word["weight"].as_str().and_then(|w| w.parse::<u16>().ok()).unwrap_or(400).clamp(1, 1000);
    st.italic = word["style"].as_str().is_some_and(|s| s == "italic" || s == "oblique");
    st.uppercase = word["transform"].as_str() == Some("uppercase");
    let ls = css_px(word["ls"].as_str().unwrap_or("0"));
    st.letter_spacing = if ls != 0.0 { (ls / size) as f32 } else { 0.0 };
    if let Some(stroke) = word["stroke"].as_object()
        && let Some(sw) = stroke.get("w").and_then(Value::as_f64).filter(|x| *x > 0.0)
    {
        // -webkit-text-stroke is centred on the outline: half of it shows outside the letters
        st.outline = (sw / 2.0 * k) as f32;
        st.outline_color = stroke.get("c").and_then(Value::as_str).and_then(parse_css_color).unwrap_or([0, 0, 0, 255]);
    }
    if let Some(sh) = word["shadow"].as_str().filter(|s| *s != "none" && !s.is_empty()) {
        // the first shadow: colour then x y blur (computed order)
        let first = sh.split("),").next().unwrap_or(sh);
        let color = first.find(')').map(|i| &first[..=i]).and_then(parse_css_color);
        let nums: Vec<f64> = first.rsplit(')').next().unwrap_or("").split_whitespace().map(css_px).collect();
        if let (Some(c), [x, y, rest @ ..]) = (color, nums.as_slice()) {
            st.shadow_color = c;
            st.shadow_offset = Some([(*x * k) as f32, (*y * k) as f32]);
            st.shadow_blur = rest.first().map_or(0.0, |b| (*b * k) as f32);
        }
    }
    st.align = match rec["word"]["align"].as_str() {
        Some("left" | "start") => assembly_project::CaptionAlign::Left,
        Some("right" | "end") => assembly_project::CaptionAlign::Right,
        _ => assembly_project::CaptionAlign::Center,
    };
    st.background = false;
    let words = rec["words"].as_str().and_then(|n| n.parse::<u32>().ok());
    let lines = rec["lines"].as_str().and_then(|n| n.parse::<u32>().ok());
    st.group = assembly_project::CaptionGrouping { max_words: words, lines, max_chars: None };
    // the region: centre height and the sides kept clear
    let (x0, y0, x1, y1) = region_box(rec);
    st.y = Some((((y0 + y1) / 2.0) / f64::from(h.max(1))) as f32);
    st.reserve = assembly_project::CaptionReserve {
        left_px: (x0.max(0.0) * k) as f32,
        right_px: ((f64::from(w) - x1).max(0.0) * k) as f32,
        top_px: 0.0,
        bottom_px: 0.0,
    };
    st.margin = 0.0;
    // the spoken word
    let behind = rec["behind"].as_str().and_then(parse_css_color).filter(|c| c[3] > 200);
    if let Some(a) = rec["active"].as_object().map(|o| Value::Object(o.clone())) {
        let ac = color_of(&a);
        let aw = a["weight"].as_str().and_then(|w| w.parse::<u16>().ok());
        let asize = a["size"].as_f64();
        let abg = a["bg"].as_str().and_then(parse_css_color).filter(|c| c[3] > 0);
        let mut style = assembly_project::CaptionWordStyle::default();
        if let Some(c) = ac.filter(|c| *c != base) {
            // physics: the spoken word must show against the other words and against what is behind it (unless a box sits behind it)
            let mut against = vec![(base, 1.3, "the other words")];
            if let (Some(b), None) = (behind, abg) {
                against.push((b, 1.5, "what is behind it"));
            }
            let fails: Vec<String> = against
                .iter()
                .filter(|(x, want, _)| !shows(c, *x, *want))
                .map(|(x, _, what)| format!("{what} ({}, {:.1}:1)", hex(*x), contrast(c, *x)))
                .collect();
            let fixed = if fails.is_empty() {
                c
            } else {
                let cols: Vec<[u8; 4]> = against.iter().map(|x| x.0).collect();
                match shift_to_show(c, &cols, 1.5) {
                    Some(n) => {
                        notes.push(format!(
                            "the spoken-word colour {} would not show against {}: drew it {} (same hue); set `.active` in the page for another colour",
                            hex(c),
                            fails.join(" and "),
                            hex(n)
                        ));
                        n
                    }
                    None => c,
                }
            };
            style.color = Some(fixed);
            st.highlight = Some(fixed);
        }
        if let Some(w) = aw.filter(|w| *w != st.weight) {
            style.weight = Some(w);
        }
        if let Some(sz) = asize.filter(|s| (*s - size).abs() > 0.5) {
            style.scale = Some((sz / size) as f32);
        }
        if let Some(b) = abg {
            style.bg = Some(assembly_project::CaptionWordBox { color: b, pad: None, radius: 0.0 });
        }
        st.active = style;
    }
    st
}

/// A region record's box in frame pixels `[x0, y0, x1, y1]` (its local box mapped by `m`).
/// The page's text on screen over capture frames `frames` that meets the caption region `region` (frame pixels
/// `[x0, y0, x1, y1]`): one box per text line (its extent over those frames, frame pixels) with its words. Text
/// fainter than 30% opacity is not counted. Every 4th frame is read (text that shows for less is not in the way).
fn page_text_under(cap: &Value, region: [f64; 4], frames: std::ops::Range<usize>) -> Vec<([f64; 4], String)> {
    let mut out: BTreeMap<String, ([f64; 4], String)> = BTreeMap::new();
    let all = cap["frames"].as_array().map(Vec::as_slice).unwrap_or_default();
    for f in all.get(frames.start.min(all.len())..frames.end.min(all.len())).unwrap_or_default().iter().step_by(4) {
        for it in f["items"].as_array().into_iter().flatten().filter(|it| it["k"] == "text" && it["op"].as_f64().unwrap_or(1.0) >= 0.3) {
            let m: Vec<f64> = it["m"].as_array().map(|a| a.iter().map(|x| x.as_f64().unwrap_or(0.0)).collect()).unwrap_or_default();
            let g = |i: usize| m.get(i).copied().unwrap_or(if i == 0 || i == 3 { 1.0 } else { 0.0 });
            let num = |k: &str| it[k].as_f64().unwrap_or(0.0);
            let size = it["font"]["size"].as_f64().unwrap_or(num("lh"));
            // `y` is the baseline: the line's ink from a cap height above it to its descenders
            let (x, y, tw) = (num("x"), num("y"), num("tw"));
            let pts = [(x, y - size), (x + tw, y - size), (x, y + 0.3 * size), (x + tw, y + 0.3 * size)]
                .map(|(px, py)| (g(0) * px + g(2) * py + g(4), g(1) * px + g(3) * py + g(5)));
            let b = [
                pts.iter().map(|p| p.0).fold(f64::INFINITY, f64::min),
                pts.iter().map(|p| p.1).fold(f64::INFINITY, f64::min),
                pts.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max),
                pts.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max),
            ];
            if b[2] <= region[0] || b[0] >= region[2] || b[3] <= region[1] || b[1] >= region[3] || tw <= 0.0 {
                continue;
            }
            let key = it["key"].as_str().unwrap_or_default().to_string();
            let e = out.entry(key).or_insert((b, it["text"].as_str().unwrap_or_default().to_string()));
            e.0 = [e.0[0].min(b[0]), e.0[1].min(b[1]), e.0[2].max(b[2]), e.0[3].max(b[3])];
        }
    }
    out.into_values().take(4).collect()
}

fn region_box(rec: &Value) -> (f64, f64, f64, f64) {
    let m: Vec<f64> = rec["m"].as_array().map(|a| a.iter().map(|x| x.as_f64().unwrap_or(0.0)).collect()).unwrap_or_else(|| vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    let (w, h) = (rec["w"].as_f64().unwrap_or(0.0), rec["h"].as_f64().unwrap_or(0.0));
    let g = |i: usize| m.get(i).copied().unwrap_or(0.0);
    let pts = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)].map(|(x, y)| (g(0) * x + g(2) * y + g(4), g(1) * x + g(3) * y + g(5)));
    let xs = pts.map(|p| p.0);
    let ys = pts.map(|p| p.1);
    (
        xs.iter().copied().fold(f64::INFINITY, f64::min),
        ys.iter().copied().fold(f64::INFINITY, f64::min),
        xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        ys.iter().copied().fold(f64::NEG_INFINITY, f64::max),
    )
}

// ------------------------------------------------------------------ the earlier run

struct Earlier {
    /// Clips to take off (made by the page, unchanged since).
    remove: Vec<ClipId>,
    /// Clips changed by hand since: kept, disabled (added clips) or left as they are (the cut's own clips).
    kept: Vec<(ClipId, String)>,
    /// The cut's own clips the page framed (unchanged since): framed again.
    reframe: Vec<ClipId>,
    /// Their framing was changed by hand: left alone.
    hands_off: Vec<ClipId>,
    /// The caption look was changed by hand since: kept.
    captions_kept: bool,
}

fn clip_hash(c: &TrackItem, kind: &str) -> String {
    match kind {
        "cut" => short_hash(&c.effects),
        _ => short_hash(&(&c.effects, c.source_in, c.duration, c.item, c.enabled)),
    }
}

/// After another tool changed a page clip on purpose (`edges.guard` holding it full-frame), its recorded hash
/// follows, so running the page again frames it again instead of keeping it as changed by hand.
pub(crate) fn rehash(project: &mut Project, seq: ItemId, clip: ClipId) {
    let mut map = clip_map(project, seq);
    let Some(entry) = map.get_mut(&clip.0.to_string()) else { return };
    let kind = entry["kind"].as_str().unwrap_or_default().to_string();
    if kind == "graphic" {
        return;
    }
    let Some(hash) = project.sequence(seq).and_then(|q| q.find_item(clip)).map(|(_, c)| clip_hash(c, &kind)) else { return };
    entry["hash"] = json!(hash);
    if let Some(it) = project.item_mut(seq) {
        it.metadata.insert(META_CLIPS.into(), Value::Object(map).to_string());
    }
}

fn graphic_hash(project: &Project, item: ItemId) -> String {
    project.podcast_graphics.get(&item).map(|g| short_hash(&(&g.comp, &g.project))).unwrap_or_default()
}

fn earlier(s: &Session, seq: ItemId, page: &str) -> Earlier {
    let map = clip_map(&s.project, seq);
    let mut e = Earlier { remove: vec![], kept: vec![], reframe: vec![], hands_off: vec![], captions_kept: false };
    let Some(q) = s.project.sequence(seq) else { return e };
    for (k, v) in map.iter().filter(|(_, v)| v["page"] == page) {
        let kind = v["kind"].as_str().unwrap_or_default();
        let hash = v["hash"].as_str().unwrap_or_default();
        if let Some(t) = k.strip_prefix("captions:") {
            let track = q.caption_tracks.iter().find(|c| c.id.0.to_string() == t);
            e.captions_kept = track.is_some_and(|c| short_hash(&c.style) != hash);
            continue;
        }
        let Some(id) = k.parse::<u64>().ok().map(ClipId) else { continue };
        let Some((_, c)) = q.find_item(id) else { continue };
        let now = if kind == "graphic" { graphic_hash(&s.project, c.item) } else { clip_hash(c, kind) };
        match (kind, now == hash) {
            ("cut", true) => e.reframe.push(id),
            ("cut", false) => {
                e.hands_off.push(id);
                e.kept.push((id, format!("clip {} (\"{}\"): its framing was changed by hand, left as it is", id.0, c.name)));
            }
            (_, true) => e.remove.push(id),
            (_, false) => e
                .kept
                .push((id, format!("{} {} (\"{}\") was changed by hand: kept, disabled", if kind == "graphic" { "graphic" } else { "clip" }, id.0, c.name))),
        }
    }
    // the page's own graphic layers under a new clip id (an edit that re-made the clips, e.g. a ripple): found by the
    // page their item names, so a re-run replaces them instead of colliding with them
    for c in q.all_tracks().flat_map(|t| t.items.iter()) {
        let ours = s.project.item(c.item).is_some_and(|i| i.metadata.get("assembly.pageLayout").is_some_and(|p| p == page));
        if ours && !map.contains_key(&c.id.0.to_string()) && !e.remove.contains(&c.id) {
            e.remove.push(c.id);
        }
    }
    e
}

// ------------------------------------------------------------------ the cut under a page

/// A page that reads `window.assembly.slots` (what plays under its slots): its layout is keyed to the source or the
/// speaker, so the engine gives it the table and lays it again whenever the cut under it changes.
fn reads_slots(page: &Path) -> bool {
    std::fs::read_to_string(page).is_ok_and(|t| t.contains("assembly.slots"))
}

/// The clips of the cut under each `"cut"` slot of page `id` from `page_at` to `page_end` (read only).
fn cut_under(s: &mut Session, id: &str, slots_v: &Map<String, Value>, page_at: Tick, page_end: Tick) -> BTreeMap<String, Vec<TrackItem>> {
    let mine = format!("{id} · ");
    let tracks: Vec<TrackId> =
        s.active_sequence().map_or_else(Vec::new, |q| q.video_tracks.iter().filter(|t| t.name.starts_with(&mine)).map(|t| t.id).collect());
    let mut out = BTreeMap::new();
    for (slot, v) in slots_v.iter().filter(|(_, v)| cut_of(v).is_some()) {
        let Ok(list) = pieces(s, slot, v, page_at, page_end, Path::new("."), &Focus::Css, &tracks) else { continue };
        let Some(q) = s.active_sequence() else { break };
        out.insert(slot.clone(), list.iter().filter_map(|p| q.find_item(p.existing?).map(|(_, c)| c.clone())).collect());
    }
    out
}

/// What plays under each slot over the page (assembly-html `--slots`): `[from, to, src, rate, media, speaker]` rows in
/// page seconds, a new row at every clip and every speaker turn the transcript knows (no speakers: null).
fn slot_table(s: &Session, cut: &BTreeMap<String, Vec<TrackItem>>, page_at: Tick, page_end: Tick) -> Value {
    let words = crate::transcript::sequence_words(s);
    let speaker_at = |t: Tick| {
        let last = words.iter().filter(|w| w.speaker.is_some() && w.start <= t).max_by_key(|w| w.start);
        last.or_else(|| words.iter().filter(|w| w.speaker.is_some()).min_by_key(|w| w.start)).and_then(|w| w.speaker.clone())
    };
    let mut out = Map::new();
    for (slot, clips) in cut {
        let mut rows = Vec::new();
        for c in clips {
            let (a, b) = (c.start.max(page_at), c.end().min(page_end));
            let mut turns = vec![(a, speaker_at(a))];
            for w in words.iter().filter(|w| w.start > a && w.start < b && w.speaker.is_some()) {
                if turns.last().is_some_and(|l| l.1 != w.speaker) {
                    turns.push((w.start, w.speaker.clone()));
                }
            }
            let media = s.project.item(c.item).map(|i| i.name.clone()).unwrap_or_default();
            let rate = if c.frame_hold.is_some() {
                0.0
            } else if c.reverse {
                -c.speed.abs()
            } else {
                c.speed.abs()
            };
            for (i, (t0, who)) in turns.iter().enumerate() {
                let t1 = turns.get(i + 1).map_or(b, |n| n.0);
                if t1 > *t0 {
                    rows.push(json!([r3((*t0 - page_at).seconds()), r3((t1 - page_at).seconds()), r3(c.source_time_at(*t0).seconds()), rate, media, who]));
                }
            }
        }
        out.insert(slot.clone(), Value::Array(rows));
    }
    Value::Object(out)
}

/// The cut under a page as one value (which clips, where, from where in the source) and where it ends.
fn cut_sig(cut: &BTreeMap<String, Vec<TrackItem>>) -> (String, f64) {
    let rows: Vec<_> = cut.values().flatten().map(|c| (c.item.0, c.start.0, c.duration.0, c.source_in.0, c.speed.to_string(), c.reverse)).collect();
    let end = cut.values().flatten().map(|c| c.end()).max().unwrap_or(Tick(0));
    (short_hash(&rows), end.seconds())
}

/// After a change (`edges.guard` runs it after every build): each layout page on the open sequence that reads
/// `window.assembly.slots` and whose cut changed since it was placed is placed again with its own slot map, so its
/// layout follows the new cut; a page that ran to the end of the cut still does. One line names them.
pub(crate) fn follow_cut(s: &mut Session) -> Option<String> {
    let seq = s.state.active_sequence?;
    let placed: Vec<(String, Value)> = s
        .project
        .item(seq)?
        .metadata
        .iter()
        .filter_map(|(k, v)| Some((k.strip_prefix(META_PAGE)?.to_string(), serde_json::from_str::<Value>(v).ok()?)))
        .filter(|(_, m)| m["cut"].is_string())
        .collect();
    let mut said = Vec::new();
    for (id, m) in placed {
        let page = m["page"].as_str().unwrap_or_default().to_string();
        if !reads_slots(Path::new(&page)) {
            continue;
        }
        let slots_v = m["slots"].as_object().cloned().unwrap_or_default();
        let at = m["at"].as_f64().unwrap_or(0.0);
        let page_at = Tick::from_seconds_f64(at);
        let Some(end) = s.active_sequence().map(|q| q.duration()) else { continue };
        let (sig, cut_end) = cut_sig(&cut_under(s, &id, &slots_v, page_at, end));
        if m["cut"].as_str() == Some(sig.as_str()) {
            continue;
        }
        let mut seconds = m["seconds"].as_f64().unwrap_or(0.0);
        if let (Some(was), Some(last)) = (m["cutEnd"].as_f64(), m["lastStart"].as_f64())
            && at + seconds > last
        {
            seconds = (seconds + cut_end - was).max(0.1);
        }
        let r = place(s, &json!({"page": page, "slots": slots_v, "at": at, "seconds": seconds, "name": id, "times": m["times"]}));
        said.push(match r {
            Ok(_) => format!("layout `{id}` re-laid for the new cut"),
            Err(e) => format!("layout `{id}` did not follow the cut ({e}): run its `page` line again"),
        });
    }
    (!said.is_empty()).then(|| said.join("; "))
}

// ------------------------------------------------------------------ page.place

fn place(s: &mut Session, p: &Value) -> Result<Value> {
    // a page that is refused (or fails) after it was recorded leaves no capture folder behind
    let mut recorded = None;
    let r = place_recorded(s, p, &mut recorded);
    if r.is_err()
        && let Some(d) = recorded
    {
        let _ = std::fs::remove_dir_all(d);
    }
    r
}

fn place_recorded(s: &mut Session, p: &Value, recorded: &mut Option<PathBuf>) -> Result<Value> {
    let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let page = str_p(p, "page").ok_or_else(|| bad(PLACE, "page is required: the layout page (.html) at the sequence's frame size"))?;
    let project_path = s.path.clone().ok_or_else(|| bad(PLACE, "save the project first: the page's capture is kept in the project's folder"))?;
    let page_path = {
        let pp = PathBuf::from(page);
        if pp.is_absolute() { pp } else { Path::new(&project_path).parent().unwrap_or(Path::new(".")).join(pp) }
    };
    let page_path = if page_path.is_file() { page_path } else { PathBuf::from(page) };
    if !page_path.is_file() {
        return Err(bad(PLACE, format!("no page at {page}")));
    }
    let page_dir = page_path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let id = str_p(p, "name")
        .map(str::to_string)
        .unwrap_or_else(|| page_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "page".into()));
    let slots_v = p.get("slots").and_then(Value::as_object).cloned().unwrap_or_default();
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let (w, h, rate) = (q.settings.width, q.settings.height, q.settings.frame_rate);
    let page_at = rate.snap_nearest(Tick::from_seconds_f64(f64_p(p, "at").unwrap_or(0.0).max(0.0)));
    let seconds = match f64_p(p, "seconds").filter(|x| x.is_finite() && *x > 0.0) {
        Some(x) => x,
        None => {
            let end = q.duration();
            if end <= page_at {
                return Err(bad(PLACE, "seconds is required: the sequence has nothing after `at` to size the page by"));
            }
            (end - page_at).seconds()
        }
    };
    if seconds > 3600.0 {
        return Err(bad(PLACE, "a page plays at most an hour"));
    }
    let page_end = page_at + rate.snap_nearest(Tick::from_seconds_f64(seconds));

    // 1. record the page (slots are empty boxes; the page's own drawing becomes the replay spec)
    let dir = crate::graphic_code::new_capture_dir(Path::new(&project_path), &format!("page {id}"));
    *recorded = Some(dir.clone());
    let fps = rate.as_f64();
    let mut opts: Vec<String> =
        ["--seconds", &format!("{seconds}"), "--size", &format!("{w}x{h}"), "--fps", &format!("{}", (fps * 1000.0).round() / 1000.0), "--name", &id]
            .iter()
            .map(|x| x.to_string())
            .collect();
    if let Some(t) = p.get("times").filter(|t| t.is_object()) {
        opts.extend(["--page-times".to_string(), t.to_string()]);
    }
    let follows = reads_slots(&page_path);
    if follows {
        let cut = cut_under(s, &id, &slots_v, page_at, page_end);
        opts.extend(["--slots".to_string(), slot_table(s, &cut, page_at, page_end).to_string()]);
    }
    #[cfg(not(target_arch = "wasm32"))]
    crate::graphic_code::capture_layout_page(&page_path.to_string_lossy(), &dir, &opts)
        .map_err(|e| bad(PLACE, format!("the page could not be recorded by the built-in renderer: {e}")))?;
    #[cfg(target_arch = "wasm32")]
    return Err(bad(PLACE, "layout pages need the native engine"));
    let read = |f: &str| -> Result<Value> {
        let t = std::fs::read_to_string(dir.join(f)).map_err(|e| bad(PLACE, format!("{}: {e}", dir.join(f).display())))?;
        serde_json::from_str(&t).map_err(|e| bad(PLACE, format!("{f}: {e}")))
    };
    let cap = read("capture.json")?;
    let spec = read("spec.json")?;
    let stats = read("replay-stats.json").unwrap_or(Value::Null);
    let slots = read_slots(&cap).map_err(|e| bad(PLACE, e))?;
    for k in slots_v.keys() {
        if !slots.frames.contains_key(k) {
            return Err(bad(PLACE, format!("slot \"{k}\" is not on the page (slots there: {})", slots.frames.keys().cloned().collect::<Vec<_>>().join(", "))));
        }
    }
    let unfilled: Vec<&String> = slots.frames.keys().filter(|k| !slots_v.contains_key(*k)).collect();

    // 2. the page's graphics split into bands by stacking order around the slots
    let mut slot_order: Vec<(String, f64)> = slots.z.iter().map(|(k, z)| (k.clone(), *z)).collect();
    slot_order.sort_by(|a, b| a.1.total_cmp(&b.1));
    let bands = band_specs(&spec, &cap, &stats, &slot_order);

    let undo0 = s.history.undo.len();
    // 3. what an earlier run of this page made
    let before = earlier(s, seq, &id);
    {
        let (remove, kept): (Vec<ClipId>, Vec<ClipId>) =
            (before.remove.clone(), before.kept.iter().map(|k| k.0).filter(|c| !before.hands_off.contains(c)).collect());
        s.edit("Remove earlier page", |pr, _| {
            let needs = pr.sequence(seq).map_or(0, |q| q.video_tracks.iter().filter(|t| t.items.iter().any(|c| kept.contains(&c.id))).count());
            let mut ids: Vec<u64> = (0..needs).map(|_| pr.alloc_id()).collect();
            let q = pr.sequence_mut(seq).ok_or(EngineError::NoSequence)?;
            let mut items = Vec::new();
            for c in q.all_tracks_mut().flat_map(|t| t.items.iter_mut()) {
                if kept.contains(&c.id) {
                    c.enabled = false;
                }
                if remove.contains(&c.id) {
                    items.push(c.item);
                }
            }
            assembly_edit::delete_items(q, &remove);
            // what was changed by hand moves to a track of its own just below (`<track> · kept`), so the new
            // placement never overwrites it
            for ti in (0..q.video_tracks.len()).rev() {
                let Some(t) = q.video_tracks.get_mut(ti) else { continue };
                if !t.items.iter().any(|c| kept.contains(&c.id)) || t.name.ends_with(" · kept") {
                    continue;
                }
                let moved: Vec<TrackItem> = t.items.iter().filter(|c| kept.contains(&c.id)).cloned().collect();
                t.items.retain(|c| !kept.contains(&c.id));
                let name = format!("{} · kept", t.name);
                let Some(id) = ids.pop() else { continue };
                let mut k = Track::new(TrackId(id), TrackKind::Video, name);
                k.items = moved;
                q.video_tracks.insert(ti, k);
            }
            let used: std::collections::HashSet<ItemId> =
                pr.sequences().filter_map(|i| i.as_sequence()).flat_map(|q| q.all_tracks()).flat_map(|t| &t.items).map(|c| c.item).collect();
            items.retain(|i| !used.contains(i) && pr.podcast_graphics.contains_key(i));
            crate::commands::clear_items(pr, &items);
            Ok(())
        })?;
    }

    // 4. tracks, bottom to top: under, slot, between, slot, ..., over (made once, found by name on a re-run)
    let mut layers: Vec<(String, Option<usize>)> = vec![(format!("{id} · under"), Some(0))];
    for (i, (name, _)) in slot_order.iter().enumerate() {
        layers.push((format!("{id} · {name}"), None));
        layers.push((if i + 1 == slot_order.len() { format!("{id} · over") } else { format!("{id} · between {}", i + 1) }, Some(i + 1)));
    }
    let track_ids: Vec<TrackId> = s.edit_sequence("Page tracks", |q, ctx, _| {
        let mut ids = Vec::new();
        for (name, _) in &layers {
            match q.video_tracks.iter().find(|t| &t.name == name) {
                Some(t) => ids.push(t.id),
                None => {
                    let t = Track::new(TrackId(ctx.alloc()), TrackKind::Video, name.clone());
                    ids.push(t.id);
                    q.video_tracks.push(t);
                }
            }
        }
        Ok(ids)
    })?;
    let track_index = |s: &Session, t: TrackId| s.active_sequence().and_then(|q| q.video_tracks.iter().position(|x| x.id == t));

    let mut made: Map<String, Value> = clip_map(&s.project, seq).into_iter().filter(|(_, v)| v["page"] != id.as_str()).collect();
    let mut report: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();

    // 5. graphics
    let mut graphics = Vec::new();
    let mut layer_items = Vec::new();
    for (k, (name, band)) in layers.iter().enumerate() {
        let Some(b) = band else { continue };
        let Some(bspec) = bands.get(*b).and_then(|x| x.as_ref()) else { continue };
        let (graphic, _) =
            crate::podcast_composition::comp_spec::new_graphic(s, bspec).map_err(|e| bad(PLACE, format!("the page's graphics ({name}): {e}")))?;
        let ti = track_ids.get(k).and_then(|t| track_index(s, *t)).map(|i| i as u64);
        let r = crate::podcast_composition::place_on(s, graphic, name, page_at, ti)?;
        let (Some(item), Some(clip)) = (r["item"].as_u64(), r["clip"].as_u64()) else { continue };
        s.execute(
            "metadata.set",
            json!({"item": item, "fields": {"capture.dir": dir.to_string_lossy(), "capture.source": page_path.to_string_lossy(), "assembly.pageLayout": id}}),
        )?;
        made.insert(clip.to_string(), json!({"page": id, "kind": "graphic", "hash": graphic_hash(&s.project, ItemId(item))}));
        layer_items.push(ItemId(item));
        graphics.push(
            json!({"track": name, "clip": clip, "layers": bspec["comps"][bspec["root"].as_str().unwrap_or("")]["layers"].as_array().map_or(0, Vec::len)}),
        );
    }

    // 6. slots
    let page_tracks: Vec<TrackId> = track_ids.clone();
    // (hashed once every slot is placed: a later piece can trim an earlier one)
    let mut placed_clips: Vec<(ClipId, &str)> = Vec::new();
    let mut slot_out = Map::new();
    for (si, (name, _)) in slot_order.iter().enumerate() {
        let Some(v) = slots_v.get(name) else { continue };
        let Some(&tid) = track_ids.get(1 + 2 * si) else { continue };
        let focus = match slots.focus.get(name).map(String::as_str) {
            Some("face") => Focus::Face,
            _ => Focus::Css,
        };
        let list = pieces(s, name, v, page_at, page_end, &page_dir, &focus, &page_tracks)?;
        let frames = slots.frames.get(name).cloned().unwrap_or_default();
        let mut clips = Vec::new();
        let mut faces_used = 0;
        for pc in list {
            let kind = if pc.existing.is_some() { "cut" } else { "media" };
            if pc.existing.is_some_and(|c| before.hands_off.contains(&c)) {
                continue;
            }
            // the clip: the cut's own (moved onto the slot's track) or a new one
            let clip = match pc.existing {
                Some(c) => {
                    s.edit_sequence("Move cut into its slot", |q, _, _| {
                        let from = q.video_tracks.iter().position(|t| t.items.iter().any(|x| x.id == c));
                        let to = q.video_tracks.iter().position(|t| t.id == tid);
                        if let (Some(f), Some(t)) = (from, to)
                            && f != t
                            && let Some(src) = q.video_tracks.get_mut(f)
                            && let Some(i) = src.items.iter().position(|x| x.id == c)
                        {
                            let it = src.items.remove(i);
                            if let Some(dst) = q.video_tracks.get_mut(t) {
                                dst.items.push(it);
                                dst.items.sort_by_key(|x| x.start);
                            }
                        }
                        Ok(())
                    })?;
                    c
                }
                None => {
                    let r = s.execute(
                        "timeline.place",
                        json!({"item": pc.item.0, "track": tid.0, "time": pc.at.0, "sourceIn": pc.src_in.0, "duration": pc.dur.0, "audio": false, "fit": "none"}),
                    )?;
                    r["clips"]
                        .as_array()
                        .and_then(|a| a.first())
                        .and_then(Value::as_u64)
                        .map(ClipId)
                        .ok_or_else(|| bad(PLACE, "placing a slot clip returned no clip"))?
                }
            };
            let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
            let Some((_, c)) = q.find_item(clip) else { continue };
            let c = c.clone();
            let Some(src) = assembly_render::layer_size(&s.project, q, c.item) else { continue };
            let src = (f64::from(src.0), f64::from(src.1));
            let faces = if pc.focus == Focus::Face { face_track(s, c.item, c.source_in, c.duration, src) } else { vec![] };
            faces_used += usize::from(!faces.is_empty());
            let zoom = 1.0;
            let mut per = Vec::new();
            let n0 = rate.frame_at(c.start - page_at).max(0);
            let n1 = rate.frame_at(c.end() - page_at);
            for k in n0..n1.max(n0 + 1) {
                let t = page_at + rate.tick_of(k);
                let mt = c.effect_time_at(t.max(c.start));
                let fr = frames.get(k as usize).cloned().flatten();
                let focus = match &pc.focus {
                    Focus::At(x, y) => Some((*x, *y)),
                    Focus::Face => faces.iter().rev().find(|(ft, _)| *ft <= mt).or(faces.first()).map(|f| f.1),
                    Focus::Css => None,
                };
                let f = match fr {
                    Some(f) => framing(&f, src, focus, zoom),
                    None => None,
                };
                // not shown on this frame (display none / outside the capture): fully transparent, framing held
                let f = f.or_else(|| per.last().map(|(_, l): &(Tick, Framing)| Framing { op: 0.0, ..l.clone() }));
                if let Some(f) = f {
                    per.push((mt, f));
                }
            }
            if per.is_empty() {
                continue;
            }
            // frames before the first visible one take its framing
            s.edit_sequence("Frame slot clip", |q, _, _| {
                if let Some((_, it)) = q.find_item_mut(clip) {
                    apply_framing(it, &per);
                }
                Ok(())
            })?;
            placed_clips.push((clip, kind));
            clips.push(clip.0);
        }
        let mut o = json!({"clips": clips.len(), "track": layers.get(1 + 2 * si).map(|l| l.0.clone())});
        if focus == Focus::Face {
            o["faceFocus"] = json!(if assembly_media::faces::has_face_finder() {
                format!("{faces_used} of {} clips centred on a face", clips.len())
            } else {
                "no face finder on this system: centred".to_string()
            });
        }
        slot_out.insert(name.clone(), o);
    }

    if let Some(q) = s.active_sequence() {
        for (clip, kind) in &placed_clips {
            if let Some((_, c)) = q.find_item(*clip) {
                made.insert(clip.0.to_string(), json!({"page": id, "kind": kind, "hash": clip_hash(c, kind)}));
            }
        }
    }

    // 7. captions
    let mut captions_out = Value::Null;
    if let Some(rec) = slots.captions.iter().flatten().next().cloned() {
        let mut style = caption_style(&rec, w, h, &mut notes);
        let leaves = region_leaves(&slots.captions).map(|i| page_at + rate.tick_of(i as i64));
        let tname = format!("{id} captions");
        let had_words = !crate::transcript::sequence_words(s).is_empty();
        if !had_words {
            notes.push("the sequence has no transcript: no caption track (add one, then run the page again)".into());
        } else {
            let mut cp = json!({"name": tname, "keyWords": "none", "replace": true, "highlight": style.lights_words()});
            if let Some(n) = style.group.max_words {
                cp["maxWords"] = json!(n);
            }
            if let Some(n) = style.group.lines {
                cp["lines"] = json!(n);
            }
            let r = s.execute("transcript.createCaptions", cp)?;
            let tid = r["track"].as_u64().map(TrackId);
            // physics: clear of faces and inside the safe zone
            let (x0, mut y0, x1, mut y1) = region_box(&rec);
            if let Some(moved) = clear_of_faces_and_edges(s, [x0 as f32, y0 as f32, x1 as f32, y1 as f32], page_at, page_end, w, h) {
                style.y = Some(moved.0 / h as f32);
                let half = (y1 - y0) / 2.0;
                (y0, y1) = (f64::from(moved.0) - half, f64::from(moved.0) + half);
                notes.push(moved.1);
            }
            if let Some(tid) = tid {
                let keep = before.captions_kept;
                let st = style.clone();
                let mut cut_off = 0usize;
                let mut cleared: Vec<String> = Vec::new();
                let final_style = s.edit_sequence("Caption look from the page", |q, _, _| {
                    let t = q.caption_tracks.iter_mut().find(|t| t.id == tid).ok_or_else(|| bad(PLACE, "caption track vanished"))?;
                    if !keep {
                        t.style = st;
                    }
                    // only where the page shows the region: before the page, after it, or once the region has left
                    let end = leaves.unwrap_or(page_end).min(page_end);
                    let n0 = t.captions.len();
                    t.captions.retain(|c| c.start < end && c.start + c.duration > page_at);
                    for c in t.captions.iter_mut() {
                        if c.start + c.duration > end {
                            c.duration = end - c.start;
                            cut_off += 1;
                        }
                    }
                    cut_off += n0.saturating_sub(t.captions.len());
                    // physics: a caption over the page's own text (a chart title, a footnote) is drawn clear of it
                    for c in t.captions.iter_mut() {
                        let frames = rate.frame_at(c.start - page_at).max(0) as usize..rate.frame_at(c.start + c.duration - page_at).max(0) as usize;
                        let boxes = page_text_under(&cap, [x0, y0, x1, y1], frames);
                        c.style.avoid = boxes.iter().map(|(b, _)| [b[0], b[1], b[2] - b[0], b[3] - b[1]].map(|v| (v * 1080.0 / f64::from(h)) as f32)).collect();
                        if let Some((_, text)) = boxes.into_iter().next() {
                            cleared.push(text);
                        }
                    }
                    Ok(t.style.clone())
                })?;
                if let (Some(at), true) = (leaves, cut_off > 0) {
                    notes.push(format!(
                        "the caption region moves away (or hides) at {:.2} s: a caption track has one place, so {cut_off} caption(s) end there instead of moving with it",
                        at.seconds()
                    ));
                }
                if let Some(first) = cleared.first() {
                    notes.push(format!(
                        "{} caption(s) drawn clear of the page's own text (e.g. \"{}\"); move the caption region or that text in the page to change it",
                        cleared.len(),
                        first.chars().take(30).collect::<String>()
                    ));
                }
                if keep {
                    report.push("the caption look was changed by hand since: kept".into());
                }
                made.insert(format!("captions:{}", tid.0), json!({"page": id, "kind": "captions", "hash": short_hash(&final_style)}));
                captions_out = json!({"track": tid.0, "name": tname, "captions": r["captions"], "font": final_style.font, "size_px": r3(f64::from(final_style.size) * f64::from(h) / 1080.0), "y": final_style.y, "active": final_style.active.color.map(hex)});
            }
        }
    }

    // the page's graphic layers are helpers of the layout: kept out of the way in one bin
    if !layer_items.is_empty() {
        s.edit("Page layers bin", |pr, _| {
            let bin = pr.root.children.iter().find_map(|c| match c {
                assembly_project::BinEntry::Bin(b) if b.name == LAYERS_BIN => Some(b.id),
                _ => None,
            });
            let bin = bin.unwrap_or_else(|| pr.add_bin(LAYERS_BIN, None));
            pr.move_to_bin(&layer_items, Some(bin));
            Ok(())
        })?;
    }

    // 8. record the page on the sequence
    let mut page_meta = json!({"page": page_path.to_string_lossy(), "sha256": file_sha(&page_path), "slots": slots_v, "at": page_at.seconds(), "seconds": seconds, "size": [w, h], "capture": dir.to_string_lossy(), "times": p.get("times")});
    // a page keyed to what plays under it: the cut it was laid on, so a change to it lays the page again
    if follows && let Some(end) = s.active_sequence().map(|q| q.duration()) {
        let cut = cut_under(s, &id, &slots_v, page_at, end);
        let (sig, cut_end) = cut_sig(&cut);
        page_meta["cut"] = json!(sig);
        page_meta["cutEnd"] = json!(cut_end);
        page_meta["lastStart"] = json!(cut.values().flatten().map(|c| c.start).max().unwrap_or(Tick(0)).seconds());
    }
    s.execute(
        "metadata.set",
        json!({"item": seq.0, "fields": {META_CLIPS: Value::Object(made).to_string(), format!("{META_PAGE}{id}"): page_meta.to_string()}}),
    )?;
    let steps = s.history.undo.len().saturating_sub(undo0);
    if steps > 1 {
        s.history.squash_last(steps, "Place layout page");
    }
    for (_, why) in &before.kept {
        report.push(why.clone());
    }
    let mut out =
        json!({"page": id, "at": page_at.seconds(), "seconds": r3(seconds), "slots": slot_out, "graphics": graphics, "capture": dir.to_string_lossy()});
    if !captions_out.is_null() {
        out["captions"] = captions_out;
    }
    if !unfilled.is_empty() {
        notes.push(format!("slots with nothing in them (left empty): {}", unfilled.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")));
    }
    if !notes.is_empty() {
        out["physics"] = json!(notes);
    }
    if !report.is_empty() {
        out["kept"] = json!(report);
    }
    if !before.remove.is_empty() || !before.reframe.is_empty() {
        out["replaced"] = json!(before.remove.len() + before.reframe.len());
    }
    if let Some(f) = cap["flags"].as_array().filter(|f| !f.is_empty()) {
        out["flags"] = json!(f);
    }
    Ok(out)
}

fn file_sha(p: &Path) -> String {
    std::fs::read(p).map(|b| Sha256::digest(&b).iter().map(|x| format!("{x:02x}")).collect()).unwrap_or_default()
}

/// The first page frame where the caption region has moved away from its place (an end-card push) or is hidden: a
/// caption track has one place, so its captions end there.
fn region_leaves(recs: &[Option<Value>]) -> Option<usize> {
    let first = recs.iter().flatten().next()?;
    let b0 = region_box(first);
    let start = recs.iter().position(Option::is_some)?;
    recs.iter().enumerate().skip(start).find_map(|(i, r)| {
        let gone = match r {
            None => true,
            Some(r) => {
                let b = region_box(r);
                (b.0 - b0.0).abs() > 2.0 || (b.1 - b0.1).abs() > 2.0 || r["op"].as_f64().is_some_and(|o| o < 0.01)
            }
        };
        gone.then_some(i)
    })
}

/// Physics: the caption region kept clear of faces in the program (sampled with the page placed, captions off) and
/// inside the platform safe zone; returns the new centre height and the note when it had to move.
fn clear_of_faces_and_edges(s: &Session, region: [f32; 4], from: Tick, to: Tick, w: u32, h: u32) -> Option<(f32, String)> {
    let zone = assembly_project::safe_zone::SafePlatform::All.insets(w, h).rect(w as f32, h as f32);
    let hb = region[3] - region[1];
    let faces = crate::caption_place::face_area_between(s, from, to);
    let over_face = faces.is_some_and(|f| region[0] < f[2] && f[0] < region[2] && region[1] < f[3] && f[1] < region[3]);
    let tall = h > w;
    let outside = tall && (region[1] < zone[1] || region[3] > zone[3]);
    if !over_face && !outside {
        return None;
    }
    let cy = (region[1] + region[3]) / 2.0;
    // the nearest place clear of the face, inside the zone
    let gap = h as f32 * 0.01;
    let cands: Vec<f32> = match faces {
        Some(f) if over_face => vec![f[3] + gap + hb / 2.0, f[1] - gap - hb / 2.0],
        _ => vec![cy.clamp(zone[1] + hb / 2.0, zone[3] - hb / 2.0)],
    };
    let ok = |y: f32| y - hb / 2.0 >= zone[1] && y + hb / 2.0 <= zone[3];
    let best = cands.into_iter().filter(|y| ok(*y)).min_by(|a, b| (a - cy).abs().total_cmp(&(b - cy).abs()))?;
    let why = if over_face { "it covered a face" } else { "it was outside the platform safe zone" };
    Some((best, format!("the caption box moved from y {:.0} to {:.0} px (centre): {why}; move the region in the page to pick another place", cy, best)))
}

/// The replay spec cut into graphics by stacking order: band 0 under the lowest slot, band i between slot i and
/// slot i+1, the last over the top slot (None when a band has no layers). Matte layers go with the layers using them.
fn band_specs(spec: &Value, cap: &Value, stats: &Value, slots: &[(String, f64)]) -> Vec<Option<Value>> {
    let root = spec["root"].as_str().unwrap_or_default().to_string();
    let layers = spec["comps"][&root]["layers"].as_array().cloned().unwrap_or_default();
    // element key -> median z, from the capture
    let mut zs: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for f in cap["frames"].as_array().into_iter().flatten() {
        for it in f["items"].as_array().into_iter().flatten() {
            if let (Some(k), Some(z)) = (it["key"].as_str(), it["z"].as_f64()) {
                zs.entry(k.to_string()).or_default().push(z);
            }
        }
    }
    let zmed: BTreeMap<String, f64> = zs.into_iter().map(|(k, v)| (k, median(v))).collect();
    // layer name -> element key (replay-stats)
    let key_of: BTreeMap<String, String> =
        stats["layers"].as_array().into_iter().flatten().filter_map(|l| Some((l["name"].as_str()?.to_string(), l["key"].as_str()?.to_string()))).collect();
    let band_of = |z: f64| slots.iter().filter(|(_, sz)| *sz < z).count();
    let nb = slots.len() + 1;
    let mut per: Vec<Vec<Value>> = vec![Vec::new(); nb];
    let mut mattes: Vec<Value> = Vec::new();
    for l in layers {
        let name = l["name"].as_str().unwrap_or_default().to_string();
        if l.get("switches").and_then(|s| s.get("video")).is_some_and(|v| v == false) && key_of.get(&name).is_none_or(|k| k.starts_with("matte ")) {
            mattes.push(l);
            continue;
        }
        let z = key_of.get(&name).and_then(|k| zmed.get(k)).copied();
        // the page background (no element) sits under everything
        let b = z.map_or(0, band_of);
        if let Some(band) = per.get_mut(b) {
            band.push(l);
        }
    }
    per.into_iter()
        .map(|ls| {
            if ls.is_empty() {
                return None;
            }
            let used: Vec<&str> = ls.iter().filter_map(|l| l["track_matte"]["layer"].as_str()).collect();
            let mut all: Vec<Value> = mattes.iter().filter(|m| m["name"].as_str().is_some_and(|n| used.contains(&n))).cloned().collect();
            all.extend(ls);
            let mut out = spec.clone();
            out["comps"][&root]["layers"] = Value::Array(all);
            Some(out)
        })
        .collect()
}

// ------------------------------------------------------------------ fonts.used

fn fonts_used(s: &mut Session, _p: &Value) -> Result<Value> {
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let mut used: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for t in &q.caption_tracks {
        let st = &t.style;
        used.entry((st.font.clone(), assembly_captions::draw::weight_name(st.weight).to_string())).or_default().push(format!("captions:{}", t.name));
    }
    for t in &q.video_tracks {
        for c in &t.items {
            let Some(g) = s.project.podcast_graphics.get(&c.item) else { continue };
            // the graphic's text layers name their font in the stored motion project
            let text: &str = &g.project;
            // `"font": "SF Pro"` and its `"style": "900"` (the stored project is pretty-printed JSON)
            let value_of = |s: &str, key: &str| -> Option<(String, usize)> {
                let i = s.find(&format!("\"{key}\":"))? + key.len() + 3;
                let r = s.get(i..)?.trim_start();
                let skip = s.len() - r.len();
                let r = r.strip_prefix('"')?;
                let e = r.find('"')?;
                Some((r.get(..e)?.to_string(), skip + 1 + e))
            };
            let mut rest = text;
            while let Some((fam, end)) = value_of(rest, "font") {
                let after = rest.get(end..).unwrap_or("");
                let style = value_of(after, "style").map_or_else(|| "Regular".to_string(), |v| v.0);
                let list = used.entry((fam, style)).or_default();
                let at = format!("graphic:{}", c.id.0);
                if !list.contains(&at) {
                    list.push(at);
                }
                rest = after;
            }
        }
    }
    let out: Vec<Value> = used
        .into_iter()
        .map(|((family, style), at)| {
            let r = assembly_text::resolve(&family, &style);
            let f = assembly_text::fonts::face(r.face);
            let file = match &f.info.data {
                assembly_text::fonts::FaceData::File(p) => Some(p.to_string_lossy().into_owned()),
                _ => None,
            };
            json!({"family": family, "style": style, "drawn_with": format!("{} {}", f.info.family, f.info.style), "file": file, "origin": f.info.origin, "missing": r.missing, "where": at})
        })
        .collect();
    Ok(json!(out))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: PLACE,
            label: "Place Layout Page",
            menu: &[],
            shortcut: None,
            params: r#"{page: the layout page (.html at the frame size; docs/page-layout.md), slots: {"<data-slot name>": "cut" | "@media" | [{media: "@name"|path, at: seconds|"quote:<words>", for?: seconds, to?: seconds|"quote:<words>:end"|"end", from?: media seconds, focus?: "face"|"center"|[x, y]}]}, at?: seconds (default 0), seconds?: (default to the sequence's end), name?: page id (default the file name), times?: {NAME: page seconds} (window.assembly.times)} footage slots become ordinary clips with Motion/Crop/Opacity keys from the page (never drawn over), the page's drawing native graphics under/over them, data-captions a caption track styled by the page's CSS; again with the same page = replaced in place (hand-edited clips kept, disabled, listed in `kept`); `physics` lists what the engine changed so captions show; one undo step"#,
            enabled: has_seq,
            run: place,
            journal: true,
        },
        CommandSpec {
            id: FONTS_USED,
            label: "Fonts Used",
            menu: &[],
            shortcut: None,
            params: r#"{} the fonts the active sequence's captions and graphics use: family, style, drawn_with, file, origin ("bundled" ships with the engine, "system" = installed on this machine and may be missing on another), missing (drawn with Inter here), where"#,
            enabled: has_seq,
            run: fonts_used,
            journal: false,
        },
    ]
}

#[cfg(test)]
#[path = "page_layout_tests.rs"]
mod tests;

//! `layout.review` (Review layout), the review helper of the screen layout spec (section 8): finds every moment the
//! picture changes on the bound sequence (a clip in or out, a camera switch, optionally a caption change), measures
//! what is on screen there and flags what covers what. It never edits; deterministic, no AI.
//!
//! Boxes: the caption box from the shared contract (`screen_layout::zones`, reserved for the whole episode when the
//! sequence has captions), each element's drawn box (`graph_check::drawn_box`), and face boxes from the footage
//! analysis tags when a footage log is connected (the same tag files `shot.frame` reads). Roles: a track named for a
//! role (`people`, `furniture`, `visuals`, `popups`) says it; otherwise the camera tracks and everything under them
//! are people, a clip that fills the frame is a visual, one that stays for most of the episode is furniture, the rest
//! are popups. Flags: caption area under a popup, a popup over a face or furniture, a popup outside the visible area,
//! a visual under furniture, popups over each other. Each flagged moment gets a PNG still in
//! `<project folder>/layout-review/<sequence>/`. Messages are templated from the clips' names.
//!
//! TODO(ai look): spec section 8 also wants an AI look at the stills for what boxes cannot catch (a caption over a
//! chart's peak label). AI steps here read an AI-written file at an authoring point (Director grammar); none looks at
//! stills yet, so this is left for its own step. Its findings must be labelled "AI look".
use super::screen_layout::{Role, zones};
use crate::Session;
use assembly_geom::Vec2;
use assembly_project::{ItemId, MediaRef, Sequence, TrackItem};
use assembly_time::{Tick, format_timecode_frames};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

type Result<T> = std::result::Result<T, String>;

const MAX_MOMENTS: u64 = 200;
/// Share of the frame a visual covers, and of the episode furniture stays for.
const FULL_FRAME: f64 = 0.9;
const EPISODE_LONG: f64 = 0.8;
const MIN_CONFIDENCE: f64 = 0.5;
const STILL_WIDTH: f64 = 1280.0;

struct Element<'a> {
    it: &'a TrackItem,
    track: usize,
    role: Role,
    /// Fractions of the frame `[x0, y0, x1, y1]`; people have none (their faces are measured per moment).
    bounds: [f64; 4],
}

fn cancelled(flag: &AtomicBool) -> Result<()> {
    if flag.load(Ordering::Acquire) { Err("Preparation cancelled".into()) } else { Ok(()) }
}
fn named_role(track: &str) -> Option<Role> {
    let n = track.to_lowercase();
    [("people", Role::People), ("furniture", Role::Furniture), ("visual", Role::Visual), ("popup", Role::Popup)]
        .into_iter()
        .find(|(word, _)| n.starts_with(word))
        .map(|(_, role)| role)
}
fn inside(b: [f64; 4], area: [f64; 4]) -> bool {
    let eps = 1e-3;
    b[0] >= area[0] - eps && b[1] >= area[1] - eps && b[2] <= area[2] + eps && b[3] <= area[3] + eps
}
fn file_stem(s: &Session, item: ItemId) -> Option<String> {
    match &s.project.item(item)?.as_media()?.media {
        MediaRef::File { path } => Path::new(path).file_stem().map(|n| n.to_string_lossy().into_owned()),
        _ => None,
    }
}

/// Face boxes (fractions of the frame) of a camera clip at `t`, mapped through the clip's own motion.
/// ponytail: plain file clips only; a multi-camera piece shows no faces here.
fn faces_at(s: &Session, q: &Sequence, it: &TrackItem, t: Tick, tags: &[Value]) -> Vec<[f64; 4]> {
    let Some(src) = assembly_render::source_size(&s.project, it.item) else { return vec![] };
    let (fw, fh) = (q.settings.width.max(1) as f64, q.settings.height.max(1) as f64);
    let m = assembly_render::motion_matrix(q, it, src, it.effect_time_at(t));
    let file_s = it.source_in.seconds() + (t - it.start).seconds() * it.speed;
    tags.iter()
        .filter(|g| g["kind"] == "face" && g["confidence"].as_f64().unwrap_or(1.0) >= MIN_CONFIDENCE)
        .filter(|g| g["start"].as_f64().is_some_and(|a| a <= file_s) && g["end"].as_f64().is_some_and(|b| b > file_s))
        .filter_map(|g| {
            let b: Vec<f64> = g["box"].as_array()?.iter().filter_map(Value::as_f64).collect();
            let (x, y, w, h) = (*b.first()?, *b.get(1)?, *b.get(2)?, *b.get(3)?);
            if ![x, y, w, h].iter().all(|v| (0.0..=1.0).contains(v)) || w <= 0.0 || h <= 0.0 {
                return None;
            }
            let (sw, sh) = (src.0 as f64, src.1 as f64);
            let pts = [(x, y), (x + w, y), (x, y + h), (x + w, y + h)].map(|(px, py)| m.apply(Vec2::new(px * sw, py * sh)));
            let fold = |f: fn(f64, f64) -> f64, init: f64, k: fn(&Vec2) -> f64| pts.iter().map(k).fold(init, f);
            Some([
                fold(f64::min, f64::INFINITY, |p| p.x) / fw,
                fold(f64::min, f64::INFINITY, |p| p.y) / fh,
                fold(f64::max, f64::NEG_INFINITY, |p| p.x) / fw,
                fold(f64::max, f64::NEG_INFINITY, |p| p.y) / fh,
            ])
        })
        .filter(|b| b.iter().all(|v| v.is_finite()))
        .collect()
}

/// Review the layout of the bound sequence; `footage_log` (optional) supplies face boxes.
pub fn plan(s: &Session, binding: &Value, footage_log: Option<&Value>, settings: &Value, flag: &AtomicBool) -> Result<Value> {
    cancelled(flag)?;
    let seq_id = binding["sequence"].as_u64().map(ItemId).ok_or("Missing bound sequence")?;
    let q = s.project.sequence(seq_id).ok_or("Bound native sequence no longer exists")?;
    let seq_name = s.project.item(seq_id).map_or("Sequence", |i| i.name.as_str());
    let project = s.path.as_deref().ok_or("Save the project first; the stills go in its folder")?;
    let (fw, fh) = (q.settings.width.max(1) as f64, q.settings.height.max(1) as f64);
    let rate = q.settings.frame_rate;
    let duration = q.duration();

    // Elements and their roles.
    let cameras = super::graph_check::cameras(q);
    let top_camera = q.video_tracks.iter().rposition(|t| cameras.iter().any(|c| c.id == t.id));
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let mut elements = vec![];
    for (k, track) in q.video_tracks.iter().enumerate().filter(|(_, t)| t.enabled) {
        for it in track.items.iter().filter(|it| it.enabled) {
            cancelled(flag)?;
            let named = named_role(&track.name);
            if named == Some(Role::People) || (named.is_none() && top_camera.is_some_and(|top| k <= top)) {
                elements.push(Element { it, track: k, role: Role::People, bounds: [0.0; 4] });
                continue;
            }
            let Some(bounds) = super::graph_check::drawn_box(s, seq_id, it, &provider) else { continue };
            let area = (bounds[2] - bounds[0]) * (bounds[3] - bounds[1]);
            let full = s.project.podcast_graphics.get(&it.item).map(crate::podcast_scene::metadata).is_some_and(|m| m["source"]["layout"] == "full_screen");
            let role = named.unwrap_or(if full || area >= FULL_FRAME {
                Role::Visual
            } else if duration > Tick::ZERO && it.duration.seconds() >= duration.seconds() * EPISODE_LONG {
                Role::Furniture
            } else {
                Role::Popup
            });
            elements.push(Element { it, track: k, role, bounds });
        }
    }

    // Moments: element in/out first, then camera switches, then caption changes; at most `max_moments`.
    let mut moments: Vec<(Tick, u8)> = vec![(Tick::ZERO, 0)];
    for e in &elements {
        let prio = if e.role == Role::People { 1 } else { 0 };
        moments.push((e.it.start, prio));
        moments.push((e.it.end(), prio));
    }
    if settings["caption_changes"].as_bool().unwrap_or(false) {
        moments.extend(q.caption_tracks.iter().filter(|t| t.enabled).flat_map(|t| &t.captions).map(|c| (c.start, 2)));
    }
    moments.retain(|m| m.0 >= Tick::ZERO && m.0 < duration);
    moments.sort();
    moments.dedup_by_key(|m| m.0);
    let found = moments.len();
    let max = settings["max_moments"].as_u64().unwrap_or(MAX_MOMENTS).clamp(1, MAX_MOMENTS) as usize;
    if moments.len() > max {
        moments.sort_by_key(|m| (m.1, m.0));
        moments.truncate(max);
        moments.sort();
    }

    // The caption box, fractions of the frame; reserved for the whole episode when the sequence has captions.
    let z = zones(s, q);
    let frac = |r: [f64; 4]| [r[0] / fw, r[1] / fh, (r[0] + r[2]) / fw, (r[1] + r[3]) / fh];
    let has_captions = q.caption_tracks.iter().any(|t| t.enabled && !t.captions.is_empty());
    let caption_box = has_captions.then(|| frac(z.caption_box));
    let visible = frac(z.visible);
    let log_dir = footage_log.and_then(|l| l["analysis_dir"].as_str()).map(PathBuf::from);
    let mut tags: BTreeMap<String, Option<Vec<Value>>> = BTreeMap::new();

    // Flags, each reported once at the first moment it shows.
    let mut flags: BTreeMap<(&str, Vec<u64>), (Tick, String, Vec<String>)> = BTreeMap::new();
    let mut add = |kind: &'static str, at: Tick, clips: &[&TrackItem], message: String| {
        let mut ids: Vec<u64> = clips.iter().map(|c| c.id.0).collect();
        ids.sort();
        flags.entry((kind, ids)).or_insert_with(|| (at, message, clips.iter().map(|c| c.name.clone()).collect()));
    };
    for &(t, _) in &moments {
        cancelled(flag)?;
        let on: Vec<&Element> = elements.iter().filter(|e| e.it.range().contains(t)).collect();
        let of = |role: Role| on.iter().filter(move |e| e.role == role);
        let covered = of(Role::Visual).next().is_some();
        let mut faces: Vec<(&TrackItem, [f64; 4])> = vec![];
        if let (Some(dir), false) = (&log_dir, covered) {
            for e in of(Role::People) {
                let Some(stem) = file_stem(s, e.it.item) else { continue };
                let found = tags.entry(stem.clone()).or_insert_with(|| super::cleanup::load_tags(dir, &stem).ok().map(|(t, _)| t));
                faces.extend(found.as_deref().map(|g| faces_at(s, q, e.it, t, g)).unwrap_or_default().into_iter().map(|b| (e.it, b)));
            }
        }
        let popups: Vec<&&Element> = of(Role::Popup).collect();
        for (n, p) in popups.iter().enumerate() {
            if caption_box.is_some_and(|c| super::graph_check::overlaps(p.bounds, c)) {
                add("caption_over_popup", t, &[p.it], format!("\"{}\" covers the caption area.", p.it.name));
            }
            for (cam, _) in faces.iter().filter(|(_, f)| super::graph_check::overlaps(p.bounds, *f)) {
                add("popup_over_face", t, &[p.it, cam], format!("\"{}\" covers a face in \"{}\".", p.it.name, cam.name));
            }
            for f in of(Role::Furniture).filter(|f| super::graph_check::overlaps(p.bounds, f.bounds)) {
                add("popup_over_furniture", t, &[p.it, f.it], format!("\"{}\" overlaps \"{}\".", p.it.name, f.it.name));
            }
            if !inside(p.bounds, visible) {
                add("popup_outside_visible", t, &[p.it], format!("\"{}\" reaches outside the visible area.", p.it.name));
            }
            for o in popups.iter().skip(n + 1).filter(|o| super::graph_check::overlaps(p.bounds, o.bounds)) {
                add("popup_overlap", t, &[p.it, o.it], format!("\"{}\" and \"{}\" overlap.", p.it.name, o.it.name));
            }
        }
        // ponytail: no "stays over visuals" furniture yet (spec 7); add the exception when the style kit records it.
        for v in of(Role::Visual) {
            for f in of(Role::Furniture).filter(|f| f.track > v.track) {
                add("visual_under_furniture", t, &[v.it, f.it], format!("\"{}\" plays under \"{}\"; full-screen visuals go above it.", v.it.name, f.it.name));
            }
        }
    }

    // One still per flagged moment, next to the project.
    let safe: String = seq_name.chars().map(|c| if c.is_alphanumeric() || " -_".contains(c) { c } else { '_' }).collect();
    let folder = Path::new(project).parent().unwrap_or(Path::new(".")).join("layout-review").join(safe.trim());
    let want_stills = settings["stills"].as_bool().unwrap_or(true) && !flags.is_empty();
    if want_stills {
        std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        // Stills from an earlier review of this sequence would read as current.
        for old in std::fs::read_dir(&folder).map_err(|e| format!("{}: {e}", folder.display()))?.flatten() {
            let name = old.file_name().to_string_lossy().into_owned();
            if name.starts_with("moment-") && name.ends_with(".png") {
                let _ = std::fs::remove_file(old.path());
            }
        }
    }
    let mut stills: BTreeMap<Tick, String> = BTreeMap::new();
    let mut list: Vec<_> = flags.into_iter().map(|((kind, _), (at, message, clips))| (at, kind, message, clips)).collect();
    list.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(b.1)));
    let scale = (STILL_WIDTH / fw).min(1.0) as f32;
    let mut views = vec![];
    for (n, (at, kind, message, clips)) in list.iter().enumerate() {
        cancelled(flag)?;
        if want_stills && !stills.contains_key(at) {
            let opts = assembly_render::RenderOptions { scale, captions: true, ..Default::default() };
            let img = assembly_render::render_sequence(&s.project, seq_id, *at, opts, &provider);
            let png = assembly_export::encode_png(img.over_black_rgba8(), img.w as u32, img.h as u32).map_err(|e| e.to_string())?;
            let path = folder.join(format!("moment-{:03}-{:.2}s.png", stills.len() + 1, at.seconds()));
            std::fs::write(&path, png).map_err(|e| format!("{}: {e}", path.display()))?;
            stills.insert(*at, path.to_string_lossy().into_owned());
        }
        views.push(json!({"id":format!("flag-{}", n + 1),"kind":kind,
            "at":{"seconds":at.seconds(),"timecode":format_timecode_frames(rate.frame_at(*at), rate, q.settings.drop_frame)},
            "message":message,"clips":clips,"still":stills.get(at)}));
    }
    let summary = match views.len() {
        0 => format!("No layout problems in {} moment(s).", moments.len()),
        n => format!("{n} layout flag(s) in {} moment(s), {} still(s) in {}.", moments.len(), stills.len(), folder.display()),
    };
    Ok(json!({
        "kind":"layout-review","binding":binding,"sequence":seq_name,
        "moments_checked":moments.len(),"moments_found":found,
        "flags":views,"folder":want_stills.then(|| folder.to_string_lossy().into_owned()),
        "faces":log_dir.is_some(),"summary":summary,"provenance":"boxes measured from the timeline; no AI",
    }))
}

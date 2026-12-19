//! Upgrade Caption to Graphic and font replacement (M10.7).
//!
//! - **Upgrade Caption to Graphic** makes a native graphic from captions.
//! - **Replace Fonts in Projects** and the fonts the project uses (motion graphics' text and
//!   caption tracks).
//!
//! Graphics templates (`graphics.template.*`), Responsive Design (pins, protected intro / outro),
//! roll / crawl, source graphics and per-character styles on the reference editor text layers
//! (`graphics.setCharStyle`) were the reference editor-graphic features; they were removed with the
//! The reference editor graphic kind (product decision, 2026-11-03). Old projects open with those graphics converted to
//! native graphics (`podcast_graphic_convert`).

use assembly_geom::Vec2;
use assembly_project::graphic::{self};
use assembly_project::graphic_design::{CharStyle, LayerExtra, apply_char_style};
use assembly_project::{ClipId, EffectInstance, ItemId, ItemKind, ParamValue, Project};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, has_seq, str_p};
use crate::graphics::place_video_clip;
use crate::{EngineError, Result, Session};

type Run = fn(&mut Session, &Value) -> Result<Value>;
type Enabled = fn(&Session) -> std::result::Result<(), String>;

fn spec(id: &'static str, label: &'static str, menu: &'static [&'static str], params: &'static str, enabled: Enabled, run: Run) -> CommandSpec {
    CommandSpec { id, label, menu, shortcut: None, params, enabled, run, journal: true }
}
fn query(id: &'static str, label: &'static str, params: &'static str, run: Run) -> CommandSpec {
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled: always, run, journal: false }
}

const G: &[&str] = &["Graphics and Titles"];

fn has_captions(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if s.active_sequence().is_some_and(|q| q.caption_tracks.iter().any(|t| !t.captions.is_empty())) { Ok(()) } else { Err("there are no captions".into()) }
}

/// Keep only the first of the undo steps made since `before`, under `label`.
pub(crate) fn fold_undo(s: &mut Session, before: usize, label: &str) {
    if s.history.undo.len() > before + 1 {
        s.history.undo.truncate(before + 1);
    }
    if let Some(e) = s.history.undo.get_mut(before) {
        e.0 = label.to_string();
    }
}

// ------------------------------------------------------------------------------------------------
// Upgrade Caption to Graphic
// ------------------------------------------------------------------------------------------------

/// Caption text with `<i>`/`<b>`/`<u>` → plain text and character style runs.
fn caption_runs(text: &str) -> (String, Vec<assembly_project::StyleRun>) {
    let mut out = String::new();
    let mut runs: Vec<assembly_project::StyleRun> = Vec::new();
    let (mut it, mut bo, mut ul) = (false, false, false);
    let mut rest = text;
    let mut n = 0usize;
    while let Some(ch) = rest.chars().next() {
        if ch == '<'
            && let Some(end) = rest.find('>')
        {
            match rest[1..end].trim().to_ascii_lowercase().as_str() {
                "i" => it = true,
                "/i" => it = false,
                "b" => bo = true,
                "/b" => bo = false,
                "u" => ul = true,
                "/u" => ul = false,
                _ => {}
            }
            rest = &rest[end + 1..];
            continue;
        }
        let decoded = match ch {
            '&' if rest.starts_with("&amp;") => ('&', 5),
            '&' if rest.starts_with("&lt;") => ('<', 4),
            '&' if rest.starts_with("&gt;") => ('>', 4),
            c => (c, c.len_utf8()),
        };
        out.push(decoded.0);
        if it || bo || ul {
            let st = CharStyle { faux_italic: it.then_some(true), faux_bold: bo.then_some(true), underline: ul.then_some(true), ..Default::default() };
            runs = apply_char_style(&runs, n + 1, n, n + 1, &st);
        }
        n += 1;
        rest = &rest[decoded.1..];
    }
    (out, runs)
}

fn upgrade_caption(s: &mut Session, p: &Value) -> Result<Value> {
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let (w, h) = (seq.settings.width, seq.settings.height);
    let ids: Vec<ClipId> = match p.get("captions").and_then(Value::as_array) {
        Some(a) => a.iter().filter_map(Value::as_u64).map(ClipId).collect(),
        None if !s.state.caption_selection.is_empty() => s.state.caption_selection.clone(),
        None => {
            let t = s.playhead();
            seq.caption_tracks.iter().find_map(|tr| tr.caption_at(t).map(|c| c.id)).into_iter().collect()
        }
    };
    if ids.is_empty() {
        return Err(bad("graphics.upgradeCaption", "select captions to upgrade"));
    }
    let mut jobs = Vec::new();
    for tr in &seq.caption_tracks {
        for c in tr.captions.iter().filter(|c| ids.contains(&c.id)) {
            jobs.push((c.clone(), tr.style.clone()));
        }
    }
    if jobs.is_empty() {
        return Err(bad("graphics.upgradeCaption", "no such captions"));
    }
    let before = s.history.undo.len();
    let mut clips = Vec::new();
    let mut unmapped: Vec<String> = Vec::new();
    for (c, st) in &jobs {
        let k = h as f64 / 1080.0;
        let size = st.size as f64 * k;
        let (text, runs) = caption_runs(&c.text);
        let lines = text.lines().count().max(1) as f64;
        let line_h = size * st.line_spacing as f64;
        let x = match st.align {
            assembly_project::CaptionAlign::Left => w as f64 * 0.1,
            assembly_project::CaptionAlign::Center => w as f64 / 2.0,
            assembly_project::CaptionAlign::Right => w as f64 * 0.9,
        };
        let margin = st.margin as f64 * h as f64;
        let first_baseline = match st.anchor {
            assembly_project::CaptionAnchor::Bottom => h as f64 - margin - (lines - 1.0) * line_h - size * 0.25,
            assembly_project::CaptionAnchor::Top => margin + size,
            assembly_project::CaptionAnchor::Middle => h as f64 / 2.0 - (lines - 1.0) * line_h / 2.0 + size * 0.35,
        };
        let mut layer = graphic::new_text_layer(&text, Vec2::new(x, first_baseline), size);
        let set = |e: &mut EffectInstance, k: &str, v: ParamValue| {
            e.params.insert(k.into(), assembly_project::Param::new(v));
        };
        let col = |c: [u8; 4]| [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0, 1.0];
        set(&mut layer, "font", ParamValue::Text(st.font.clone()));
        set(&mut layer, "font_style", ParamValue::Text("SemiBold".into()));
        set(&mut layer, "align", ParamValue::Choice(st.align as u32));
        set(&mut layer, "fill_color", ParamValue::Color(col(st.color)));
        set(&mut layer, "leading", ParamValue::Float(line_h - size * 1.21));
        if st.background {
            set(&mut layer, "background", ParamValue::Bool(true));
            set(&mut layer, "background_color", ParamValue::Color(col(st.background_color)));
            set(&mut layer, "background_opacity", ParamValue::Float(st.background_color[3] as f64 / 2.55));
            set(&mut layer, "background_size", ParamValue::Float(size * 0.2));
        }
        if st.outline > 0.0 {
            set(&mut layer, "stroke", ParamValue::Bool(true));
            set(&mut layer, "stroke_color", ParamValue::Color(col(st.outline_color)));
            set(&mut layer, "stroke_width", ParamValue::Float(st.outline as f64 * k));
        }
        if !runs.is_empty() {
            layer.layer = Some(Box::new(LayerExtra { runs, ..Default::default() }));
        }
        let name = text.lines().next().unwrap_or("Caption").chars().take(40).collect::<String>();
        let dur = c.duration;
        let q = json!({"time": c.start.0});
        let clip = place_video_clip(s, &name, &q, "Upgrade Caption to Graphic", vec![layer], move |pr, (w, h, rate)| {
            (crate::graphics::graphic_source(pr, w, h, rate), dur)
        })?;
        // One kind of graphic: the upgraded caption becomes a native composition.
        let (_, _, n) = crate::podcast_graphics::convert::convert_clip(s, clip)?;
        unmapped.extend(n);
        clips.push(clip.0);
    }
    let del: Vec<ClipId> = jobs.iter().map(|j| j.0.id).collect();
    s.edit_sequence("Upgrade Caption to Graphic", move |q, _, st| {
        assembly_edit::captions::delete_captions(q, &del, false)?;
        st.caption_selection.clear();
        Ok(())
    })?;
    fold_undo(s, before, "Upgrade Caption to Graphic");
    unmapped.dedup();
    Ok(json!({"clips": clips, "upgraded": jobs.len(), "unmapped": unmapped}))
}

// ------------------------------------------------------------------------------------------------
// Fonts
// ------------------------------------------------------------------------------------------------

/// Every native text document (Source Text values and keys) of the project's motion graphics;
/// `f` returns whether it changed the document (changed graphics are saved back).
fn for_each_native_doc(p: &mut Project, f: &mut dyn FnMut(&mut assembly_motion_engine::keyframe::TextDoc) -> bool) {
    use assembly_motion_engine::keyframe::Value as V;
    let items: Vec<ItemId> = p.podcast_graphics.keys().copied().collect();
    for item in items {
        let Some(mut work) = p.podcast_graphics.get(&item).and_then(|g| crate::podcast_graphics::load(g).ok()) else { continue };
        let mut changed = false;
        let proj = std::sync::Arc::make_mut(&mut work.project);
        let comps: Vec<_> = proj.comps().map(|(id, _)| *id).collect();
        for id in comps {
            for l in proj.comp_mut(id).into_iter().flat_map(|c| c.layers.iter_mut()) {
                let Some(prop) = l.props.prop_mut("text/sourceText") else { continue };
                if let V::Text(d) = &mut prop.value {
                    changed |= f(d);
                }
                for k in &mut prop.keys {
                    if let V::Text(d) = &mut k.value {
                        changed |= f(d);
                    }
                }
            }
        }
        if changed && let Some(g) = p.podcast_graphics.get_mut(&item) {
            // ponytail: a graphic that fails to save keeps its old fonts (it still opens)
            let _ = crate::podcast_graphics::save(g, &work);
        }
    }
}

/// Fonts used by graphics (layers and character styles) and caption tracks.
/// A font the project uses is missing when neither text engine can draw it. Motion graphics draw
/// with the motion engine's database, which also finds a face by its PostScript or full name
/// (`Poppins-SemiBold`, as older graphics store it); captions draw with `assembly_text`. Asking only
/// `assembly_text` flagged such fonts as missing on open although they render.
pub fn font_missing(family: &str, style: &str) -> bool {
    crate::graphics::register_bundled_fonts();
    crate::podcast_scene::register_fonts();
    crate::podcast_scene::register_caption_fonts();
    assembly_text::resolve(family, style).missing && assembly_motion_engine::text::resolve(family, style).missing
}

pub fn fonts_used(s: &Session) -> Vec<(String, String, usize)> {
    let mut v: Vec<(String, String, usize)> = Vec::new();
    let mut add = |fam: String, st: String| match v.iter_mut().find(|x| x.0.eq_ignore_ascii_case(&fam) && x.1.eq_ignore_ascii_case(&st)) {
        Some(x) => x.2 += 1,
        None => v.push((fam, st, 1)),
    };
    let mut p = (*s.project).clone();
    // motion graphics (old titles convert to these when a project opens)
    for_each_native_doc(&mut p, &mut |d| {
        add(d.font.clone(), d.style.clone());
        for r in &d.runs {
            if !r.style.font.eq_ignore_ascii_case(&d.font) || !r.style.style.eq_ignore_ascii_case(&d.style) {
                add(r.style.font.clone(), r.style.style.clone());
            }
        }
        false
    });
    for q in s.project.sequences() {
        if let ItemKind::Sequence(sq) = &q.kind {
            for t in &sq.caption_tracks {
                add(t.style.font.clone(), "SemiBold".into());
            }
        }
    }
    v.sort();
    v
}

fn replace_fonts(s: &mut Session, p: &Value) -> Result<Value> {
    let (from, from_style) = match p.get("from") {
        Some(Value::String(f)) => (f.clone(), None),
        Some(Value::Object(o)) => {
            (o.get("family").and_then(Value::as_str).unwrap_or("").to_string(), o.get("style").and_then(Value::as_str).map(str::to_string))
        }
        _ => return Err(bad("file.replaceFonts", "need `from` (a family, or {family, style})")),
    };
    let (to, to_style) = match p.get("to") {
        Some(Value::String(f)) => (f.clone(), str_p(p, "toStyle").map(str::to_string)),
        Some(Value::Object(o)) => {
            (o.get("family").and_then(Value::as_str).unwrap_or("").to_string(), o.get("style").and_then(Value::as_str).map(str::to_string))
        }
        _ => return Err(bad("file.replaceFonts", "need `to` (a family, or {family, style})")),
    };
    if from.is_empty() || to.is_empty() {
        return Err(bad("file.replaceFonts", "font families cannot be empty"));
    }
    let n = s.edit("Replace Fonts", move |pr, _| {
        let mut n = 0usize;
        let matches = |fam: &str, st: &str| fam.eq_ignore_ascii_case(&from) && from_style.as_ref().is_none_or(|x| x.eq_ignore_ascii_case(st));
        for_each_native_doc(pr, &mut |d| {
            let mut hit = false;
            if matches(&d.font, &d.style) {
                d.font = to.clone();
                if let Some(ts) = &to_style {
                    d.style = ts.clone();
                }
                hit = true;
            }
            for r in &mut d.runs {
                if matches(&r.style.font, &r.style.style) {
                    r.style.font = to.clone();
                    if let Some(ts) = &to_style {
                        r.style.style = ts.clone();
                    }
                    hit = true;
                }
            }
            n += usize::from(hit);
            hit
        });
        let ids: Vec<ItemId> = pr.sequences().map(|q| q.id).collect();
        for id in ids {
            if let Some(sq) = pr.sequence_mut(id) {
                for t in &mut sq.caption_tracks {
                    if t.style.font.eq_ignore_ascii_case(&from) && from_style.is_none() {
                        t.style.font = to.clone();
                        n += 1;
                    }
                }
            }
        }
        Ok(n)
    })?;
    Ok(json!({"replaced": n}))
}

fn list_fonts_used(s: &mut Session, _: &Value) -> Result<Value> {
    Ok(Value::Array(
        fonts_used(s)
            .into_iter()
            .map(|(f, st, n)| {
                let missing = font_missing(&f, &st);
                json!({"family": f, "style": st, "uses": n, "missing": missing})
            })
            .collect(),
    ))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        spec(
            "graphics.upgradeCaption",
            "Upgrade Caption to Graphic",
            G,
            r#"{"captions":[id]? (default: the selected captions, else the one under the playhead)}"#,
            has_captions,
            upgrade_caption,
        ),
        spec(
            "file.replaceFonts",
            "Replace Fonts in Projects…",
            G,
            r#"{"from":family|{"family","style"?},"to":family|{"family","style"?},"toStyle":str?}"#,
            always,
            replace_fonts,
        ),
        query("graphics.fonts.used", "List Fonts Used", "{}", list_fonts_used),
    ]
}

#[cfg(test)]
#[path = "graphic_templates_tests.rs"]
mod tests;

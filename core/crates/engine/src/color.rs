//! Colour commands: colour management (`sequence.colorSettings`, `clip.interpretFootage`,
//! `color.spaces`, `media.colorInfo`), the project LUT library (`lut.*`), colour grade LUT slots and
//! section switches (`color.*`).
//!
//! Colour grade commands address a clip by `clip` (default: the first selected video clip with
//! Colour grade, else the first selected video clip — colour grade is added if missing) and an
//! instance by `effect` (its index in the clip's effect stack; default: the first colour grade).
//! CLR-045: `color.setInputLut` / `setLook` / `resetSection` / `setSection` / `hslPreset` also
//! take `{"master": item}` in place of `clip` — the master clip's colour grade (a project item's own
//! effects, applied to every use of its media; added if missing). The sampling commands
//! (eyedroppers, Auto, Match, Export .cube) work on sequence clips only.
//!
//! Colour presets (Effects panel): `color.presets` lists them, `color.applyPreset` adds a
//! Colour grade configured as the preset to clips (one undo step), `color.presetThumbnails`
//! renders a folder's thumbnail grid (our colour grade on the procedural preview picture) to a PNG.

use assembly_color::{ColorSpace, Lut, LutFormat, WorkingSpace};
use assembly_project::{ClipId, EffectInstance, ItemId, ItemKind, ParamValue, ProjectLut, TrackKind};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, bool_p, clip_p, has_seq, item_p, str_p, time_p};
use crate::{Result, Session};

type Run = fn(&mut Session, &Value) -> Result<Value>;
type Enabled = fn(&Session) -> std::result::Result<(), String>;

fn spec(id: &'static str, label: &'static str, menu: &'static [&'static str], params: &'static str, enabled: Enabled, run: Run) -> CommandSpec {
    CommandSpec { id, label, menu, shortcut: None, params, enabled, run, journal: true }
}
fn query(id: &'static str, label: &'static str, params: &'static str, run: Run) -> CommandSpec {
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled: always, run, journal: false }
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        spec(
            "sequence.colorSettings",
            "Color Management…",
            &["Sequence"],
            r#"{"workingSpace":"rec709"|"rec2100-pq"|"rec2100-hlg"?,"wideGamut":bool?,"autoToneMap":bool?}"#,
            has_seq,
            color_settings,
        ),
        spec(
            "clip.interpretFootage",
            "Interpret Footage…",
            &["Clip", "Modify"],
            r#"{"items":[id]?,"colorSpace":"auto"|"<color space id>"?,"ignoreAlpha":bool?,"invertAlpha":bool?,"frameRate":fps|"file"?,"pixelAspect":ratio|[num,den]|"file"?}"#,
            has_footage,
            interpret,
        ),
        query("color.spaces", "List Colour Spaces", "{}", spaces),
        query("color.presets", "List Color Presets", r#"{"folder":str?}"#, list_presets),
        spec("color.applyPreset", "Apply Color Preset", &[], r#"{"name":str,"clips":[id]?}"#, has_seq, apply_preset),
        query(
            "color.presetThumbnails",
            "Color Preset Thumbnails",
            r#"{"folder":str?,"names":[str]?,"width":n=160,"columns":n=4,"path":str?}"#,
            preset_thumbnails,
        ),
        query("media.colorInfo", "Media Colour Info", r#"{"item":id}"#, color_info),
        spec("lut.import", "Import LUT…", &[], r#"{"path":str,"name":str?}"#, always, import),
        query("lut.list", "List LUTs", "{}", list),
        spec("lut.remove", "Remove LUT", &[], r#"{"id":str}"#, always, remove),
        query("lut.export", "Export LUT", r#"{"lut":"lib:<id>"|"builtin:<id>","path":str,"format":"cube"|"3dl"?}"#, export),
        spec(
            "color.setInputLut",
            "Set Input LUT",
            &[],
            r#"{"clip":id?,"master":item?,"effect":index?,"lut":"lib:<id>"|"builtin:<id>"|""?,"path":str?}"#,
            has_seq,
            |s, p| set_lut(s, p, "input_lut"),
        ),
        spec(
            "color.setLook",
            "Set Creative Look",
            &[],
            r#"{"clip":id?,"master":item?,"effect":index?,"lut":"lib:<id>"|"builtin:<id>"|""?,"path":str?}"#,
            has_seq,
            |s, p| set_lut(s, p, "look_lut"),
        ),
        spec(
            "color.applyMatch",
            "Apply Match",
            &[],
            r#"{"clip":id?,"effect":index?,"referenceTime":ticks?|"referenceFrame":n?|"referenceTimecode":str?,"faceDetection":bool=true}"#,
            has_seq,
            apply_match,
        ),
        spec("color.whiteBalance", "White Balance Selector", &[], r#"{"clip":id?,"effect":index?,"x":0..1,"y":0..1,"average":bool?}"#, has_seq, white_balance),
        spec(
            "color.hslKey",
            "HSL Secondary Key Eyedropper",
            &[],
            r#"{"clip":id?,"effect":index?,"x":0..1,"y":0..1,"mode":"set"|"add"|"remove","average":bool?}"#,
            has_seq,
            hsl_key,
        ),
        CommandSpec {
            id: "color.exportCube",
            label: "Export .cube…",
            menu: &[],
            shortcut: None,
            params: r#"{"clip":id?,"effect":index?,"path":str,"size":n=33}"#,
            enabled: has_seq,
            run: export_cube,
            journal: false,
        },
        spec(
            "color.curveSample",
            "Hue Curve Eyedropper",
            &[],
            r#"{"clip":id?,"effect":index?,"curve":"hue_vs_sat"|"hue_vs_hue"|"hue_vs_luma"|"luma_vs_sat"|"sat_vs_sat","x":0..1,"y":0..1,"average":bool?}"#,
            has_seq,
            curve_sample,
        ),
        spec("color.auto", "Auto Tone", &[], r#"{"clip":id?}"#, has_seq, auto_tone),
        spec(
            "color.hslPreset",
            "HSL Key Preset",
            &[],
            r#"{"clip":id?,"master":item?,"effect":index?,"preset":"red"|"yellow"|"green"|"cyan"|"blue"|"magenta"|"skin"}"#,
            has_seq,
            hsl_preset,
        ),
        spec("color.fastAuto", "Fast Color Corrector Auto Levels", &[], r#"{"clip":id,"effect":index,"mode":"black"|"contrast"|"white"}"#, has_seq, fast_auto),
        spec(
            "color.resetSection",
            "Reset Color Section",
            &[],
            r#"{"clip":id?,"master":item?,"effect":index?,"section":"basic"|"creative"|"curves"|"wheels"|"hsl"|"vignette"}"#,
            has_seq,
            reset_section,
        ),
        spec(
            "color.setSection",
            "Toggle Color Section",
            &[],
            r#"{"clip":id?,"master":item?,"effect":index?,"section":"basic"|"creative"|"curves"|"wheels"|"hsl"|"vignette","on":bool?}"#,
            has_seq,
            set_section,
        ),
    ]
}

fn import_lut(s: &mut Session, path: &str, name: Option<&str>) -> Result<(String, Value)> {
    let text = std::fs::read_to_string(path).map_err(|e| bad("lut.import", format!("{path}: {e}")))?;
    let fmt = LutFormat::from_path(path).ok_or_else(|| bad("lut.import", "expected a .cube, .3dl, .itx or .csp file"))?;
    let lut = Lut::parse(&text, Some(fmt)).map_err(|e| bad("lut.import", format!("{path}: {e}")))?;
    let stem = std::path::Path::new(path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "LUT".into());
    let name = name.map(str::to_string).unwrap_or(stem);
    // re-importing identical content reuses the entry
    if let Some(l) = s.project.luts.iter().find(|l| *l.text == *text) {
        return Ok((l.id.clone(), json!({"id": l.id, "ref": format!("lib:{}", l.id), "name": l.name, "reused": true})));
    }
    let info = json!({
        "size3d": lut.cube.as_ref().map(|c| c.size),
        "size1d": lut.shaper.as_ref().map(|c| c.size()),
        "title": lut.title,
    });
    let mut id = String::new();
    s.edit("Import LUT", |pr, _| {
        id = format!("lut{}", pr.alloc_id());
        pr.luts.push(ProjectLut {
            id: id.clone(),
            name: name.clone(),
            source_path: Some(path.to_string()),
            format: fmt.extension().into(),
            text: text.as_str().into(),
        });
        Ok(())
    })?;
    Ok((id.clone(), json!({"id": id, "ref": format!("lib:{id}"), "name": name, "lut": info})))
}

fn import(s: &mut Session, p: &Value) -> Result<Value> {
    let path = str_p(p, "path").ok_or_else(|| bad("lut.import", "need `path`"))?.to_string();
    Ok(import_lut(s, &path, str_p(p, "name"))?.1)
}

fn list(s: &mut Session, _: &Value) -> Result<Value> {
    let lib: Vec<Value> = s
        .project
        .luts
        .iter()
        .map(|l| json!({"id": l.id, "ref": format!("lib:{}", l.id), "name": l.name, "format": l.format, "source": l.source_path}))
        .collect();
    let builtin: Vec<Value> = assembly_render::luts::builtins()
        .iter()
        .map(|b| json!({"ref": format!("builtin:{}", b.id), "name": b.label, "input": assembly_render::luts::input_builtins().any(|i| i.id == b.id)}))
        .collect();
    Ok(json!({"library": lib, "builtin": builtin}))
}

fn remove(s: &mut Session, p: &Value) -> Result<Value> {
    let id = str_p(p, "id").ok_or_else(|| bad("lut.remove", "need `id`"))?.trim_start_matches("lib:").to_string();
    if !s.project.luts.iter().any(|l| l.id == id) {
        return Err(bad("lut.remove", format!("no LUT `{id}`")));
    }
    s.edit("Remove LUT", |pr, _| {
        pr.luts.retain(|l| l.id != id);
        Ok(())
    })?;
    Ok(Value::Null)
}

fn export(s: &mut Session, p: &Value) -> Result<Value> {
    let r = str_p(p, "lut").ok_or_else(|| bad("lut.export", "need `lut`"))?;
    let path = str_p(p, "path").ok_or_else(|| bad("lut.export", "need `path`"))?;
    let lut = assembly_render::luts::resolve(Some(&s.project), r).ok_or_else(|| bad("lut.export", format!("unknown LUT `{r}`")))?;
    let fmt = match str_p(p, "format") {
        Some("3dl") => LutFormat::ThreeDl,
        Some("cube") => LutFormat::Cube,
        Some(o) => return Err(bad("lut.export", format!("unknown format `{o}`"))),
        None => LutFormat::from_path(path).unwrap_or(LutFormat::Cube),
    };
    let text = match fmt {
        LutFormat::Cube | LutFormat::Itx => lut.to_cube(),
        LutFormat::ThreeDl => lut.to_3dl().map_err(|e| bad("lut.export", e))?,
        LutFormat::Csp => return Err(bad("lut.export", "export as .cube or .3dl")),
    };
    std::fs::write(path, &text).map_err(|e| bad("lut.export", format!("{path}: {e}")))?;
    Ok(json!({"path": path, "bytes": text.len()}))
}

/// The target clip and the index of its colour grade effect (applying colour grade when missing).
pub(crate) fn lumetri_clip(s: &mut Session, p: &Value, cmd: &str) -> Result<(ClipId, usize)> {
    lumetri_target(s, p, cmd, true)
}

fn lumetri_target(s: &mut Session, p: &Value, cmd: &str, add: bool) -> Result<(ClipId, usize)> {
    if p.get("master").is_some() {
        return Err(bad(cmd, "works on a sequence clip's Color Grade only (not the master clip)"));
    }
    let seq = s.active_sequence().ok_or_else(|| bad(cmd, "no active sequence"))?;
    let video = |c: &ClipId| seq.find_item(*c).is_some_and(|(t, _)| seq.track(t).is_some_and(|t| t.kind == TrackKind::Video));
    let has = |c: &ClipId| seq.find_item(*c).is_some_and(|(_, it)| it.effects.iter().any(|e| e.effect == "color_grade"));
    let clip = match clip_p(p, "clip") {
        Some(c) if video(&c) => c,
        Some(_) => return Err(bad(cmd, "not a video clip")),
        None => {
            let sel: Vec<ClipId> = s.state.selection.iter().copied().filter(video).collect();
            sel.iter().copied().find(has).or(sel.first().copied()).ok_or_else(|| bad(cmd, "select a video clip"))?
        }
    };
    if !has(&clip) {
        if !add {
            return Err(bad(cmd, "the clip has no Color Grade"));
        }
        s.execute("effects.apply", json!({"clips": [clip.0], "effect": "color_grade"}))?;
    }
    let seq = s.active_sequence().ok_or_else(|| bad(cmd, "no active sequence"))?;
    let (_, it) = seq.find_item(clip).ok_or_else(|| bad(cmd, "no such clip"))?;
    Ok((clip, instance(&it.effects, p, cmd)?))
}

/// `effect`: which colour grade instance (its index in the effect stack); default the first.
fn instance(effects: &[EffectInstance], p: &Value, cmd: &str) -> Result<usize> {
    match p.get("effect").filter(|v| !v.is_null()) {
        Some(v) => v
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| effects.get(*n).is_some_and(|e| e.effect == "color_grade"))
            .ok_or_else(|| bad(cmd, "`effect` is not a Color Grade on this clip")),
        None => effects.iter().position(|e| e.effect == "color_grade").ok_or_else(|| bad(cmd, "no Color Grade")),
    }
}

/// Whose colour grade a command edits: a sequence clip's or a master clip's (CLR-045).
#[derive(Clone, Copy)]
enum Target {
    Clip(ClipId),
    Master(ItemId),
}

impl Target {
    /// `{"clip": id}` or `{"master": id}` merged into a command's result.
    fn json(self, mut v: Value) -> Value {
        let (k, id) = match self {
            Target::Clip(c) => ("clip", c.0),
            Target::Master(i) => ("master", i.0),
        };
        v[k] = json!(id);
        v
    }
}

/// `master` (a project item: its own colour grade, added when missing) or else `lumetri_clip`.
fn edit_target(s: &mut Session, p: &Value, cmd: &str) -> Result<(Target, usize)> {
    let Some(m) = p.get("master") else {
        return lumetri_clip(s, p, cmd).map(|(c, i)| (Target::Clip(c), i));
    };
    let id = ItemId(m.as_u64().ok_or_else(|| bad(cmd, "`master` must be a project item id"))?);
    let has = s.project.item(id).ok_or_else(|| bad(cmd, "no such project item"))?.effects.iter().any(|e| e.effect == "color_grade");
    if !has {
        s.execute("effects.apply", json!({"master": id.0, "effect": "color_grade"}))?;
    }
    let effects = &s.project.item(id).ok_or_else(|| bad(cmd, "no such project item"))?.effects;
    Ok((Target::Master(id), instance(effects, p, cmd)?))
}

fn target_effect(s: &Session, t: Target, idx: usize) -> Option<&EffectInstance> {
    match t {
        Target::Clip(c) => s.active_sequence()?.find_item(c)?.1.effects.get(idx),
        Target::Master(i) => s.project.item(i)?.effects.get(idx),
    }
}

/// One undo step changing the target's colour grade instance `idx`.
fn edit_lumetri(s: &mut Session, t: Target, idx: usize, label: &str, f: impl FnOnce(&mut EffectInstance)) -> Result<()> {
    match t {
        Target::Clip(clip) => s.edit_sequence(label, |q, _, _| {
            let (_, it) = q.find_item_mut(clip).ok_or(assembly_edit::EditError::NoItem(clip))?;
            f(it.effects.get_mut(idx).ok_or_else(|| bad("color_grade", "no Color Grade"))?);
            Ok(())
        }),
        Target::Master(id) => s.edit(label, |pr, _| {
            f(pr.item_mut(id).and_then(|pi| pi.effects.get_mut(idx)).ok_or_else(|| bad("color_grade", "no Color Grade"))?);
            Ok(())
        }),
    }
}

/// Set a colour grade parameter (inserting it when an older project's instance lacks it).
fn set_lumetri_param(s: &mut Session, t: Target, idx: usize, param: &str, v: ParamValue, label: &str) -> Result<()> {
    edit_lumetri(s, t, idx, label, |e| e.params.entry(param.to_string()).or_insert_with(|| assembly_project::Param::new(v.clone())).value = v.clone())
}

fn set_lut(s: &mut Session, p: &Value, param: &str) -> Result<Value> {
    let cmd = if param == "input_lut" { "color.setInputLut" } else { "color.setLook" };
    let r = match (str_p(p, "path"), str_p(p, "lut")) {
        (Some(path), _) => {
            let path = path.to_string();
            format!("lib:{}", import_lut(s, &path, None)?.0)
        }
        (None, Some(r)) => r.to_string(),
        (None, None) => String::new(),
    };
    if !r.is_empty() && assembly_render::luts::resolve(Some(&s.project), &r).is_none() {
        return Err(bad(cmd, format!("unknown LUT `{r}`")));
    }
    let (t, idx) = edit_target(s, p, cmd)?;
    set_lumetri_param(s, t, idx, param, ParamValue::Text(r.clone()), if param == "input_lut" { "Input LUT" } else { "Creative Look" })?;
    Ok(t.json(json!({"lut": r, "name": assembly_render::luts::label(Some(&s.project), &r)})))
}

/// A section name → its enable switch parameter.
fn section_switch(cmd: &str, sec: &str) -> Result<&'static str> {
    Ok(match sec.to_ascii_lowercase().as_str() {
        "basic" | "basic correction" => "basic_on",
        "creative" => "creative_on",
        "curves" => "curves_on",
        "wheels" | "color wheels" | "color wheels & match" => "wheels_on",
        "hsl" | "hsl secondary" => "hsl_on",
        "vignette" => "vignette_on",
        o => return Err(bad(cmd, format!("unknown section `{o}`"))),
    })
}

/// Set several colour grade parameters (static values, keyframes cleared) in one undo step.
fn set_lumetri_params(s: &mut Session, t: Target, idx: usize, values: &[(&str, ParamValue)], label: &str) -> Result<()> {
    edit_lumetri(s, t, idx, label, |e| {
        for (k, v) in values {
            let prm = e.params.entry(k.to_string()).or_insert_with(|| assembly_project::Param::new(v.clone()));
            prm.keyframes.clear();
            prm.value = v.clone();
        }
    })
}

/// Basic ▸ White Balance Selector: sample the colour grade input at (x, y) of the Program frame and
/// set Temperature and Tint so that colour renders neutral (the inverse of the render's gains).
fn white_balance(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "color.whiteBalance";
    let uv = |k| {
        crate::commands::f64_p(p, k).filter(|v| v.is_finite() && (0.0..1.0).contains(v)).ok_or_else(|| bad(cmd, "Sample coordinates must be inside the frame"))
    };
    let (x, y) = (uv("x")?, uv("y")?);
    let (clip, idx) = lumetri_clip(s, p, cmd)?;
    let project = crate::color_pick::isolated(s, clip, idx, None)?;
    let c = crate::color_pick::sample(s, &project, x, y, bool_p(p, "average").unwrap_or(false))?.map(assembly_color::srgb_to_linear);
    let (temp, tint) = neutral_temp_tint(c).ok_or_else(|| bad(cmd, "Sample a brighter, unclipped area"))?;
    let values = [("temperature", ParamValue::Float(temp)), ("tint", ParamValue::Float(tint)), ("basic_on", ParamValue::Bool(true))];
    set_lumetri_params(s, Target::Clip(clip), idx, &values, "White Balance")?;
    Ok(json!({"clip": clip.0, "sample": c, "temperature": temp, "tint": tint}))
}

/// Temperature / Tint (−100…100) that make linear `c` neutral under the colour grade render's white
/// balance gains `[1 + 0.35 t, 1 − 0.3 n, 1 − 0.35 t]`.
pub(crate) fn neutral_temp_tint(c: [f32; 3]) -> Option<(f64, f64)> {
    let [r, g, b] = c.map(f64::from);
    if r + b < 1e-4 || g < 1e-4 {
        return None;
    }
    let t = ((b - r) / (0.35 * (r + b))).clamp(-1.0, 1.0);
    let target = r * (1.0 + 0.35 * t);
    let n = ((1.0 - target / g) / 0.3).clamp(-1.0, 1.0);
    let round = |v: f64| (v * 1000.0).round() / 10.0;
    Some((round(t), round(n)))
}

/// HSL Secondary ▸ Key eyedroppers: sample the picture as HSL Secondary sees it (this colour grade
/// with its HSL section off) and set the key around the colour, add it to the key or remove it.
fn hsl_key(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "color.hslKey";
    let mode = match str_p(p, "mode").unwrap_or("set") {
        "set" => KeyEdit::Set,
        "add" => KeyEdit::Add,
        "remove" => KeyEdit::Remove,
        o => return Err(bad(cmd, format!("unknown mode `{o}` (set, add or remove)"))),
    };
    let uv = |k| {
        crate::commands::f64_p(p, k).filter(|v| v.is_finite() && (0.0..1.0).contains(v)).ok_or_else(|| bad(cmd, "Sample coordinates must be inside the frame"))
    };
    let (x, y) = (uv("x")?, uv("y")?);
    let (clip, idx) = lumetri_clip(s, p, cmd)?;
    let seq = s.state.active_sequence.ok_or_else(|| bad(cmd, "no active sequence"))?;
    let mut project = crate::color_pick::isolated(s, clip, idx, None)?;
    if let Some(e) = std::sync::Arc::make_mut(&mut project).sequence_mut(seq).and_then(|q| q.find_item_mut(clip)).and_then(|(_, it)| it.effects.get_mut(idx)) {
        e.enabled = true;
        e.params.insert("hsl_on".into(), assembly_project::Param::new(ParamValue::Bool(false)));
    }
    let c = crate::color_pick::sample(s, &project, x, y, bool_p(p, "average").unwrap_or(false))?;
    let hsl = assembly_color::rgb_to_hsl(c[0], c[1], c[2]).map(f64::from);
    let q = s.active_sequence().ok_or_else(|| bad(cmd, "no active sequence"))?;
    let e = q.find_item(clip).and_then(|(_, it)| it.effects.get(idx)).ok_or_else(|| bad(cmd, "no Color Grade"))?;
    const IDS: [&str; 6] = ["hsl_hue", "hsl_hue_range", "hsl_sat_min", "hsl_sat_max", "hsl_luma_min", "hsl_luma_max"];
    let t = s.playhead();
    let cur = IDS.map(|k| e.f64_at(k, t));
    let key = key_edit(mode, [hsl[0] * 360.0, hsl[1] * 100.0, hsl[2] * 100.0], cur);
    let mut values: Vec<(&str, ParamValue)> = IDS.iter().zip(key).map(|(k, v)| (*k, ParamValue::Float((v * 10.0).round() / 10.0))).collect();
    values.push(("hsl_on", ParamValue::Bool(true)));
    set_lumetri_params(s, Target::Clip(clip), idx, &values, "HSL Key")?;
    Ok(json!({"clip": clip.0, "sample": {"hue": hsl[0] * 360.0, "saturation": hsl[1] * 100.0, "luma": hsl[2] * 100.0}, "key": key}))
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum KeyEdit {
    Set,
    Add,
    Remove,
}

/// The HSL key `[hue°, hue range°, sat min, sat max, luma min, luma max]` after a sample
/// `[hue°, sat, luma]` (0…100) is set as, added to or removed from it.
pub(crate) fn key_edit(mode: KeyEdit, [h, sat, l]: [f64; 3], cur: [f64; 6]) -> [f64; 6] {
    // past the default Soften width (20 → 6 units), so an added colour is fully inside the key
    const MARGIN: f64 = 10.0;
    let [c, r, smin, smax, lmin, lmax] = cur;
    // signed hue offset of the sample from the centre, −180…180
    let d = (h - c + 540.0).rem_euclid(360.0) - 180.0;
    let wrap = |v: f64| v.rem_euclid(360.0);
    let out = match mode {
        KeyEdit::Set => [h, 30.0, sat - 25.0, sat + 25.0, l - 25.0, l + 25.0],
        KeyEdit::Add => {
            let (hue, range) = if d.abs() + MARGIN <= r / 2.0 {
                (c, r)
            } else {
                // the arc from the far edge to just past the sample
                let w = (r / 2.0 + d.abs() + MARGIN).min(180.0);
                (wrap(c + d.signum() * (w / 2.0 - r / 2.0)), w)
            };
            [hue, range, smin.min(sat - MARGIN), smax.max(sat + MARGIN), lmin.min(l - MARGIN), lmax.max(l + MARGIN)]
        }
        KeyEdit::Remove => {
            let (hue, range) = if d.abs() >= r / 2.0 {
                (c, r)
            } else {
                // keep the side away from the sample
                let w = (r / 2.0 - d.abs() - MARGIN).max(1.0);
                (wrap(c - d.signum() * (r / 2.0 - w / 2.0)), w)
            };
            // move the nearer end of each range past the sample
            let cut = |lo: f64, hi: f64, v: f64| {
                if v < lo || v > hi {
                    (lo, hi)
                } else if v - lo < hi - v {
                    (v + MARGIN, hi)
                } else {
                    (lo, v - MARGIN)
                }
            };
            let (smin, smax) = cut(smin, smax, sat);
            let (lmin, lmax) = cut(lmin, lmax, l);
            [hue, range, smin, smax, lmin, lmax]
        }
    };
    let [hue, range, a, b, c2, d2] = out;
    let p = |v: f64| v.clamp(0.0, 100.0);
    [wrap(hue), range.clamp(1.0, 180.0), p(a), p(b), p(c2), p(d2)]
}

/// Colour grade panel menu ▸ Export .cube: the grade at the playhead baked into a 3D LUT (Rec. 709
/// display-referred in and out). Spatial parts (Vignette, Sharpen, HSL Denoise / Blur / Sharpen) cannot be a
/// LUT and are left out.
fn export_cube(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "color.exportCube";
    let path = str_p(p, "path").ok_or_else(|| bad(cmd, "need `path`"))?.to_string();
    let size = p.get("size").and_then(Value::as_u64).unwrap_or(33);
    if !(2..=65).contains(&size) {
        return Err(bad(cmd, "`size` must be 2…65"));
    }
    let (clip, idx) = lumetri_target(s, p, cmd, false)?;
    let q = s.active_sequence().ok_or_else(|| bad(cmd, "no active sequence"))?;
    if q.settings.color.working.is_hdr() {
        return Err(bad(cmd, "Export .cube supports Rec. 709 sequences"));
    }
    let (_, it) = q.find_item(clip).ok_or_else(|| bad(cmd, "no such clip"))?;
    let t = it.source_time_at(s.playhead().clamp(it.start, it.end() - assembly_time::Tick(1)));
    let mut e = it.effects.get(idx).cloned().ok_or_else(|| bad(cmd, "no Color Grade"))?;
    for (k, v) in [
        ("vignette_on", ParamValue::Bool(false)),
        ("sharpen", ParamValue::Float(0.0)),
        ("hsl_denoise", ParamValue::Float(0.0)),
        ("hsl_blur", ParamValue::Float(0.0)),
        ("hsl_sharpen", ParamValue::Float(0.0)),
    ] {
        let prm = e.params.entry(k.to_string()).or_insert_with(|| assembly_project::Param::new(v.clone()));
        prm.keyframes.clear();
        prm.value = v;
    }
    let name = it.name.clone();
    let mut lut = assembly_color::Lut3d::identity(size as usize);
    let mut img = assembly_render::Image::new(lut.data.len(), 1);
    for (px, c) in img.px.chunks_exact_mut(4).zip(&lut.data) {
        px.copy_from_slice(&[assembly_color::srgb_to_linear(c[0]), assembly_color::srgb_to_linear(c[1]), assembly_color::srgb_to_linear(c[2]), 1.0]);
    }
    let cx = assembly_render::effects::FxCtx {
        t,
        px_scale: 1.0,
        seconds: 0.0,
        timecode: "",
        clip_name: &name,
        project: Some(&s.project),
        env: None,
        working: WorkingSpace::Rec709,
        unclamped: false,
    };
    assembly_render::effects::apply(&mut img, &e, &cx);
    for (c, px) in lut.data.iter_mut().zip(img.px.chunks_exact(4)) {
        *c = [px[0], px[1], px[2]].map(|v| assembly_color::linear_to_srgb(v.max(0.0)).clamp(0.0, 1.0));
    }
    lut.title = format!("{name} grade");
    let text = lut.to_cube();
    std::fs::write(&path, &text).map_err(|e| bad(cmd, format!("{path}: {e}")))?;
    Ok(json!({"path": path, "size": size, "bytes": text.len()}))
}

/// Curves ▸ hue / saturation curve eyedropper: sample the picture as the curves see it (this
/// Colour grade with Curves and HSL Secondary off) and add three points on the curve: at the sampled
/// hue (or luma / saturation) and one either side, on the curve's current shape, ready to drag.
fn curve_sample(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "color.curveSample";
    let curve = str_p(p, "curve").ok_or_else(|| bad(cmd, "need `curve`"))?;
    let axis = match curve {
        "hue_vs_sat" | "hue_vs_hue" | "hue_vs_luma" => 0,
        "sat_vs_sat" => 1,
        "luma_vs_sat" => 2,
        o => return Err(bad(cmd, format!("`{o}` has no eyedropper"))),
    };
    let uv = |k| {
        crate::commands::f64_p(p, k).filter(|v| v.is_finite() && (0.0..1.0).contains(v)).ok_or_else(|| bad(cmd, "Sample coordinates must be inside the frame"))
    };
    let (x, y) = (uv("x")?, uv("y")?);
    let (clip, idx) = lumetri_clip(s, p, cmd)?;
    let seq = s.state.active_sequence.ok_or_else(|| bad(cmd, "no active sequence"))?;
    let mut project = crate::color_pick::isolated(s, clip, idx, None)?;
    if let Some(e) = std::sync::Arc::make_mut(&mut project).sequence_mut(seq).and_then(|q| q.find_item_mut(clip)).and_then(|(_, it)| it.effects.get_mut(idx)) {
        e.enabled = true;
        for k in ["curves_on", "hsl_on"] {
            e.params.insert(k.into(), assembly_project::Param::new(ParamValue::Bool(false)));
        }
    }
    let c = crate::color_pick::sample(s, &project, x, y, bool_p(p, "average").unwrap_or(false))?;
    let at = assembly_color::rgb_to_hsl(c[0], c[1], c[2])[axis];
    let q = s.active_sequence().ok_or_else(|| bad(cmd, "no active sequence"))?;
    let cur: Vec<[f32; 2]> = q
        .find_item(clip)
        .and_then(|(_, it)| it.effects.get(idx))
        .and_then(|e| e.param(curve))
        .and_then(|v| v.value.as_curve().map(|c| c.to_vec()))
        .unwrap_or_default();
    let pts = add_curve_points(&cur, at, axis == 0);
    set_lumetri_params(s, Target::Clip(clip), idx, &[(curve, ParamValue::Curve(pts.clone())), ("curves_on", ParamValue::Bool(true))], "Curve Eyedropper")?;
    Ok(json!({"clip": clip.0, "curve": curve, "at": at, "points": pts}))
}

/// `pts` plus three points at `at` and ±0.08 around it, on the curve's current (piecewise
/// linear) shape; `wrap`: a hue curve (x wraps around 0…1). Neutral (no points) is y = 0.5.
pub(crate) fn add_curve_points(pts: &[[f32; 2]], at: f32, wrap: bool) -> Vec<[f32; 2]> {
    let mut sorted: Vec<[f32; 2]> = pts.iter().copied().filter(|p| p.iter().all(|v| v.is_finite())).collect();
    sorted.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let value = |x: f32| -> f32 {
        let (Some(first), Some(last)) = (sorted.first(), sorted.last()) else { return 0.5 };
        let mut ext = Vec::with_capacity(sorted.len() + 2);
        if wrap {
            ext.push([last[0] - 1.0, last[1]]);
        }
        ext.extend_from_slice(&sorted);
        if wrap {
            ext.push([first[0] + 1.0, first[1]]);
        }
        match ext.windows(2).find(|w| x >= w[0][0] && x <= w[1][0]) {
            Some(w) if w[1][0] - w[0][0] > 1e-6 => w[0][1] + (w[1][1] - w[0][1]) * (x - w[0][0]) / (w[1][0] - w[0][0]),
            Some(w) => w[0][1],
            None => match (ext.first(), ext.last()) {
                (Some(f), _) if x < f[0] => f[1],
                (_, Some(l)) => l[1],
                _ => 0.5,
            },
        }
    };
    let xs = [at - 0.08, at, at + 0.08].map(|x| if wrap { x.rem_euclid(1.0) } else { x.clamp(0.0, 1.0) });
    let new: Vec<[f32; 2]> = xs.iter().map(|&x| [x, value(x)]).collect();
    let mut out: Vec<[f32; 2]> = sorted.into_iter().filter(|p| new.iter().all(|n| (n[0] - p[0]).abs() > 0.02)).collect();
    out.extend(new);
    out.sort_by(|a, b| a[0].total_cmp(&b[0]));
    out.dedup_by(|a, b| (a[0] - b[0]).abs() < 1e-4);
    out
}

/// Basic ▸ Auto: Exposure puts the frame's median at mid grey, Whites / Blacks stretch its
/// 0.5 % / 99.5 % luma to the ends; Contrast, Highlights and Shadows return to 0.
fn auto_tone(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "color.auto";
    let (clip, idx) = lumetri_clip(s, p, cmd)?;
    let project = crate::color_pick::isolated(s, clip, idx, None)?;
    let image = crate::color_pick::render_input(s, &project)?;
    let (exposure, whites, blacks) = auto_tone_values(&image).ok_or_else(|| bad(cmd, "The frame has no picture to analyse"))?;
    let f = ParamValue::Float;
    let values = [
        ("exposure", f(exposure)),
        ("contrast", f(0.0)),
        ("highlights", f(0.0)),
        ("shadows", f(0.0)),
        ("whites", f(whites)),
        ("blacks", f(blacks)),
        ("basic_on", ParamValue::Bool(true)),
    ];
    set_lumetri_params(s, Target::Clip(clip), idx, &values, "Auto Tone")?;
    Ok(json!({"clip": clip.0, "exposure": exposure, "whites": whites, "blacks": blacks}))
}

/// HSL Secondary key presets (CLR-051): (name, hue centre °, hue range °, sat min/max, luma
/// min/max). Our own starting keys, not the vendor's numbers.
pub(crate) const HSL_PRESETS: [(&str, f64, f64, [f64; 2], [f64; 2]); 7] = [
    ("red", 0.0, 30.0, [20.0, 100.0], [5.0, 95.0]),
    ("yellow", 60.0, 30.0, [20.0, 100.0], [5.0, 95.0]),
    ("green", 120.0, 30.0, [20.0, 100.0], [5.0, 95.0]),
    ("cyan", 180.0, 30.0, [20.0, 100.0], [5.0, 95.0]),
    ("blue", 240.0, 30.0, [20.0, 100.0], [5.0, 95.0]),
    ("magenta", 300.0, 30.0, [20.0, 100.0], [5.0, 95.0]),
    ("skin", 22.0, 18.0, [15.0, 60.0], [20.0, 85.0]),
];

/// HSL Secondary ▸ a key preset swatch: sets the key's hue / saturation / luma ranges (turns
/// HSL Secondary on), one undo step.
fn hsl_preset(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "color.hslPreset";
    let name = str_p(p, "preset").unwrap_or_default();
    let (_, hue, range, sat, luma) =
        HSL_PRESETS.iter().find(|k| k.0 == name).copied().ok_or_else(|| bad(cmd, "`preset` must be red, yellow, green, cyan, blue, magenta or skin"))?;
    let (t, idx) = edit_target(s, p, cmd)?;
    let f = ParamValue::Float;
    let values = [
        ("hsl_hue", f(hue)),
        ("hsl_hue_range", f(range)),
        ("hsl_sat_min", f(sat[0])),
        ("hsl_sat_max", f(sat[1])),
        ("hsl_luma_min", f(luma[0])),
        ("hsl_luma_max", f(luma[1])),
        ("hsl_on", ParamValue::Bool(true)),
    ];
    set_lumetri_params(s, t, idx, &values, "HSL Key Preset")?;
    Ok(t.json(json!({"preset": name})))
}

/// Fast Color Corrector / Three-Way Color Corrector ▸ Auto Black Level / Auto Contrast / Auto White
/// Level: Input Black (and /
/// or Input White) move to the frame's 0.5 % / 99.5 % display luma as the effect sees it (our own
/// rule), one undo step.
fn fast_auto(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "color.fastAuto";
    let clip = clip_p(p, "clip").ok_or_else(|| bad(cmd, "need `clip`"))?;
    let idx = crate::commands::u64_p(p, "effect").and_then(|i| usize::try_from(i).ok()).ok_or_else(|| bad(cmd, "need `effect`"))?;
    let (black, white, label) = match str_p(p, "mode") {
        Some("black") => (true, false, "Auto Black Level"),
        Some("contrast") => (true, true, "Auto Contrast"),
        Some("white") => (false, true, "Auto White Level"),
        _ => return Err(bad(cmd, "`mode` must be black, contrast or white")),
    };
    let is_cc = s
        .active_sequence()
        .and_then(|q| q.find_item(clip))
        .and_then(|(_, it)| it.effects.get(idx))
        .is_some_and(|e| matches!(e.effect.as_str(), "fast_color_corrector" | "three_way_color_corrector"));
    if !is_cc {
        return Err(bad(cmd, "the effect is not a Fast or Three-Way Color Corrector"));
    }
    let project = crate::color_pick::isolated(s, clip, idx, None)?;
    let image = crate::color_pick::render_input(s, &project)?;
    let (lo, hi) = display_luma_range(&image).ok_or_else(|| bad(cmd, "The frame has no picture to analyse"))?;
    if black && white && hi - lo < 2.0 {
        return Err(bad(cmd, "The frame is flat: nothing to stretch"));
    }
    let mut values = Vec::new();
    if black {
        values.push(("input_black", ParamValue::Float(lo)));
    }
    if white {
        values.push(("input_white", ParamValue::Float(hi)));
    }
    set_lumetri_params(s, Target::Clip(clip), idx, &values, label)?;
    Ok(json!({"clip": clip.0, "inputBlack": black.then_some(lo), "inputWhite": white.then_some(hi)}))
}

/// The 0.5 % / 99.5 % display-encoded luma (0…255) of a linear premultiplied frame.
fn display_luma_range(img: &assembly_render::Image) -> Option<(f64, f64)> {
    let mut l: Vec<f32> = img
        .px
        .chunks_exact(4)
        .step_by(4)
        .filter(|p| p[3] > 1e-3)
        .map(|p| assembly_color::linear_to_srgb(((0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]) / p[3]).max(0.0)))
        .filter(|v| v.is_finite())
        .collect();
    if l.is_empty() {
        return None;
    }
    l.sort_by(f32::total_cmp);
    let at = |q: f64| l.get(((l.len() - 1) as f64 * q).round() as usize).copied().unwrap_or(0.0).clamp(0.0, 1.0) as f64 * 255.0;
    Some(((at(0.005)).round(), (at(0.995)).round()))
}

/// (exposure stops, whites, blacks) for a linear premultiplied frame; `None` if fully transparent.
pub(crate) fn auto_tone_values(img: &assembly_render::Image) -> Option<(f64, f64, f64)> {
    let (lo, median, hi) = tone_stats(img)?;
    let median = median.max(1e-4);
    let exposure = ((0.18 / median).log2()).clamp(-2.0, 2.0);
    let k = 2f64.powf(exposure);
    let enc = |v: f64| assembly_color::linear_to_srgb((v * k) as f32) as f64;
    let (lo, hi) = (enc(lo), enc(hi));
    // render: whites map 1 − 0.15·w to 1, blacks map −0.15·b to 0
    let whites = ((1.0 - hi) / 0.15 * 100.0).clamp(-100.0, 100.0).round();
    let blacks = (-lo / 0.15 * 100.0).clamp(-100.0, 100.0).round();
    Some(((exposure * 10.0).round() / 10.0, whites, blacks))
}

/// Linear luma of the frame's 0.5 % / 50 % / 99.5 % pixels (transparent pixels ignored).
pub(crate) fn tone_stats(img: &assembly_render::Image) -> Option<(f64, f64, f64)> {
    // ponytail: every 4th pixel is plenty for percentiles; full sort is fine at preview sizes
    let mut l: Vec<f32> = img
        .px
        .chunks_exact(4)
        .step_by(4)
        .filter(|p| p[3] > 1e-3)
        .map(|p| (0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]) / p[3])
        .filter(|v| v.is_finite())
        .collect();
    if l.is_empty() {
        return None;
    }
    l.sort_by(f32::total_cmp);
    let at = |q: f64| l.get(((l.len() - 1) as f64 * q).round() as usize).copied().unwrap_or(0.0).max(0.0) as f64;
    Some((at(0.005), at(0.5), at(0.995)))
}

/// A section's Reset: every parameter of the section back to its default (its switch and
/// LUT choices stay as they are).
fn reset_section(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "color.resetSection";
    let sec = str_p(p, "section").ok_or_else(|| bad(cmd, "need `section`"))?;
    let switch = section_switch(cmd, sec)?;
    let def = assembly_project::find_effect("color_grade").ok_or_else(|| bad(cmd, "no Color Grade"))?;
    let group = def.param(switch).and_then(|d| d.group).ok_or_else(|| bad(cmd, "unknown section"))?;
    let values: Vec<(&str, ParamValue)> = def
        .params
        .iter()
        .filter(|d| d.group == Some(group) && d.id != switch && !matches!(d.default, ParamValue::Text(_)))
        .map(|d| (d.id, d.default.clone()))
        .collect();
    let (t, idx) = edit_target(s, p, cmd)?;
    set_lumetri_params(s, t, idx, &values, &format!("Reset {group}"))?;
    Ok(t.json(json!({"section": group, "params": values.iter().map(|(k, _)| *k).collect::<Vec<_>>()})))
}

fn set_section(s: &mut Session, p: &Value) -> Result<Value> {
    let sec = str_p(p, "section").ok_or_else(|| bad("color.setSection", "need `section`"))?;
    let param = section_switch("color.setSection", sec)?;
    let (t, idx) = edit_target(s, p, "color.setSection")?;
    let cur = target_effect(s, t, idx).and_then(|e| e.param(param)).and_then(|v| v.value.as_bool()).unwrap_or(param != "hsl_on");
    let v = bool_p(p, "on").unwrap_or(!cur);
    set_lumetri_param(s, t, idx, param, ParamValue::Bool(v), "Color Section")?;
    Ok(t.json(json!({"param": param, "on": v})))
}

fn color_settings(s: &mut Session, p: &Value) -> Result<Value> {
    let id = s.state.active_sequence.ok_or_else(|| bad("sequence.colorSettings", "no active sequence"))?;
    let ws = match str_p(p, "workingSpace") {
        Some(w) => Some(WorkingSpace::parse(w).ok_or_else(|| bad("sequence.colorSettings", format!("unknown working space `{w}`")))?),
        None => None,
    };
    let (wide, tone) = (bool_p(p, "wideGamut"), bool_p(p, "autoToneMap"));
    let cur = s.project.sequence(id).map(|q| q.settings.color).unwrap_or_default();
    let changed = ws.is_some_and(|w| w != cur.working) || wide.is_some_and(|v| v != cur.wide_gamut) || tone.is_some_and(|v| v != cur.auto_tone_map);
    if changed {
        s.edit("Sequence Color Settings", |pr, _| {
            let q = pr.sequence_mut(id).ok_or_else(|| bad("sequence.colorSettings", "no sequence"))?;
            let c = &mut q.settings.color;
            if let Some(w) = ws {
                c.working = w;
            }
            if let Some(v) = wide {
                c.wide_gamut = v;
            }
            if let Some(v) = tone {
                c.auto_tone_map = v;
            }
            q.settings.working_space = c.working.label().into();
            Ok(())
        })?;
    }
    let c = s.project.sequence(id).map(|q| q.settings.color).unwrap_or_default();
    Ok(json!({"workingSpace": c.working.id(), "label": c.working.label(), "wideGamut": c.wide_gamut, "autoToneMap": c.auto_tone_map}))
}

fn has_footage(s: &Session) -> std::result::Result<(), String> {
    if footage_targets(s, &Value::Null).is_empty() { Err("select footage in the Project panel or clips in the timeline".into()) } else { Ok(()) }
}

/// Media items addressed by `items`, else the Project panel selection, else the media of the
/// selected timeline clips.
pub(crate) fn footage_targets(s: &Session, p: &Value) -> Vec<ItemId> {
    let media = |i: &ItemId| s.project.item(*i).is_some_and(|it| matches!(it.kind, ItemKind::Media(_)));
    if let Some(a) = p.get("items").and_then(Value::as_array) {
        return a.iter().filter_map(Value::as_u64).map(ItemId).filter(media).collect();
    }
    let mut v: Vec<ItemId> = s.state.project_selection.iter().copied().filter(media).collect();
    if v.is_empty()
        && let Some(q) = s.active_sequence()
    {
        for c in &s.state.selection {
            if let Some((_, it)) = q.find_item(*c)
                && media(&it.item)
                && !v.contains(&it.item)
            {
                v.push(it.item);
            }
        }
    }
    v
}

fn interpret(s: &mut Session, p: &Value) -> Result<Value> {
    let items = footage_targets(s, p);
    if items.is_empty() {
        return Err(bad("clip.interpretFootage", "no footage selected"));
    }
    let flag = |k: &str| match p.get(k) {
        None => Ok(None),
        Some(v) => v.as_bool().map(Some).ok_or_else(|| bad("clip.interpretFootage", format!("`{k}` must be a boolean"))),
    };
    let (ignore, invert) = (flag("ignoreAlpha")?, flag("invertAlpha")?);
    // Frame Rate: Some(None) = use the file's rate, Some(Some(r)) = assume r
    let rate = match p.get("frameRate") {
        None => None,
        Some(Value::String(f)) if f == "file" => Some(None),
        Some(v) => {
            let r = v.as_f64().filter(|f| f.is_finite() && *f > 0.0 && *f <= 1000.0).map(assembly_time::FrameRate::from_f64);
            match r.filter(|r| r.num > 0 && r.den > 0) {
                Some(r) => Some(Some(r)),
                None => return Err(bad("clip.interpretFootage", "`frameRate` must be \"file\" or a frame rate (0–1000 fps)")),
            }
        }
    };
    // Pixel Aspect Ratio: Some(None) = from the file (square), Some(Some((n, d))) = conform to n:d
    let par = match p.get("pixelAspect") {
        None => None,
        Some(Value::String(f)) if f == "file" => Some(None),
        Some(v) => {
            let nd = match v.as_array().map(|a| a.iter().map(Value::as_u64).collect::<Vec<_>>()).as_deref() {
                Some([Some(n), Some(d)]) => Some((*n, *d)),
                Some(_) => None,
                None => v.as_f64().filter(|x| x.is_finite()).map(|x| ((x * 10_000.0).round().max(0.0) as u64, 10_000)),
            };
            match nd.filter(|(n, d)| *n > 0 && *d > 0 && *n <= *d * 10 && *d <= *n * 10) {
                Some((n, d)) => {
                    let g = gcd(n, d);
                    Some(Some(((n / g).min(u32::MAX as u64) as u32, (d / g).min(u32::MAX as u64) as u32)))
                }
                None => return Err(bad("clip.interpretFootage", "`pixelAspect` must be \"file\", a ratio (0.1–10) or [num, den]")),
            }
        }
    };
    // None = leave the colour space as it is (only alpha / frame rate / pixel aspect change)
    let cs = match str_p(p, "colorSpace") {
        None if ignore.is_some() || invert.is_some() || rate.is_some() || par.is_some() => None,
        None => {
            return Err(bad(
                "clip.interpretFootage",
                "need `colorSpace` (auto or a colour space id), `ignoreAlpha`, `invertAlpha`, `frameRate` or `pixelAspect`",
            ));
        }
        Some("auto") | Some("") => Some(None),
        Some(c) => Some(Some(ColorSpace::parse(c).ok_or_else(|| bad("clip.interpretFootage", format!("unknown colour space `{c}`")))?)),
    };
    s.edit("Interpret Footage", |pr, _| {
        for i in &items {
            let mut rescale = None;
            let mut restretch = None;
            if let Some(ItemKind::Media(m)) = pr.item_mut(*i).map(|it| &mut it.kind) {
                if let Some(cs) = cs {
                    m.interpret.color_space = cs;
                }
                if let Some(v) = ignore {
                    m.interpret.ignore_alpha = v;
                }
                if let Some(v) = invert {
                    m.interpret.invert_alpha = v;
                }
                if let Some(v) = par {
                    let w0 = m.display_size().map_or(1, |d| d.0);
                    m.interpret.par = v;
                    let w1 = m.display_size().map_or(1, |d| d.0);
                    restretch = (w0 != w1).then_some(w1 as f64 / w0.max(1) as f64);
                }
                if let Some(r) = rate {
                    // re-time the clip's uses so they keep showing the same frames (PRJ-026)
                    let (n0, d0) = m.conform().unwrap_or((1, 1));
                    m.interpret.frame_rate = r;
                    let (n1, d1) = m.conform().unwrap_or((1, 1));
                    rescale = Some((n0.saturating_mul(d1), d0.saturating_mul(n1)));
                }
            }
            if let Some((n, d)) = rescale {
                pr.rescale_media_time(*i, n, d);
            }
            if let Some(k) = restretch {
                stretch_anchors(pr, *i, k);
            }
        }
        Ok(())
    })?;
    let cs = cs.flatten().map(|c| c.id()).unwrap_or("auto");
    Ok(
        json!({"items": items.iter().map(|i| i.0).collect::<Vec<_>>(), "colorSpace": cs, "ignoreAlpha": ignore, "invertAlpha": invert, "frameRate": rate.map(|r| r.map(|r| r.as_f64())), "pixelAspect": par.map(|v| v.map(|(n, d)| [n, d]))}),
    )
}

/// A new pixel aspect ratio widens the source by `k`: the Motion anchor (source pixels) of the
/// item's clips moves with it, so placed clips stay centred where they were.
/// ponytail: Motion anchor only, clips of the item itself (not its subclips); masks and other
/// source-space points keep their pixel x.
fn stretch_anchors(pr: &mut assembly_project::Project, item: ItemId, k: f64) {
    for it in pr.items.values_mut() {
        let ItemKind::Sequence(q) = &mut it.kind else { continue };
        for ti in q.video_tracks.iter_mut().flat_map(|t| &mut t.items).filter(|ti| ti.item == item) {
            let Some(p) = ti.effect_mut("motion").and_then(|e| e.params.get_mut("anchor")) else { continue };
            if let ParamValue::Vec2(v) = &mut p.value {
                v.x *= k;
            }
            for kf in &mut p.keyframes {
                if let ParamValue::Vec2(v) = &mut kf.value {
                    v.x *= k;
                }
            }
        }
    }
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a.max(1) } else { gcd(b, a % b) }
}

fn spaces(_: &mut Session, _: &Value) -> Result<Value> {
    let cs: Vec<Value> = ColorSpace::ALL
        .iter()
        .map(|c| json!({"id": c.id(), "label": c.label(), "hdr": c.is_hdr(), "log": c.is_log(), "gamut": format!("{:?}", c.gamut())}))
        .collect();
    let ws: Vec<Value> = WorkingSpace::ALL.iter().map(|w| json!({"id": w.id(), "label": w.label(), "hdr": w.is_hdr()})).collect();
    Ok(json!({"colorSpaces": cs, "workingSpaces": ws}))
}

fn color_info(s: &mut Session, p: &Value) -> Result<Value> {
    let id = item_p(p, "item").ok_or_else(|| bad("media.colorInfo", "need `item`"))?;
    let Some(ItemKind::Media(m)) = s.project.item(id).map(|i| &i.kind) else { return Err(bad("media.colorInfo", "not a media item")) };
    let detected = m.info.video.as_ref().map(|v| ColorSpace::from_info(&v.color));
    let effective = m.interpret.color_space.or(detected);
    Ok(json!({
        "detected": detected.map(|c| c.id()),
        "detectedLabel": detected.map(|c| c.label()),
        "metadata": m.info.video.as_ref().map(|v| json!({"transfer": format!("{:?}", v.color.transfer), "primaries": format!("{:?}", v.color.primaries), "matrix": format!("{:?}", v.color.matrix), "range": format!("{:?}", v.color.range)})),
        "override": m.interpret.color_space.map(|c| c.id()),
        "effective": effective.map(|c| c.id()),
        "effectiveLabel": effective.map(|c| c.label()),
        "hdr": effective.is_some_and(|c| c.is_hdr()),
        // mastering display / content light level and the peak tone mapping uses
        "hdrMetadata": m.info.video.as_ref().and_then(|v| v.hdr),
        "toneMapPeakNits": m.info.video.as_ref().and_then(|v| v.hdr.and_then(|h| h.peak_nits())),
    }))
}

fn presets_of(p: &Value) -> Vec<assembly_render::lumetri_presets::LumetriPreset> {
    let all = assembly_render::lumetri_presets::presets();
    let names: Option<Vec<String>> = p.get("names").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_lowercase)).collect());
    let folder = str_p(p, "folder");
    all.into_iter()
        .filter(|x| folder.is_none_or(|f| x.folder.eq_ignore_ascii_case(f)))
        .filter(|x| names.as_ref().is_none_or(|n| n.contains(&x.name.to_lowercase())))
        .collect()
}

fn list_presets(_: &mut Session, p: &Value) -> Result<Value> {
    let v: Vec<Value> = presets_of(p).iter().map(|x| json!({"folder": x.folder, "name": x.name, "description": x.description})).collect();
    Ok(json!({"folders": assembly_render::lumetri_presets::FOLDERS, "presets": v}))
}

/// Colour presets ▸ apply: a new colour grade configured as the preset on each video clip
/// (standard effects go before the intrinsic ones, like `effects.apply`).
fn apply_preset(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "color.applyPreset";
    let name = str_p(p, "name").ok_or_else(|| bad(cmd, "need `name`"))?;
    let preset = assembly_render::lumetri_presets::find(name).ok_or_else(|| bad(cmd, format!("no Color Preset `{name}`")))?;
    let clips = crate::commands::clips_p(s, p);
    if clips.is_empty() {
        return Err(bad(cmd, "select clips first"));
    }
    let inst = preset.instance();
    let n = s.edit_sequence(&format!("Apply {}", preset.name), |q, _, _| {
        let mut n = 0;
        for t in q.video_tracks.iter_mut() {
            for it in t.items.iter_mut().filter(|i| clips.contains(&i.id)) {
                let pos = it.effects.iter().position(|e| e.def().is_some_and(|d| d.intrinsic)).unwrap_or(it.effects.len());
                it.effects.insert(pos, inst.clone());
                n += 1;
            }
        }
        Ok(n)
    })?;
    if n == 0 {
        return Err(bad(cmd, "no video clips among the clips"));
    }
    Ok(json!({"preset": preset.name, "clips": n}))
}

fn preset_thumbnails(_: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "color.presetThumbnails";
    let presets = presets_of(p);
    if presets.is_empty() {
        return Err(bad(cmd, "no presets match"));
    }
    let w = p.get("width").and_then(Value::as_u64).unwrap_or(160).clamp(16, 1920) as usize;
    let h = (w * 9 / 16).max(9);
    let cols = p.get("columns").and_then(Value::as_u64).unwrap_or(4).clamp(1, 32) as usize;
    let img = assembly_render::lumetri_presets::grid(&presets, cols, w, h);
    let mut out = json!({"presets": presets.iter().map(|x| x.name).collect::<Vec<_>>(), "width": img.w, "height": img.h, "cell": [w, h], "columns": cols});
    if let Some(path) = str_p(p, "path") {
        let png = assembly_export::encode_png(img.over_black_rgba8(), img.w as u32, img.h as u32).map_err(|e| bad(cmd, e.to_string()))?;
        std::fs::write(path, png).map_err(|e| bad(cmd, format!("{path}: {e}")))?;
        out["path"] = json!(path);
    }
    Ok(out)
}

/// Colour grade ▸ Color Wheels & Match ▸ Apply Match (see `assembly_render::color_match`): match the
/// clip at the playhead to the sequence frame at the reference time. Sets the three wheels, their
/// lightness and Basic saturation in one undo step.
fn apply_match(s: &mut Session, p: &Value) -> Result<Value> {
    let (clip, idx) = lumetri_clip(s, p, "color.applyMatch")?;
    let seq_id = s.state.active_sequence.ok_or_else(|| bad("color.applyMatch", "no active sequence"))?;
    let reference_t = time_p(s, p, "reference").ok_or_else(|| bad("color.applyMatch", "need `referenceTime`, `referenceFrame` or `referenceTimecode`"))?;
    let skin = bool_p(p, "faceDetection").unwrap_or(true);
    let q = s.active_sequence().ok_or_else(|| bad("color.applyMatch", "no active sequence"))?;
    let (_, it) = q.find_item(clip).ok_or_else(|| bad("color.applyMatch", "no such clip"))?;
    let t = s.playhead().clamp(it.start, it.end() - assembly_time::Tick(1));
    if it.range().contains(reference_t) {
        return Err(bad("color.applyMatch", "the reference frame is inside the clip being matched; pick a frame from another shot"));
    }
    let base = it.effects[idx].clone();
    // the current shot as colour grade sees it: the clip with its colour grade switched off
    let mut probe = (*s.project).clone();
    if let Some((_, pi)) = probe.sequence_mut(seq_id).and_then(|q| q.find_item_mut(clip)) {
        pi.effects[idx].enabled = false;
    }
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let opts = assembly_render::RenderOptions { scale: 0.25, working_output: true, ..Default::default() };
    let current = assembly_render::render_clip(&probe, seq_id, clip, t, opts, &provider).ok_or_else(|| bad("color.applyMatch", "the clip has no picture"))?;
    let reference = assembly_render::render_sequence(&s.project, seq_id, reference_t, opts, &provider);
    let m = assembly_render::color_match::solve(&current, &reference, &base, skin);
    let v2 = |a: [f32; 2]| ParamValue::Vec2(assembly_geom::Vec2::new(a[0] as f64, a[1] as f64));
    let values = [
        ("wheel_shadows", v2(m.shadows)),
        ("wheel_midtones", v2(m.midtones)),
        ("wheel_highlights", v2(m.highlights)),
        ("wheel_shadows_l", ParamValue::Float(m.lightness[0] as f64)),
        ("wheel_midtones_l", ParamValue::Float(m.lightness[1] as f64)),
        ("wheel_highlights_l", ParamValue::Float(m.lightness[2] as f64)),
        ("saturation", ParamValue::Float(m.saturation as f64)),
        ("wheels_on", ParamValue::Bool(true)),
    ];
    s.edit_sequence("Apply Match", |q, _, _| {
        let (_, it) = q.find_item_mut(clip).ok_or(assembly_edit::EditError::NoItem(clip))?;
        let e = it.effects.get_mut(idx).ok_or_else(|| bad("color.applyMatch", "no Color Grade"))?;
        for (k, v) in &values {
            let prm = e.params.entry(k.to_string()).or_insert_with(|| assembly_project::Param::new(v.clone()));
            prm.keyframes.clear();
            prm.value = v.clone();
        }
        e.enabled = true;
        Ok(())
    })?;
    Ok(json!({
        "clip": clip.0,
        "shadows": m.shadows, "midtones": m.midtones, "highlights": m.highlights,
        "lightness": m.lightness, "saturation": m.saturation,
        "distanceBefore": m.before, "distanceAfter": m.after,
    }))
}

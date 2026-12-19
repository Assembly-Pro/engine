//! Effect-input eyedropper. Adapted from the motion engine's `effect.pickColor`:
//! isolate the selected clip before this effect; never sample UI overlays or keyed output.
use crate::{
    EngineError, Result, Session,
    commands::{CommandSpec, bad, has_seq},
};
use assembly_project::{ClipId, ItemKind, ParamValue, Project, TrackKind};
use assembly_render::SourceProvider;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
const CMD: &str = "effects.pickColor";
/// Colour grade ▸ Basic ▸ White Balance Selector (`{"clip","effect","whiteBalance":true}`) and HSL
/// Secondary key eyedroppers (`"hslKey":"set"|"add"|"remove"`) arm a pick of the colour grade input
/// (no color parameter) that `color.whiteBalance` / `color.hslKey` then use; likewise the
/// hue curve eyedroppers (`"curveSample":"<curve id>"`, `color.curveSample`).
pub fn input_project(s: &Session, p: &Value) -> Result<Arc<Project>> {
    let clip = ClipId(p["clip"].as_u64().ok_or_else(|| bad(CMD, "Choose a clip"))?);
    let index = p["effect"].as_u64().and_then(|n| usize::try_from(n).ok()).ok_or_else(|| bad(CMD, "Invalid effect"))?;
    if p["whiteBalance"].as_bool() == Some(true) || p["hslKey"].is_string() || p["curveSample"].is_string() {
        return isolated(s, clip, index, None);
    }
    let param = p["param"].as_str().ok_or_else(|| bad(CMD, "Choose a color parameter"))?;
    let isolated = isolated(s, clip, index, Some(param))?;
    // GFX-103: graphics colours sample the Program picture as shown (every track, this graphic too)
    Ok(if p["composite"].as_bool() == Some(true) { s.project.clone() } else { isolated })
}
/// The sequence with only `clip` visible and its effects from `index` on switched off: the
/// picture as effect `index` sees it. `param`: the color parameter being picked (else the
/// effect must be colour grade).
pub fn isolated(s: &Session, clip: ClipId, index: usize, param: Option<&str>) -> Result<Arc<Project>> {
    let sequence = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let mut project = (*s.project).clone();
    let q = project.sequence_mut(sequence).ok_or(EngineError::NoSequence)?;
    let (track, it) = q.find_item(clip).ok_or_else(|| bad(CMD, "Clip is no longer in this sequence"))?;
    if !q.track(track).is_some_and(|t| t.kind == TrackKind::Video && t.enabled) || !it.enabled {
        return Err(bad(CMD, "Choose an enabled video clip"));
    }
    if !q.settings.color.is_plain() {
        return Err(bad(CMD, "Color sampling currently supports SDR Rec. 709 sequences"));
    }
    if s.playhead() < it.start || s.playhead() >= it.end() {
        return Err(bad(CMD, "Move the playhead inside the selected clip"));
    }
    if q.settings.width > 4096 || q.settings.height > 4096 || q.settings.width == 0 || q.settings.height == 0 {
        return Err(bad(CMD, "Color sampling supports a canvas up to 4096 pixels per side"));
    }
    let effect = it.effects.get(index).ok_or_else(|| bad(CMD, "Effect is no longer on this clip"))?;
    let source_item = it.item;
    let Some(param) = param else {
        if !matches!(effect.effect.as_str(), "color_grade" | "fast_color_corrector" | "three_way_color_corrector") {
            return Err(bad(CMD, "This eyedropper needs a Color Grade effect"));
        }
        return isolate(project, sequence, clip, index, source_item);
    };
    let value = effect
        .params
        .get(param)
        .map(|p| p.value_at(it.source_time_at(s.playhead())))
        .or_else(|| effect.def().and_then(|d| d.param(param)).map(|p| p.default.clone()));
    if !matches!(value, Some(ParamValue::Color(_))) {
        return Err(bad(CMD, "The target is not a color parameter"));
    }
    isolate(project, sequence, clip, index, source_item)
}
fn isolate(
    mut project: Project,
    sequence: assembly_project::ItemId,
    clip: ClipId,
    index: usize,
    source_item: assembly_project::ItemId,
) -> Result<Arc<Project>> {
    if matches!(project.item(source_item).map(|i| &i.kind), Some(ItemKind::AdjustmentLayer { .. })) {
        return Err(bad(CMD, "Color sampling on adjustment layers is not supported yet"));
    }
    let q = project.sequence_mut(sequence).ok_or(EngineError::NoSequence)?;
    for t in &mut q.video_tracks {
        t.transitions.clear();
        for item in &mut t.items {
            item.enabled = item.id == clip && item.enabled;
            if item.id == clip {
                for (i, e) in item.effects.iter_mut().enumerate() {
                    // Intrinsic geometry remains visible so monitor coordinates are exact.
                    if (i >= index && !e.def().is_some_and(|d| d.intrinsic)) || e.effect == "opacity" {
                        e.enabled = false;
                    }
                }
            }
        }
    }
    q.caption_tracks.clear();
    Ok(Arc::new(project))
}
pub fn straight_color(image: &assembly_render::Image, x: usize, y: usize, average: bool) -> Result<[f32; 3]> {
    if x >= image.w || y >= image.h {
        return Err(bad(CMD, "Point is outside the frame"));
    }
    let r = if average { 2 } else { 0 };
    let mut sum = [0.0f32; 4];
    for yy in y.saturating_sub(r)..=y.saturating_add(r).min(image.h.saturating_sub(1)) {
        for xx in x.saturating_sub(r)..=x.saturating_add(r).min(image.w.saturating_sub(1)) {
            let n =
                yy.checked_mul(image.w).and_then(|n| n.checked_add(xx)).and_then(|n| n.checked_mul(4)).ok_or_else(|| bad(CMD, "Invalid frame dimensions"))?;
            let p = image.px.get(n..n.saturating_add(4)).ok_or_else(|| bad(CMD, "Incomplete frame"))?;
            for (a, b) in sum.iter_mut().zip(p) {
                *a += *b;
            }
        }
    }
    if sum[3] <= 1e-6 || sum.iter().any(|n| !n.is_finite()) {
        return Err(bad(CMD, "No opaque image at this point"));
    }
    Ok([sum[0] / sum[3], sum[1] / sum[3], sum[2] / sum[3]].map(|v| assembly_color::linear_to_srgb(v.clamp(0.0, 1.0))))
}
fn pick(s: &mut Session, p: &Value) -> Result<Value> {
    let uv = |k| p[k].as_f64().filter(|v| v.is_finite() && *v >= 0.0 && *v < 1.0).ok_or_else(|| bad(CMD, "Sample coordinates must be inside the frame"));
    let x = uv("x")?;
    let y = uv("y")?;
    let project = input_project(s, p)?;
    let color = sample(s, &project, x, y, p["average"].as_bool().unwrap_or(false))?;
    let clip = ClipId(p["clip"].as_u64().ok_or_else(|| bad(CMD, "Invalid clip"))?);
    let alpha = s
        .active_sequence()
        .and_then(|q| q.find_item(clip))
        .and_then(|(_, it)| {
            it.effects.get(p["effect"].as_u64()? as usize).and_then(|e| {
                let param = p["param"].as_str()?;
                e.params
                    .get(param)
                    .map(|v| v.value_at(it.source_time_at(s.playhead())))
                    .or_else(|| e.def().and_then(|d| d.param(param)).map(|d| d.default.clone()))
            })
        })
        .and_then(|v| if let ParamValue::Color(c) = v { Some(c[3]) } else { None })
        .unwrap_or(1.0);
    // Do not forward unrelated command fields (mask/time/value) from callers.
    let mut args = json!({"clip":p["clip"],"effect":p["effect"],"param":p["param"]});
    args["value"] = json!([color[0], color[1], color[2], alpha]);
    s.execute("effects.setParam", args)?;
    Ok(json!({"color":[color[0],color[1],color[2],alpha]}))
}
/// The straight sRGB color at (x, y) (0..1) of `project`'s active sequence at the playhead,
/// rendered like the Program monitor (offline media is an error, never a sample).
pub fn sample(s: &Session, project: &Arc<Project>, x: f64, y: f64, average: bool) -> Result<[f32; 3]> {
    let image = render_input(s, project)?;
    straight_color(&image, (x * image.w as f64).floor() as usize, (y * image.h as f64).floor() as usize, average)
}
/// `project`'s active sequence at the playhead, rendered like the Program monitor.
pub fn render_input(s: &Session, project: &Arc<Project>) -> Result<assembly_render::Image> {
    let sequence = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    // Use the same proxy policy and color-managed renderer as the Program monitor.
    // An offline slate is UI feedback, never a valid color source.
    let media = &s.media;
    let provider = media.provider(project.clone(), s.services.clone());
    let unavailable = AtomicBool::new(false);
    let checked = |item| {
        let source = provider.source(item);
        if source.is_none() || media.offline_status(item).is_some() {
            unavailable.store(true, Ordering::Relaxed);
            return None;
        }
        source
    };
    let image = assembly_render::render_sequence(project, sequence, s.playhead(), Default::default(), &checked);
    if unavailable.load(Ordering::Relaxed) {
        return Err(bad(CMD, "The source image is offline or unavailable"));
    }
    Ok(image)
}
pub fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "Sample effect color",
        menu: &[],
        shortcut: None,
        params: "{clip:id,effect:index,param:string,x:0..1,y:0..1,average?:bool,composite?:bool (sample the whole Program picture)}",
        enabled: has_seq,
        run: pick,
        journal: true,
    }]
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn straight_sample_unpremultiplies_and_rejects_transparency() {
        let img = assembly_render::Image::filled(5, 5, [0.125, 0.25, 0.0, 0.5]);
        let c = straight_color(&img, 2, 2, true).unwrap();
        assert!((c[0] - assembly_color::linear_to_srgb(0.25)).abs() < 1e-5);
        assert!((c[1] - assembly_color::linear_to_srgb(0.5)).abs() < 1e-5);
        assert!(straight_color(&img, 5, 0, false).is_err());
        assert!(straight_color(&assembly_render::Image::new(1, 1), 0, 0, false).is_err());
    }
    #[test]
    fn average_is_alpha_weighted_and_rejects_malformed_frames() {
        let mut image = assembly_render::Image::filled(5, 5, [0.0, 0.0, 1.0, 1.0]);
        image.px[48..52].copy_from_slice(&[1.0, 0.0, 0.0, 1.0]);
        for (got, want) in straight_color(&image, 2, 2, false).unwrap().iter().zip([1.0, 0.0, 0.0]) {
            assert!((got - want).abs() < 1e-6);
        }
        let average = straight_color(&image, 2, 2, true).unwrap();
        assert!((average[0] - assembly_color::linear_to_srgb(1.0 / 25.0)).abs() < 1e-6);
        assert!((average[2] - assembly_color::linear_to_srgb(24.0 / 25.0)).abs() < 1e-6);
        image.px[48] = f32::NAN;
        assert!(straight_color(&image, 2, 2, false).is_err());
        image.px.clear();
        assert!(straight_color(&image, 0, 0, false).is_err());
        let empty = assembly_render::Image { w: 0, h: 0, px: vec![] };
        assert!(straight_color(&empty, 0, 0, true).is_err());
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    #[test]
    fn picker_samples_before_keyer_and_preserves_history_and_alpha() {
        let mut s = Session::default();
        let item = s.execute("file.newColorMatte", json!({"color":"#20cc40","width":64,"height":36,"seconds":2})).unwrap()["item"].as_u64().unwrap();
        s.execute("file.newSequenceFromClip", json!({"items":[item]})).unwrap();
        let clip = s.active_sequence().unwrap().video_tracks[0].items[0].id;
        s.state.selection = vec![clip];
        s.execute("effects.apply", json!({"effect":"chroma_key"})).unwrap();
        let effect = s.active_sequence().unwrap().find_item(clip).unwrap().1.effects.iter().position(|e| e.effect == "chroma_key").unwrap();
        s.execute("effects.setParam", json!({"clip":clip.0,"effect":effect,"param":"key_color","value":[32.0/255.0,204.0/255.0,64.0/255.0,0.7]})).unwrap();
        let before = s.project.clone();
        let n = s.history.undo.len();
        let sampled = s.execute(CMD, json!({"clip":clip.0,"effect":effect,"param":"key_color","x":0.5,"y":0.5})).unwrap();
        for (i, target) in [32.0 / 255.0, 204.0 / 255.0, 64.0 / 255.0, 0.7].iter().enumerate() {
            assert!((sampled["color"][i].as_f64().unwrap() - target).abs() < 0.002, "{sampled}");
        }
        assert_eq!(s.history.undo.len(), n + 1);
        let after = s.project.clone();
        s.undo().unwrap();
        assert_eq!(s.project, before);
        s.redo().unwrap();
        assert_eq!(s.project, after);
        let encoded = assembly_format::encode(&s.project, true).unwrap();
        assert_eq!(*s.project, assembly_format::decode(&encoded).unwrap().project);
        for p in [
            json!({"clip":clip.0,"effect":effect,"param":"key_color","x":1.0,"y":0.5}),
            json!({"clip":clip.0,"effect":effect,"param":"tolerance","x":0.5,"y":0.5}),
            json!({"clip":999,"effect":effect,"param":"key_color","x":0.5,"y":0.5}),
        ] {
            assert!(s.execute(CMD, p).is_err());
            assert_eq!(s.project, after);
        }
    }
    #[test]
    fn transformed_input_rejects_empty_pixels_disabled_and_offline_media() {
        let mut s = Session::default();
        let item = s.execute("file.newColorMatte", json!({"color":"#da3020","width":64,"height":36,"seconds":2})).unwrap()["item"].as_u64().unwrap();
        s.execute("file.newSequenceFromClip", json!({"items":[item]})).unwrap();
        let clip = s.active_sequence().unwrap().video_tracks[0].items[0].id;
        let sequence = s.state.active_sequence.unwrap();
        s.state.selection = vec![clip];
        s.execute("effects.apply", json!({"effect":"chroma_key"})).unwrap();
        let effect = s.active_sequence().unwrap().find_item(clip).unwrap().1.effects.iter().position(|e| e.effect == "chroma_key").unwrap();
        s.execute("effects.setParam", json!({"clip":clip.0,"effect":"motion","param":"scale","value":50})).unwrap();
        s.execute("effects.setParam", json!({"clip":clip.0,"effect":"opacity","param":"opacity","value":0})).unwrap();
        let p = json!({"clip":clip.0,"effect":effect,"param":"key_color","x":0.5,"y":0.5});
        let before = s.project.clone();
        let history = s.history.undo.len();
        let mut outside = p.clone();
        outside["x"] = json!(0.05);
        assert!(s.execute(CMD, outside).is_err());
        assert_eq!(s.project, before);
        assert_eq!(s.history.undo.len(), history);
        let sample = s.execute(CMD, p.clone()).unwrap();
        assert!((sample["color"][0].as_f64().unwrap() - 218.0 / 255.0).abs() < 0.002);
        assert_eq!(s.history.undo.len(), history + 1);
        for (key, value) in [("effect", json!(u64::MAX)), ("x", json!(-0.1)), ("x", Value::Null), ("y", json!(2)), ("clip", Value::Null)] {
            let mut invalid = p.clone();
            invalid[key] = value;
            let before = s.project.clone();
            assert!(s.execute(CMD, invalid).is_err());
            assert_eq!(s.project, before);
        }
        Arc::make_mut(&mut s.project).sequence_mut(sequence).unwrap().find_item_mut(clip).unwrap().1.enabled = false;
        assert!(input_project(&s, &p).is_err());
        Arc::make_mut(&mut s.project).sequence_mut(sequence).unwrap().find_item_mut(clip).unwrap().1.enabled = true;
        let ItemKind::Media(media) = &mut Arc::make_mut(&mut s.project).item_mut(assembly_project::ItemId(item)).unwrap().kind else { panic!("media") };
        media.media = assembly_project::MediaRef::File { path: "/missing/eyedropper-fixture.mov".into() };
        media.offline = true;
        s.media.remove(assembly_project::ItemId(item));
        let before = s.project.clone();
        let history = s.history.undo.len();
        assert!(s.execute(CMD, p).unwrap_err().to_string().contains("offline"));
        assert_eq!(s.project, before);
        assert_eq!(s.history.undo.len(), history);
    }
}

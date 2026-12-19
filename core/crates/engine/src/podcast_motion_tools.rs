//! Bounded composition authoring operations. The caller commits one native project snapshot.
use crate::{Result, commands::bad};
use assembly_motion_engine as ec;
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc};
const CMD: &str = "podcast.graphic.command";

/// Descriptive contracts for existing wrapper-only operations, not JSON Schemas.
pub(crate) fn command_specs() -> Vec<serde_json::Value> {
    vec![
        json!({
            "id":"motion.reparent", "label":"Reparent Layers Preserving Placement",
            "params":"{layers:[id] 1..256 unique native layer ids, parent?:id|null (omitted/null unparents)} Preserves placement with static transforms and auto-orient off throughout parent chains (max depth 64). Requires unlocked targets, square source pixels and invertible, shear-free conversion; cameras, lights and separated Position targets are unsupported. A required 2D-to-3D promotion under a custom camera is unsupported."
        }),
        json!({
            "id":"motion.commonPivot", "label":"Create Common 3D Pivot",
            "params":"{layers:[id] 1..256 unique native layer ids, pivot:[x,y,z] finite composition coordinates, each absolute value <=10000000} Creates a 3D Null and reparents selected layers while preserving placement, promoting them to 3D. Requires unlocked targets and the static-transform, auto-orient, square-pixel and shear-free restrictions of motion.reparent; cannot promote 2D targets under a custom camera."
        }),
        json!({
            "id":"motion.fitMatte", "label":"Fit Text Reveal Matte",
            "params":"{layer:id, direction?:left|right|top|bottom (default left), startTicks:i64, endTicks:i64} Times are composition ticks, 0 <= startTicks < endTicks <= composition duration. Creates a parented alpha matte with scale keys fitted to visible text glyph bounds. Requires unlocked editable text without an existing matte, source-text keys, expressions or character animators."
        }),
        json!({
            "id":"motion.trim", "label":"Trim Motion Layers",
            "params":"{layers:[id] 1..256 unique native layer ids, inTicks:i64, outTicks:i64} Bounds are composition ticks, 0 <= inTicks < outTicks <= composition duration; retain at least one composition frame. Requires existing unlocked layers; adjusts in/out points without slipping source content."
        }),
        json!({
            "id":"motion.alignGlyphs", "label":"Align Text Glyphs to Composition Center",
            "params":"{layer:id, alignment?:center|baseline (default center; only baseline selects baseline alignment)} Centers visible glyph bounds horizontally and their center or baseline vertically in the composition. Requires unlocked static editable 2D text, joined Position, no character animators, and a static 2D square-pixel parent chain with auto-orient off and an invertible parent transform."
        }),
    ]
}
fn run(s: &mut ec::Session, id: &str, p: Value) -> Result<Value> {
    s.execute_checked(id, p).map_err(|e| bad(CMD, e.to_string()))
}
fn ids(p: &Value) -> Result<Vec<ec::project::LayerId>> {
    let a = p["layers"].as_array().filter(|a| !a.is_empty() && a.len() <= 256).ok_or_else(|| bad(CMD, "Select 1–256 explicit layers"))?;
    let mut seen = HashSet::new();
    a.iter()
        .map(|v| {
            let id = v.as_u64().filter(|v| seen.insert(*v)).ok_or_else(|| bad(CMD, "Layer ids must be unique integers"))?;
            Ok(ec::project::LayerId(id))
        })
        .collect()
}
fn finite3(v: &Value) -> Result<[f64; 3]> {
    let a = v.as_array().filter(|a| a.len() == 3).ok_or_else(|| bad(CMD, "Expected three coordinates"))?;
    let mut out = [0.0; 3];
    for (i, v) in a.iter().enumerate() {
        out[i] = v.as_f64().filter(|x| x.is_finite() && x.abs() <= 1e7).ok_or_else(|| bad(CMD, "Invalid coordinate"))?;
    }
    Ok(out)
}
fn static_chain(comp: &ec::project::Comp, id: ec::project::LayerId) -> Result<()> {
    let mut cur = Some(id);
    let mut seen = HashSet::new();
    while let Some(id) = cur {
        if !seen.insert(id) || seen.len() > 64 {
            return Err(bad(CMD, "Invalid or too-deep parent chain"));
        }
        let l = comp.layer(id).ok_or_else(|| bad(CMD, "Missing parent layer"))?;
        let mut animated = false;
        if let Some(tr) = l.transform() {
            tr.walk("", &mut |_, p| {
                animated |= !p.keys.is_empty() || p.has_expression();
            });
        }
        if animated || l.auto_orient != ec::project::AutoOrient::Off {
            return Err(bad(CMD, "Placement preservation requires static transforms and auto-orient off; animated conversions are unsupported"));
        }
        cur = l.parent;
    }
    Ok(())
}
fn reparent(s: &mut ec::Session, p: &Value) -> Result<Value> {
    let cid = s.state.active_comp.ok_or_else(|| bad(CMD, "Missing composition"))?;
    let selected = ids(p)?;
    let parent = match p.get("parent") {
        None | Some(Value::Null) => None,
        Some(v) => Some(ec::project::LayerId(v.as_u64().ok_or_else(|| bad(CMD, "Invalid parent id"))?)),
    };
    let comp = s.project.comp(cid).ok_or_else(|| bad(CMD, "Missing composition"))?;
    if let Some(parent) = parent {
        static_chain(comp, parent)?;
        let mut cur = Some(parent);
        let mut depth = 0;
        while let Some(id) = cur {
            if selected.contains(&id) {
                return Err(bad(CMD, "Parenting would create a cycle"));
            }
            depth += 1;
            if depth > 64 {
                return Err(bad(CMD, "Parent chain too deep"));
            }
            cur = comp.layer(id).and_then(|l| l.parent);
        }
    }
    let ctx = ec::render::EvalCtx { project: &s.project, comp_id: cid, comp, time: s.time(), expr: Some(crate::podcast_graphics::EXPR), footage: None };
    for id in selected.iter().copied().chain(parent) {
        let mut cur = Some(id);
        let mut depth = 0;
        while let Some(id) = cur {
            depth += 1;
            if depth > 64 {
                return Err(bad(CMD, "Parent chain too deep"));
            }
            let l = comp.layer(id).ok_or_else(|| bad(CMD, "Missing parent"))?;
            if (ctx.par_ratio(l) - 1.0).abs() > 1e-9 {
                return Err(bad(CMD, "Placement conversion for non-square source pixels is unsupported"));
            }
            cur = l.parent;
        }
    }
    let space = parent.and_then(|id| comp.layer(id)).map(|l| ctx.world_matrix(l)).unwrap_or(ec::geom::Mat4::IDENTITY);
    let inv = space.inverse().ok_or_else(|| bad(CMD, "Parent has a singular scale"))?;
    let mut edits = Vec::new();
    for id in selected {
        static_chain(comp, id)?;
        let l = comp.layer(id).ok_or_else(|| bad(CMD, "Missing layer"))?;
        if l.switches.locked {
            return Err(bad(CMD, "Unlock the composition layer before editing it"));
        }
        if l.is_camera() || l.is_light() || l.props.prop("transform/positionX").is_some() {
            return Err(bad(CMD, "Camera, light and separated-position conversions are unsupported"));
        }
        let m = (inv * ctx.world_matrix(l)).0;
        let mut scale = [0.0; 3];
        let mut r = [[0.0; 3]; 3];
        for c in 0..3 {
            scale[c] = (0..3).map(|row| m[row][c] * m[row][c]).sum::<f64>().sqrt();
            if scale[c] < 1e-9 {
                return Err(bad(CMD, "Zero scale cannot be converted"));
            }
            for row in 0..3 {
                r[row][c] = m[row][c] / scale[c];
            }
        }
        for a in 0..3 {
            for b in a + 1..3 {
                if (0..3).map(|row| r[row][a] * r[row][b]).sum::<f64>().abs() > 1e-7 {
                    return Err(bad(CMD, "This parent change introduces shear and cannot preserve editable transforms"));
                }
            }
        }
        let det = r[0][0] * (r[1][1] * r[2][2] - r[1][2] * r[2][1]) - r[0][1] * (r[1][0] * r[2][2] - r[1][2] * r[2][0])
            + r[0][2] * (r[1][0] * r[2][1] - r[1][1] * r[2][0]);
        if det < 0.0 {
            scale[0] = -scale[0];
            for row in &mut r {
                row[0] = -row[0];
            }
        }
        let ry = (-r[2][0]).clamp(-1.0, 1.0).asin();
        let (rx, rz) = if ry.cos().abs() > 1e-8 { (r[2][1].atan2(r[2][2]), r[1][0].atan2(r[0][0])) } else { (0.0, (-r[0][1]).atan2(r[1][1])) };
        if !l.is_3d() && (rx.abs() > 1e-8 || ry.abs() > 1e-8) && comp.layers.iter().any(|l| l.is_camera()) {
            return Err(bad(CMD, "Promoting 2D layers under a custom camera cannot preserve their projection"));
        }
        let anchor = l.props.prop("transform/anchor").map(|p| p.value.as_vec3()).unwrap_or([0.0; 3]);
        let pos = std::array::from_fn::<_, 3, _>(|row| m[row][3] + (0..3).map(|c| m[row][c] * anchor[c]).sum::<f64>());
        edits.push((id, pos, scale.map(|s| s * 100.0), [rx.to_degrees(), ry.to_degrees(), rz.to_degrees()]));
    }
    let project = Arc::make_mut(&mut s.project);
    let comp = project.comp_mut(cid).ok_or_else(|| bad(CMD, "Missing composition"))?;
    for (id, pos, scale, rot) in edits {
        let l = comp.layer_mut(id).ok_or_else(|| bad(CMD, "Missing layer"))?;
        l.parent = parent;
        if rot[0].abs() > 1e-8 || rot[1].abs() > 1e-8 {
            l.switches.three_d = true;
        }
        for (path, value) in [
            ("position", ec::keyframe::Value::Vec3(pos)),
            ("scale", ec::keyframe::Value::Vec3(scale)),
            ("orientation", ec::keyframe::Value::Vec3([0.0; 3])),
            ("rotationX", ec::keyframe::Value::Scalar(rot[0])),
            ("rotationY", ec::keyframe::Value::Scalar(rot[1])),
            ("rotation", ec::keyframe::Value::Scalar(rot[2])),
        ] {
            if let Some(pr) = l.props.prop_mut(&format!("transform/{path}")) {
                pr.value = value;
            }
        }
    }
    Ok(json!({"parent":parent.map(|id|id.0),"preserved":true,"coordinateSpace":"parent-local"}))
}
pub(super) fn execute(s: &mut ec::Session, id: &str, p: &Value) -> Result<Value> {
    match id {
        "motion.reparent" => reparent(s, p),
        "motion.commonPivot" => {
            let selected = ids(p)?;
            let pivot = finite3(&p["pivot"])?;
            let comp = s.active_comp().ok_or_else(|| bad(CMD, "Missing composition"))?;
            if comp.layers.iter().any(|l| l.is_camera()) && selected.iter().any(|id| comp.layer(*id).is_some_and(|l| !l.is_3d())) {
                return Err(bad(CMD, "Promoting 2D layers under a custom camera cannot preserve their projection"));
            }
            for id in &selected {
                static_chain(comp, *id)?;
                if comp.layer(*id).is_none_or(|l| l.switches.locked) {
                    return Err(bad(CMD, "Missing or locked layer"));
                }
            }
            let result = run(s, "layer.newNull", json!({"name":"Common 3D pivot"}))?;
            let parent = result["layer"].as_u64().ok_or_else(|| bad(CMD, "Pivot creation failed"))?;
            run(s, "prop.set", json!({"layer":parent,"path":"transform/anchor","value":[0,0,0]}))?;
            run(s, "prop.set", json!({"layer":parent,"path":"transform/position","value":pivot}))?;
            // The pivot's Z participates in compensation, before children are promoted.
            run(s, "layer.setSwitch", json!({"layers":[parent],"switch":"threeD","value":true}))?;
            reparent(s, &json!({"layers":selected.iter().map(|id|id.0).collect::<Vec<_>>(),"parent":parent}))?;
            let cid = s.state.active_comp.ok_or_else(|| bad(CMD, "Missing comp"))?;
            let c = Arc::make_mut(&mut s.project).comp_mut(cid).ok_or_else(|| bad(CMD, "Missing comp"))?;
            for l in &mut c.layers {
                if l.id.0 == parent || selected.contains(&l.id) {
                    l.switches.three_d = true;
                }
            }
            Ok(json!({"pivot":parent,"position":pivot,"coordinateSpace":"composition"}))
        }
        "motion.fitMatte" => fit_matte(s, p),
        "motion.alignGlyphs" => align_glyphs(s, p),
        "motion.trim" => {
            let selected = ids(p)?;
            let comp = s.active_comp().ok_or_else(|| bad(CMD, "Missing comp"))?;
            let inp = p["inTicks"].as_i64().ok_or_else(|| bad(CMD, "inTicks must be integer ticks"))?;
            let out = p["outTicks"].as_i64().ok_or_else(|| bad(CMD, "outTicks must be integer ticks"))?;
            if inp < 0 || out > comp.duration.0 || out.checked_sub(inp).is_none_or(|d| d < comp.frame_duration().0) {
                return Err(bad(CMD, "Trim must retain at least one frame inside composition"));
            }
            // Extend out first when needed so native clamping cannot clamp the requested in
            // against an obsolete endpoint. The outer command still commits one Undo.
            let plan = selected
                .iter()
                .map(|id| comp.layer(*id).map(|l| (*id, out > l.out_point.0)).ok_or_else(|| bad(CMD, "Missing trim layer")))
                .collect::<Result<Vec<_>>>()?;
            for (id, extend) in plan {
                if extend {
                    run(s, "layer.timing", json!({"layers":[id.0],"out":ec::time::Tick(out).seconds()}))?;
                }
                run(s, "layer.timing", json!({"layers":[id.0],"in":ec::time::Tick(inp).seconds(),"out":ec::time::Tick(out).seconds()}))?;
            }
            Ok(json!({"inTicks":inp,"outTicks":out}))
        }
        _ => Err(bad(CMD, "Unknown motion tool")),
    }
}
fn fit_matte(s: &mut ec::Session, p: &Value) -> Result<Value> {
    let id = ec::project::LayerId(p["layer"].as_u64().ok_or_else(|| bad(CMD, "Select a text layer"))?);
    let cid = s.state.active_comp.ok_or_else(|| bad(CMD, "Missing comp"))?;
    let comp = s.active_comp().ok_or_else(|| bad(CMD, "Missing comp"))?;
    let target = comp.layer(id).ok_or_else(|| bad(CMD, "Missing target"))?;
    if target.switches.locked || target.track_matte.is_some() {
        return Err(bad(CMD, "Unlock target and remove its current matte before fitting a new one"));
    }
    let doc = target
        .props
        .prop("text/sourceText")
        .and_then(|p| p.value.as_text())
        .ok_or_else(|| bad(CMD, "Fit matte currently requires editable text glyph bounds"))?;
    let mut unsupported = false;
    target.props.walk("", &mut |_, pr| {
        unsupported |= pr.has_expression();
    });
    unsupported |= !target.props.prop("text/sourceText").is_none_or(|p| p.keys.is_empty());
    if target.props.sub("text").and_then(|g| g.sub("animators")).is_some_and(|g| !g.children.is_empty()) || unsupported {
        return Err(bad(CMD, "Fit matte requires static text without expressions or character animators; base glyph bounds cannot measure animated glyphs"));
    }
    let metrics = crate::podcast_scene::text_metrics(doc);
    let b = metrics["bounds"].as_array().filter(|b| b.len() == 4).ok_or_else(|| bad(CMD, "No visible glyph bounds"))?;
    let get = |i| b.get(i).and_then(Value::as_f64).filter(|v| v.is_finite()).ok_or_else(|| bad(CMD, "Invalid glyph bounds"));
    let (x0, y0, x1, y1) = (get(0)? - 2.0, get(1)? - 2.0, get(2)? + 2.0, get(3)? + 2.0);
    if x1 <= x0 || y1 <= y0 {
        return Err(bad(CMD, "Text has no visible glyphs"));
    }
    let start = p["startTicks"].as_i64().ok_or_else(|| bad(CMD, "startTicks required"))?;
    let end = p["endTicks"]
        .as_i64()
        .filter(|end| *end > start && *end <= comp.duration.0)
        .ok_or_else(|| bad(CMD, "Reveal end must follow start inside the composition"))?;
    let dir = p["direction"].as_str().unwrap_or("left");
    if !["left", "right", "top", "bottom"].contains(&dir) || start < 0 {
        return Err(bad(CMD, "Invalid reveal direction or time"));
    }
    let vertical = matches!(dir, "top" | "bottom");
    let anchor = match dir {
        "right" => [(x1 - x0) / 2.0, 0.0, 0.0],
        "top" => [0.0, -(y1 - y0) / 2.0, 0.0],
        "bottom" => [0.0, (y1 - y0) / 2.0, 0.0],
        _ => [-(x1 - x0) / 2.0, 0.0, 0.0],
    };
    let pos = [(x0 + x1) / 2.0 + anchor[0], (y0 + y1) / 2.0 + anchor[1], 0.0];
    let result = run(s, "layer.newShape", json!({"kind":"rect","name":"Fitted text reveal","size":[x1-x0,y1-y0],"fill":"#FFFFFF"}))?;
    let matte = result["layer"].as_u64().ok_or_else(|| bad(CMD, "Matte creation failed"))?;
    run(s, "layer.setParent", json!({"layers":[matte],"parent":id.0,"compensate":false}))?;
    for (path, value) in [("anchor", json!(anchor)), ("position", json!(pos))] {
        run(s, "prop.set", json!({"layer":matte,"path":format!("transform/{path}"),"value":value}))?;
    }
    let from = if vertical { json!([100, 0, 100]) } else { json!([0, 100, 100]) };
    for (ticks, value) in [(start, from), (end, json!([100, 100, 100]))] {
        run(s, "prop.addKey", json!({"layer":matte,"path":"transform/scale","time":ec::time::Tick(ticks).seconds(),"value":value}))?;
    }
    let target_three = s.project.comp(cid).and_then(|c| c.layer(id)).is_some_and(|l| l.is_3d());
    if let Some(l) = Arc::make_mut(&mut s.project).comp_mut(cid).and_then(|c| c.layer_mut(ec::project::LayerId(matte))) {
        l.switches.three_d = target_three;
    }
    run(s, "layer.setTrackMatte", json!({"layer":id.0,"matte":matte,"kind":"alpha"}))?;
    Ok(json!({"target":id.0,"matte":matte,"bounds":[x0,y0,x1,y1],"coordinateSpace":"target-layer","direction":dir}))
}

fn align_glyphs(s: &mut ec::Session, p: &Value) -> Result<Value> {
    let id = ec::project::LayerId(p["layer"].as_u64().ok_or_else(|| bad(CMD, "Select a text layer"))?);
    let cid = s.state.active_comp.ok_or_else(|| bad(CMD, "Missing composition"))?;
    let comp = s.active_comp().ok_or_else(|| bad(CMD, "Missing composition"))?;
    static_chain(comp, id)?;
    let layer = comp.layer(id).ok_or_else(|| bad(CMD, "Missing text layer"))?;
    if layer.switches.locked || layer.is_3d() || layer.props.prop("transform/positionX").is_some() {
        return Err(bad(CMD, "Glyph alignment currently requires unlocked 2D text with joined Position"));
    }
    if layer.props.sub("text").and_then(|g| g.sub("animators")).is_some_and(|g| !g.children.is_empty()) {
        return Err(bad(CMD, "Align base glyphs before adding character animators"));
    }
    let doc = layer
        .props
        .prop("text/sourceText")
        .filter(|p| p.keys.is_empty() && !p.has_expression())
        .and_then(|p| p.value.as_text())
        .ok_or_else(|| bad(CMD, "Glyph alignment requires static editable text"))?;
    let metrics = crate::podcast_scene::text_metrics(doc);
    let b = &metrics["bounds"];
    let x = (b[0].as_f64().ok_or_else(|| bad(CMD, "No glyph bounds"))? + b[2].as_f64().ok_or_else(|| bad(CMD, "No glyph bounds"))?) / 2.0;
    let y = if p["alignment"] == "baseline" {
        metrics["baseline"].as_f64().ok_or_else(|| bad(CMD, "No baseline"))?
    } else {
        (b[1].as_f64().ok_or_else(|| bad(CMD, "No glyph bounds"))? + b[3].as_f64().ok_or_else(|| bad(CMD, "No glyph bounds"))?) / 2.0
    };
    let ctx = ec::render::EvalCtx { project: &s.project, comp_id: cid, comp, time: s.time(), expr: Some(crate::podcast_graphics::EXPR), footage: None };
    let mut cur = Some(id);
    let mut depth = 0;
    while let Some(id) = cur {
        depth += 1;
        if depth > 64 {
            return Err(bad(CMD, "Parent chain too deep"));
        }
        let l = comp.layer(id).ok_or_else(|| bad(CMD, "Missing parent"))?;
        if l.is_3d() || (ctx.par_ratio(l) - 1.0).abs() > 1e-9 {
            return Err(bad(CMD, "Glyph alignment requires a 2D square-pixel parent chain"));
        }
        cur = l.parent;
    }
    let center = ctx.layer_to_comp(layer).0.apply(ec::geom::vec2(x, y));
    let parent = layer.parent.and_then(|id| comp.layer(id)).map(|l| ctx.world_matrix(l)).unwrap_or(ec::geom::Mat4::IDENTITY);
    let inv = parent.inverse().ok_or_else(|| bad(CMD, "Singular parent transform"))?;
    let delta = inv.apply_vec(ec::geom::Vec3::from([comp.width as f64 / 2.0 - center.x, comp.height as f64 / 2.0 - center.y, 0.0]));
    let old = layer.props.prop("transform/position").map(|p| p.value.as_vec3()).ok_or_else(|| bad(CMD, "Missing position"))?;
    let target = [comp.width / 2, comp.height / 2];
    run(s, "prop.set", json!({"layer":id.0,"path":"transform/position","value":[old[0]+delta.x,old[1]+delta.y,old[2]]}))?;
    Ok(json!({"alignment":p["alignment"],"coordinateSpace":"composition","target":target}))
}

//! The reference motion graphics app timing oracle: layer timing, time stretch / reverse, time remapping, freeze frames, split,
//! nesting at other frame rates, frame blending, markers, work area and collapse, compared with
//! The reference motion graphics app 22.6.
//!
//! `tests/fixtures/ae-timing/spec.json` lists cases; `apps/editor/scripts/ae-oracle/run-timing.sh`
//! builds each in the reference motion graphics app (comp "inner" = an 8x8 white solid whose Opacity ramps 0 % at 0 s to 96 % at
//! 2.4 s, so a pixel's alpha is 102 x the inner time; nested as layer "Nest" in "parent"),
//! applies the ops with scripting setters or the real Layer menu commands, then records every
//! parent layer's timing, Time Remap keys, markers and `sourceTime(t)` (`ae-timing.json`) and
//! saves the parent comp as PNG at the spec's frame times. This test builds the same comps
//! through engine commands and compares.
//!
//! Op mapping: `startTime`/`inPoint`/`outPoint` -> `layer.timing`; the reference motion graphics app's `stretch` setter keeps the
//! start time, which is `layer.timeStretch` holding the current time with the CTI at the start;
//! menus -> `layer.timeReverse`, `layer.freezeFrame`, `layer.freezeOnLastFrame`,
//! `edit.splitLayer`; `remap` -> `layer.enableTimeRemap`; `remapKeys` replaces the keys.
//!
//! Times compare within 1e-3 s: The reference motion graphics app offsets reversed layers by about a hundredth of a frame
//! (in/out/source times read 1/3000 s early at 30 fps), which only matters for frame picking in
//! footage. The reference motion graphics app reports a reversed layer's in point after its out point; compared sorted.

use assembly_motion_keyframe::{Interp, Keyframe, Value as KV};
use assembly_motion_project::LayerId;
use assembly_motion_render::RenderOpts;
use assembly_motion_time::Tick;
use serde_json::{Value, json};
use std::sync::Arc;

use crate::Session;

const TOL_S: f64 = 1e-3;
/// 8-bit levels. Frames are uniform; the reference motion graphics app and we round opacity to alpha slightly differently.
const TOL_PX: i32 = 1;

/// Known divergences: (case, frame index, why). Skipped in the pixel comparison. None today:
/// The reference motion graphics app's Pixel Motion on a precomp layer (`stretchpixel`) does not blend either, so it matches.
const KNOWN: &[(&str, usize, &str)] = &[];

fn id(v: &Value) -> u64 {
    v["layer"].as_u64().or_else(|| v["comp"].as_u64()).unwrap()
}
fn f(v: &Value) -> f64 {
    v.as_f64().unwrap()
}
fn sz(v: &Value, d: [u64; 2]) -> [u64; 2] {
    v.as_array().map_or(d, |a| [a[0].as_u64().unwrap(), a[1].as_u64().unwrap()])
}

/// A comp from a spec `{fps, duration, size?, displayStartTime?, preserve?}`; returns its id.
fn comp(s: &mut Session, name: &str, c: &Value) -> u64 {
    let [w, h] = sz(&c["size"], [8, 8]);
    let mut p = json!({"name": name, "width": w, "height": h, "frameRate": f(&c["fps"]), "duration": f(&c["duration"])});
    if let Some(t) = c["displayStartTime"].as_f64() {
        p["startTime"] = json!(t);
    }
    if c["preserve"].as_bool() == Some(true) {
        p["preserveFrameRate"] = json!(true);
    }
    id(&s.execute("comp.new", p).unwrap())
}

/// The reference motion graphics app's `stretch` setter: scales about the layer's start time.
fn stretch(s: &mut Session, layer: u64, pct: f64) {
    let start = s.active_comp().unwrap().layer(LayerId(layer)).unwrap().start_time.seconds();
    let cti = s.time().seconds();
    s.execute("time.set", json!({"time": start})).unwrap();
    s.execute("layer.timeStretch", json!({"layers": [layer], "percent": pct, "hold": "current"})).unwrap();
    s.execute("time.set", json!({"time": cti})).unwrap();
}

fn apply(s: &mut Session, nest: u64, op: &Value) {
    let o = op.as_object().unwrap();
    let ls = json!([nest]);
    for (k, v) in o {
        match k.as_str() {
            "startTime" => s.execute("layer.timing", json!({"layers": ls, "start": v})),
            "inPoint" => s.execute("layer.timing", json!({"layers": ls, "in": v})),
            "outPoint" => s.execute("layer.timing", json!({"layers": ls, "out": v})),
            "stretch" => {
                stretch(s, nest, f(v));
                Ok(Value::Null)
            }
            "time" => s.execute("time.set", json!({"time": v})),
            "remap" => s.execute("layer.enableTimeRemap", json!({"layers": ls, "value": v})),
            "remapKeys" => {
                let cid = s.active_comp_id().unwrap();
                let p = Arc::make_mut(&mut s.project);
                let l = p.comp_mut(cid).unwrap().layer_mut(LayerId(nest)).unwrap();
                let keys: Vec<Keyframe> =
                    v.as_array().unwrap().iter().map(|k| Keyframe::new(l.layer_time(Tick::from_seconds_f64(f(&k[0]))), KV::Scalar(f(&k[1])))).collect();
                l.props.get_mut("timeRemap").unwrap().keys = keys;
                Ok(Value::Null)
            }
            "frameBlend" => {
                s.execute("comp.setSwitch", json!({"switch": "frameBlending", "value": true})).unwrap();
                let mode = if v == "mix" { "frameMix" } else { "pixelMotion" };
                s.execute("layer.frameBlending", json!({"layers": ls, "mode": mode}))
            }
            "collapse" => s.execute("layer.setSwitch", json!({"layers": ls, "switch": "collapse", "value": v})),
            "marker" => s.execute("markers.set", json!({"layer": nest, "new": true, "time": v[0], "duration": v[1], "comment": v[2]})),
            "compMarker" => s.execute("markers.set", json!({"new": true, "time": v[0], "duration": v[1], "comment": v[2]})),
            "workArea" => s.execute("comp.workArea", json!({"start": v[0], "end": f(&v[0]) + f(&v[1])})),
            "menu" => {
                let cmd = match v.as_str().unwrap() {
                    "Time-Reverse Layer" => "layer.timeReverse",
                    "Freeze Frame" => "layer.freezeFrame",
                    "Freeze On Last Frame" => "layer.freezeOnLastFrame",
                    "Split Layer" => "edit.splitLayer",
                    m => panic!("map menu {m}"),
                };
                s.execute(cmd, json!({"layers": ls}))
            }
            other => panic!("map op {other}"),
        }
        .unwrap_or_else(|e| panic!("op {k}: {e}"));
    }
}

/// Builds a spec case; returns (session, parent comp id).
fn build(cs: &Value) -> (Session, u64) {
    let mut s = Session::default();
    let n = cs["name"].as_str().unwrap();
    let inner = &cs["inner"];
    let ic = comp(&mut s, &format!("{n}_inner"), inner);
    let [w, h] = sz(&inner["solidSize"], [8, 8]);
    let sl = id(&s.execute("layer.newSolid", json!({"color": "#ffffff", "width": w, "height": h})).unwrap());
    if let Some(p) = inner["solidPos"].as_array() {
        s.execute("prop.set", json!({"layer": sl, "path": "transform/position", "value": [f(&p[0]), f(&p[1]), 0.0]})).unwrap();
    }
    // Keys written directly: prop.addKey snaps to the comp's frames, the reference motion graphics app's scripting does not
    // (holdKeys put a key between the 2 fps inner comp's frames).
    let hold = inner["holdKeys"].as_array();
    let keys: Vec<(f64, f64)> = hold.map_or(vec![(0.0, 0.0), (2.4, 96.0)], |a| a.iter().map(|k| (f(&k[0]), f(&k[1]))).collect());
    let interp = if hold.is_some() { Interp::Hold } else { Interp::Linear };
    let cid = s.active_comp_id().unwrap();
    let op = Arc::make_mut(&mut s.project).comp_mut(cid).unwrap().layer_mut(LayerId(sl)).unwrap().props.prop_mut("transform/opacity").unwrap();
    op.keys = keys
        .into_iter()
        .map(|(t, v)| {
            let mut k = Keyframe::new(Tick::from_seconds_f64(t), KV::Scalar(v));
            (k.in_interp, k.out_interp) = (interp, interp);
            k
        })
        .collect();
    let mut src = ic;
    if cs["mid"].is_object() {
        let m = &cs["mid"];
        src = comp(&mut s, &format!("{n}_mid"), m);
        let ml = id(&s.execute("layer.addItem", json!({"item": ic, "time": 0.0})).unwrap());
        if let Some(t) = m["startTime"].as_f64() {
            s.execute("layer.timing", json!({"layers": [ml], "start": t})).unwrap();
        }
        if let Some(p) = m["stretch"].as_f64() {
            stretch(&mut s, ml, p);
        }
    }
    let pc = comp(&mut s, n, &cs["parent"]);
    // The reference motion graphics app creates split layers above the original (the engine's preference default is below).
    s.execute("prefs.set", json!({"key": "general.createSplitLayersAbove", "value": true})).unwrap();
    let nest = id(&s.execute("layer.addItem", json!({"item": src, "time": 0.0})).unwrap());
    s.execute("layer.rename", json!({"layer": nest, "name": "Nest"})).unwrap();
    for op in cs["ops"].as_array().unwrap() {
        apply(&mut s, nest, op);
    }
    (s, pc)
}

fn interp(i: Interp) -> &'static str {
    match i {
        Interp::Linear => "linear",
        Interp::Hold => "hold",
        _ => "bezier",
    }
}

#[test]
fn ae_timing() {
    let Some(dir) = crate::ae_oracle::dir("ae-timing") else { return };
    let spec: Value = serde_json::from_str(&std::fs::read_to_string(format!("{dir}/spec.json")).unwrap()).unwrap();
    let ae: Value = serde_json::from_str(&std::fs::read_to_string(format!("{dir}/ae-timing.json")).unwrap()).unwrap();
    let mut bad = vec![];
    let mut frames = 0;
    for (cs, ac) in spec["cases"].as_array().unwrap().iter().zip(ae["cases"].as_array().unwrap()) {
        let name = cs["name"].as_str().unwrap();
        assert_eq!(ac["name"], name);
        assert!(ac["opErrors"].as_array().unwrap().is_empty(), "{name}: AE op errors {}", ac["opErrors"]);
        let (s, pc) = build(cs);
        let mut err = |what: String| bad.push(format!("{name}: {what}"));
        let near = |a: f64, b: f64| (a - b).abs() <= TOL_S;
        let c = s.project.comp(assembly_motion_project::ItemId(pc)).unwrap();
        let al = ac["layers"].as_array().unwrap();
        if al.len() != c.layers.len() {
            err(format!("{} layers, AE {}", c.layers.len(), al.len()));
            continue;
        }
        let times: Vec<f64> = cs["times"].as_array().map_or(vec![], |a| a.iter().map(f).collect());
        for (l, a) in c.layers.iter().zip(al) {
            let (ai, ao) = (f(&a["inPoint"]), f(&a["outPoint"]));
            let ours = [l.start_time.seconds(), l.in_point.seconds(), l.out_point.seconds(), l.stretch];
            let theirs = [f(&a["startTime"]), ai.min(ao), ai.max(ao), f(&a["stretch"])];
            if !ours.iter().zip(&theirs).all(|(x, y)| near(*x, *y)) {
                err(format!("start/in/out/stretch {ours:?}, AE {theirs:?}"));
            }
            let keys: Vec<(f64, f64, &str, &str)> = l.props.get("timeRemap").map_or(vec![], |p| {
                p.keys.iter().map(|k| (l.comp_time(k.time).seconds(), k.value.as_f64(), interp(k.in_interp), interp(k.out_interp))).collect()
            });
            let akeys: Vec<(f64, f64, &str, &str)> =
                a["remapKeys"].as_array().unwrap().iter().map(|k| (f(&k[0]), f(&k[1]), k[2].as_str().unwrap(), k[3].as_str().unwrap())).collect();
            let same_keys = keys.len() == akeys.len() && keys.iter().zip(&akeys).all(|(x, y)| near(x.0, y.0) && near(x.1, y.1) && x.2 == y.2 && x.3 == y.3);
            if l.props.get("timeRemap").is_some() != a["remap"].as_bool().unwrap() || !same_keys {
                err(format!("time remap keys {keys:?}, AE {akeys:?}"));
            }
            let ms: Vec<(f64, f64, String)> = l.markers.iter().map(|m| (l.comp_time(m.time).seconds(), m.duration.seconds(), m.comment.clone())).collect();
            let ams: Vec<(f64, f64, String)> =
                a["markers"].as_array().unwrap().iter().map(|m| (f(&m[0]), f(&m[1]), m[2].as_str().unwrap().to_string())).collect();
            if ms.len() != ams.len() || !ms.iter().zip(&ams).all(|(x, y)| near(x.0, y.0) && near(x.1, y.1) && x.2 == y.2) {
                err(format!("layer markers {ms:?}, AE {ams:?}"));
            }
            let ectx = assembly_motion_render::EvalCtx { project: &s.project, comp_id: c_id(pc), comp: c, time: Tick::ZERO, expr: None, footage: None };
            for (t, v) in times.iter().zip(a["sourceTime"].as_array().unwrap()) {
                // The expression's sourceTime() adds the nested comp's display start (expr host).
                let disp = match l.source {
                    assembly_motion_project::LayerSource::Comp { item } if l.props.get("timeRemap").is_none() => {
                        s.project.comp(item).unwrap().display_start.seconds()
                    }
                    _ => 0.0,
                };
                let st = ectx.at(Tick::from_seconds_f64(*t)).source_time(l).seconds() + disp;
                if !near(st, f(v)) {
                    err(format!("sourceTime({t}) {st}, AE {v}"));
                }
            }
        }
        let cms: Vec<(f64, f64, String)> = c.markers.iter().map(|m| (m.time.seconds(), m.duration.seconds(), m.comment.clone())).collect();
        let acms: Vec<(f64, f64, String)> =
            ac["compMarkers"].as_array().unwrap().iter().map(|m| (f(&m[0]), f(&m[1]), m[2].as_str().unwrap().to_string())).collect();
        if cms.len() != acms.len() || !cms.iter().zip(&acms).all(|(x, y)| near(x.0, y.0) && near(x.1, y.1) && x.2 == y.2) {
            err(format!("comp markers {cms:?}, AE {acms:?}"));
        }
        let wa = [c.work_area.0.seconds(), (c.work_area.1 - c.work_area.0).seconds()];
        if !near(wa[0], f(&ac["workArea"][0])) || !near(wa[1], f(&ac["workArea"][1])) {
            err(format!("work area {wa:?}, AE {}", ac["workArea"]));
        }
        for (i, t) in cs["frames"].as_array().unwrap().iter().enumerate() {
            if KNOWN.iter().any(|(k, fi, _)| *k == name && *fi == i) {
                continue;
            }
            frames += 1;
            let png = image::open(format!("{dir}/{name}@{i}.png")).unwrap().to_rgba8();
            let img = s.render(c_id(pc), Tick::from_seconds_f64(f(t)), RenderOpts { scale: 1.0, ..Default::default() });
            let mut worst = (0, [0u8; 4], [0u8; 4]);
            for (x, y, p) in png.enumerate_pixels() {
                let q = img.get(x as i64, y as i64);
                let ours = [0, 1, 2, 3].map(|k| (q[k].clamp(0.0, 1.0) * 255.0).round() as u8);
                let d = (0..4).map(|k| (ours[k] as i32 - p.0[k] as i32).abs()).max().unwrap();
                if d > worst.0 {
                    worst = (d, ours, p.0);
                }
            }
            if worst.0 > TOL_PX {
                err(format!("frame {i} (t {t}): ours {:?}, AE {:?}", worst.1, worst.2));
            }
        }
    }
    assert!(bad.is_empty(), "{} of the AE timing checks differ ({frames} frames compared):\n{}", bad.len(), bad.join("\n"));
}

fn c_id(id: u64) -> assembly_motion_project::ItemId {
    assembly_motion_project::ItemId(id)
}

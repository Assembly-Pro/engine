//! The reference motion graphics app oracle for keyframe operations (AREA KFTOOLS). The reference motion graphics app 22.6 built each scenario's keys,
//! performed the operation (Easy Ease, Toggle Hold, Time-Reverse, Exponential Scale, roving,
//! Separate Dimensions, Convert Expression to Keyframes, Copy/Paste, velocity), and recorded the
//! keys before and after (apps/editor/scripts/ae-oracle/kfops.jsx via run-kfops.sh). Here the same
//! "before" keys go through the engine command and the result must match the reference motion graphics app's "after" keys:
//! times, values, interpolation, auto/continuous/roving flags, the eases each side presents and
//! spatial tangents. Every mismatch is reported at once.

use assembly_motion_keyframe::{Ease, Interp, Keyframe, Value as KV, side_ease, spatial_tangents};
use assembly_motion_project::LayerId;
use assembly_motion_time::Tick;
use serde_json::{Value, json};

use crate::Session;

fn path_of(prop: &str) -> &'static str {
    match prop {
        "position" => "transform/position",
        "scale" => "transform/scale",
        "opacity" => "transform/opacity",
        "anchor" => "transform/anchor",
        _ => "transform/rotation",
    }
}

fn nums(v: &Value) -> Vec<f64> {
    match v.as_array() {
        Some(a) => a.iter().filter_map(Value::as_f64).collect(),
        None => v.as_f64().into_iter().collect(),
    }
}

fn interp(v: &Value) -> Interp {
    match v.as_str() {
        Some("bezier") => Interp::Bezier,
        Some("hold") => Interp::Hold,
        _ => Interp::Linear,
    }
}

/// A key as the reference motion graphics app stored it, in the shape of the engine property (`like`).
fn ae_key(k: &Value, like: &KV, spatial: bool) -> Keyframe {
    let mut c = nums(&k["v"]);
    c.resize(like.components().len(), 0.0);
    let mut key = Keyframe::new(Tick::from_seconds_f64(k["t"].as_f64().unwrap()), like.with_components(&c));
    key.in_interp = interp(&k["in"]);
    key.out_interp = interp(&k["out"]);
    let eases = |side: &str| -> Vec<Ease> {
        let list: Vec<Ease> = k[side]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                let e = nums(e);
                Ease { speed: e[0], influence: e[1] / 100.0 }
            })
            .collect();
        if spatial { list[..1].to_vec() } else { list }
    };
    key.in_ease = eases("inEase");
    key.out_ease = eases("outEase");
    key.continuous = k["continuous"].as_bool().unwrap_or(false);
    key.auto_bezier = k["autoBezier"].as_bool().unwrap_or(false);
    key.roving = k["roving"].as_bool().unwrap_or(false);
    if spatial {
        let v3 = |j: &Value| {
            let a = nums(j);
            [a[0], a[1], a.get(2).copied().unwrap_or(0.0)]
        };
        key.spatial_in = v3(&k["spatialIn"]);
        key.spatial_out = v3(&k["spatialOut"]);
        key.spatial_auto = k["spatialAuto"].as_bool().unwrap_or(true);
        key.spatial_continuous = k["spatialContinuous"].as_bool().unwrap_or(false);
    }
    key
}

fn keys_of(s: &Session, l: u64, path: &str) -> (Vec<Keyframe>, bool) {
    let pr = s.active_comp().unwrap().layer(LayerId(l)).unwrap().props.prop(path).unwrap().clone();
    (pr.keys, pr.spatial)
}

fn select(s: &mut Session, l: u64, path: &str, which: &Value) {
    let (keys, _) = keys_of(s, l, path);
    let idx: Vec<usize> = match which.as_array() {
        Some(a) => a.iter().filter_map(Value::as_u64).map(|i| i as usize - 1).collect(),
        None => (0..keys.len()).collect(),
    };
    let sel: Vec<Value> = idx.iter().map(|&i| json!({"layer": l, "path": path, "time": keys[i].time.seconds()})).collect();
    s.execute("keys.select", json!({"keys": sel})).unwrap();
}

/// Runs one the reference motion graphics app step on the engine. `Err` is allowed only where the reference motion graphics app left the keys unchanged.
fn step(s: &mut Session, l: u64, path: &str, st: &Value) -> Result<(), String> {
    let run = |s: &mut Session, id: &str, p: Value| s.execute(id, p).map(|_| ()).map_err(|e| format!("{id}: {e}"));
    if let Some(m) = st.as_str() {
        return match m {
            "Easy Ease" => run(s, "keys.easyEase", json!({})),
            "Easy Ease In" => run(s, "keys.easyEaseIn", json!({})),
            "Easy Ease Out" => run(s, "keys.easyEaseOut", json!({})),
            "Toggle Hold Keyframe" => run(s, "keys.toggleHold", json!({})),
            "Time-Reverse Keyframes" => run(s, "keys.timeReverse", json!({})),
            "Exponential Scale" => run(s, "keys.exponentialScale", json!({})),
            "Convert Expression to Keyframes" => run(s, "prop.convertExpressionToKeyframes", json!({"layer": l, "path": path})),
            "Copy" => run(s, "keys.copy", json!({})),
            "Paste" => run(s, "keys.paste", json!({"layers": [l]})),
            _ => panic!("unmapped AE command {m}"),
        };
    }
    if let Some(t) = st["time"].as_f64() {
        run(s, "time.set", json!({"time": t}))?;
    }
    if st["select"].is_string() || st["select"].is_array() {
        select(s, l, path, &st["select"]);
    }
    for r in st["interp"].as_array().into_iter().flatten() {
        select(s, l, path, &json!([r["key"]]));
        run(s, "keys.interpolation", json!({"in": r["in"], "out": r["out"]}))?;
    }
    if let Some(rove) = st["rove"].as_array() {
        select(s, l, path, &json!(rove));
        run(s, "keys.interpolation", json!({"roving": true}))?;
    }
    for e in st["ease"].as_array().into_iter().flatten() {
        select(s, l, path, &json!([e["key"]]));
        let mut p = json!({});
        for (side, sp, inf) in [("in", "inSpeed", "inInfluence"), ("out", "outSpeed", "outInfluence")] {
            if let Some(a) = e[side].as_array() {
                p[sp] = a[0].clone();
                p[inf] = a[1].clone();
            }
        }
        if let Some(c) = e["continuous"].as_bool() {
            p["continuous"] = json!(c);
        }
        run(s, "keys.velocity", p)?;
    }
    if let Some(v) = st["separate"].as_bool() {
        run(s, "prop.separateDimensions", json!({"layer": l, "value": v}))?;
    }
    Ok(())
}

fn close(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol * a.abs().max(b.abs()).max(1.0)
}

/// Compares engine keys with the reference motion graphics app's, pushing every difference to `bad`.
fn compare(name: &str, what: &str, got: &[Keyframe], spatial: bool, want: &[Value], values: bool, bad: &mut Vec<String>) {
    if got.len() != want.len() {
        bad.push(format!("[{name}] {what}: {} keys, AE {}", got.len(), want.len()));
        return;
    }
    let n = got.len();
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        let at = format!("[{name}] {what} key {}", i + 1);
        let rove = w["roving"].as_bool().unwrap_or(false);
        let t = w["t"].as_f64().unwrap();
        if !close(g.time.seconds(), t, if rove { 1e-3 } else { 1e-6 }) {
            bad.push(format!("{at}: time {:.5}, AE {t:.5}", g.time.seconds()));
        }
        let wv = nums(&w["v"]);
        let gv = g.value.components();
        if values && wv.iter().zip(&gv).any(|(a, b)| !close(*a, *b, 1e-4)) {
            bad.push(format!("{at}: value {gv:?}, AE {wv:?}"));
        }
        let (wi, wo) = (interp(&w["in"]), interp(&w["out"]));
        if (g.in_interp, g.out_interp) != (wi, wo) {
            bad.push(format!("{at}: interpolation {:?}/{:?}, AE {wi:?}/{wo:?}", g.in_interp, g.out_interp));
        }
        let auto = w["autoBezier"].as_bool().unwrap_or(false);
        if g.auto_bezier != auto {
            bad.push(format!("{at}: autoBezier {}, AE {auto}", g.auto_bezier));
        }
        let cont = w["continuous"].as_bool().unwrap_or(false);
        if !auto && g.continuous != cont {
            bad.push(format!("{at}: continuous {}, AE {cont}", g.continuous));
        }
        if g.roving != rove {
            bad.push(format!("{at}: roving {}, AE {rove}", g.roving));
        }
        // The ease each side presents (Keyframe Velocity / Graph Editor). Sides without a
        // neighbour, hold sides and roving keys (the reference motion graphics app shows the run's average speed) are skipped.
        let is_spatial = spatial && matches!(g.value, KV::Vec2(_) | KV::Vec3(_));
        for (out, side) in [(false, "inEase"), (true, "outEase")] {
            if !values || rove || (!out && i == 0) || (out && i + 1 == n) {
                continue;
            }
            // A side facing a Hold side shows the reference motion graphics app's placeholder ease (0 speed).
            let facing = if out { got[i + 1].in_interp } else { got[i - 1].out_interp };
            if facing == Interp::Hold {
                continue;
            }
            for (d, e) in w[side].as_array().unwrap().iter().enumerate().take(if is_spatial { 1 } else { gv.len() }) {
                let Some(ge) = side_ease(got, i, d, is_spatial, out) else { continue };
                let e = nums(e);
                if !close(ge.speed, e[0], 1e-3) || (ge.influence * 100.0 - e[1]).abs() > 1e-3 {
                    bad.push(format!("{at}: {side}[{d}] [{:.4}, {:.4}], AE [{:.4}, {:.4}]", ge.speed, ge.influence * 100.0, e[0], e[1]));
                }
            }
        }
        if is_spatial && values {
            let auto_s = w["spatialAuto"].as_bool().unwrap_or(true);
            if g.spatial_auto != auto_s {
                bad.push(format!("{at}: spatialAuto {}, AE {auto_s}", g.spatial_auto));
            }
            let (ti, to) = spatial_tangents(got, i);
            for (skip, side, gt) in [(i == 0, "spatialIn", ti), (i + 1 == n, "spatialOut", to)] {
                let wt = nums(&w[side]);
                if !skip && wt.iter().zip(gt).any(|(a, b)| !close(*a, b, 1e-4)) {
                    bad.push(format!("{at}: {side} {gt:?}, AE {wt:?}"));
                }
            }
        }
    }
}

/// The reference motion graphics app behaviour deliberately not reproduced. Copy/Paste's ease rewriting (the 6 sides of
/// copy-paste / paste-multi-scale / paste-all-scale) is reproduced since parity2 core
/// (`anim::pasted_eases`), so nothing is excused now.
fn known_divergence(_name: &str, _line: &str) -> bool {
    false
}

#[test]
fn ae_kfops_oracle() {
    let Some(path) = crate::ae_oracle::file("ae-kfops.json") else { return };
    let d: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let mut bad = vec![];
    let mut known = vec![];
    let mut count = 0;
    for run in d["runs"].as_array().unwrap() {
        let c = &run["comp"];
        for sc in run["scenarios"].as_array().unwrap() {
            let name = sc["name"].as_str().unwrap();
            let path = path_of(sc["prop"].as_str().unwrap());
            let mut s = Session::default();
            s.execute("comp.new", json!({"name": "Main", "width": c["width"], "height": c["height"], "frameRate": c["fps"], "duration": c["duration"]}))
                .unwrap();
            let l = s.execute("layer.newSolid", json!({"color": "#ff0000", "width": 100, "height": 100})).unwrap()["layer"].as_u64().unwrap();
            let cid = s.active_comp_id().unwrap();
            {
                let proj = std::sync::Arc::make_mut(&mut s.project);
                let pr = proj.comp_mut(cid).unwrap().layer_mut(LayerId(l)).unwrap().props.prop_mut(path).unwrap();
                let (like, spatial) = (pr.value.clone(), pr.spatial);
                pr.keys = sc["before"].as_array().unwrap().iter().map(|k| ae_key(k, &like, spatial)).collect();
            }
            let steps = match sc["op"].as_array() {
                Some(a) => a.clone(),
                None => vec![sc["op"].clone()],
            };
            let mut mine = vec![];
            for st in &steps {
                if let Err(e) = step(&mut s, l, path, st) {
                    // The reference motion graphics app refused silently only for out-of-range Exponential Scale (keys unchanged).
                    if name != "expscale-zero" {
                        mine.push(format!("[{name}] engine refused: {e}"));
                    }
                }
            }
            // Convert Expression: this crate has no expression host, so only the baked key
            // structure is compared (times, interpolation, flags); values, and the eases and
            // tangents they imply, are covered by the expression oracle.
            let values = !name.starts_with("convert-expr");
            if sc["x"].as_array().is_some_and(|a| !a.is_empty()) {
                for (axis, p) in [("x", "transform/positionX"), ("y", "transform/positionY")] {
                    let (keys, sp) = keys_of(&s, l, p);
                    compare(name, axis, &keys, sp, sc[axis].as_array().unwrap(), values, &mut mine);
                }
            } else {
                let (keys, sp) = keys_of(&s, l, path);
                compare(name, "keys", &keys, sp, sc["after"].as_array().unwrap(), values, &mut mine);
            }
            for m in mine {
                if known_divergence(name, &m) { known.push(m) } else { bad.push(m) }
            }
            count += 1;
        }
    }
    assert!(count >= 50, "fixture has {count} scenarios");
    eprintln!("{count} AE keyframe-operation scenarios; {} known paste-ease divergences:\n{}", known.len(), known.join("\n"));
    assert!(bad.is_empty(), "{} mismatches vs After Effects {}:\n{}", bad.len(), d["ae"], bad.join("\n"));
}

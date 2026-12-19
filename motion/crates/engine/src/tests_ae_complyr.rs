//! The reference motion graphics app oracle for layer types and composition operations: solids, nulls, adjustment and guide
//! layers, layer vs source names, Layer (Solid) Settings, Replace Source, Pre-compose (move /
//! leave attributes, several layers), Trim Comp to Work Area, Lift / Extract Work Area,
//! background colour and marker label / protected region, compared with the reference motion graphics app 22.6.
//!
//! `tests/fixtures/ae-complyr/spec.json` lists cases; `apps/editor/scripts/ae-oracle/run-complyr.sh`
//! builds each in the reference motion graphics app with scripting setters and menu commands that open no dialog (Null Object,
//! Adjustment Layer, Trim Comp to Work Area, Lift / Extract Work Area), then records every comp
//! the case made (`ae-complyr.json`) and saves PNGs. This test builds the same comps through
//! engine commands and compares names, sources, transforms, timing, switches, markers and
//! pixels.
//!
//! Known, documented differences (not compared):
//! - Trim Comp to Work Area: The reference motion graphics app shrinks layers wholly outside the work area to a 1/99 s sliver at
//!   their near edge; ours keeps their length. Only the near edge and start are compared.
//! - the reference motion graphics app's empty "ADBE Mask Atom" (no vertices) masks nothing; ours is a rect over the layer.
//! - PNG pixels with alpha 0 carry the reference motion graphics app's background colour in RGB; only alpha is compared there.

use assembly_motion_project::{ItemId, ItemKind, Layer, LayerSource};
use assembly_motion_render::RenderOpts;
use assembly_motion_time::Tick;
use serde_json::{Value, json};
use std::collections::BTreeMap;

use crate::Session;

const TOL: f64 = 1e-3;
const TOL_PX: i32 = 1;

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap()
}
fn hex(c: &Value) -> String {
    let a = c.as_array().unwrap();
    format!("#{}", a.iter().map(|v| format!("{:02x}", (f(v) * 255.0).round() as u8)).collect::<String>())
}

/// Engine layer id at the reference motion graphics app index `i` (1-based, top = 1).
fn at(s: &Session, comp: u64, i: &Value) -> u64 {
    s.project.comp(ItemId(comp)).unwrap().layers[i.as_u64().unwrap() as usize - 1].id.0
}

fn solid(s: &mut Session, comp: u64, d: &Value, n: usize) -> u64 {
    let c = s.project.comp(ItemId(comp)).unwrap();
    let size = d["size"].as_array().map_or([c.width as u64, c.height as u64], |a| [a[0].as_u64().unwrap(), a[1].as_u64().unwrap()]);
    let name = d["name"].as_str().map_or(format!("s{n}"), str::to_string);
    let l = s.execute("layer.newSolid", json!({"comp": comp, "name": name, "color": hex(&d["solid"]), "width": size[0], "height": size[1]})).unwrap()["layer"]
        .as_u64()
        .unwrap();
    for (k, path) in [("anchor", "transform/anchor"), ("pos", "transform/position"), ("scale", "transform/scale")] {
        if let Some(a) = d[k].as_array() {
            let z = if k == "scale" { 100.0 } else { 0.0 };
            s.execute("prop.set", json!({"comp": comp, "layer": l, "path": path, "value": [f(&a[0]), f(&a[1]), z]})).unwrap();
        }
    }
    if let Some(o) = d["opacity"].as_f64() {
        s.execute("prop.set", json!({"comp": comp, "layer": l, "path": "transform/opacity", "value": o})).unwrap();
    }
    for (k, p) in [("start", "start"), ("in", "in"), ("out", "out")] {
        if let Some(v) = d[k].as_f64() {
            s.execute("layer.timing", json!({"comp": comp, "layers": [l], p: v})).unwrap();
        }
    }
    l
}

/// Builds a case; returns the session and its comps by name.
fn build(cs: &Value) -> (Session, BTreeMap<String, u64>) {
    let mut s = Session::default();
    let mut comps = BTreeMap::new();
    let defs = match cs["comps"].as_array() {
        Some(a) => a.clone(),
        None => vec![json!({"name": cs["name"], "comp": cs["comp"], "layers": cs["layers"]})],
    };
    for d in defs.iter().rev() {
        let c = &d["comp"];
        let mut p = json!({"name": d["name"], "width": c["size"][0], "height": c["size"][1], "duration": c["duration"], "frameRate": 30});
        if let Some(bg) = c["bg"].as_array() {
            p["background"] = json!(bg);
        }
        let id = s.execute("comp.new", p).unwrap()["comp"].as_u64().unwrap();
        comps.insert(d["name"].as_str().unwrap().to_string(), id);
        let ls = d["layers"].as_array().cloned().unwrap_or_default();
        for (i, l) in ls.iter().enumerate().rev() {
            if let Some(n) = l["nest"].as_str() {
                let nl = s.execute("layer.addItem", json!({"comp": id, "item": comps[n], "time": 0.0})).unwrap()["layer"].as_u64().unwrap();
                if let Some(name) = l["name"].as_str() {
                    s.execute("layer.rename", json!({"comp": id, "layer": nl, "name": name})).unwrap();
                }
            } else {
                solid(&mut s, id, l, i + 1);
            }
        }
    }
    let root = defs[0]["name"].as_str().unwrap().to_string();
    for op in cs["ops"].as_array().cloned().unwrap_or_default() {
        let c = op["comp"].as_str().map_or(comps[&root], |n| comps[n]);
        s.open_comp(ItemId(c));
        let r = |s: &Session, v: &Value| at(s, c, v);
        if let Some(w) = op["workArea"].as_array() {
            s.execute("comp.workArea", json!({"comp": c, "start": f(&w[0]), "end": f(&w[0]) + f(&w[1])})).unwrap();
        }
        if let Some(sel) = op["select"].as_array() {
            let ids: Vec<u64> = sel.iter().map(|i| r(&s, i)).collect();
            s.execute("layer.select", json!({"comp": c, "layers": ids})).unwrap();
        }
        if let Some(m) = op["menu"].as_str() {
            if op["select"].is_null() {
                s.execute("edit.deselectAll", json!({})).unwrap();
            }
            let cmd = match m {
                "Null Object" => "layer.newNull",
                "Adjustment Layer" => "layer.newAdjustment",
                "Trim Comp to Work Area" => "comp.trimToWorkArea",
                "Lift Work Area" => "edit.liftWorkArea",
                "Extract Work Area" => "edit.extractWorkArea",
                other => panic!("map menu {other}"),
            };
            s.execute(cmd, json!({"comp": c})).unwrap_or_else(|e| panic!("{m}: {e}"));
        }
        if op["addNull"] == true {
            s.execute("layer.newNull", json!({"comp": c})).unwrap();
        }
        if !op["guide"].is_null() {
            let l = r(&s, &op["guide"]);
            s.execute("layer.setSwitch", json!({"comp": c, "layers": [l], "switch": "guide", "value": true})).unwrap();
        }
        if let Some(a) = op["rename"].as_array() {
            let l = r(&s, &a[0]);
            s.execute("layer.rename", json!({"comp": c, "layer": l, "name": a[1]})).unwrap();
        }
        if let Some(a) = op["renameSource"].as_array() {
            let l = r(&s, &a[0]);
            let item = s.project.comp(ItemId(c)).unwrap().layer(assembly_motion_project::LayerId(l)).unwrap().source.item().unwrap();
            s.execute("project.rename", json!({"item": item.0, "name": a[1]})).unwrap();
        }
        if let Some(a) = op["solidColor"].as_array() {
            let l = r(&s, &a[0]);
            s.execute("layer.settings", json!({"comp": c, "layer": l, "color": hex(&a[1])})).unwrap();
        }
        if let Some(a) = op["solidSize"].as_array() {
            let l = r(&s, &a[0]);
            s.execute("layer.settings", json!({"comp": c, "layer": l, "width": a[1][0], "height": a[1][1]})).unwrap();
        }
        if let Some(a) = op["replace"].as_array() {
            let (l, from) = (r(&s, &a[0]), r(&s, &a[1]));
            let item = s.project.comp(ItemId(c)).unwrap().layer(assembly_motion_project::LayerId(from)).unwrap().source.item().unwrap();
            s.execute("layer.replaceSource", json!({"comp": c, "layers": [l], "item": item.0})).unwrap();
        }
        if let Some(a) = op["effect"].as_array() {
            let l = r(&s, &a[0]);
            let fx = match a[1].as_str().unwrap() {
                "ADBE Invert" => "ec.channel.invert",
                other => panic!("map effect {other}"),
            };
            s.execute("effect.apply", json!({"comp": c, "layers": [l], "effect": fx})).unwrap();
        }
        if !op["mask"].is_null() {
            let l = r(&s, &op["mask"]);
            let layer = s.project.comp(ItemId(c)).unwrap().layer(assembly_motion_project::LayerId(l)).unwrap().clone();
            let (w, h) = assembly_motion_render::source_size(&s.project, &layer);
            s.execute("layer.addMask", json!({"comp": c, "layer": l, "rect": [0, 0, w, h]})).unwrap();
        }
        if let Some(a) = op["precompose"].as_array() {
            let ids: Vec<u64> = a.iter().map(|i| r(&s, i)).collect();
            let mode = if op["move"] == true { "move" } else { "leave" };
            let res = s.execute("layer.precompose", json!({"comp": c, "layers": ids, "name": op["name"], "mode": mode})).unwrap();
            comps.insert(op["name"].as_str().unwrap().to_string(), res["comp"].as_u64().unwrap());
        }
        if let Some(m) = op["compMarker"].as_object() {
            let mut p = json!({"comp": c, "new": true, "time": m["time"], "comment": m.get("comment").cloned().unwrap_or(json!(""))});
            for (k, q) in [("duration", "duration"), ("label", "label"), ("protectedRegion", "protected")] {
                if let Some(v) = m.get(k) {
                    p[q] = v.clone();
                }
            }
            s.execute("markers.set", p).unwrap();
        }
    }
    (s, comps)
}

fn kind(l: &Layer) -> &'static str {
    match l.source {
        LayerSource::Null => "null",
        LayerSource::Comp { .. } => "comp",
        LayerSource::Solid { .. } if l.switches.adjustment => "adjustment",
        LayerSource::Solid { .. } => "solid",
        _ => "other",
    }
}

#[test]
fn ae_complyr() {
    let Some(dir) = crate::ae_oracle::dir("ae-complyr") else { return };
    let spec: Value = serde_json::from_str(&std::fs::read_to_string(format!("{dir}/spec.json")).unwrap()).unwrap();
    let ae: Value = serde_json::from_str(&std::fs::read_to_string(format!("{dir}/ae-complyr.json")).unwrap()).unwrap();
    let mut bad = vec![];
    let (mut checks, mut frames) = (0, 0);
    for (cs, ac) in spec["cases"].as_array().unwrap().iter().zip(ae["cases"].as_array().unwrap()) {
        let name = cs["name"].as_str().unwrap();
        assert_eq!(ac["name"], name);
        assert!(ac["opErrors"].as_array().unwrap().is_empty(), "{name}: AE op errors {}", ac["opErrors"]);
        let (s, comps) = build(cs);
        let mut err = |what: String| bad.push(format!("{name}: {what}"));
        let near = |a: f64, b: &Value| (a - f(b)).abs() <= TOL;
        let trim = cs["ops"].as_array().is_some_and(|o| o.iter().any(|op| op["menu"] == "Trim Comp to Work Area"));
        for acomp in ac["comps"].as_array().unwrap() {
            let cn = acomp["name"].as_str().unwrap();
            let Some(&cid) = comps.get(cn) else {
                err(format!("no comp {cn}"));
                continue;
            };
            let c = s.project.comp(ItemId(cid)).unwrap();
            checks += 1;
            if [c.width as f64, c.height as f64, c.duration.seconds()] != [f(&acomp["size"][0]), f(&acomp["size"][1]), f(&acomp["duration"])] {
                err(format!("{cn}: size/duration {}x{} {}, AE {} {}", c.width, c.height, c.duration.seconds(), acomp["size"], acomp["duration"]));
            }
            if !(0..3).all(|i| (c.background[i] as f64 - f(&acomp["bg"][i])).abs() < 1e-3) {
                err(format!("{cn}: background {:?}, AE {}", c.background, acomp["bg"]));
            }
            if !near(c.work_area.0.seconds(), &acomp["workArea"][0]) || !near((c.work_area.1 - c.work_area.0).seconds(), &acomp["workArea"][1]) {
                err(format!("{cn}: work area {:?}, AE {}", c.work_area, acomp["workArea"]));
            }
            let am = acomp["markers"].as_array().unwrap();
            let same_markers = c.markers.len() == am.len()
                && c.markers.iter().zip(am).all(|(m, a)| {
                    near(m.time.seconds(), &a["time"])
                        && near(m.duration.seconds(), &a["duration"])
                        && m.comment == a["comment"].as_str().unwrap()
                        && assembly_motion_color::Label::ALL.iter().position(|l| *l == m.label) == a["label"].as_u64().map(|v| v as usize)
                        && m.protected == a["protectedRegion"].as_bool().unwrap()
                });
            if !same_markers {
                err(format!(
                    "{cn}: comp markers {:?}, AE {am:?}",
                    c.markers.iter().map(|m| (m.time.seconds(), m.duration.seconds(), &m.comment, m.label.name(), m.protected)).collect::<Vec<_>>()
                ));
            }
            let al = acomp["layers"].as_array().unwrap();
            if al.len() != c.layers.len() {
                err(format!("{cn}: {} layers, AE {}", c.layers.len(), al.len()));
                continue;
            }
            for (l, a) in c.layers.iter().zip(al) {
                checks += 1;
                let ln = &l.name;
                let src = l.source.item().and_then(|i| s.project.item(i));
                let (sw, sh) = assembly_motion_render::source_size(&s.project, l);
                let mut diffs = vec![];
                if ln != a["name"].as_str().unwrap() {
                    diffs.push(format!("name {ln}, AE {}", a["name"]));
                }
                if kind(l) != a["kind"].as_str().unwrap() {
                    diffs.push(format!("kind {}, AE {}", kind(l), a["kind"]));
                }
                if let Some(asrc) = a["source"].as_str().filter(|_| !matches!(l.source, LayerSource::Null))
                    && src.map(|i| i.name.as_str()) != Some(asrc)
                {
                    diffs.push(format!("source {:?}, AE {asrc}", src.map(|i| &i.name)));
                }
                if [sw as f64, sh as f64] != [f(&a["sourceSize"][0]), f(&a["sourceSize"][1])] {
                    diffs.push(format!("source size {sw}x{sh}, AE {}", a["sourceSize"]));
                }
                if let (Some(ItemKind::Solid(so)), Some(ac)) = (src.map(|i| &i.kind), a["color"].as_array())
                    && !(0..3).all(|i| (so.color[i] as f64 - f(&ac[i])).abs() < 2.0 / 255.0)
                {
                    diffs.push(format!("solid colour {:?}, AE {ac:?}", so.color));
                }
                for (path, k) in [("transform/anchor", "anchor"), ("transform/position", "position"), ("transform/scale", "scale")] {
                    let v = l.props.prop(path).map(|p| p.value.components()).unwrap_or_default();
                    if !(0..2).all(|i| v.get(i).is_some_and(|x| near(*x, &a[k][i]))) {
                        diffs.push(format!("{k} {v:?}, AE {}", a[k]));
                    }
                }
                let op = l.props.prop("transform/opacity").map_or(f64::NAN, |p| p.value.as_f64());
                if !near(op, &a["opacity"]) {
                    diffs.push(format!("opacity {op}, AE {}", a["opacity"]));
                }
                let (st, i, o) = (l.start_time.seconds(), l.in_point.seconds(), l.out_point.seconds());
                let outside = trim && (f(&a["outPoint"]) <= 0.0 || f(&a["inPoint"]) >= c.duration.seconds());
                let timing_ok = near(st, &a["start"])
                    && if outside {
                        // Wholly outside after Trim Comp to Work Area: compare the near edge only.
                        if f(&a["outPoint"]) <= 0.0 { near(o, &a["outPoint"]) } else { near(i, &a["inPoint"]) }
                    } else {
                        near(i, &a["inPoint"]) && near(o, &a["outPoint"])
                    };
                if !timing_ok {
                    diffs.push(format!("start/in/out {st} {i} {o}, AE {} {} {}", a["start"], a["inPoint"], a["outPoint"]));
                }
                if l.switches.guide != a["guide"].as_bool().unwrap() || l.switches.adjustment != a["adjustment"].as_bool().unwrap() {
                    diffs.push(format!("guide/adjustment {} {}, AE {} {}", l.switches.guide, l.switches.adjustment, a["guide"], a["adjustment"]));
                }
                let count = |g: &str| l.props.sub(g).map_or(0, |g| g.children.len()) as u64;
                if count("effects") != a["effects"].as_u64().unwrap() || count("masks") != a["masks"].as_u64().unwrap() {
                    diffs.push(format!("effects/masks {} {}, AE {} {}", count("effects"), count("masks"), a["effects"], a["masks"]));
                }
                if !diffs.is_empty() {
                    err(format!("{cn} layer {ln}: {}", diffs.join("; ")));
                }
            }
        }
        let root = cs["comps"].as_array().map_or(name, |a| a[0]["name"].as_str().unwrap());
        for (i, fr) in cs["frames"].as_array().cloned().unwrap_or_default().iter().enumerate() {
            frames += 1;
            let cid = comps[fr["comp"].as_str().unwrap_or(root)];
            let png = image::open(format!("{dir}/{name}@{i}.png")).unwrap().to_rgba8();
            let img = s.render(ItemId(cid), Tick::from_seconds_f64(f(&fr["t"])), RenderOpts { scale: 1.0, ..Default::default() });
            let mut worst = (0, [0u8; 4], [0u8; 4], (0, 0));
            for (x, y, p) in png.enumerate_pixels() {
                let q = img.get(x as i64, y as i64);
                let ours = [0, 1, 2, 3].map(|k| (q[k].clamp(0.0, 1.0) * 255.0).round() as u8);
                let ks = if p.0[3] == 0 && ours[3] == 0 { 3..4 } else { 0..4 };
                let d = ks.map(|k| (ours[k] as i32 - p.0[k] as i32).abs()).max().unwrap_or(0);
                if d > worst.0 {
                    worst = (d, ours, p.0, (x, y));
                }
            }
            if worst.0 > TOL_PX {
                err(format!("frame {i}: at {:?} ours {:?}, AE {:?}", worst.3, worst.1, worst.2));
            }
        }
    }
    assert!(bad.is_empty(), "{} AE comp/layer checks differ ({checks} comps+layers, {frames} frames):\n{}", bad.len(), bad.join("\n"));
}

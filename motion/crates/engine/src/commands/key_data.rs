//! The reference motion graphics app "Keyframe Data" text (the tab-separated clipboard format the reference motion graphics app, Mocha and most
//! trackers exchange): `keys.pasteData` turns it into keyframes, `keys.copyData` writes the
//! selected keys as it.
//!
//! Format (third-party docs, "Keyframe data on the clipboard"; docs-based, no the reference motion graphics app capture; the cells
//! shown here two spaces apart are tab-separated):
//!
//! ```text
//! The reference motion graphics app 8.0 Keyframe Data
//!
//!   Units Per Second  30
//!   Source Width  1920
//!   Source Height  1080
//!   Source Pixel Aspect Ratio  1
//!   Comp Pixel Aspect Ratio  1
//!
//! Transform  Position
//!   Frame  X pixels  Y pixels  Z pixels
//!   0  960  540  0
//!   1  962.5  541  0
//!
//! End of Keyframe Data
//! ```
//!
//! Each block names a property by its group and property names (`Effects  Point Control #1
//! Point #2`; the `#n` suffixes are dropped and names matched like `path`). Frame 0 lands at
//! the paste time; frames are in Units Per Second. Pasted keys are Linear in time and space
//! (the text carries no interpolation).

use assembly_motion_keyframe::{Interp, Keyframe, Value as KV};
use assembly_motion_project::{LayerId, PropGroup, Uid};
use assembly_motion_time::Tick;
use serde_json::{Value, json};

use super::{CommandSpec, bad, comp_id, f_p, has_comp, has_keys, layers_p, str_p, time_p};
use crate::{EngineError, KeyRef, Result, Session, cmd};

const CMD: &str = "keys.pasteData";

/// One property block: its name path and (frame, values) rows.
#[derive(Debug, PartialEq)]
pub struct Block {
    pub names: Vec<String>,
    pub rows: Vec<(f64, Vec<f64>)>,
}

/// Parsed Keyframe Data: the frame rate (Units Per Second) and the property blocks.
#[derive(Debug, PartialEq)]
pub struct KeyData {
    pub fps: f64,
    pub blocks: Vec<Block>,
}

/// Drop the reference motion graphics app's ` #n` index suffix from a group / property name.
fn bare(name: &str) -> String {
    let n = name.trim();
    match n.rsplit_once(" #") {
        Some((a, b)) if !b.is_empty() && b.chars().all(|c| c.is_ascii_digit()) => a.trim().to_string(),
        _ => n.to_string(),
    }
}

pub fn parse(text: &str) -> std::result::Result<KeyData, String> {
    let mut lines = text.lines().map(|l| l.trim_end_matches('\r'));
    let first = lines.by_ref().find(|l| !l.trim().is_empty()).ok_or("empty text")?;
    if !(first.trim_start().starts_with("Adobe After Effects") && first.contains("Keyframe Data")) {
        return Err("not Keyframe Data clipboard text (the first line must read `Adobe After Effects 8.0 Keyframe Data`)".into());
    }
    let mut fps = None;
    let mut blocks: Vec<Block> = vec![];
    let mut cur: Option<Block> = None;
    for line in lines {
        if line.trim().is_empty() {
            blocks.extend(cur.take());
            continue;
        }
        if line.trim() == "End of Keyframe Data" {
            break;
        }
        let cells: Vec<&str> = line.split('\t').map(str::trim).collect();
        if !line.starts_with('\t') && !line.starts_with(' ') {
            // A block header: group(s) and property name.
            blocks.extend(cur.take());
            let names: Vec<String> = cells.iter().filter(|c| !c.is_empty()).map(|c| bare(c)).collect();
            cur = Some(Block { names, rows: vec![] });
            continue;
        }
        let cells: Vec<&str> = cells.into_iter().filter(|c| !c.is_empty()).collect();
        match (&mut cur, cells.first()) {
            (None, Some(&"Units Per Second")) => fps = cells.get(1).and_then(|v| v.parse::<f64>().ok()),
            (None, _) => {}
            (Some(_), Some(&"Frame")) => {}
            (Some(b), Some(f)) => {
                let frame: f64 = f.parse().map_err(|_| format!("`{}`: bad frame number `{f}`", b.names.join(" ")))?;
                let vals = cells.get(1..).unwrap_or_default().iter().map(|v| v.parse::<f64>()).collect::<std::result::Result<Vec<_>, _>>();
                let vals = vals.map_err(|_| format!("`{}` frame {frame}: values must be numbers", b.names.join(" ")))?;
                if !frame.is_finite() || vals.iter().any(|v| !v.is_finite()) {
                    return Err(format!("`{}` frame {frame}: values must be finite", b.names.join(" ")));
                }
                b.rows.push((frame, vals));
            }
            (Some(_), None) => {}
        }
    }
    blocks.extend(cur);
    blocks.retain(|b| !b.rows.is_empty());
    let fps = fps.filter(|f| *f > 0.0 && f.is_finite()).ok_or("missing or bad `Units Per Second`")?;
    if blocks.is_empty() {
        return Err("no keyframes in the text".into());
    }
    Ok(KeyData { fps, blocks })
}

/// A block's property: names joined as a path, matched against ids and display names.
fn resolve(props: &PropGroup, names: &[String]) -> std::result::Result<Uid, String> {
    // The reference motion graphics app writes 2D Rotation as plain `Rotation`; Time Remap is a top-level property.
    let path = names.iter().map(|n| n.replace('/', " ")).collect::<Vec<_>>().join("/");
    props.resolve_prop(&path).map(|p| p.uid)
}

fn paste_data(s: &mut Session, p: &Value) -> Result<Value> {
    let text = str_p(p, "text").ok_or_else(|| bad(CMD, "missing `text` (Keyframe Data clipboard text)"))?;
    let data = parse(text).map_err(|e| bad(CMD, e))?;
    let cid = comp_id(s, p)?;
    let comp = s.project.comp(cid).ok_or(EngineError::NoComp)?;
    let start = time_p(s, p, Some(comp));
    let (_, targets) = layers_p(s, p)?;
    let lid = match targets.as_slice() {
        [l] => *l,
        [] => return Err(bad(CMD, "no `layer` given and no layer selected")),
        _ => return Err(bad(CMD, "paste Keyframe Data onto one layer")),
    };
    let layer = comp.layer(lid).ok_or(EngineError::NoComp)?;
    if layer.switches.locked {
        return Err(bad(CMD, "the layer is locked"));
    }
    // Resolve every block first: nothing is pasted if one does not fit.
    let mut plan: Vec<(Uid, &Block)> = vec![];
    for b in &data.blocks {
        let uid = resolve(&layer.props, &b.names).map_err(|e| bad(CMD, format!("`{}`: {e}", b.names.join(" "))))?;
        let pr = layer.props.find(uid).ok_or_else(|| bad(CMD, "no property"))?;
        let dims = pr.value.components().len();
        if pr.static_only || !matches!(pr.value, KV::Scalar(_) | KV::Vec2(_) | KV::Vec3(_) | KV::Color(_)) || dims == 0 {
            return Err(bad(CMD, format!("`{}` can't take keyframes from text", b.names.join(" "))));
        }
        if let Some((f, _)) = b.rows.iter().find(|(_, v)| v.is_empty()) {
            return Err(bad(CMD, format!("`{}` frame {f} has no values", b.names.join(" "))));
        }
        plan.push((uid, b));
    }
    let fps = data.fps;
    s.edit("Paste Keyframe Data", None, |proj, st| {
        let l = super::layer_mut(proj, cid, lid)?;
        let mut sel = vec![];
        let mut out = vec![];
        for (uid, b) in &plan {
            let times: Vec<Tick> = b.rows.iter().map(|(f, _)| l.layer_time(start + Tick::from_seconds_f64(f / fps))).collect();
            let Some(pr) = l.props.find_mut(*uid) else { continue };
            let base = pr.value.components();
            for ((_, vals), lt) in b.rows.iter().zip(times) {
                // Missing columns keep the current value (a 3-column Position on a 2D layer drops Z).
                let c: Vec<f64> = base.iter().enumerate().map(|(i, d)| vals.get(i).copied().unwrap_or(*d)).collect();
                let mut k = Keyframe::new(lt, pr.value.with_components(&c));
                k.in_interp = Interp::Linear;
                k.out_interp = Interp::Linear;
                k.spatial_auto = false;
                if pr.hold_only {
                    k = k.hold();
                }
                match pr.keys.binary_search_by(|x| x.time.cmp(&k.time)) {
                    Ok(i) => pr.keys[i] = k,
                    Err(i) => pr.keys.insert(i, k),
                }
                sel.push(KeyRef { layer: lid, prop: *uid, time: lt });
            }
            out.push(json!({"prop": uid, "name": b.names.join("/"), "keys": b.rows.len()}));
        }
        st.selected_keys = sel;
        Ok(json!({"layer": lid.0, "properties": out}))
    })
}

/// Display names from the layer's property tree down to `uid` (groups, then the property).
fn names_of(g: &PropGroup, uid: Uid) -> Option<Vec<String>> {
    for c in &g.children {
        if c.uid() == uid {
            return Some(vec![c.name().to_string()]);
        }
        if let Some(sub) = c.as_group()
            && let Some(mut rest) = names_of(sub, uid)
        {
            rest.insert(0, sub.name.clone());
            return Some(rest);
        }
    }
    None
}

fn fmt_num(v: f64) -> String {
    let r = (v * 1e6).round() / 1e6;
    if r == r.trunc() { format!("{}", r as i64) } else { format!("{r}") }
}

/// Selected keys as Keyframe Data text (one block per property, frames from the earliest key).
fn copy_data(s: &mut Session, p: &Value) -> Result<Value> {
    let comp = s.active_comp().ok_or(EngineError::NoComp)?;
    let fps = comp.frame_rate.as_f64();
    let mut groups: std::collections::BTreeMap<(LayerId, Uid), Vec<Tick>> = Default::default();
    for k in &s.state.selected_keys {
        groups.entry((k.layer, k.prop)).or_default().push(k.time);
    }
    let first = groups
        .iter()
        .filter_map(|((lid, _), ts)| comp.layer(*lid).map(|l| ts.iter().map(|t| l.comp_time(*t)).min()))
        .flatten()
        .min()
        .ok_or_else(|| bad("keys.copyData", "select keyframes first"))?;
    let origin = f_p(p, "time").map(Tick::from_seconds_f64).unwrap_or(first);
    let mut out = format!(
        "Adobe After Effects 8.0 Keyframe Data\n\n\tUnits Per Second\t{}\n\tSource Width\t{}\n\tSource Height\t{}\n\tSource Pixel Aspect Ratio\t1\n\tComp Pixel Aspect Ratio\t{}\n\n",
        fmt_num(fps),
        comp.width,
        comp.height,
        fmt_num(comp.pixel_aspect)
    );
    for ((lid, uid), mut times) in groups {
        let Some(l) = comp.layer(lid) else { continue };
        let (Some(pr), Some(names)) = (l.props.find(uid), names_of(&l.props, uid)) else { continue };
        let dims = pr.value.components().len();
        let unit = match (pr.match_id.as_str(), dims) {
            ("scale", _) => "percent",
            ("opacity", _) => "percent",
            (_, 1) if pr.name.contains("Rotation") || pr.name == "Orientation" => "degrees",
            (_, 2 | 3) => "pixels",
            _ => "",
        };
        out.push_str(&names.join("\t"));
        out.push_str("\n\tFrame");
        if dims > 1 {
            for a in ["X", "Y", "Z"].iter().take(dims) {
                out.push_str(&format!("\t{a} {unit}"));
            }
        } else {
            out.push_str(&format!("\t{unit}"));
        }
        out.push_str("\t\n");
        times.sort();
        for t in times {
            let Some(k) = pr.keys.iter().find(|k| k.time == t) else { continue };
            let frame = (l.comp_time(t) - origin).seconds() * fps;
            out.push_str(&format!("\t{}", fmt_num(frame)));
            for v in k.value.components() {
                out.push_str(&format!("\t{}", fmt_num(v)));
            }
            out.push_str("\t\n");
        }
        out.push('\n');
    }
    out.push_str("\nEnd of Keyframe Data\n");
    Ok(json!({"text": out}))
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "keys.pasteData",
            "Paste Keyframe Data",
            [],
            None,
            "{text (Keyframe Data clipboard text, e.g. tracking data), layer?, time?|frame?}",
            has_comp,
            paste_data
        ),
        cmd!("keys.copyData", "Copy Keyframes as Keyframe Data", [], None, "{time? (frame 0, comp seconds; default the earliest key)}", has_keys, copy_data),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "Adobe After Effects 8.0 Keyframe Data\r\n\r\n\tUnits Per Second\t25\r\n\tSource Width\t1920\r\n\tSource Height\t1080\r\n\tSource Pixel Aspect Ratio\t1\r\n\tComp Pixel Aspect Ratio\t1\r\n\r\nTransform\tPosition\r\n\tFrame\tX pixels\tY pixels\tZ pixels\t\r\n\t0\t960\t540\t0\t\r\n\t1\t962.5\t541.25\t0\t\r\n\r\nEffects\tPoint Control #1\tPoint #2\r\n\tFrame\tX pixels\tY pixels\t\r\n\t0\t1\t2\t\r\n\r\n\r\nEnd of Keyframe Data\r\n";

    #[test]
    fn parses_ae_keyframe_data() {
        let d = parse(SAMPLE).unwrap();
        assert_eq!(d.fps, 25.0);
        assert_eq!(d.blocks.len(), 2);
        assert_eq!(d.blocks[0].names, vec!["Transform", "Position"]);
        assert_eq!(d.blocks[0].rows, vec![(0.0, vec![960.0, 540.0, 0.0]), (1.0, vec![962.5, 541.25, 0.0])]);
        assert_eq!(d.blocks[1].names, vec!["Effects", "Point Control", "Point"]);
        assert!(parse("hello\n").unwrap_err().contains("not Keyframe Data"));
        assert!(parse("Adobe After Effects 8.0 Keyframe Data\n\nTransform\tRotation\n\tFrame\tdegrees\n\t0\t5\n").unwrap_err().contains("Units Per Second"));
        assert!(parse("Adobe After Effects 8.0 Keyframe Data\n\n\tUnits Per Second\t30\n\nTransform\tRotation\n\tFrame\tdegrees\n\t0\tx\n").is_err());
    }

    #[test]
    fn paste_and_copy_keyframe_data() {
        let mut s = Session::default();
        s.execute("comp.new", json!({"width": 1920, "height": 1080, "duration": 10, "frameRate": 25})).unwrap();
        s.execute("layer.newNull", json!({})).unwrap();
        s.execute("effect.apply", json!({"layer": 1, "effect": "ec.control.point"})).unwrap();
        let r = s.execute("keys.pasteData", json!({"layer": 1, "text": SAMPLE, "time": 1.0})).unwrap();
        assert_eq!(r["properties"].as_array().unwrap().len(), 2, "{r}");
        let comp = s.active_comp().unwrap();
        let l = &comp.layers[0];
        let pos = l.props.prop("transform/position").unwrap();
        assert_eq!(pos.keys.len(), 2);
        assert_eq!(pos.keys[0].time, l.layer_time(Tick::from_seconds_f64(1.0)));
        assert_eq!(pos.keys[1].time, l.layer_time(Tick::from_seconds_f64(1.04)));
        assert_eq!(pos.keys[1].value.components()[..2], [962.5, 541.25]);
        assert!(pos.keys.iter().all(|k| k.in_interp == Interp::Linear && !k.spatial_auto));
        let pt = l.props.resolve_prop("effects/Point Control/Point").unwrap();
        assert_eq!(pt.keys[0].value.components(), vec![1.0, 2.0]);
        // Copy writes the same text back (selected = the pasted keys).
        let text = s.execute("keys.copyData", json!({})).unwrap()["text"].as_str().unwrap().to_string();
        let back = parse(&text).unwrap();
        assert_eq!(back.fps, 25.0);
        let b = back.blocks.iter().find(|b| b.names.last().map(String::as_str) == Some("Position")).unwrap();
        assert_eq!(b.names, vec!["Transform", "Position"]);
        assert_eq!(b.rows[1].0, 1.0);
        assert_eq!(b.rows[1].1[..2], [962.5, 541.25]);
        assert!(text.contains("\tFrame\tX pixels\tY pixels"), "{text}");
        // A block that matches nothing pastes nothing.
        let bad = SAMPLE.replace("Point Control #1", "Missing Effect #1");
        assert!(s.execute("keys.pasteData", json!({"layer": 1, "text": bad})).is_err());
    }
}

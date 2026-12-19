//! Native editable compositions for Assembly Pro's semantic podcast cards.
//! These layouts preserve content and cue timing; they are not pixel copies of Lab templates.
use crate::commands::bad;
use crate::{Result, Session};
use assembly_motion_engine as ec;
use assembly_project::{PodcastEpisode, PodcastGraphic};
use assembly_time::Tick;
use serde_json::{Value, json};
const CMD: &str = "podcast.episode.applyEdits";
fn run(s: &mut ec::Session, id: &str, p: Value) -> Result<Value> {
    s.execute_checked(id, p).map_err(|e| bad(CMD, e.to_string()))
}
fn text(v: &Value, keys: &[&str]) -> String {
    keys.iter()
        .filter_map(|k| match &v[*k] {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}
fn animate(s: &mut ec::Session, layer: u64, start: f64, end: f64) -> Result<()> {
    run(s, "layer.timing", json!({"layers":[layer],"in":start,"out":end}))?;
    run(s, "prop.addKey", json!({"layer":layer,"path":"transform/opacity","time":start,"value":0}))?;
    run(s, "prop.addKey", json!({"layer":layer,"path":"transform/opacity","time":(start+0.2).min(end),"value":100}))?;
    Ok(())
}
#[allow(clippy::too_many_arguments)]
fn label(s: &mut ec::Session, name: &str, value: &str, size: f64, color: &str, font: &str, rect: [f64; 4], a: f64, b: f64) -> Result<()> {
    if value.is_empty() {
        return Ok(());
    }
    if value.len() > 8000 {
        return Err(bad(CMD, "graphic text is too long"));
    }
    // Paragraph boxes wrap but do not clip their glyphs. Measure with the same
    // shaper as the renderer so narrow cards and explicit newlines cannot overlap.
    let mut doc = ec::keyframe::TextDoc { text: value.into(), font: font.into(), size, box_size: Some([rect[2], rect[3]]), ..Default::default() };
    let mut fits = false;
    for _ in 0..64 {
        let layout = ec::text::layout_doc(&doc);
        if layout.bounds[2] <= rect[2] && layout.bounds[3] <= rect[3] * 0.94 {
            fits = true;
            break;
        }
        doc.size *= 0.9;
    }
    if !fits {
        return Err(bad(CMD, format!("{name}: text cannot fit its graphic area")));
    }
    let size = doc.size;
    let value = run(s, "layer.newText", json!({"name":name,"text":value,"size":size,"font":font,"fill":color,"box":rect,"justify":"left"}))?;
    let id = value["layer"].as_u64().ok_or_else(|| bad(CMD, "missing text layer"))?;
    animate(s, id, a, b)
}

fn image_path(value: &Value) -> Result<Option<&str>> {
    if value.is_null() {
        return Ok(None);
    }
    match value.as_str() {
        Some(path) if !path.trim().is_empty() => Ok(Some(path)),
        _ => Err(bad(CMD, "graphic image must be a nonempty local asset path")),
    }
}

fn footprint(name: &str, w: f64, h: f64) -> Option<[f64; 4]> {
    let pad = w * 0.015;
    Some(match name {
        "full" => [0.0, 0.0, w, h],
        "stage" => [w * 0.05, h * 0.07, w * 0.90, h * 0.78],
        "lecture-rail" => [pad, h * 0.07 + pad, w * 0.30 - pad * 2.0, h * 0.93 - pad * 2.0],
        "lecture-stage" => [pad, h * 0.07 + pad, w - pad * 2.0, h * 0.93 - pad * 2.0],
        "lecture-half-right" => [w * 0.5, h * 0.07, w * 0.5, h * 0.93],
        "side-left" => [w * 0.025, h * 0.05, w * 0.465, h * 0.90],
        "side-right" => [w * 0.51, h * 0.05, w * 0.465, h * 0.90],
        "lower-third" => [w * 0.04, h * 0.66, w * 0.92, h * 0.28],
        "corner-card" => [w * 0.62, h * 0.08, w * 0.33, h * 0.34],
        _ => return None,
    })
}
#[allow(clippy::too_many_arguments)]
fn picture(s: &Session, ec: &mut ec::Session, record: &PodcastEpisode, file: &str, name: &str, rect: [f64; 4], a: f64, b: f64) -> Result<()> {
    let path = crate::podcast_sources::relative(&record.package_path, file)?;
    let source = s.media.open_file(&path, s.services.as_ref()).map_err(|e| bad(CMD, format!("{path}: {e}")))?;
    let video = source.info().video.as_ref().ok_or_else(|| bad(CMD, "graphic asset has no pictures"))?;
    if video.width == 0 || video.height == 0 {
        return Err(bad(CMD, "invalid graphic asset dimensions"));
    }
    let footage = ec::project::Footage {
        path,
        kind: ec::project::FootageKind::Still,
        width: video.width,
        height: video.height,
        has_video: true,
        duration: ec::time::Tick::from_seconds_f64(b),
        ..Default::default()
    };
    let item = Arc::make_mut(&mut ec.project).add_item(name, ec::color::Label::None, None, ec::project::ItemKind::Footage(footage));
    let layer = run(ec, "layer.addItem", json!({"item":item.0,"time":0,"duration":b}))?["layer"].as_u64().ok_or_else(|| bad(CMD, "image layer missing"))?;
    let scale = (rect[2] / video.width as f64).min(rect[3] / video.height as f64) * 100.0;
    run(ec, "prop.set", json!({"layer":layer,"path":"transform/scale","value":[scale,scale,100]}))?;
    run(ec, "prop.set", json!({"layer":layer,"path":"transform/position","value":[rect[0]+rect[2]/2.0,rect[1]+rect[3]/2.0,0]}))?;
    animate(ec, layer, a, b)
}

/// An editable line is a thin shape with a rotation, rather than baked pixels.
#[allow(clippy::too_many_arguments)]
fn segment(s: &mut ec::Session, name: &str, from: [f64; 2], to: [f64; 2], width: f64, color: &str, a: f64, b: f64) -> Result<()> {
    let dx = to[0] - from[0];
    let dy = to[1] - from[1];
    let length = dx.hypot(dy);
    if length < 0.001 {
        return Ok(());
    }
    let v = run(
        s,
        "layer.newShape",
        json!({"kind":"rect","name":name,"size":[length,width],
        "position":[(from[0]+to[0])/2.0,(from[1]+to[1])/2.0],"fill":color}),
    )?;
    let id = v["layer"].as_u64().ok_or_else(|| bad(CMD, "connector layer missing"))?;
    run(s, "prop.set", json!({"layer":id,"path":"transform/rotation","value":dy.atan2(dx).to_degrees()}))?;
    animate(s, id, a, b)
}
#[allow(clippy::too_many_arguments)]
fn arrow(s: &mut ec::Session, name: &str, from: [f64; 2], to: [f64; 2], h: f64, color: &str, a: f64, b: f64) -> Result<()> {
    segment(s, name, from, to, h * 0.004, color, a, b)?;
    let angle = (to[1] - from[1]).atan2(to[0] - from[0]);
    for (i, offset) in [-0.5_f64, 0.5].iter().enumerate() {
        let tail = [to[0] - h * 0.02 * (angle + offset).cos(), to[1] - h * 0.02 * (angle + offset).sin()];
        segment(s, &format!("{name} arrowhead {}", i + 1), tail, to, h * 0.004, color, a, b)?;
    }
    Ok(())
}
struct Recipe<'a> {
    session: &'a mut ec::Session,
    w: f64,
    h: f64,
    start: f64,
    duration: f64,
    ink: &'a str,
    accent: &'a str,
    surface: &'a str,
    font: &'a str,
}
impl Recipe<'_> {
    fn copy(&mut self, name: &str, value: &str, rect: [f64; 4], size: f64, a: f64, b: f64, accent: bool) -> Result<()> {
        label(self.session, name, value, size, if accent { self.accent } else { self.ink }, self.font, rect, a, b)
    }
    fn card(&mut self, name: &str, rect: [f64; 4], a: f64, b: f64, highlight: bool) -> Result<()> {
        let v = run(
            self.session,
            "layer.newShape",
            json!({"kind":"rounded","name":name,"size":[rect[2],rect[3]],
            "position":[rect[0]+rect[2]/2.0,rect[1]+rect[3]/2.0],"fill":self.surface,
            "stroke":self.accent,"strokeWidth":if highlight { self.h*0.008 } else { self.h*0.002 }}),
        )?;
        animate(self.session, v["layer"].as_u64().ok_or_else(|| bad(CMD, "node layer missing"))?, a, b)
    }
    fn cue(&self, entry: &Value, index: usize, count: usize) -> Result<f64> {
        let at = if let Some(at) = entry.get("_cueAt") {
            at.as_f64().ok_or_else(|| bad(CMD, "invalid graphic cue"))? - self.start
        } else if let Some(at) = entry.get("at") {
            at.as_f64().ok_or_else(|| bad(CMD, "invalid graphic cue"))? * self.duration
        } else {
            index as f64 / count.max(1) as f64 * self.duration * 0.70
        };
        if !at.is_finite() || at < 0.0 || at >= self.duration {
            return Err(bad(CMD, "graphic cue is outside its window"));
        }
        Ok(at)
    }
    fn entries<'a>(&self, c: &'a Value, key: &str, min: usize, max: usize) -> Result<&'a Vec<Value>> {
        let entries = c[key].as_array().ok_or_else(|| bad(CMD, format!("{key} missing from diagram")))?;
        if entries.len() < min || entries.len() > max {
            return Err(bad(CMD, format!("diagram requires {min}–{max} {key}")));
        }
        Ok(entries)
    }
    fn ordered_cues(&self, entries: &[Value]) -> Result<Vec<f64>> {
        let explicit: Vec<Option<f64>> = entries
            .iter()
            .enumerate()
            .map(|(i, entry)| if entry.get("_cueAt").is_some() || entry.get("at").is_some() { self.cue(entry, i, entries.len()).map(Some) } else { Ok(None) })
            .collect::<Result<_>>()?;
        let mut previous = 0.0;
        for value in explicit.iter().flatten() {
            if *value < previous {
                return Err(bad(CMD, "step cues must increase"));
            }
            previous = *value;
        }
        // Packages can align only some steps to speech. Fill the gaps between
        // those anchors; a generic index-based fallback can precede an earlier
        // explicit cue and incorrectly reject an otherwise valid episode.
        let has_anchors = explicit.iter().any(Option::is_some);
        Ok(explicit
            .iter()
            .enumerate()
            .map(|(i, cue)| {
                cue.unwrap_or_else(|| {
                    let (left, a) = (0..i).rev().find_map(|j| explicit[j].map(|t| (j, t))).unwrap_or((0, 0.0));
                    let (right, b) = ((i + 1)..entries.len())
                        .find_map(|j| explicit[j].map(|t| (j, t)))
                        .unwrap_or((entries.len(), self.duration * if has_anchors { 1.0 } else { 0.70 }));
                    a + (b - a) * (i - left) as f64 / (right - left).max(1) as f64
                })
            })
            .collect())
    }
    fn diagram(&mut self, source: &Session, record: &PodcastEpisode, kind: &str, c: &Value) -> Result<bool> {
        if !matches!(kind, "process_flow" | "worked_example" | "feedback_loop" | "cycle_diagram" | "taxonomy" | "analogy_map") {
            return Ok(false);
        }
        let (w, h, d) = (self.w, self.h, self.duration);
        self.copy("Heading", &text(c, &["title", "heading"]), [w * 0.07, h * 0.07, w * 0.86, h * 0.14], h * 0.06, 0.0, d, true)?;
        match kind {
            "process_flow" | "worked_example" => {
                let steps = self.entries(c, "steps", 1, 16)?;
                let n = steps.len();
                let vertical = w / h < 1.2 || n > 6;
                let gap = if vertical { h * 0.026 } else { w * 0.035 };
                let bw = if vertical { w * 0.78 } else { (w * 0.88 - gap * (n - 1) as f64) / n as f64 };
                let bh = if vertical { (h * 0.66 - gap * (n - 1) as f64) / n as f64 } else { h * 0.43 };
                let mut prior = None;
                let cues = self.ordered_cues(steps)?;
                for (i, step) in steps.iter().enumerate() {
                    let a = *cues.get(i).ok_or_else(|| bad(CMD, "step cue missing"))?;
                    let x = if vertical { w * 0.11 } else { w * 0.06 + i as f64 * (bw + gap) };
                    let y = if vertical { h * 0.27 + i as f64 * (bh + gap) } else { h * 0.36 };
                    if let Some(from) = prior {
                        arrow(
                            self.session,
                            &format!("Step {} connector", i + 1),
                            from,
                            if vertical { [x + bw / 2.0, y - h * 0.005] } else { [x - w * 0.004, y + bh / 2.0] },
                            h,
                            self.accent,
                            a,
                            d,
                        )?;
                    }
                    prior = Some(if vertical { [x + bw / 2.0, y + bh + h * 0.005] } else { [x + bw + w * 0.004, y + bh / 2.0] });
                    self.card(&format!("Step {} node", i + 1), [x, y, bw, bh], a, d, kind == "worked_example" && i + 1 == n)?;
                    let image = image_path(&step["image"])?;
                    let text_width = if image.is_some() { bw * 0.51 } else { bw * 0.86 };
                    if let Some(file) = image {
                        picture(
                            source,
                            self.session,
                            record,
                            file,
                            &format!("Step {} illustration", i + 1),
                            [x + bw * 0.62, y + bh * 0.10, bw * 0.31, bh * 0.80],
                            a,
                            d,
                        )?;
                    }
                    let heading = step.as_str().map(str::to_owned).unwrap_or_else(|| text(step, &["label"]));
                    let details = text(step, &["value", "sub", "note"]);
                    self.copy(
                        &format!("Step {} label", i + 1),
                        &format!("{}. {heading}", i + 1),
                        [x + bw * 0.07, y + bh * 0.08, text_width, bh * 0.35],
                        h * 0.036,
                        a,
                        d,
                        true,
                    )?;
                    self.copy(&format!("Step {} detail", i + 1), &details, [x + bw * 0.07, y + bh * 0.46, text_width, bh * 0.46], h * 0.04, a, d, false)?;
                }
                if kind == "worked_example" {
                    let token = text(c, &["token"]);
                    for (i, a) in cues.iter().enumerate() {
                        let b = cues.get(i + 1).copied().unwrap_or(d);
                        if b <= *a {
                            continue;
                        }
                        let x = if vertical { w * 0.11 } else { w * 0.06 + i as f64 * (bw + gap) };
                        let rect = if vertical { [w * 0.005, h * 0.27 + i as f64 * (bh + gap), w * 0.095, bh] } else { [x, h * 0.235, bw, h * 0.08] };
                        self.copy(&format!("Token at step {}", i + 1), &token, rect, h * 0.03, *a, b, true)?;
                    }
                }
            }
            "feedback_loop" | "cycle_diagram" => {
                let nodes = self.entries(c, if kind == "feedback_loop" { "nodes" } else { "steps" }, 2, 6)?;
                let n = nodes.len();
                let rx = w * 0.30;
                let ry = h * 0.25;
                let bw = w * 0.23;
                let bh = h * 0.15;
                let positions: Vec<_> = (0..n)
                    .map(|i| {
                        let angle = -std::f64::consts::FRAC_PI_2 + i as f64 * std::f64::consts::TAU / n as f64;
                        [w * 0.5 + rx * angle.cos(), h * 0.57 + ry * angle.sin()]
                    })
                    .collect();
                // Connectors precede node cards so arrow endpoints never cover labels.
                for (i, node) in nodes.iter().enumerate() {
                    let from = positions.get(i).copied().ok_or_else(|| bad(CMD, "loop node missing"))?;
                    let to = positions.get((i + 1) % n).copied().ok_or_else(|| bad(CMD, "loop node missing"))?;
                    let angle = (to[1] - from[1]).atan2(to[0] - from[0]);
                    let a = self.cue(node, i, n)?;
                    let clip = (bw * 0.5 / angle.cos().abs().max(0.001)).min(bh * 0.5 / angle.sin().abs().max(0.001));
                    arrow(
                        self.session,
                        &format!("Edge {} to {}", i + 1, (i + 1) % n + 1),
                        [from[0] + clip * angle.cos(), from[1] + clip * angle.sin()],
                        [to[0] - clip * angle.cos(), to[1] - clip * angle.sin()],
                        h,
                        self.accent,
                        a,
                        d,
                    )?;
                    if kind == "feedback_loop" {
                        let polarity = if c["type"] == "balancing" && i + 1 == n { "−" } else { "+" };
                        self.copy(
                            &format!("Edge {} polarity", i + 1),
                            polarity,
                            [(from[0] + to[0]) / 2.0 + w * 0.025, (from[1] + to[1]) / 2.0 - h * 0.05, w * 0.04, h * 0.07],
                            h * 0.04,
                            a,
                            d,
                            true,
                        )?;
                    }
                }
                for (i, node) in nodes.iter().enumerate() {
                    let [x, y] = positions.get(i).copied().ok_or_else(|| bad(CMD, "loop node missing"))?;
                    let a = self.cue(node, i, n)?;
                    self.card(&format!("Node {}", i + 1), [x - bw / 2.0, y - bh / 2.0, bw, bh], a, d, false)?;
                    let value = node.as_str().map(str::to_owned).unwrap_or_else(|| text(node, &["label", "sub", "note"]));
                    self.copy(&format!("Node {} label", i + 1), &value, [x - bw * 0.44, y - bh * 0.35, bw * 0.88, bh * 0.70], h * 0.035, a, d, false)?;
                }
                if kind == "feedback_loop" {
                    self.copy(
                        "Loop polarity",
                        if c["type"] == "balancing" { "B · Balancing" } else { "R · Reinforcing" },
                        [w * 0.43, h * 0.92, w * 0.35, h * 0.06],
                        h * 0.035,
                        0.0,
                        d,
                        true,
                    )?;
                }
            }
            "taxonomy" => {
                let branches = self.entries(c, "branches", 1, 6)?;
                self.card("Parent node", [w * 0.27, h * 0.24, w * 0.46, h * 0.16], 0.0, d, true)?;
                self.copy("Parent", &text(c, &["parent"]), [w * 0.30, h * 0.27, w * 0.40, h * 0.10], h * 0.045, 0.0, d, false)?;
                let n = branches.len();
                let bw = w * 0.86 / n as f64;
                for (i, branch) in branches.iter().enumerate() {
                    let x = w * 0.07 + i as f64 * bw;
                    let a = self.cue(branch, i, n)?;
                    arrow(self.session, &format!("Branch {} connector", i + 1), [w * 0.5, h * 0.41], [x + bw / 2.0, h * 0.52], h, self.accent, a, d)?;
                    self.card(&format!("Branch {} node", i + 1), [x + w * 0.005, h * 0.53, bw - w * 0.01, h * 0.36], a, d, false)?;
                    self.copy(
                        &format!("Branch {} label", i + 1),
                        &text(branch, &["label"]),
                        [x + bw * 0.08, h * 0.57, bw * 0.84, h * 0.09],
                        h * 0.04,
                        a,
                        d,
                        true,
                    )?;
                    self.copy(
                        &format!("Branch {} detail", i + 1),
                        &text(branch, &["gloss", "example"]),
                        [x + bw * 0.08, h * 0.68, bw * 0.84, h * 0.17],
                        h * 0.032,
                        a,
                        d,
                        false,
                    )?;
                }
            }
            "analogy_map" => {
                for (i, (key, kicker)) in [("familiar", "FAMILIAR"), ("concept", "ABSTRACT CONCEPT")].iter().enumerate() {
                    let x = w * (0.06 + i as f64 * 0.49);
                    let a = i as f64 * d * 0.30;
                    self.card(kicker, [x, h * 0.27, w * 0.39, h * 0.38], a, d, false)?;
                    self.copy(kicker, kicker, [x + w * 0.02, h * 0.30, w * 0.35, h * 0.07], h * 0.025, a, d, true)?;
                    let image = image_path(&c[*key]["image"])?;
                    let text_width = w * if image.is_some() { 0.18 } else { 0.35 };
                    if let Some(file) = image {
                        picture(source, self.session, record, file, &format!("{key} illustration"), [x + w * 0.22, h * 0.39, w * 0.15, h * 0.22], a, d)?;
                    }
                    self.copy(&format!("{key} label"), &text(&c[*key], &["label"]), [x + w * 0.02, h * 0.39, text_width, h * 0.10], h * 0.045, a, d, false)?;
                    self.copy(&format!("{key} caption"), &text(&c[*key], &["caption"]), [x + w * 0.02, h * 0.51, text_width, h * 0.10], h * 0.03, a, d, false)?;
                }
                self.copy("Similarity", "≈", [w * 0.46, h * 0.43, w * 0.08, h * 0.08], h * 0.06, d * 0.30, d, true)?;
                self.copy("Shared property", &text(c, &["bridge"]), [w * 0.10, h * 0.75, w * 0.80, h * 0.16], h * 0.045, d * 0.60, d, false)?;
            }
            _ => {}
        }
        Ok(true)
    }
}
#[allow(clippy::too_many_arguments)]
fn render_slides(
    s: &Session,
    ec: &mut ec::Session,
    record: &PodcastEpisode,
    c: &Value,
    w: f64,
    h: f64,
    start: f64,
    end: f64,
    ink: &str,
    accent: &str,
    font: &str,
) -> Result<()> {
    let slides = c["slides"].as_array().ok_or_else(|| bad(CMD, "scene slides missing"))?;
    if slides.len() > 32 {
        return Err(bad(CMD, "more than 32 scene slides"));
    }
    for (i, slide) in slides.iter().enumerate() {
        let cue = if i == 0 { start } else { slide["at"].as_f64().ok_or_else(|| bad(CMD, "scene slide cue missing"))? };
        let next = slides.get(i + 1).map(|v| v["at"].as_f64().ok_or_else(|| bad(CMD, "scene slide cue missing"))).transpose()?.unwrap_or(end);
        if !cue.is_finite() || !next.is_finite() || cue < start || next > end || next <= cue {
            return Err(bad(CMD, "scene slides must have increasing cues inside their window"));
        }
        let (a, b) = (cue - start, next - start);
        let name = format!("Slide {}", i + 1);
        let file = slide["asset"].as_str().or_else(|| slide["portrait"].as_str()).or_else(|| slide["cover"].as_str()).or_else(|| slide["accent"].as_str());
        let tw = if file.is_some() { w * 0.44 } else { w * 0.84 };
        if let Some(file) = file {
            picture(s, ec, record, file, &format!("{name} illustration"), [w * 0.56, h * 0.25, w * 0.38, h * 0.64], a, b)?;
        }
        label(ec, &format!("{name} kicker"), &text(slide, &["kicker"]), h * 0.03, accent, font, [w * 0.08, h * 0.07, tw, h * 0.07], a, b)?;
        label(ec, &format!("{name} heading"), &text(slide, &["title"]), h * 0.07, ink, font, [w * 0.08, h * 0.16, tw, h * 0.22], a, b)?;
        let body = text(slide, &["body"]);
        let items = slide["items"].as_array();
        if items.is_some_and(|v| v.len() > 16) {
            return Err(bad(CMD, "more than 16 slide ledger rows"));
        }
        label(ec, &format!("{name} body"), &body, h * 0.038, ink, font, [w * 0.08, h * 0.40, tw, h * if items.is_some() { 0.10 } else { 0.48 }], a, b)?;
        if let Some(items) = items {
            let rh = h * 0.38 / items.len().max(1) as f64;
            for (j, item) in items.iter().enumerate() {
                let value = item.as_str().map(str::to_owned).unwrap_or_else(|| text(item, &["term", "label", "value", "body", "note"]));
                label(ec, &format!("{name} ledger {}", j + 1), &value, h * 0.038, ink, font, [w * 0.08, h * 0.52 + j as f64 * rh, tw, rh], a, b)?;
            }
        }
    }
    Ok(())
}
pub(crate) fn apply(s: &mut Session, record: &PodcastEpisode) -> Result<(Vec<String>, Vec<String>)> {
    let read =
        |name| -> Result<Value> { record.documents.get(name).map(|v| serde_json::from_str(v).map_err(|e| bad(CMD, e.to_string()))).unwrap_or(Ok(json!({}))) };
    let doc = read("graphics-edits.json")?;
    let decisions = read("graphics-decisions.json")?;
    let overrides = read("premiere-overrides.json")?;
    let triage = &overrides["graphicsTriage"];
    let mut applied = vec![];
    let mut retained = vec![];
    let mut host_frames = vec![];
    let overlays = doc["overlays"].as_array().cloned().unwrap_or_default();
    if overlays.len() > 2000 {
        return Err(bad(CMD, "too many episode graphics"));
    }
    for original in overlays {
        let id = original["id"].as_str().unwrap_or("unnamed").to_string();
        let decision = &decisions["decisions"][&id];
        if triage["status"].is_object() {
            match triage["status"][&id].as_str().unwrap_or("proposed") {
                "approved" => {}
                "dismissed" | "proposed" => continue,
                other => {
                    retained.push(format!("{id}: unsupported saved graphic status {other}"));
                    continue;
                }
            }
        }
        if triage["promoted"][&id] == true {
            retained.push(format!("{id}: saved promotion retained; native import does not rerun CEP density restraint"));
        }
        if decision["op"] == "drop" || original["status"] == "dismissed" {
            continue;
        }
        let mut o = original.clone();
        match decision["op"].as_str() {
            Some("content") => {
                if let (Some(target), Some(patch)) = (o["content"].as_object_mut(), decision["content"].as_object()) {
                    target.extend(patch.clone());
                }
            }
            None | Some("drop") => {}
            Some(other) => {
                retained.push(format!("{id}: unconverted graphic decision {other}"));
                continue;
            }
        }
        if o["content"]["hostedRender"] == "scene" {
            continue;
        }
        let kind = o["element"].as_str().unwrap_or("");
        if ![
            "title_card",
            "lower_third",
            "pull_quote",
            "stat_callout",
            "definition",
            "chapter_interstitial",
            "concept_icon",
            "process_flow",
            "thinker_scene",
            "list_scene",
            "list_build",
            "entity_card",
            "claim_correction",
            "concept_illustration",
            "feedback_loop",
            "cycle_diagram",
            "taxonomy",
            "analogy_map",
            "worked_example",
            "takeaway",
            "outro_card",
        ]
        .contains(&kind)
        {
            retained.push(format!("{id}: graphic {kind} remains a reference"));
            continue;
        }
        let start = o["start"].as_f64().ok_or_else(|| bad(CMD, format!("{id}: missing start")))?;
        let end = o["end"].as_f64().ok_or_else(|| bad(CMD, format!("{id}: missing end")))?;
        let q = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
        if !start.is_finite() || !end.is_finite() || start < 0.0 || end <= start || end - start > 600.0 || end > q.duration().seconds() + 0.1 {
            return Err(bad(CMD, format!("{id}: invalid graphic range")));
        }
        let (canvas_w, canvas_h, rate) = (q.settings.width as f64, q.settings.height as f64, q.settings.frame_rate);
        let slot = o["footprint"].as_str().unwrap_or(if kind == "lower_third" { "lower-third" } else { "full" });
        let Some(rect) = footprint(slot, canvas_w, canvas_h) else {
            retained.push(format!("{id}: unsupported footprint {slot}"));
            continue;
        };
        let (w, h) = (rect[2].round(), rect[3].round());
        let duration = end - start;
        let c = &o["content"];
        if let Some(style) = triage["style"][&id].as_str().or_else(|| c["style"].as_str()) {
            retained.push(format!("{id}: saved style {style} retained; native treatment uses semantic content"));
        }
        let staged = matches!(kind, "thinker_scene" | "list_scene") && c["slides"].as_array().is_some_and(|v| !v.is_empty());
        let palette = &doc["brand"]["palette"];
        let bg = palette["bg"].as_str().or_else(|| palette["base"].as_str()).unwrap_or("#10202B");
        let ink = palette["ink"].as_str().unwrap_or("#FFFFFF");
        let accent = palette["accent"].as_str().unwrap_or("#A3E5B5");
        let font = doc["brand"]["fonts"]["body"].as_str().unwrap_or("Arial").split(',').next().unwrap_or("Arial").trim().trim_matches('\'').trim_matches('"');
        let mut ec = ec::Session::new();
        run(&mut ec, "comp.new", json!({"name":id,"width":w as u32,"height":h as u32,"frameRate":rate.num as f64/rate.den as f64,"duration":duration}))?;
        let comp = ec.state.active_comp.ok_or_else(|| bad(CMD, "composition was not created"))?;
        let lower = kind == "lower_third";
        let type_h = if lower { canvas_h.min(h * 3.0) } else { h };
        let top = h * 0.08;
        let area_h = h * 0.84;
        run(&mut ec, "layer.newShape", json!({"kind":"rect","name":"Background","size":[w,h],"position":[w*0.5,h*0.5],"fill":bg}))?;
        let surface = palette["surface"].as_str().unwrap_or("#203541");
        let rendered = {
            let mut recipe = Recipe { session: &mut ec, w, h, start, duration, ink, accent, surface, font };
            recipe.diagram(s, record, kind, c)?
        };
        if staged {
            render_slides(s, &mut ec, record, c, w, h, start, end, ink, accent, font)?;
        } else if !rendered {
            let mut headline = match kind {
                "lower_third" | "entity_card" | "thinker_scene" => text(c, &["name"]),
                "definition" => text(c, &["term"]),
                "concept_icon" => text(c, &["label"]),
                "concept_illustration" => text(c, &["term"]),
                "takeaway" => text(c, &["label"]),
                "outro_card" => text(c, &["line"]),
                "list_build" => text(c, &["heading"]),
                "claim_correction" => "Claim & correction".into(),
                _ => text(c, &["title", "quote"]),
            };
            if headline.is_empty() {
                headline = text(c, &["text", "concept", "label"]);
            }
            let mut rows: Vec<(String, f64, f64)> = vec![];
            let body = match kind {
                "lower_third" => text(c, &["title"]),
                "definition" => text(c, &["definition"]),
                "entity_card" => text(c, &["kind", "note"]),
                "concept_icon" => text(c, &["gloss"]),
                "concept_illustration" => text(c, &["caption"]),
                "takeaway" => text(c, &["text"]),
                "outro_card" => text(c, &["series", "serial"]),
                "pull_quote" => text(c, &["attribution", "author", "source"]),
                "stat_callout" => text(c, &["figure", "value", "unit", "label", "caption", "context"]),
                "claim_correction" => format!("{}\n{}", text(c, &["claimant", "claim"]), text(c, &["correction"])),
                _ => text(c, &["body", "subtitle", "text"]),
            };
            if !body.is_empty() {
                rows.push((body, 0.0, duration));
            }
            let list = c.get("steps").or_else(|| c.get("items")).or_else(|| c.get("nodes")).or_else(|| c.get("chapters"));
            if let Some(list) = list.and_then(Value::as_array) {
                if list.len() > 16 {
                    return Err(bad(CMD, format!("{id}: more than 16 graphic rows")));
                }
                for entry in list {
                    let at = entry["_cueAt"]
                        .as_f64()
                        .map(|v| v - start)
                        .or_else(|| entry["at"].as_f64().map(|v| v * duration))
                        .unwrap_or(0.0)
                        .clamp(0.0, (duration - 0.2).max(0.0));
                    let value = entry.as_str().map(str::to_string).unwrap_or_else(|| text(entry, &["label", "value", "sub", "note"]));
                    rows.push((value, at, duration));
                }
            }
            if matches!(kind, "thinker_scene" | "list_scene") {
                rows.push((text(c, &["note"]), 0.0, duration));
                rows.push((text(&c["idea"], &["term", "definition"]), 0.0, duration));
            }

            let image = c["image"].as_str().or_else(|| c["portrait"].as_str()).or_else(|| c["icon"].as_str().filter(|v| v.contains('/')));
            let mut text_width = w * 0.84;
            if let Some(file) = image {
                picture(s, &mut ec, record, file, "Illustration", [w * 0.60, h * 0.20, w * 0.32, h * 0.64], 0.0, duration)?;
                text_width = w * 0.47;
            }
            let kicker = text(c, &["kicker"]);
            let k_height = if kicker.is_empty() { 0.0 } else { h * 0.055 };
            label(&mut ec, "Kicker", &kicker, h * 0.028, accent, font, [w * 0.08, top, text_width, k_height], 0.0, duration)?;
            let headline_size =
                if lower { type_h * 0.053 } else { (h * 0.071).min(text_width * 1.65 / headline.chars().count().max(1) as f64 * 3.0).max(h * 0.032) };
            let title_h = if lower { h * 0.30 } else { h * 0.19 };
            label(&mut ec, "Heading", &headline, headline_size, ink, font, [w * 0.08, top + k_height, text_width, title_h], 0.0, duration)?;

            let available = (area_h - title_h - k_height).max(h * 0.06);
            let row_h = available / rows.len().max(1) as f64;
            for (i, (body, a, b)) in rows.iter().enumerate() {
                let y = top + k_height + title_h + i as f64 * row_h;
                let estimated_lines = (body.chars().count() as f64 / (text_width / (type_h * 0.032 * 0.55))).ceil().max(1.0);
                let size = (type_h * 0.036).min(row_h / (estimated_lines * 1.3)).max(type_h * 0.018);
                label(&mut ec, &format!("Detail {}", i + 1), body, size, ink, font, [w * 0.08, y, text_width, row_h], *a, *b)?;
            }
        }
        let graphic = PodcastGraphic { project: ec.project.to_file_json().map_err(|e| bad(CMD, e.to_string()))?.into(), comp: comp.0, title: 0, subtitle: 0 };
        let placed = crate::podcast_composition::place(s, graphic, &id, Tick::from_seconds_f64(start))?;
        if ["lecture-half-right", "side-right", "side-left"].contains(&slot) {
            host_frames.push((start, end, if slot == "side-left" { 0.75 } else { 0.25 }));
        }
        let clip = assembly_project::ClipId(placed["clip"].as_u64().ok_or_else(|| bad(CMD, "graphic clip missing"))?);
        let seq = s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?;
        s.edit("Place saved graphic footprint", |p, _| {
            let c = p.sequence_mut(seq).and_then(|q| q.find_item_mut(clip)).ok_or_else(|| bad(CMD, "graphic clip missing"))?.1;
            if let Some(effect) = c.effects.iter_mut().find(|e| e.effect == "motion") {
                effect.params.insert("scale".into(), assembly_project::Param::new(assembly_project::ParamValue::Float(100.0)));
                effect.params.insert(
                    "position".into(),
                    assembly_project::Param::new(assembly_project::ParamValue::Vec2(assembly_geom::Vec2::new(rect[0] + w / 2.0, rect[1] + h / 2.0))),
                );
            }
            Ok(())
        })?;
        applied.push(id);
    }
    crate::podcast_decisions::graphic_host_frames(s, &host_frames)?;
    Ok((applied, retained))
}
use std::sync::Arc;

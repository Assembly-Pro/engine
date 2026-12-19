//! Graphics helpers (decided 2026-11-04): calculators with one right answer, no AI. The AI chooses the form
//! (bar or donut, which places); these make the positions exact. `graphic.create` expands a recipe's `chart`
//! and `map` blocks with them, and the AI can call them while authoring (`graphic.chart.shapes`,
//! `graphic.map.positions`, read-only assistant queries).
//!
//! Coordinates are canvas pixels, y down. Boxes are `[x, y, width, height]` (top-left corner).
//! - bar / area: the value axis always includes zero (`min(0, min)` to `max(0, max)`); line: the data's `[min, max]`.
//!   That span is widened to nice ticks ([`nice_axis`]: a 1-2-5 step, about six ticks, ends on whole steps) and
//!   `y(v) = y + (hi - v) / (hi - lo) * height` over the widened `[lo, hi]`, so every tick sits on a gridline.
//!   Bars sit in equal slots (`width / n`), 80 % of the slot wide, centred; line and area points at
//!   `x + width * i / (n - 1)` (one value: centre). `axes` holds the ticks (value, y, label), each value's x and
//!   `zero_y` when the axis crosses zero. A flat series gets a one-step axis around its value.
//! - pie / donut: radius `min(width, height) / 2` around the box centre; wedges clockwise from 12 o'clock,
//!   `sweep = value / sum * 360`; donut inner radius `inner * radius` (default 0.6). Bezier arcs, at most 90 degrees a segment.
//! - map: Web Mercator over a view `bbox [minLon, minLat, maxLon, maxLat]` drawn `width x height`, optionally fitted
//!   and centred in a `canvas [w, h]`. Same formula as the map preparation (`apps/editor/lib/map-workflow.mjs`,
//!   `mapIngredientsToScene`), so positions line up with a prepared basemap of the same view.
use crate::{Result, Session, commands::bad};
use serde_json::{Value, json};
use std::f64::consts::PI;

pub const CHART_KINDS: [&str; 5] = ["bar", "line", "area", "pie", "donut"];
const MAX_VALUES: usize = 200;
const MAX_PLACES: usize = 200;
type R<T> = std::result::Result<T, String>;

fn finite(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| n.is_finite() && n.abs() <= 1e15)
}
fn rect_box(v: &Value) -> R<[f64; 4]> {
    let a = v.as_array().filter(|a| a.len() == 4).ok_or("box is [x, y, width, height]")?;
    let mut b = [0.0; 4];
    for (slot, n) in b.iter_mut().zip(a) {
        *slot = finite(n).filter(|n| n.abs() <= 100_000.0).ok_or("box numbers must be finite pixels")?;
    }
    if b[2] <= 0.0 || b[3] <= 0.0 {
        return Err("box width and height must be positive".into());
    }
    Ok(b)
}
fn values(v: &Value) -> R<Vec<f64>> {
    let a = v.as_array().filter(|a| !a.is_empty() && a.len() <= MAX_VALUES).ok_or(format!("values are 1 to {MAX_VALUES} numbers"))?;
    a.iter().map(|n| finite(n).ok_or_else(|| "values must be finite numbers".to_string())).collect()
}

/// Exact chart geometry for `kind` over `values` in `bx`. `inner` is the donut hole ratio.
pub fn chart(kind: &str, vals: &[f64], bx: [f64; 4], inner: Option<f64>) -> R<Value> {
    let [x, y, w, h] = bx;
    let n = vals.len();
    if n == 0 {
        return Err("no values".into());
    }
    let (min, max) = vals.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(*v), b.max(*v)));
    match kind {
        "bar" | "area" | "line" => {
            let (lo, hi, step) = if kind == "line" { nice_axis(min, max) } else { nice_axis(min.min(0.0), max.max(0.0)) };
            let at = |v: f64| y + (hi - v) / (hi - lo) * h;
            let xs: Vec<f64> = if kind == "bar" { (0..n).map(|i| x + w / n as f64 * (i as f64 + 0.5)).collect() } else { line_x(x, w, n).collect() };
            let ticks: Vec<Value> = ticks(lo, hi, step).into_iter().map(|v| json!({"value":v,"y":at(v),"label":tick_label(v, step)})).collect();
            let zero_y = (lo < 0.0 && hi > 0.0).then(|| at(0.0));
            let axes = json!({"min":lo,"max":hi,"step":step,"ticks":ticks,"x":xs,"zero_y":zero_y});
            let points: Vec<[f64; 2]> = xs.iter().zip(vals).map(|(px, v)| [*px, at(*v)]).collect();
            match kind {
                "bar" => {
                    let (slot, base) = (w / n as f64, at(0.0));
                    let bars: Vec<Value> = vals
                        .iter()
                        .enumerate()
                        .map(|(i, v)| {
                            let top = at(*v).min(base);
                            json!({"index":i,"value":v,"x":x + slot * i as f64 + slot * 0.1,"y":top,"width":slot * 0.8,"height":(at(*v) - base).abs()})
                        })
                        .collect();
                    Ok(json!({"kind":"bar","baseline_y":base,"bars":bars,"axes":axes}))
                }
                "area" => {
                    let base = at(0.0);
                    let first = points.first().map_or(x, |p| p[0]);
                    let last = points.last().map_or(x, |p| p[0]);
                    let mut polygon = points.clone();
                    polygon.extend([[last, base], [first, base]]);
                    Ok(json!({"kind":"area","baseline_y":base,"points":points,"polygon":polygon,"axes":axes}))
                }
                _ => Ok(json!({"kind":"line","points":points,"axes":axes})),
            }
        }
        "pie" | "donut" => {
            if min < 0.0 {
                return Err("pie and donut values cannot be negative".into());
            }
            let sum: f64 = vals.iter().sum();
            if sum <= 0.0 {
                return Err("pie and donut values must add up to more than zero".into());
            }
            let ratio = if kind == "donut" { inner.unwrap_or(0.6) } else { 0.0 };
            if !(0.0..0.95).contains(&ratio) {
                return Err("inner is 0 to 0.95".into());
            }
            let (c, r) = ([x + w / 2.0, y + h / 2.0], w.min(h) / 2.0);
            let mut start = 0.0;
            let wedges: Vec<Value> = vals
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let sweep = v / sum * 360.0;
                    let end = start + sweep;
                    let path = wedge(c, r, r * ratio, start, end);
                    let mid = (start + end) / 2.0;
                    let label = point(c, r * (1.0 + ratio) / 2.0, mid.to_radians());
                    let out = json!({"index":i,"value":v,"fraction":v / sum,"start_deg":start,"end_deg":end,"label_at":label,"path":path});
                    start = end;
                    out
                })
                .collect();
            Ok(json!({"kind":kind,"center":c,"radius":r,"inner_radius":r * ratio,"wedges":wedges}))
        }
        other => Err(format!("unknown chart kind `{other}`; use {}", CHART_KINDS.join(", "))),
    }
}
/// Nice value axis over `[lo, hi]`: step 1, 2, 5 or 10 times a power of ten (a fifth of the span, rounded), ends widened to
/// whole steps. A flat span widens by half a unit (or 10 % of the value) each way first.
pub fn nice_axis(lo: f64, hi: f64) -> (f64, f64, f64) {
    let (lo, hi) = if hi > lo {
        (lo, hi)
    } else {
        let pad = if lo == 0.0 { 0.5 } else { (lo.abs() * 0.1).max(1e-9) };
        (lo - pad, hi + pad)
    };
    let raw = (hi - lo) / 5.0;
    let mag = 10f64.powf(raw.log10().floor());
    let f = raw / mag;
    let step = mag
        * if f < 1.5 {
            1.0
        } else if f < 3.0 {
            2.0
        } else if f < 7.0 {
            5.0
        } else {
            10.0
        };
    // The epsilon keeps 3.0000000001 / 1 from widening to a whole extra step.
    ((lo / step + 1e-9).floor() * step, (hi / step - 1e-9).ceil() * step, step)
}
fn ticks(lo: f64, hi: f64, step: f64) -> Vec<f64> {
    let n = ((hi - lo) / step).round() as usize;
    (0..=n.min(100)).map(|k| lo + step * k as f64).collect()
}
/// A tick value as text: the step's decimals, thousands separated by commas.
pub fn tick_label(v: f64, step: f64) -> String {
    let decimals = if step >= 1.0 { 0 } else { (-step.log10() - 1e-9).ceil() as usize };
    let text = format!("{:.*}", decimals, v.abs());
    let (int, frac) = text.split_once('.').map_or((text.as_str(), None), |(a, b)| (a, Some(b)));
    let mut grouped = String::new();
    for (i, ch) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    let negative = v < 0.0 && text.chars().any(|c| c.is_ascii_digit() && c != '0');
    format!("{}{grouped}{}", if negative { "-" } else { "" }, frac.map_or(String::new(), |f| format!(".{f}")))
}
fn line_x(x: f64, w: f64, n: usize) -> impl Iterator<Item = f64> {
    (0..n).map(move |i| if n > 1 { x + w * i as f64 / (n - 1) as f64 } else { x + w / 2.0 })
}
/// Screen point at `a` radians clockwise from 12 o'clock.
fn point(c: [f64; 2], r: f64, a: f64) -> [f64; 2] {
    [c[0] + r * a.sin(), c[1] - r * a.cos()]
}
/// Arc vertices with relative Bezier tangents, from `a0` to `a1` degrees (either direction).
fn arc(c: [f64; 2], r: f64, a0: f64, a1: f64) -> Vec<([f64; 2], [f64; 2], [f64; 2])> {
    let sweep = (a1 - a0).to_radians();
    let parts = ((sweep.abs() / (PI / 2.0)).ceil() as usize).clamp(1, 4);
    let seg = sweep / parts as f64;
    let k = 4.0 / 3.0 * (seg / 4.0).tan() * r;
    (0..=parts)
        .map(|i| {
            let a = a0.to_radians() + seg * i as f64;
            let d = [a.cos(), a.sin()];
            let into = if i > 0 { [-k * d[0], -k * d[1]] } else { [0.0, 0.0] };
            let out = if i < parts { [k * d[0], k * d[1]] } else { [0.0, 0.0] };
            (point(c, r, a), into, out)
        })
        .collect()
}
fn wedge(c: [f64; 2], r: f64, inner: f64, start: f64, end: f64) -> Value {
    let mut pts = arc(c, r, start, end);
    if inner > 0.0 {
        pts.extend(arc(c, inner, end, start));
    } else {
        pts.insert(0, (c, [0.0, 0.0], [0.0, 0.0]));
    }
    let (v, (i, o)): (Vec<_>, (Vec<_>, Vec<_>)) = pts.into_iter().map(|(p, i, o)| (p, (i, o))).unzip();
    json!({"vertices":v,"in_tangents":i,"out_tangents":o,"closed":true})
}

/// A closed circle of radius `r` around the layer origin: four quarter arcs.
fn circle(r: f64) -> Value {
    let mut pts = arc([0.0, 0.0], r, 0.0, 360.0);
    // The last point repeats the first; its incoming handle closes the path.
    if let (Some((_, into, _)), true) = (pts.pop(), !pts.is_empty())
        && let Some(first) = pts.first_mut()
    {
        first.1 = into;
    }
    let (v, (i, o)): (Vec<_>, (Vec<_>, Vec<_>)) = pts.into_iter().map(|(p, i, o)| (p, (i, o))).unzip();
    json!({"vertices":v,"in_tangents":i,"out_tangents":o,"closed":true})
}
fn mercator(lat: f64) -> f64 {
    (PI / 4.0 + lat * PI / 360.0).tan().ln()
}
/// Exact positions of `places` (`[{name, lat, lon}]`) in a map `view`.
pub fn map_positions(view: &Value, places: &Value) -> R<Value> {
    let bbox: Vec<f64> = view["bbox"].as_array().filter(|a| a.len() == 4).map(|a| a.iter().filter_map(finite).collect()).unwrap_or_default();
    let [min_lon, min_lat, max_lon, max_lat] = <[f64; 4]>::try_from(bbox).map_err(|_| "view.bbox is [minLon, minLat, maxLon, maxLat]")?;
    let lat_ok = |l: f64| (-85.0511..=85.0511).contains(&l);
    if !(min_lon < max_lon && min_lat < max_lat && lat_ok(min_lat) && lat_ok(max_lat) && min_lon >= -180.0 && max_lon <= 180.0) {
        return Err("view.bbox must be ordered, longitudes -180..180, latitudes -85.05..85.05".into());
    }
    let size = |k: &str| finite(&view[k]).filter(|n| *n > 0.0 && *n <= 100_000.0).ok_or(format!("view.{k} must be positive pixels"));
    let (rw, rh) = (size("width")?, size("height")?);
    let (cw, ch) = match view.get("canvas") {
        None | Some(Value::Null) => (rw, rh),
        Some(c) => {
            let c: Vec<f64> = c.as_array().map(|a| a.iter().filter_map(finite).collect()).unwrap_or_default();
            match c.as_slice() {
                [w, h] if *w > 0.0 && *h > 0.0 => (*w, *h),
                _ => return Err("view.canvas is [width, height]".into()),
            }
        }
    };
    let fit = (cw / rw).min(ch / rh);
    let (dw, dh) = (rw * fit, rh * fit);
    let (ox, oy) = ((cw - dw) / 2.0, (ch - dh) / 2.0);
    let list = places.as_array().filter(|a| !a.is_empty() && a.len() <= MAX_PLACES).ok_or(format!("places are 1 to {MAX_PLACES} entries"))?;
    let out: R<Vec<Value>> = list
        .iter()
        .map(|p| {
            let (lat, lon) = (finite(&p["lat"]).filter(|l| lat_ok(*l)), finite(&p["lon"]).filter(|l| (-180.0..=180.0).contains(l)));
            let (Some(lat), Some(lon)) = (lat, lon) else { return Err(format!("place {} needs lat (-85..85) and lon (-180..180)", p["name"])) };
            let x = ox + (lon - min_lon) / (max_lon - min_lon) * dw;
            let y = oy + (mercator(max_lat) - mercator(lat)) / (mercator(max_lat) - mercator(min_lat)) * dh;
            let inside = (min_lon..=max_lon).contains(&lon) && (min_lat..=max_lat).contains(&lat);
            Ok(json!({"name":p["name"],"lat":lat,"lon":lon,"x":x,"y":y,"inside":inside}))
        })
        .collect();
    Ok(json!({"canvas":[cw, ch],"displayed":[ox, oy, dw, dh],"places":out?}))
}

/// The data file a chart is built from: `{"source": "Source: ...", "values":[{"label","value"}], "title"?, "unit"?}`.
pub fn read_data(path: &str) -> R<(Value, String)> {
    let p = std::path::Path::new(path);
    if !p.is_absolute() {
        return Err("the data file path must be absolute".into());
    }
    let meta = std::fs::metadata(p).map_err(|e| format!("cannot read the data file: {e}"))?;
    if !meta.is_file() || meta.len() > 1 << 20 {
        return Err("the data file must be a file of at most 1 MB".into());
    }
    let bytes = std::fs::read(p).map_err(|e| format!("cannot read the data file: {e}"))?;
    let sha = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&bytes));
    let data: Value = serde_json::from_slice(&bytes).map_err(|e| format!("the data file is not JSON: {e}"))?;
    if !data["source"].as_str().is_some_and(|s| !s.trim().is_empty() && s.len() <= 500) {
        return Err("the data file needs a `source` line (who published the numbers)".into());
    }
    let rows = data["values"].as_array().filter(|a| !a.is_empty() && a.len() <= MAX_VALUES).ok_or("the data file needs 1 to 200 `values`")?;
    if rows.iter().any(|r| finite(&r["value"]).is_none() || r["label"].as_str().is_none_or(|l| l.len() > 240)) {
        return Err("each value is {label: text, value: number}".into());
    }
    Ok((data, sha))
}
pub fn data_values(data: &Value) -> Vec<f64> {
    data["values"].as_array().into_iter().flatten().filter_map(|r| finite(&r["value"])).collect()
}

pub fn chart_query(_: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "graphic.chart.shapes";
    let kind = p["kind"].as_str().unwrap_or("");
    let run = || chart(kind, &values(&p["values"])?, rect_box(&p["box"])?, p["inner"].as_f64());
    run().map_err(|e| bad(CMD, e))
}
pub fn map_query(_: &mut Session, p: &Value) -> Result<Value> {
    map_positions(&p["view"], &p["places"]).map_err(|e| bad("graphic.map.positions", e))
}

/// Estimated text width: the layout checks and label placement use it (no font metrics here).
// ponytail: 0.55 em per character fits DM Sans and Poppins digits within a few pixels; measure glyphs if labels collide.
pub fn text_width(text: &str, size: f64) -> f64 {
    text.lines().map(|l| l.chars().count()).max().unwrap_or(0) as f64 * size * 0.55
}
fn text_layer(key: String, name: &str, text: &str, font: &str, size: f64, at: [f64; 2], fill: [f64; 4]) -> Value {
    json!({"key":key,"name":name,"kind":"text","text":text,"font":font,"style":"Regular","size":size,"position":at,"fill":fill})
}
/// A straight stroked line from `a` to `b` (layer at the origin).
fn line_layer(key: String, name: &str, a: [f64; 2], b: [f64; 2], color: [f64; 4], width: f64) -> Value {
    let path = json!({"vertices":[a, b],"in_tangents":[[0, 0], [0, 0]],"out_tangents":[[0, 0], [0, 0]],"closed":false});
    json!({"key":key,"name":name,"kind":"path","path":path,"position":[0, 0],"stroke":color,"stroke_width":width})
}

/// Scene layers for a recipe's `chart` block over the data file: shapes in `colors` (cycled), the axes, plus the
/// source line. Bar, line and area always get both axes: the value axis with nice ticks and the data's unit, the
/// category axis with the data's labels (thinned so they never overlap), gridlines unless `axes.grid` is false,
/// and a zero line when the values cross zero. Pie and donut get a label with its percentage per wedge.
/// Layer keys: `chart/<i>`, `chart/axis-x`, `chart/axis-y`, `chart/zero`, `chart/grid/<k>`, `chart/tick/<k>`,
/// `chart/x/<i>`, `chart/unit`, `chart/label/<i>`, `chart/source`.
/// Nothing reaches into the low caption strip at the bottom of a `canvas_h` tall canvas (captions sit there over a
/// full-screen chart, [`super::words::low_caption_top`]): the source line stops above it, and a plot whose labels or
/// source would reach in (or whose labels would reach the lifted source line) is shortened from the bottom (to 60 % of
/// its height), then lifted.
pub fn chart_layers(block: &Value, data: &Value, source_font: &str, canvas_h: f64) -> R<Vec<Value>> {
    let floor = canvas_h * super::words::low_caption_top();
    let mut bx = rect_box(&block["box"])?;
    let tall = bx[3];
    let mut layers = laid_out_chart(block, data, source_font, bx, floor)?;
    // ponytail: a few passes (a pie in a tall box shrinks only half as fast as its box); exact geometry if one misses.
    for _ in 0..4 {
        let (mut bottom, mut source_top) = (f64::NEG_INFINITY, f64::INFINITY);
        for l in &layers {
            if let Some(b) = layer_bounds(l) {
                if l["key"] == "chart/source" {
                    source_top = b[1];
                } else {
                    bottom = bottom.max(b[1] + b[3]);
                }
            }
        }
        // A source line under the plot (lifted above the strip) keeps the plot's labels above it.
        let limit = if source_top > bx[1] { floor.min(source_top - 6.0) } else { floor };
        let over = bottom - limit;
        if over <= 0.5 {
            break;
        }
        let shrink = over.min(bx[3] - tall * 0.6).max(0.0);
        bx[3] -= shrink;
        bx[1] = (bx[1] - (over - shrink)).max(0.0);
        layers = laid_out_chart(block, data, source_font, bx, floor)?;
    }
    Ok(layers)
}

/// [`chart_layers`] in plot box `bx`, the source line's baseline kept above `floor`.
fn laid_out_chart(block: &Value, data: &Value, source_font: &str, bx: [f64; 4], floor: f64) -> R<Vec<Value>> {
    let kind = block["kind"].as_str().ok_or("chart.kind is required")?;
    let colors: Vec<[f64; 4]> = block["colors"].as_array().into_iter().flatten().filter_map(|c| c.as_str().and_then(rgba)).collect();
    if colors.is_empty() {
        return Err("chart.colors needs at least one #RRGGBB".into());
    }
    let axes = &block["axes"];
    if !(axes.is_null() || axes.is_object()) {
        return Err("chart.axes is an object of options (color, size, grid); the axes themselves are always drawn".into());
    }
    let color = |i: usize| colors.get(i % colors.len()).copied().unwrap_or([1.0; 4]);
    let line = &block["source_line"];
    let ink = [&axes["color"], &line["color"]].iter().find_map(|c| c.as_str().and_then(rgba)).unwrap_or(color(0));
    let size = axes["size"].as_f64().filter(|s| (10.0..=120.0).contains(s)).unwrap_or(26.0);
    let shapes = chart(kind, &data_values(data), bx, block["inner"].as_f64())?;
    let labels: Vec<String> = data["values"].as_array().into_iter().flatten().map(|r| r["label"].as_str().unwrap_or("").to_owned()).collect();
    let [x, y, w, h] = bx;
    let mut layers = vec![];
    let mut below = y + h;
    if kind != "pie" && kind != "donut" {
        let ax = &shapes["axes"];
        let faint = [ink[0], ink[1], ink[2], 0.25];
        for (k, t) in ax["ticks"].as_array().into_iter().flatten().enumerate() {
            let (ty, label) = (t["y"].as_f64().unwrap_or(y), t["label"].as_str().unwrap_or(""));
            if axes["grid"] != false && (ty - (y + h)).abs() > 0.5 {
                layers.push(line_layer(format!("chart/grid/{k}"), &format!("Gridline {}", k + 1), [x, ty], [x + w, ty], faint, 1.5));
            }
            layers.push(text_layer(
                format!("chart/tick/{k}"),
                &format!("Tick {}", k + 1),
                label,
                source_font,
                size,
                [x - 16.0 - text_width(label, size), ty + size * 0.35],
                ink,
            ));
        }
        // Category labels: every `every`-th one, so neighbours never touch.
        let xs: Vec<f64> = ax["x"].as_array().into_iter().flatten().filter_map(Value::as_f64).collect();
        let widest = labels.iter().map(|l| text_width(l, size)).fold(0.0, f64::max) + size;
        let pitch = if xs.len() > 1 { (xs[1] - xs[0]).abs() } else { w };
        let every = ((widest / pitch).ceil() as usize).max(1);
        for (i, (px, label)) in xs.iter().zip(&labels).enumerate().filter(|(i, _)| i % every == 0) {
            layers.push(text_layer(
                format!("chart/x/{i}"),
                &format!("Category {}", i + 1),
                label,
                source_font,
                size,
                [px - text_width(label, size) / 2.0, y + h + size * 1.5],
                ink,
            ));
        }
        below = y + h + size * 1.5;
        layers.push(line_layer("chart/axis-x".into(), "X axis", [x, y + h], [x + w, y + h], ink, 2.0));
        layers.push(line_layer("chart/axis-y".into(), "Y axis", [x, y], [x, y + h], ink, 2.0));
        if let Some(z) = ax["zero_y"].as_f64() {
            layers.push(line_layer("chart/zero".into(), "Zero line", [x, z], [x + w, z], ink, 2.5));
        }
        if let Some(unit) = data["unit"].as_str().filter(|u| !u.trim().is_empty()) {
            layers.push(text_layer("chart/unit".into(), "Unit", unit, source_font, size, [x, y - size * 0.9], ink));
        }
    }
    match kind {
        "bar" => {
            for b in shapes["bars"].as_array().into_iter().flatten() {
                let i = b["index"].as_u64().unwrap_or(0) as usize;
                let (bx, by, bw, bh) =
                    (b["x"].as_f64().unwrap_or(0.0), b["y"].as_f64().unwrap_or(0.0), b["width"].as_f64().unwrap_or(0.0), b["height"].as_f64().unwrap_or(0.0));
                // A zero bar still gets a hairline so the layer exists for animation.
                layers.push(json!({"key":format!("chart/{i}"),"name":format!("Bar {}",i + 1),"kind":"rect","rect":[bw.max(0.5), bh.max(0.5)],"position":[bx + bw / 2.0, by + bh / 2.0],"fill":color(i)}));
            }
        }
        "line" | "area" => {
            let key = if kind == "line" { "points" } else { "polygon" };
            let pts: Vec<[f64; 2]> = serde_json::from_value(shapes[key].clone()).map_err(|e| e.to_string())?;
            let pts = match pts.as_slice() {
                [p] => vec![*p, [p[0] + 0.5, p[1]]],
                _ => pts,
            };
            let zeros = vec![[0.0, 0.0]; pts.len()];
            let path = json!({"vertices":pts,"in_tangents":zeros,"out_tangents":zeros,"closed":kind == "area"});
            let mut layer = json!({"key":"chart/0","name":if kind == "line" {"Line"} else {"Area"},"kind":"path","path":path,"position":[0, 0]});
            if kind == "line" {
                layer["stroke"] = json!(color(0));
                layer["stroke_width"] = json!(block["stroke_width"].as_f64().filter(|w| (0.5..=100.0).contains(w)).unwrap_or(6.0));
            } else {
                layer["fill"] = json!(color(0));
            }
            layers.push(layer);
        }
        _ => {
            let (c, r) = (&shapes["center"], shapes["radius"].as_f64().unwrap_or(0.0));
            let c = [c[0].as_f64().unwrap_or(0.0), c[1].as_f64().unwrap_or(0.0)];
            for wdg in shapes["wedges"].as_array().into_iter().flatten() {
                let i = wdg["index"].as_u64().unwrap_or(0) as usize;
                layers.push(
                    json!({"key":format!("chart/{i}"),"name":format!("Wedge {}",i + 1),"kind":"path","path":wdg["path"],"position":[0, 0],"fill":color(i)}),
                );
            }
            // Labels outside the ring: name and share, left of the wedge on the left half.
            for wdg in shapes["wedges"].as_array().into_iter().flatten() {
                let i = wdg["index"].as_u64().unwrap_or(0) as usize;
                let mid = (wdg["start_deg"].as_f64().unwrap_or(0.0) + wdg["end_deg"].as_f64().unwrap_or(0.0)) / 2.0;
                let pct = wdg["fraction"].as_f64().unwrap_or(0.0) * 100.0;
                let share = if pct > 0.0 && pct < 1.0 { "<1%".to_owned() } else { format!("{pct:.0}%") };
                let text = format!("{} {share}", labels.get(i).map_or("", String::as_str)).trim().to_owned();
                let p = point(c, r + size * 0.8, mid.to_radians());
                let left = if p[0] < c[0] { text_width(&text, size) } else { 0.0 };
                layers.push(text_layer(
                    format!("chart/label/{i}"),
                    &format!("Wedge label {}", i + 1),
                    &text,
                    source_font,
                    size,
                    [p[0] - left, p[1] + size * 0.35],
                    ink,
                ));
            }
            below = c[1] + r + size * 1.2;
        }
    }
    let at = line["position"].as_array().and_then(|a| Some([finite(a.first()?)?, finite(a.get(1)?)?])).unwrap_or([x, below + 44.0]);
    let fill = line["color"].as_str().and_then(rgba).unwrap_or(ink);
    let size = line["size"].as_f64().filter(|s| (6.0..=200.0).contains(s)).unwrap_or(24.0);
    // A text layer reaches 0.2 of its size below its baseline ([`layer_bounds`]).
    let at = [at[0], at[1].min(floor - size * 0.2)];
    layers.push(text_layer("chart/source".into(), "Source", data["source"].as_str().unwrap_or(""), source_font, size, at, fill));
    Ok(layers)
}

/// A basemap: one image of the world over `bbox` in Web Mercator (`maps.json` entry or the step's Basemap setting):
/// `{image: "/abs/file.png|jpg", bbox: [west, south, east, north], projection: "web-mercator", attribution | source}`; other index
/// fields (name, style, zoom, width, height, places) are ignored. The image path must be absolute (resolve `maps.json`'s
/// relative `image` against its folder).
pub fn basemap(v: &Value) -> R<(String, [f64; 4], String)> {
    let image = v["image"].as_str().filter(|p| std::path::Path::new(p).is_absolute()).ok_or("basemap.image is an absolute file path")?;
    let ext = std::path::Path::new(image).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    if !matches!(ext.as_deref(), Some("png" | "jpg" | "jpeg")) || !std::path::Path::new(image).is_file() {
        return Err(format!("basemap.image must be an existing PNG or JPEG file: {image}"));
    }
    if v["projection"] != "web-mercator" {
        return Err("basemap.projection must be \"web-mercator\" (the projection the positions use)".into());
    }
    let b: Vec<f64> = v["bbox"].as_array().filter(|a| a.len() == 4).map(|a| a.iter().filter_map(finite).collect()).unwrap_or_default();
    let bbox = <[f64; 4]>::try_from(b).map_err(|_| "basemap.bbox is [west, south, east, north]")?;
    // The on-screen credit: the imagery's attribution line when the index has one, else its source.
    let text = |k: &str| v[k].as_str().filter(|s| !s.trim().is_empty() && s.len() <= 500);
    let source = text("attribution").or(text("source")).ok_or("basemap.attribution (or source) names who made the imagery")?;
    Ok((image.to_owned(), bbox, source.to_owned()))
}
/// Width over height of `bbox` drawn in Web Mercator.
pub fn mercator_aspect(b: [f64; 4]) -> f64 {
    (b[2] - b[0]).to_radians() / (mercator(b[3]) - mercator(b[1]))
}

/// Scene layers for a recipe's `map` block. With a basemap (required for a real map): the image as the bottom layer
/// `map-basemap`, exactly over the view (the view's bbox is the basemap's; its size keeps the imagery's Mercator
/// shape), and its credit `map-basemap/source`. Then `routes` (`map-route/<i>`, curved strokes between named places),
/// one dot (`map-place/<i>`) and one label (`map-label/<i>`, dark halo for contrast on imagery) per place. The credit
/// sits in the view's bottom right corner, inside the canvas.
/// `shapes` (`{source, areas:[{name, points:[[lon, lat]..]}], lines:[{name, kind: pipeline|shipping_lane, points}],
/// labels:[{name, lon, lat}]}`) adds, under the routes: `map-area/<name>` (closed, marker color at 35 %, outlined),
/// `map-line/<name>` (a pipeline: route-colored core over a dark `map-line/<name>/casing`, `route.casing` or near
/// black; a shipping lane: one thinner, translucent route-colored line) and, over the places, `map-name/<i>` (a region name centred on its point). Vertices are
/// [`map_positions`] of the same coordinates; shapes with no point in the view are left out.
/// Returns (bottom layers, top layers).
pub fn map_layers(block: &Value, places: &Value, font: &str, base: Option<&Value>, canvas: [f64; 2], shapes: Option<&Value>) -> R<(Vec<Value>, Vec<Value>)> {
    let mut view = block["view"].clone();
    if !view.is_object() {
        view = json!({});
    }
    let mut bottom = vec![];
    let r = block["marker"]["radius"].as_f64().filter(|r| (1.0..=400.0).contains(r)).unwrap_or(12.0);
    let dot = block["marker"]["color"].as_str().and_then(rgba).ok_or("map.marker.color is #RRGGBB")?;
    let text = block["labels"]["color"].as_str().and_then(rgba).unwrap_or(dot);
    let size = block["labels"]["size"].as_f64().filter(|s| (6.0..=200.0).contains(s)).unwrap_or(28.0);
    let base = base.ok_or("a map needs a basemap image (the step's Basemap setting); dots on an empty plate are not a map")?;
    let (image, bbox, source) = basemap(base)?;
    match view["bbox"].as_array() {
        None => view["bbox"] = json!(bbox),
        Some(b) if b.iter().zip(bbox).all(|(a, c)| a.as_f64().is_some_and(|a| (a - c).abs() < 1e-6)) && b.len() == 4 => {}
        Some(_) => return Err(format!("map.view.bbox must be the basemap's bbox {bbox:?} (or left out)")),
    }
    let aspect = mercator_aspect(bbox);
    if view["width"].is_null() && view["height"].is_null() {
        let (w, h) = if canvas[0] / canvas[1] > aspect { (canvas[1] * aspect, canvas[1]) } else { (canvas[0], canvas[0] / aspect) };
        view["width"] = json!(w);
        view["height"] = json!(h);
    }
    if let (Some(w), Some(h)) = (view["width"].as_f64(), view["height"].as_f64())
        && ((w / h) / aspect - 1.0).abs() > 0.02
    {
        return Err(format!("map.view {w}x{h} stretches the basemap; keep its shape: height = width / {aspect:.4} (or leave width and height out)"));
    }
    let pos = map_positions(&view, places)?;
    let d: Vec<f64> = pos["displayed"].as_array().into_iter().flatten().filter_map(Value::as_f64).collect();
    let [ox, oy, dw, dh] = <[f64; 4]>::try_from(d).map_err(|_| "map view")?;
    bottom.push(json!({"key":"map-basemap","name":"Basemap","kind":"image","asset":image,"dimensions":[dw, dh],"position":[ox + dw / 2.0, oy + dh / 2.0]}));
    let halo = json!({"color":[0.0, 0.0, 0.0, 0.85],"blur":10.0,"offset":[0.0, 2.0]});
    let mut credit = text_layer(
        "map-basemap/source".into(),
        "Basemap credit",
        &source,
        font,
        18.0,
        // Above the low caption strip (captions sit there over a full-screen map).
        [ox + dw - 24.0 - text_width(&source, 18.0), ((oy + dh).min(canvas[1]) - 24.0).min(canvas[1] * super::words::low_caption_top() - 18.0 * 0.2)],
        text,
    );
    credit["shadow"] = halo.clone();
    let list = pos["places"].as_array().cloned().unwrap_or_default();
    let mut layers = vec![];
    let route_color = block["route"]["color"].as_str().and_then(rgba).unwrap_or(dot);
    let casing = block["route"]["casing"].as_str().and_then(rgba).map_or([0.05, 0.06, 0.08, 0.9], |c| [c[0], c[1], c[2], 0.9]);
    let route_width = block["route"]["width"].as_f64().filter(|w| (1.0..=60.0).contains(w)).unwrap_or(6.0);
    let mut names = vec![];
    if let Some(sh) = shapes {
        let list = |k: &str| sh[k].as_array().cloned().unwrap_or_default();
        let (areas, lines, labels) = (list("areas"), list("lines"), list("labels"));
        if areas.len() + lines.len() + labels.len() > 64 {
            return Err("shapes: at most 64 areas, lines and labels".into());
        }
        let name = |v: &Value| {
            v["name"]
                .as_str()
                .filter(|n| !n.trim().is_empty() && n.len() <= 120)
                .map(str::to_owned)
                .ok_or(format!("shapes: every shape needs a name (1 to 120 characters): {}", v["name"]))
        };
        let zeros = |n: usize| vec![[0.0, 0.0]; n];
        for a in &areas {
            let (n, Some(pts)) = (name(a)?, shape_points(&view, &a["points"])?) else { continue };
            let path = json!({"vertices":pts,"in_tangents":zeros(pts.len()),"out_tangents":zeros(pts.len()),"closed":true});
            layers.push(json!({"key":format!("map-area/{n}"),"name":format!("{n} area"),"kind":"path","path":path,"position":[0, 0],
                "fill":[dot[0], dot[1], dot[2], 0.35],"stroke":dot,"stroke_width":3.0}));
        }
        for l in &lines {
            let (n, Some(pts)) = (name(l)?, shape_points(&view, &l["points"])?) else { continue };
            let path = json!({"vertices":pts,"in_tangents":zeros(pts.len()),"out_tangents":zeros(pts.len()),"closed":false});
            let line = |key: String, name: String, color: [f64; 4], width: f64| json!({"key":key,"name":name,"kind":"path","path":path,"position":[0, 0],"stroke":color,"stroke_width":width});
            match l["kind"].as_str() {
                Some("pipeline") => {
                    layers.push(line(format!("map-line/{n}/casing"), format!("{n} casing"), casing, route_width + 6.0));
                    layers.push(line(format!("map-line/{n}"), n, route_color, route_width));
                }
                Some("shipping_lane") => {
                    // The route color itself (kit colors only), lighter by transparency and thinner than a pipeline.
                    let light = [route_color[0], route_color[1], route_color[2], 0.6];
                    layers.push(line(format!("map-line/{n}"), n, light, (route_width * 0.5).max(2.0)));
                }
                _ => return Err(format!("shapes: line {n} kind is pipeline or shipping_lane")),
            }
        }
        for (i, l) in labels.iter().enumerate() {
            let n = name(l)?;
            let p = map_positions(&view, &json!([{"name":n,"lat":l["lat"],"lon":l["lon"]}]))?;
            if p["places"][0]["inside"] != true {
                continue;
            }
            let (x, y) = (p["places"][0]["x"].as_f64().unwrap_or(0.0), p["places"][0]["y"].as_f64().unwrap_or(0.0));
            let s = size * 0.85;
            let mut label = text_layer(format!("map-name/{i}"), &n, &n, font, s, [x - text_width(&n, s) / 2.0, y + s * 0.3], text);
            label["shadow"] = halo.clone();
            names.push(label);
        }
    }
    for (i, rt) in block["routes"].as_array().into_iter().flatten().enumerate() {
        let find = |k: &str| list.iter().find(|p| p["name"] == rt[k]).and_then(|p| Some([p["x"].as_f64()?, p["y"].as_f64()?]));
        let (Some(a), Some(b)) = (find("from"), find("to")) else { return Err(format!("route {i}: from and to name places of the step")) };
        let bend = rt["bend"].as_f64().filter(|v| (-1.0..=1.0).contains(v)).unwrap_or(0.2);
        // Quadratic curve through a control point `bend` of the length off the midpoint, as one cubic segment.
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let c = [(a[0] + b[0]) / 2.0 - dy * bend, (a[1] + b[1]) / 2.0 + dx * bend];
        let out = [(c[0] - a[0]) * 2.0 / 3.0, (c[1] - a[1]) * 2.0 / 3.0];
        let into = [(c[0] - b[0]) * 2.0 / 3.0, (c[1] - b[1]) * 2.0 / 3.0];
        let path = json!({"vertices":[a, b],"in_tangents":[[0, 0], into],"out_tangents":[out, [0, 0]],"closed":false});
        layers.push(json!({"key":format!("map-route/{i}"),"name":format!("Route {}",i + 1),"kind":"path","path":path,"position":[0, 0],"stroke":route_color,"stroke_width":route_width}));
    }
    let off = block["labels"]["offset"].as_array().and_then(|a| Some([finite(a.first()?)?, finite(a.get(1)?)?])).unwrap_or([r + 8.0, 0.0]);
    for (i, p) in list.iter().enumerate() {
        let (x, y) = (p["x"].as_f64().unwrap_or(0.0), p["y"].as_f64().unwrap_or(0.0));
        let path = circle(r);
        layers.push(json!({"key":format!("map-place/{i}"),"name":format!("Place {}",i + 1),"kind":"path","path":path,"position":[x, y],"fill":dot}));
        let name = p["name"].as_str().unwrap_or("");
        let mut label = text_layer(format!("map-label/{i}"), &format!("Label {}", i + 1), name, font, size, [x + off[0], y + off[1]], text);
        label["shadow"] = halo.clone();
        layers.push(label);
    }
    layers.extend(names);
    layers.push(credit);
    Ok((bottom, layers))
}
/// `[[lon, lat], ..]` (2 to 2048 points) as pixels in `view`; none when no point lies in the view (an episode's shapes
/// file covers every map of it).
fn shape_points(view: &Value, points: &Value) -> R<Option<Vec<[f64; 2]>>> {
    let pts = points.as_array().filter(|a| (2..=2048).contains(&a.len())).ok_or("shapes: points are 2 to 2048 [lon, lat] pairs")?;
    let (mut out, mut inside) = (vec![], false);
    for chunk in pts.chunks(MAX_PLACES) {
        let places: Vec<Value> = chunk.iter().map(|p| json!({"name":"","lon":p[0],"lat":p[1]})).collect();
        let pos = map_positions(view, &json!(places))?;
        let list = pos["places"].as_array().cloned().unwrap_or_default();
        inside |= list.iter().any(|p| p["inside"] == true);
        out.extend(list.iter().filter_map(|p| Some([p["x"].as_f64()?, p["y"].as_f64()?])));
    }
    Ok(inside.then_some(out))
}

/// The house ease (ease in and out, 60 % influence both sides), as `graphic.create` gives one-off keys.
fn house() -> Value {
    json!({"in":{"speed":0,"influence":60},"out":{"speed":0,"influence":60}})
}
fn xy(v: &Value) -> Option<[f64; 2]> {
    v.as_array().and_then(|a| Some([finite(a.first()?)?, finite(a.get(1)?)?]))
}
fn vertices(l: &Value) -> Vec<[f64; 2]> {
    l["path"]["vertices"].as_array().into_iter().flatten().filter_map(xy).collect()
}
const DRAW: f64 = 1.5;
const FADE: f64 = 0.6;
/// How long a beat animates once it starts (a tanker: all its trips).
pub fn beat_seconds(beat: &Value) -> f64 {
    match beat["do"].as_str().unwrap_or("") {
        "line" | "route" | "chart_draw" => DRAW,
        "area" | "place" | "stat" | "peak" | "figure" => FADE,
        "move" => finite(&beat["seconds"]).unwrap_or(6.0).clamp(0.5, 60.0) * beat["repeat"].as_u64().unwrap_or(1).clamp(1, 4) as f64,
        _ => 0.0,
    }
}

/// Keys a list of beats onto the layers of one map or chart graphic ([`beat_keys`]).
struct Beats<'a> {
    layers: &'a mut Vec<Value>,
    fps: f64,
    out_at: f64,
    /// The beat being keyed is already on screen (a re-entry): its keys hold the end state from the start.
    drawn: bool,
    /// The chart reveal's edge (x) and when its last move ends.
    edge: Option<(f64, f64)>,
}
impl Beats<'_> {
    fn get(&self, key: &str) -> R<&Value> {
        self.layers.iter().find(|l| l["key"] == key).ok_or(format!("the graphic has no layer {key}"))
    }
    /// The animation end for a beat at `t` lasting `dur`, cut at `out_at`.
    fn end(&self, t: f64, dur: f64) -> R<f64> {
        let end = (t + dur).min(self.out_at);
        if end - t < 2.0 / self.fps {
            return Err(format!("a beat at {t:.2}s leaves no time before the graphic goes out at {:.2}s", self.out_at));
        }
        Ok(end)
    }
    fn key(&mut self, key: &str, path: &str, t: f64, value: Value) -> R<()> {
        let l = self.layers.iter_mut().find(|l| l["key"] == key).ok_or(format!("the graphic has no layer {key}"))?;
        if !l["keys"].is_array() {
            l["keys"] = json!([]);
        }
        if let Some(keys) = l["keys"].as_array_mut() {
            if self.drawn {
                keys.retain(|k| k["path"] != path);
            }
            keys.push(json!({"path":path,"time":if self.drawn { 0.0 } else { t },"value":value,"easing":house()}));
        }
        Ok(())
    }
    fn fade(&mut self, key: &str, t: f64, end: f64) -> R<()> {
        self.key(key, "transform/opacity", t, json!(0))?;
        self.key(key, "transform/opacity", end, json!(100))
    }
    /// A place (dot key, label key) or a region name (label key) by its text.
    fn place(&self, name: &str) -> R<(Option<String>, String)> {
        let label = self
            .layers
            .iter()
            .filter(|l| l["kind"] == "text" && l["text"] == name)
            .filter_map(|l| l["key"].as_str())
            .find(|k| k.starts_with("map-label/") || k.starts_with("map-name/"))
            .ok_or(format!("no place or region label named {name}"))?;
        Ok((label.strip_prefix("map-label/").map(|i| format!("map-place/{i}")), label.to_owned()))
    }
    /// Where a place sits: its dot, or a region name's anchor (the text's centre on its baseline).
    fn place_at(&self, name: &str) -> R<[f64; 2]> {
        let (dot, label) = self.place(name)?;
        match dot {
            Some(d) => xy(&self.get(&d)?["position"]).ok_or(format!("{d} has no position")),
            None => name_anchor(self.get(&label)?).ok_or(format!("{label} has no position")),
        }
    }
    /// The zoom frames the map from the start (one key each), so every layer placed in the zoomed view arrives with it.
    fn zoom(&mut self, beat: &Value) -> R<()> {
        let mut pts = vec![];
        for n in beat["to"].as_array().into_iter().flatten().take(64) {
            let n = n.as_str().ok_or("zoom.to lists place or area names")?;
            match self.get(&format!("map-area/{n}")) {
                Ok(a) => pts.extend(vertices(a)),
                Err(_) => pts.push(self.place_at(n)?),
            }
        }
        if pts.is_empty() {
            return Err("zoom.to names at least one place or area".into());
        }
        let base = self.get("map-basemap")?;
        let (Some(p), Some(d)) = (xy(&base["position"]), xy(&base["dimensions"])) else { return Err("the basemap has no position or size".into()) };
        let (lo, hi) =
            pts.iter().fold(([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]), |(a, b), q| ([a[0].min(q[0]), a[1].min(q[1])], [b[0].max(q[0]), b[1].max(q[1])]));
        // ponytail: 40 % margin around the targets, at most 2x so the imagery stays sharp.
        let s = (d[0] / ((hi[0] - lo[0]) * 1.4).max(1e-6)).min(d[1] / ((hi[1] - lo[1]) * 1.4).max(1e-6)).clamp(1.0, 2.0);
        let c = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0];
        // The targets' centre moves to the map's centre, as far as the enlarged map still covers its old frame.
        let slack = [(s - 1.0) * d[0] / 2.0, (s - 1.0) * d[1] / 2.0];
        let np = [(p[0] - s * (c[0] - p[0])).clamp(p[0] - slack[0], p[0] + slack[0]), (p[1] - s * (c[1] - p[1])).clamp(p[1] - slack[1], p[1] + slack[1])];
        let f = |q: [f64; 2]| [np[0] + s * (q[0] - p[0]), np[1] + s * (q[1] - p[1])];
        self.key("map-basemap", "transform/scale", 0.0, json!([100.0 * s, 100.0 * s, 100]))?;
        self.key("map-basemap", "transform/position", 0.0, json!([np[0], np[1], 0]))?;
        let dots: Vec<(String, [f64; 2])> =
            self.layers.iter().filter_map(|l| Some((l["key"].as_str()?.strip_prefix("map-place/")?.to_owned(), xy(&l["position"])?))).collect();
        for l in self.layers.iter_mut() {
            let Some(key) = l["key"].as_str().filter(|k| k.starts_with("map-") && !k.starts_with("map-basemap")).map(str::to_owned) else { continue };
            let pos = xy(&l["position"]).unwrap_or([0.0, 0.0]);
            let new = if let Some(dot) = key.strip_prefix("map-label/").and_then(|i| dots.iter().find(|d| d.0 == i)) {
                let q = f(dot.1);
                [q[0] + pos[0] - dot.1[0], q[1] + pos[1] - dot.1[1]]
            } else if key.starts_with("map-name/") {
                let a = name_anchor(l).unwrap_or(pos);
                let q = f(a);
                [q[0] - (a[0] - pos[0]), q[1] - (a[1] - pos[1])]
            } else if l["kind"] == "path" && !key.starts_with("map-place/") {
                // Routes, areas and lines are drawn in canvas pixels around the layer origin.
                let scaled =
                    |v: &Value, by: &dyn Fn([f64; 2]) -> [f64; 2]| json!(v.as_array().into_iter().flatten().filter_map(xy).map(by).collect::<Vec<_>>());
                let path = &mut l["path"];
                path["vertices"] = scaled(&path["vertices"], &|q| {
                    let r = f([q[0] + pos[0], q[1] + pos[1]]);
                    [r[0] - pos[0], r[1] - pos[1]]
                });
                for k in ["in_tangents", "out_tangents"] {
                    path[k] = scaled(&path[k], &|q| [q[0] * s, q[1] * s]);
                }
                pos
            } else {
                f(pos)
            };
            l["position"] = json!(new);
        }
        Ok(())
    }
    /// The path of `key` as a dense polyline in canvas pixels (16 points per Bezier segment).
    fn polyline(&self, key: &str) -> R<Vec<[f64; 2]>> {
        let l = self.get(key)?;
        let o = xy(&l["position"]).unwrap_or([0.0, 0.0]);
        let v = vertices(l);
        let tan = |k: &str| -> Vec<[f64; 2]> { l["path"][k].as_array().into_iter().flatten().filter_map(xy).collect() };
        let (ins, outs) = (tan("in_tangents"), tan("out_tangents"));
        let mut out = vec![];
        for (i, w) in v.windows(2).enumerate() {
            let (a, b) = (w[0], w[1]);
            let (oa, ib) = (outs.get(i).copied().unwrap_or([0.0; 2]), ins.get(i + 1).copied().unwrap_or([0.0; 2]));
            let ctl = [a, [a[0] + oa[0], a[1] + oa[1]], [b[0] + ib[0], b[1] + ib[1]], b];
            for k in 0..16 {
                let u = k as f64 / 16.0;
                let m = [(1.0 - u).powi(3), 3.0 * (1.0 - u).powi(2) * u, 3.0 * (1.0 - u) * u * u, u.powi(3)];
                out.push([0, 1].map(|j| ctl.iter().zip(m).map(|(c, m)| c[j] * m).sum::<f64>() + o[j]));
            }
        }
        if let Some(b) = v.last() {
            out.push([b[0] + o[0], b[1] + o[1]]);
        }
        Ok(out)
    }
    fn tanker(&mut self, t: f64, beat: &Value) -> R<()> {
        if beat["icon"] != "tanker" {
            return Err("move.icon is tanker".into());
        }
        let along = match &beat["along"] {
            Value::String(n) => format!("map-line/{n}"),
            v => format!("map-route/{}", v.as_u64().ok_or("move.along names a line (or a route number)")?),
        };
        let line = self.polyline(&along)?;
        let lens: Vec<f64> = line.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).collect();
        let total: f64 = lens.iter().sum();
        if total <= 0.0 {
            return Err(format!("{along} has no length"));
        }
        // Point and heading (degrees, clockwise from +x) at `u` of the length.
        let at = |u: f64| {
            let mut left = u * total;
            for (i, len) in lens.iter().enumerate() {
                if left <= *len || i + 1 == lens.len() {
                    let (a, b) = (line[i], line[i + 1]);
                    let k = if *len > 0.0 { (left / len).min(1.0) } else { 0.0 };
                    return ([a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k], (b[1] - a[1]).atan2(b[0] - a[0]).to_degrees());
                }
                left -= len;
            }
            (line[0], 0.0)
        };
        let seconds = finite(&beat["seconds"]).unwrap_or(6.0);
        let repeat = beat["repeat"].as_u64().unwrap_or(1);
        if !(0.5..=60.0).contains(&seconds) || !(1..=4).contains(&repeat) {
            return Err("move.seconds is 0.5 to 60, repeat 1 to 4".into());
        }
        let gap = 2.0 / self.fps;
        let repeats = (repeat as f64).min(((self.out_at - t + gap) / (seconds + gap)).floor()) as usize;
        // Every second frame: a symmetric ease puts the frame between two keys exactly halfway.
        let n = ((seconds * self.fps / 2.0).floor() as usize).max(1);
        if repeats == 0 || (n + 1) * repeats * 2 + 4 > 2400 {
            return Err(format!("the tanker's trip of {seconds}s does not fit before the graphic goes out (or is too long)"));
        }
        let i = self.layers.iter().filter(|l| l["key"].as_str().is_some_and(|k| k.starts_with("map-icon/"))).count();
        let key = format!("map-icon/{i}");
        // A tanker seen from above, bow to the right, 46 px long.
        let hull = [[-22.0, -7.0], [12.0, -7.0], [24.0, 0.0], [12.0, 7.0], [-22.0, 7.0]];
        let zeros = [[0.0; 2]; 5];
        let path = json!({"vertices":hull,"in_tangents":zeros,"out_tangents":zeros,"closed":true});
        let (start, heading) = at(0.0);
        self.layers.push(json!({"key":key,"name":format!("Tanker {}", i + 1),"kind":"path","path":path,"position":start,
            "fill":[0.96, 0.96, 0.94, 1.0],"stroke":[0.05, 0.06, 0.08, 1.0],"stroke_width":2.0}));
        let (dt, mut prev) = (seconds / n as f64, heading);
        let mut last = t;
        for r in 0..repeats {
            let t0 = t + r as f64 * (seconds + gap);
            for k in 0..=n {
                let (q, mut a) = at(k as f64 / n as f64);
                // Unwrapped, so a turn through 180 degrees never spins the long way round.
                a += ((prev - a) / 360.0).round() * 360.0;
                prev = a;
                last = t0 + k as f64 * dt;
                self.key(&key, "transform/position", last, json!([q[0], q[1], 0]))?;
                self.key(&key, "transform/rotation", last, json!(a))?;
                if k == n
                    && r + 1 < repeats
                    && let Some(keys) = self.layers.last_mut().and_then(|l| l["keys"].as_array_mut())
                {
                    // Back to the start for the next trip: hold, then jump.
                    for k in keys.iter_mut().rev().take(2) {
                        k["hold"] = json!(true);
                        if let Some(o) = k.as_object_mut() {
                            o.remove("easing");
                        }
                    }
                }
            }
        }
        self.key(&key, "transform/opacity", t, json!(0))?;
        self.key(&key, "transform/opacity", t + gap, json!(100))?;
        if last - t > 2.0 * gap && last + 0.3 <= self.out_at {
            self.key(&key, "transform/opacity", last, json!(100))?;
            self.key(&key, "transform/opacity", last + 0.3, json!(0))?;
        }
        Ok(())
    }
    fn stat(&mut self, t: f64, beat: &Value, canvas: [f64; 2]) -> R<()> {
        let text = beat["text"].as_str().filter(|s| !s.trim().is_empty() && s.len() <= 120).ok_or("stat.text is 1 to 120 characters")?;
        let near = beat["near"].as_str().ok_or("stat.near names a place")?;
        let at = self.place_at(near)?;
        // The top of the place's own label (its baseline position less one text size): the panel sits above it.
        let (_, label_key) = self.place(near)?;
        let label_top = self.get(&label_key).ok().and_then(|l| Some(xy(&l["position"])?[1] - finite(&l["size"]).unwrap_or(28.0)));
        let style = self.layers.iter().find(|l| l["key"].as_str().is_some_and(|k| k.starts_with("map-label/")));
        let font = style.and_then(|l| l["font"].as_str()).unwrap_or("DM Sans").to_owned();
        let size = style.and_then(|l| finite(&l["size"])).unwrap_or(28.0);
        let ink = style.and_then(|l| l["fill"].as_array()).map_or(json!([1.0, 1.0, 1.0, 1.0]), |c| json!(c));
        let (pad, w) = (16.0, text_width(text, size));
        let (pw, ph) = (w + 2.0 * pad, size * 1.2 + 2.0 * pad);
        // Up and to the right of the place, inside the frame (a full-screen map owns the whole frame; captions hide).
        let x = (at[0] + 24.0).min(canvas[0] - 16.0 - pw).max(16.0);
        // Clear of the place's own label, wherever the recipe put it relative to the dot.
        let bottom = label_top.map_or(at[1] - 40.0, |top| (at[1] - 40.0).min(top - 10.0));
        let y = (bottom - ph).min(canvas[1] - 16.0 - ph).max(16.0);
        let i = self.layers.iter().filter(|l| l["key"].as_str().is_some_and(|k| k.starts_with("map-stat/") && !k.ends_with("/text"))).count();
        let (panel, label) = (format!("map-stat/{i}"), format!("map-stat/{i}/text"));
        self.layers.push(json!({"key":panel,"name":format!("Statistic {} panel", i + 1),"kind":"rect","rect":[pw, ph],"radius":10.0,
            "position":[x + pw / 2.0, y + ph / 2.0],"fill":[0.04, 0.05, 0.08, 0.82]}));
        let mut l = text_layer(label.clone(), &format!("Statistic {}", i + 1), text, &font, size, [x + pad, y + pad + size * 0.9], [1.0; 4]);
        l["fill"] = ink;
        self.layers.push(l);
        let end = self.end(t, FADE)?;
        self.fade(&panel, t, end)?;
        self.fade(&label, t, end)
    }
    /// Big figure `i` of `count` (History Shorts, restored 2026-11-05): one row per figure down the layout region
    /// (`style.region`), in the order they are said: the white label (kit body font) over the figure in large red
    /// (`style.color`, kit heading font), centred, both fading in at `t`. Sizes fit the row and the region's width.
    fn figure(&mut self, t: f64, i: usize, count: usize, beat: &Value, style: &Value) -> R<()> {
        let value = beat["value"].as_str().filter(|v| !v.trim().is_empty()).ok_or("figure.value is the figure as said")?;
        let label = beat["label"].as_str().map(str::trim).filter(|l| !l.is_empty());
        let r = style["region"].as_array().and_then(|a| Some([finite(a.first()?)?, finite(a.get(1)?)?, finite(a.get(2)?)?, finite(a.get(3)?)?]));
        let [x, y, w, h] = r.filter(|r| r[2] > 0.0 && r[3] > 0.0).ok_or("figures need a center_modal or full_screen layout")?;
        let row = h / count.max(1) as f64;
        let fit = |text: &str, size: f64| size.min(0.9 * w / text_width(text, 1.0).max(1e-6));
        let size = fit(value, (row * 0.55).min(h * 0.3));
        let small = label.map_or(0.0, |l| fit(l, (size * 0.32).max(h * 0.025)));
        let block = if label.is_some() { small * 1.3 + size } else { size };
        let top = y + row * i as f64 + (row - block) / 2.0;
        let red = rgba(style["color"].as_str().unwrap_or(FIGURE_RED)).ok_or("figure color is #RRGGBB")?;
        let font = |k: &str| style[k].as_str().unwrap_or("DM Sans").to_owned();
        let key = format!("figure/{i}");
        let mut big = text_layer(
            key.clone(),
            &format!("Figure {}", i + 1),
            value,
            &font("heading"),
            size,
            [x + (w - text_width(value, size)) / 2.0, top + block - size * 0.2],
            red,
        );
        big["style"] = json!("Bold");
        self.layers.push(big);
        let end = self.end(t, FADE)?;
        self.fade(&key, t, end)?;
        if let Some(l) = label {
            let k = format!("{key}/label");
            self.layers.push(text_layer(
                k.clone(),
                &format!("Figure {} label", i + 1),
                l,
                &font("body"),
                small,
                [x + (w - text_width(l, small)) / 2.0, top + small],
                [1.0; 4],
            ));
            self.fade(&k, t, end)?;
        }
        Ok(())
    }
    /// The chart's data shapes: (is bar, each category's point at its value, each category's reveal edge).
    fn series(&self, data: &Value) -> R<(bool, Vec<[f64; 2]>, Vec<f64>)> {
        let first = self.get("chart/0")?;
        let vals = data_values(data);
        if first["kind"] == "rect" {
            let mut pts = vec![];
            let mut edges = vec![];
            for (i, v) in (0..MAX_VALUES).map_while(|i| self.get(&format!("chart/{i}")).ok().map(|l| (i, l))) {
                let (Some(p), Some(r)) = (xy(&v["position"]), xy(&v["rect"])) else { continue };
                let up = vals.get(i).is_none_or(|v| *v >= 0.0);
                pts.push([p[0], if up { p[1] - r[1] / 2.0 } else { p[1] + r[1] / 2.0 }]);
                edges.push(p[0] + r[0] / 2.0);
            }
            return Ok((true, pts, edges));
        }
        if self.get("chart/axis-x").is_err() {
            return Err("chart beats need a bar, line or area chart (pies have no axis to draw along)".into());
        }
        let mut pts = vertices(first);
        // An area's polygon closes along the baseline: its last two points are not categories.
        if first["path"]["closed"] == true {
            pts.truncate(pts.len().saturating_sub(2));
        }
        let edges = pts.iter().map(|p| p[0]).collect();
        Ok((false, pts, edges))
    }
    fn draw(&mut self, t: f64, i: usize, data: &Value) -> R<()> {
        let (_, _, edges) = self.series(data)?;
        let to = *edges.get(i).ok_or(format!("the chart has no category {i}"))?;
        let ax = vertices(self.get("chart/axis-x")?);
        let ay = vertices(self.get("chart/axis-y")?);
        let (Some(a), Some(b), Some(top)) = (ax.first(), ax.get(1), ay.first()) else { return Err("the chart axes are missing".into()) };
        let pad = 40.0;
        let (w, h, yc) = (b[0] - a[0] + 2.0 * pad, a[1] - top[1] + 2.0 * pad, (a[1] + top[1]) / 2.0);
        let (from, t) = match self.edge {
            Some((x, busy)) => (x, t.max(busy)),
            None => {
                let start = a[0] - 2.0;
                self.layers
                    .push(json!({"key":"chart/reveal","name":"Chart reveal","kind":"rect","rect":[w, h],"position":[start - w / 2.0, yc],"fill":[1, 1, 1, 1]}));
                for l in self.layers.iter_mut().filter(|l| l["key"].as_str().and_then(|k| k.strip_prefix("chart/")).is_some_and(|i| i.parse::<usize>().is_ok()))
                {
                    l["matte"] = json!({"layer":"chart/reveal","kind":"alpha"});
                }
                (start, t)
            }
        };
        let end = self.end(t, DRAW)?;
        self.key("chart/reveal", "transform/position", t, json!([from - w / 2.0, yc, 0]))?;
        self.key("chart/reveal", "transform/position", end, json!([to - w / 2.0, yc, 0]))?;
        self.edge = Some((to, if self.drawn { 0.0 } else { end }));
        Ok(())
    }
    fn peak(&mut self, t: f64, i: usize, data: &Value) -> R<()> {
        if self.get("chart/peak").is_ok() {
            return Err("one peak per chart".into());
        }
        let (_, pts, _) = self.series(data)?;
        let p = *pts.get(i).ok_or(format!("the chart has no category {i}"))?;
        let v = *data_values(data).get(i).ok_or("peak needs the chart's data")?;
        let tick = self.get("chart/tick/0").ok();
        let font = tick.and_then(|l| l["font"].as_str()).unwrap_or("DM Sans").to_owned();
        let size = tick.and_then(|l| finite(&l["size"])).unwrap_or(26.0) * 1.3;
        let ink = self.get("chart/axis-x").ok().and_then(|l| l["stroke"].as_array()).map_or(json!([1.0, 1.0, 1.0, 1.0]), |c| json!(c));
        let text = value_label(v);
        self.layers.push(json!({"key":"chart/peak","name":"Peak","kind":"path","path":circle(10.0),"position":p,"fill":ink}));
        let mut label = text_layer("chart/peak/text".into(), "Peak value", &text, &font, size, [p[0] - text_width(&text, size) / 2.0, p[1] - 26.0], [1.0; 4]);
        label["fill"] = ink;
        label["shadow"] = json!({"color":[0.0, 0.0, 0.0, 0.85],"blur":10.0,"offset":[0.0, 2.0]});
        self.layers.push(label);
        let end = self.end(t, FADE)?;
        self.key("chart/peak", "transform/scale", t, json!([0, 0, 100]))?;
        self.key("chart/peak", "transform/scale", end, json!([100, 100, 100]))?;
        self.fade("chart/peak", t, end)?;
        self.fade("chart/peak/text", t, end)
    }
}
/// A region name's anchor: the centre of its text on the baseline row it was placed at.
fn name_anchor(l: &Value) -> Option<[f64; 2]> {
    let p = xy(&l["position"])?;
    Some([p[0] + text_width(l["text"].as_str().unwrap_or(""), finite(&l["size"]).unwrap_or(0.0)) / 2.0, p[1]])
}
/// A data value as the axis would write it, with the value's own decimals (up to 3).
pub fn value_label(v: f64) -> String {
    let d = (0..=3).find(|d| {
        let m = 10f64.powi(*d);
        ((v * m).round() - v * m).abs() < 1e-6 * m
    });
    tick_label(v, 10f64.powi(-d.unwrap_or(3)))
}
/// A data file's category: its index, or its label.
fn category(v: &Value, data: &Value) -> R<usize> {
    if let Some(i) = v.as_u64() {
        return Ok(i as usize);
    }
    let name = v.as_str().ok_or("a chart beat names a category (its label or index)")?;
    data["values"].as_array().into_iter().flatten().position(|r| r["label"] == name).ok_or(format!("the chart data has no category {name}"))
}

/// Keys `beats` (seconds from the graphic's start, beat `{do, ...}`) onto the layers of one map ([`map_layers`]) or
/// chart ([`chart_layers`]), adding the few layers a beat needs. Every key gets the house ease (60 % both sides); an
/// animation that would run past `out_at` is cut there. `view`: `{canvas?: [w, h] (or width, height; default
/// 1920x1080), fps?: 30, data?: the chart's data file (categories by label; peak values), drawn?: n, later?: n}`.
/// A timed graphic re-entering after a long pause gets every beat: the first `drawn` are already on screen (their keys
/// hold the end state from 0; moving tankers are not replayed) and the last `later` belong to a later part (only the
/// zoom reads them). Layers no beat touches get no keys here: they are the base the caller fades in and out together.
/// - `zoom {to: [place or area names]}` (first beat only): the basemap is scaled (at most 2x) and moved from the start
///   so they, and every place or region name a later `place` or `stat` beat points at, fill the map; every other map
///   layer is placed in the zoomed view. The map arrives zoomed (one transition), nothing appears as a zoom settles.
/// - `area {name}`: `map-area/<name>` fades in. `line {name}` / `route {i}`: `map-line/<name>` (and its casing) or
///   `map-route/<i>` draw on (trim end 0 to 100 over 1.5 s). `place {name}`: its dot pops in (scale, opacity) with its
///   label, or a region name fades in.
/// - `move {icon: "tanker", along: line name or route number, seconds: 6, repeat: 1..4}`: `map-icon/<i>` travels the
///   line, turning with it. `stat {text, near: place}`: `map-stat/<i>` (panel) and `map-stat/<i>/text`.
/// - `chart_base`: nothing (the axes, gridlines, ticks, labels, unit and zero line are the base; kept so older recipes
///   replay). `chart_draw {to: category}`:
///   the `chart/reveal` matte's edge moves to that category (a line or area point's x, a bar's right side), drawing
///   the data shapes up to it. `peak {category}`: `chart/peak` (dot) and `chart/peak/text` (the data value,
///   [`value_label`]).
/// - `figure {value, label?}`: `figure/<i>` (the figure, large, `view.figures.color`) and `figure/<i>/label` (white),
///   one row per figure down `view.figures.region`, in spoken order ([`Beats::figure`]).
pub fn beat_keys(layers: &mut Vec<Value>, beats: &[(f64, Value)], out_at: f64, view: &Value) -> R<()> {
    if !out_at.is_finite() || out_at <= 0.0 || beats.len() > 64 {
        return Err("out_at is positive seconds; at most 64 beats".into());
    }
    let fps = finite(&view["fps"]).filter(|f| (1.0..=120.0).contains(f)).unwrap_or(30.0);
    let canvas = xy(&view["canvas"])
        .or_else(|| Some([finite(&view["width"])?, finite(&view["height"])?]))
        .filter(|c| c[0] > 0.0 && c[1] > 0.0)
        .unwrap_or([1920.0, 1080.0]);
    let data = &view["data"];
    let count = |k: &str| view[k].as_u64().map_or(0, |n| n as usize);
    let (drawn, now) = (count("drawn"), beats.len().saturating_sub(count("later")));
    let figures = beats.iter().filter(|(_, b)| b["do"] == "figure").count();
    let mut figure = 0;
    let mut b = Beats { layers, fps, out_at, drawn: false, edge: None };
    for (n, (t, beat)) in beats.iter().enumerate().take(now) {
        b.drawn = n < drawn;
        if !b.drawn && (!t.is_finite() || *t < 0.0 || *t >= out_at) {
            return Err(format!("beat {n} at {t}s is outside the graphic (0 to {out_at}s)"));
        }
        let t = if b.drawn { 0.0 } else { *t };
        let name = || beat["name"].as_str().ok_or(format!("beat {n} needs a name"));
        match beat["do"].as_str().unwrap_or("") {
            "zoom" if n == 0 => {
                // The zoom keeps in frame every place and region name a later beat shows, and the place a stat sits
                // near, so a name pointed at later is never left outside the zoomed map.
                let mut zoom = beat.clone();
                if let Some(to) = zoom["to"].as_array_mut() {
                    for (_, later) in beats.iter().skip(1) {
                        let shown = match later["do"].as_str() {
                            Some("place") => later["name"].as_str(),
                            Some("stat") => later["near"].as_str(),
                            _ => None,
                        };
                        if let Some(name) = shown.filter(|name| !to.iter().any(|v| v == name)) {
                            to.push(json!(name));
                        }
                    }
                }
                b.zoom(&zoom)?
            }
            "zoom" => return Err("zoom is the first beat (the map settles before anything is pointed at)".into()),
            "area" => {
                let key = format!("map-area/{}", name()?);
                b.get(&key)?;
                let end = b.end(t, FADE)?;
                b.fade(&key, t, end)?;
            }
            "line" | "route" => {
                let key = if beat["do"] == "line" {
                    format!("map-line/{}", name()?)
                } else {
                    format!("map-route/{}", beat["i"].as_u64().ok_or("route.i is a route number")?)
                };
                let end = b.end(t, DRAW)?;
                for k in [format!("{key}/casing"), key.clone()] {
                    if b.get(&k).is_ok() || k == key {
                        b.key(&k, "paint/trimEnd", t, json!(0))?;
                        b.key(&k, "paint/trimEnd", end, json!(100))?;
                    }
                }
            }
            "place" => {
                let (dot, label) = b.place(name()?)?;
                let end = b.end(t, FADE)?;
                if let Some(d) = dot {
                    b.key(&d, "transform/scale", t, json!([0, 0, 100]))?;
                    b.key(&d, "transform/scale", end, json!([100, 100, 100]))?;
                    b.fade(&d, t, end)?;
                }
                b.fade(&label, t, end)?;
            }
            "move" if b.drawn => {}
            "move" => b.tanker(t, beat)?,
            "stat" => b.stat(t, beat, canvas)?,
            "chart_base" if b.get("chart/axis-x").is_err() => return Err("chart_base needs a chart with axes".into()),
            "chart_base" => {}
            "chart_draw" => {
                let i = match beat.get("to") {
                    None | Some(Value::Null) => b.series(data)?.2.len().saturating_sub(1),
                    Some(to) => category(to, data)?,
                };
                b.draw(t, i, data)?;
            }
            "peak" => b.peak(t, category(&beat["category"], data)?, data)?,
            "figure" => {
                b.figure(t, figure, figures, beat, &view["figures"])?;
                figure += 1;
            }
            other => return Err(format!("beat {n}: unknown action `{other}`")),
        }
    }
    Ok(())
}

/// The big figures' red when the show's style kit has no emphasis or alert color.
pub const FIGURE_RED: &str = "#E53935";

/// Where a graphic may draw, by layout (canvas pixels `[x, y, w, h]`):
/// - `corner_card`: bottom left, small: x 4 %..46 % of the width, y 45 %..93 % of the height.
/// - `full_screen`: the whole frame, the topic sidebar included (it goes on the track above it); captions stay on top.
/// - `center_modal`: a centred panel, x 20 %..80 %, y 14 %..76 %, over a dimmed frame (`layout/dim`).
/// - `half_right`: the right half of the frame (a lecture board; the speaker moves to the left half while it is up,
///   `shot.frame` `half_right_moves`, and captions sit under the speaker's half, `captions.add`).
pub const LAYOUTS: [&str; 4] = ["corner_card", "full_screen", "center_modal", "half_right"];
pub fn layout_region(layout: &str, w: f64, h: f64) -> Option<[f64; 4]> {
    match layout {
        "corner_card" => Some([0.04 * w, 0.45 * h, 0.42 * w, 0.48 * h]),
        "full_screen" => Some([0.0, 0.0, w, h]),
        "center_modal" => Some([0.2 * w, 0.14 * h, 0.6 * w, 0.62 * h]),
        "half_right" => Some([0.5 * w, 0.0, 0.5 * w, h]),
        _ => None,
    }
}
/// A layer's resting box `[x, y, w, h]` (position, size; keys and parents ignored). Text uses [`text_width`].
pub fn layer_bounds(l: &Value) -> Option<[f64; 4]> {
    let p = l["position"].as_array().and_then(|a| Some([finite(a.first()?)?, finite(a.get(1)?)?]))?;
    let pair = |v: &Value| v.as_array().and_then(|a| Some([finite(a.first()?)?, finite(a.get(1)?)?]));
    match l["kind"].as_str()? {
        "rect" => pair(&l["rect"]).map(|[w, h]| [p[0] - w / 2.0, p[1] - h / 2.0, w, h]),
        "image" => pair(&l["dimensions"]).map(|[w, h]| [p[0] - w / 2.0, p[1] - h / 2.0, w, h]),
        "text" => {
            let (text, size) = (l["text"].as_str().unwrap_or(""), finite(&l["size"]).unwrap_or(0.0));
            let lines = text.lines().count().max(1) as f64;
            Some([p[0], p[1] - size * 0.8, text_width(text, size), size * (1.2 * lines - 0.2)])
        }
        "path" => {
            let pts: Vec<[f64; 2]> = l["path"]["vertices"].as_array()?.iter().filter_map(pair).collect();
            let half = finite(&l["stroke_width"]).unwrap_or(0.0) / 2.0;
            let (x0, y0, x1, y1) = pts.iter().fold((f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY), |(a, b, c, d), q| {
                (a.min(q[0]), b.min(q[1]), c.max(q[0]), d.max(q[1]))
            });
            (x0.is_finite()).then(|| [p[0] + x0 - half, p[1] + y0 - half, x1 - x0 + 2.0 * half, y1 - y0 + 2.0 * half])
        }
        _ => None,
    }
}
/// Layers that leave `region` (2 px of slack). Layers inside a parent group and the generated dim are skipped.
pub fn outside_region(scene: &Value, region: [f64; 4]) -> Vec<String> {
    let [rx, ry, rw, rh] = region;
    scene["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|l| l["parent"].is_null() && l["key"] != "layout/dim")
        .filter_map(|l| {
            let [x, y, w, h] = layer_bounds(l)?;
            (x < rx - 2.0 || y < ry - 2.0 || x + w > rx + rw + 2.0 || y + h > ry + rh + 2.0)
                .then(|| format!("{} spans x {:.0}..{:.0}, y {:.0}..{:.0}", l["key"].as_str().unwrap_or("?"), x, x + w, y, y + h))
        })
        .collect()
}
/// Whether a layer's position is in canvas pixels: every layer of a version 1 scene (parents keep world positions),
/// only top-level layers of a version 2 scene (children are parent-local). The generated dim is never part of a box.
fn placed(scene: &Value, l: &Value) -> bool {
    l["key"] != "layout/dim" && (scene["version"] != 2 || l["parent"].is_null())
}
/// The resting box of a scene's layers (canvas pixels), if any layer has one.
pub fn scene_box(scene: &Value) -> Option<[f64; 4]> {
    let (x0, y0, x1, y1) = scene["layers"]
        .as_array()?
        .iter()
        .filter(|l| placed(scene, l))
        .filter_map(layer_bounds)
        .fold((f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY), |(a, b, c, d), r| {
            (a.min(r[0]), b.min(r[1]), c.max(r[0] + r[2]), d.max(r[1] + r[3]))
        });
    (x0.is_finite() && x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0])
}
fn map_xy(v: Option<&mut Value>, f: impl Fn(f64, f64) -> [f64; 2]) {
    let Some(v) = v.and_then(Value::as_array_mut) else { return };
    if let (Some(x), Some(y)) = (v.first().and_then(Value::as_f64), v.get(1).and_then(Value::as_f64)) {
        let [a, b] = f(x, y);
        v[0] = json!(a);
        v[1] = json!(b);
    }
}
/// Every position of a placed layer: its `position`, a v2 `transform.position` and its `transform/position` keys.
fn positions(l: &mut Value, f: impl Fn(f64, f64) -> [f64; 2]) {
    map_xy(l.get_mut("position"), &f);
    map_xy(l.get_mut("transform").and_then(|t| t.get_mut("position")), &f);
    for k in l.get_mut("keys").and_then(Value::as_array_mut).into_iter().flatten().filter(|k| k["path"] == "transform/position") {
        map_xy(k.get_mut("value"), &f);
    }
}
/// Moves a scene's layers by `d` canvas pixels (the dim stays).
pub fn move_scene(scene: &mut Value, d: [f64; 2]) {
    let s = scene.clone();
    for l in scene.get_mut("layers").and_then(Value::as_array_mut).into_iter().flatten().filter(|l| placed(&s, l)) {
        positions(l, |x, y| [x + d[0], y + d[1]]);
    }
}
/// Scales a scene's layers by `k` around canvas point `at`: positions, sizes, text sizes, strokes, paths, shadows.
/// ponytail: geometry only; numbers inside the design's motion commands are not scaled.
pub fn scale_scene(scene: &mut Value, k: f64, at: [f64; 2]) {
    let s = scene.clone();
    for l in scene.get_mut("layers").and_then(Value::as_array_mut).into_iter().flatten().filter(|l| l["key"] != "layout/dim") {
        if placed(&s, l) {
            positions(l, |x, y| [at[0] + (x - at[0]) * k, at[1] + (y - at[1]) * k]);
        } else {
            positions(l, |x, y| [x * k, y * k]);
        }
        let Some(o) = l.as_object_mut() else { continue };
        for f in ["size", "stroke_width", "radius"] {
            if let Some(v) = o.get(f).and_then(Value::as_f64) {
                o.insert(f.into(), json!(v * k));
            }
        }
        for f in ["rect", "dimensions"] {
            map_xy(o.get_mut(f), |x, y| [x * k, y * k]);
        }
        if let Some(shadow) = o.get_mut("shadow").and_then(Value::as_object_mut) {
            if let Some(b) = shadow.get("blur").and_then(Value::as_f64) {
                shadow.insert("blur".into(), json!(b * k));
            }
            map_xy(shadow.get_mut("offset"), |x, y| [x * k, y * k]);
        }
        for part in ["vertices", "in_tangents", "out_tangents"] {
            for p in o.get_mut("path").and_then(|p| p.get_mut(part)).and_then(Value::as_array_mut).into_iter().flatten() {
                map_xy(Some(p), |x, y| [x * k, y * k]);
            }
        }
    }
}
/// Compacts a popup: every placed rectangle that holds text (a backing plate) shrinks to its text plus the inset the
/// text already has on the left (at least half a text height), keeping its left edge (its position keys, e.g. a
/// slide-in, move with it). Never grows. Rectangles with size keys are left alone. Returns whether anything changed.
pub fn compact(scene: &mut Value) -> bool {
    let s = scene.clone();
    let texts: Vec<[f64; 4]> = s["layers"].as_array().into_iter().flatten().filter(|l| l["kind"] == "text" && placed(&s, l)).filter_map(layer_bounds).collect();
    let mut changed = false;
    for l in scene.get_mut("layers").and_then(Value::as_array_mut).into_iter().flatten().filter(|l| l["kind"] == "rect" && placed(&s, l)) {
        let sized = l["keys"].as_array().is_some_and(|k| k.iter().any(|k| k["path"].as_str().is_some_and(|p| p.contains("size") || p.contains("scale"))));
        let Some(b) = layer_bounds(l).filter(|_| !sized) else { continue };
        let inside: Vec<&[f64; 4]> =
            texts.iter().filter(|t| t[0] >= b[0] - 1.0 && t[1] >= b[1] - 1.0 && t[0] + t[2] <= b[0] + b[2] + 1.0 && t[1] + t[3] <= b[1] + b[3] + 1.0).collect();
        let Some(right) = inside.iter().map(|t| t[0] + t[2]).reduce(f64::max) else { continue };
        let left = inside.iter().map(|t| t[0]).fold(f64::INFINITY, f64::min);
        let inset = (left - b[0]).max(inside.iter().map(|t| t[3] / 2.0).fold(0.0, f64::max));
        let w = right + inset - b[0];
        if w < b[2] - 1.0 {
            l["rect"][0] = json!(w);
            let dx = (w - b[2]) / 2.0;
            positions(l, |x, y| [x + dx, y]);
            changed = true;
        }
    }
    changed
}
pub fn rgba(hex: &str) -> Option<[f64; 4]> {
    if !super::node_registry::is_color(hex) {
        return None;
    }
    let c = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok().map(|v| f64::from(v) / 255.0);
    Some([c(1)?, c(3)?, c(5)?, 1.0])
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    fn close(a: &Value, b: f64) {
        assert!((a.as_f64().unwrap() - b).abs() < 1e-9, "{a} != {b}");
    }
    /// A plate that slides in keeps its left edge in every key, not only at rest (ep12 v4 Bob's lower third plate
    /// sat right of its name while it held).
    #[test]
    fn compact_moves_a_plates_position_keys_with_it() {
        let mut scene = json!({"width":1920,"height":1080,"layers":[
            {"key":"plate","kind":"rect","rect":[600,120],"position":[400,900],"fill":[0,0,0,1],"keys":[
                {"path":"transform/position","time":0.0,"value":[300,900,0]},{"path":"transform/position","time":0.9,"value":[400,900,0]}]},
            {"key":"name","kind":"text","text":"Eric","font":"DM Sans","size":40,"position":[140,900]}]});
        assert!(compact(&mut scene));
        let plate = &scene["layers"][0];
        let w = plate["rect"][0].as_f64().unwrap();
        assert!(w < 600.0);
        let dx = (w - 600.0) / 2.0;
        close(&plate["position"][0], 400.0 + dx);
        close(&plate["keys"][0]["value"][0], 300.0 + dx);
        close(&plate["keys"][1]["value"][0], 400.0 + dx);
    }
    #[test]
    fn bar_positions_are_exact_and_include_zero() {
        let c = chart("bar", &[10.0, 20.0, -10.0, 0.0], [0.0, 0.0, 400.0, 300.0], None).unwrap();
        // lo -10, hi 20: zero line at 200.
        close(&c["baseline_y"], 200.0);
        let b = &c["bars"];
        close(&b[0]["x"], 10.0);
        close(&b[0]["width"], 80.0);
        close(&b[0]["y"], 100.0);
        close(&b[0]["height"], 100.0);
        close(&b[1]["y"], 0.0);
        close(&b[1]["height"], 200.0);
        close(&b[2]["y"], 200.0);
        close(&b[2]["height"], 100.0);
        close(&b[3]["height"], 0.0);
        close(&b[3]["x"], 310.0);
    }
    #[test]
    fn line_and_area_points_are_exact() {
        let l = chart("line", &[1.0, 3.0, 2.0], [100.0, 50.0, 200.0, 100.0], None).unwrap();
        assert_eq!(l["points"], json!([[100.0, 150.0], [200.0, 50.0], [300.0, 100.0]]));
        let flat = chart("line", &[5.0], [0.0, 0.0, 10.0, 10.0], None).unwrap();
        close(&flat["points"][0][0], 5.0);
        assert!((flat["points"][0][1].as_f64().unwrap() - 5.0).abs() < 1e-9, "a flat line sits in the middle");
        let a = chart("area", &[0.0, 50.0, 100.0], [0.0, 0.0, 100.0, 100.0], None).unwrap();
        assert_eq!(a["points"], json!([[0.0, 100.0], [50.0, 50.0], [100.0, 0.0]]));
        assert_eq!(a["polygon"][3], json!([100.0, 100.0]));
        assert_eq!(a["polygon"][4], json!([0.0, 100.0]));
    }
    #[test]
    fn pie_and_donut_wedges_are_exact() {
        let p = chart("pie", &[1.0, 3.0], [0.0, 0.0, 200.0, 100.0], None).unwrap();
        assert_eq!(p["center"], json!([100.0, 50.0]));
        close(&p["radius"], 50.0);
        close(&p["wedges"][0]["end_deg"], 90.0);
        close(&p["wedges"][1]["fraction"], 0.75);
        close(&p["wedges"][1]["end_deg"], 360.0);
        let v = &p["wedges"][0]["path"]["vertices"];
        assert_eq!(v[0], json!([100.0, 50.0]), "pie wedges start at the centre");
        close(&v[1][0], 100.0);
        close(&v[1][1], 0.0);
        close(&v[2][0], 150.0);
        close(&v[2][1], 50.0);
        // Quarter-circle Bezier handle: 4/3 * tan(pi/8) * r.
        close(&p["wedges"][0]["path"]["out_tangents"][1][0], 4.0 / 3.0 * (PI / 8.0).tan() * 50.0);
        let d = chart("donut", &[1.0, 1.0], [0.0, 0.0, 100.0, 100.0], Some(0.5)).unwrap();
        close(&d["inner_radius"], 25.0);
        // Outer arc 0..180 (3 points) then inner arc back (3 points).
        assert_eq!(d["wedges"][0]["path"]["vertices"].as_array().unwrap().len(), 6);
        assert!(chart("pie", &[-1.0, 2.0], [0.0, 0.0, 1.0, 1.0], None).is_err());
        assert!(chart("pie", &[0.0], [0.0, 0.0, 1.0, 1.0], None).is_err());
        assert!(chart("radar", &[1.0], [0.0, 0.0, 1.0, 1.0], None).is_err());
    }
    #[test]
    fn map_positions_match_web_mercator() {
        let view = json!({"bbox":[-10.0, -10.0, 10.0, 10.0],"width":200,"height":200});
        let out =
            map_positions(&view, &json!([{"name":"c","lat":0.0,"lon":0.0},{"name":"ne","lat":10.0,"lon":10.0},{"name":"far","lat":40.0,"lon":0.0}])).unwrap();
        close(&out["places"][0]["x"], 100.0);
        close(&out["places"][0]["y"], 100.0);
        close(&out["places"][1]["x"], 200.0);
        close(&out["places"][1]["y"], 0.0);
        assert_eq!(out["places"][2]["inside"], false);
        // Mercator, not linear: 5 degrees north sits above the linear midpoint.
        let m = map_positions(&view, &json!([{"name":"m","lat":5.0,"lon":0.0}])).unwrap();
        let expected = (mercator(10.0) - mercator(5.0)) / (mercator(10.0) - mercator(-10.0)) * 200.0;
        close(&m["places"][0]["y"], expected);
        // Fitted into a wider canvas: centred with side margins.
        let fitted =
            map_positions(&json!({"bbox":[-10.0,-10.0,10.0,10.0],"width":200,"height":200,"canvas":[400,200]}), &json!([{"name":"c","lat":0.0,"lon":0.0}]))
                .unwrap();
        close(&fitted["places"][0]["x"], 200.0);
        assert!(map_positions(&json!({"bbox":[10.0,0.0,-10.0,5.0],"width":1,"height":1}), &json!([{"name":"x","lat":0,"lon":0}])).is_err());
    }
    #[test]
    fn nice_axes_have_round_ticks_and_labels() {
        assert_eq!(nice_axis(0.0, 13.2), (0.0, 14.0, 2.0));
        assert_eq!(nice_axis(-12.33, 1.66), (-14.0, 2.0, 2.0));
        assert_eq!(nice_axis(3974.0, 13_200.0), (2000.0, 14_000.0, 2000.0));
        assert_eq!(nice_axis(0.0, 4.78), (0.0, 5.0, 1.0));
        assert_eq!(nice_axis(5.0, 5.0), (4.4, 5.6000000000000005, 0.2));
        assert_eq!(tick_label(12_000.0, 2000.0), "12,000");
        assert_eq!(tick_label(-14.0, 2.0), "-14");
        assert_eq!(tick_label(0.5, 0.5), "0.5");
        assert_eq!(tick_label(-0.0, 0.2), "0.0");
        assert_eq!(tick_label(1_234_567.0, 1.0), "1,234,567");
    }
    #[test]
    fn bar_chart_axes_cross_zero_with_exact_ticks() {
        // WTI minus Brent style: values cross zero.
        let c = chart("bar", &[1.5, -12.33, 1.66], [200.0, 200.0, 900.0, 640.0], None).unwrap();
        let ax = &c["axes"];
        assert_eq!((ax["min"].as_f64(), ax["max"].as_f64(), ax["step"].as_f64()), (Some(-14.0), Some(2.0), Some(2.0)));
        // 9 ticks, 80 px apart, from 2 at the top (y 200) to -14 at the bottom (y 840).
        let ticks = ax["ticks"].as_array().unwrap();
        assert_eq!(ticks.len(), 9);
        assert_eq!((ticks[0]["label"].as_str(), ticks[8]["label"].as_str()), (Some("-14"), Some("2")));
        close(&ticks[0]["y"], 840.0);
        close(&ticks[7]["y"], 280.0);
        close(&ticks[8]["y"], 200.0);
        close(&ax["zero_y"], 280.0);
        close(&c["baseline_y"], 280.0);
        // Slot centres for the category labels.
        assert_eq!(ax["x"], json!([350.0, 650.0, 950.0]));
        let pos = chart("line", &[3.0, 5.0], [0.0, 0.0, 100.0, 100.0], None).unwrap();
        assert!(pos["axes"]["zero_y"].is_null(), "no zero line when values stay positive");
    }
    /// Captions sit low over a full-screen chart (product decision, 2026-11-05): no chart layer reaches into that strip, even
    /// from a box or a source line the recipe put at the bottom of the frame.
    #[test]
    fn charts_keep_the_low_caption_strip_free() {
        let strip = 1080.0 * crate::workflow::words::low_caption_top();
        let data = json!({"source":"Source: EIA","unit":"dollars","values":[{"label":"2010","value":1},{"label":"2011","value":3}]});
        for block in [
            json!({"kind":"bar","box":[200,150,1500,880],"colors":["#E8424F"]}),
            json!({"kind":"line","box":[200,150,1500,600],"colors":["#E8424F"],"source_line":{"position":[200,1060]}}),
            json!({"kind":"pie","box":[660,200,600,860],"colors":["#E8424F"]}),
        ] {
            let layers = chart_layers(&block, &data, "DM Sans", 1080.0).unwrap();
            for l in &layers {
                let b = layer_bounds(l).unwrap();
                assert!(b[1] + b[3] <= strip + 0.5, "{} reaches into the caption strip: {b:?} (strip from {strip})", l["key"]);
            }
        }
        // A source line the recipe put at the bottom is lifted above the strip; the plot's labels stay above it
        // (ep12 run 5: the US production chart's years ran into its lifted source line).
        let years: Vec<Value> = (1970..2026).map(|y| json!({"label":y.to_string(),"value":(y % 7) as f64})).collect();
        let block = json!({"kind":"line","box":[240,250,1560,640],"colors":["#A3E5B5"],"axes":{"size":22},"source_line":{"position":[240,1010],"size":20}});
        let layers = chart_layers(&block, &json!({"source":"Source: EIA","values":years}), "DM Sans", 1080.0).unwrap();
        let source_top = layer_bounds(layers.iter().find(|l| l["key"] == "chart/source").unwrap()).unwrap()[1];
        for l in layers.iter().filter(|l| l["key"] != "chart/source") {
            let b = layer_bounds(l).unwrap();
            assert!(b[1] + b[3] <= source_top + 0.5, "{} runs into the source line: {b:?} (source from {source_top})", l["key"]);
        }
        // A chart well clear of the strip is left as the recipe drew it.
        let block = json!({"kind":"bar","box":[200,150,1500,500],"colors":["#E8424F"]});
        let axis = chart_layers(&block, &data, "DM Sans", 1080.0).unwrap().into_iter().find(|l| l["key"] == "chart/axis-x").unwrap();
        assert_eq!(axis["path"]["vertices"], json!([[200.0, 650.0], [1700.0, 650.0]]));
    }
    #[test]
    fn chart_layers_always_draw_axes_and_label_pies() {
        let labels: Vec<Value> = (1987..2026).map(|y| json!({"label":y.to_string(),"value":(y - 2005) as f64})).collect();
        let data = json!({"source":"Source: EIA","unit":"dollars per barrel","values":labels});
        let block = json!({"kind":"bar","box":[200,200,1500,600],"colors":["#A3E5B5"],"axes":{"color":"#FFFFFF","size":24}});
        let layers = chart_layers(&block, &data, "DM Sans", 1080.0).unwrap();
        let get = |k: &str| layers.iter().find(|l| l["key"] == k).unwrap_or_else(|| panic!("{k}"));
        for k in ["chart/axis-x", "chart/axis-y", "chart/zero", "chart/unit", "chart/tick/0", "chart/x/0", "chart/source", "chart/38"] {
            get(k);
        }
        assert_eq!(get("chart/axis-x")["path"]["vertices"], json!([[200.0, 800.0], [1700.0, 800.0]]));
        assert_eq!(get("chart/unit")["text"], "dollars per barrel");
        // -18..20: step 10 from -20 to 20; the "-20" label sits left of the axis, on its tick.
        assert_eq!(get("chart/tick/0")["text"], "-20");
        assert_eq!(get("chart/tick/0")["position"], json!([200.0 - 16.0 - text_width("-20", 24.0), 800.0 + 24.0 * 0.35]));
        // 39 years in 1500 px (38.5 px apart, "1987" is 53 px wide plus a gap): every 2nd year, so they never touch.
        let shown: Vec<&str> = layers.iter().filter(|l| l["key"].as_str().unwrap().starts_with("chart/x/")).map(|l| l["text"].as_str().unwrap()).collect();
        assert_eq!(shown.len(), 20);
        assert_eq!((shown[0], shown[1]), ("1987", "1989"));
        assert!(
            chart_layers(&json!({"kind":"bar","box":[0,0,10,10],"colors":["#FFFFFF"],"axes":false}), &data, "DM Sans", 1080.0).is_err(),
            "axes cannot be dropped"
        );
        let pie = chart_layers(
            &json!({"kind":"donut","box":[0,0,400,400],"colors":["#FFFFFF"]}),
            &json!({"source":"S","values":[{"label":"China","value":3},{"label":"Other","value":1}]}),
            "DM Sans",
            1080.0,
        )
        .unwrap();
        let texts: Vec<&str> = pie.iter().filter(|l| l["key"].as_str().unwrap().starts_with("chart/label/")).map(|l| l["text"].as_str().unwrap()).collect();
        assert_eq!(texts, ["China 75%", "Other 25%"]);
        assert!(!pie.iter().any(|l| l["key"] == "chart/axis-y"), "pies have no axes");
    }
    #[test]
    fn basemap_sits_exactly_under_the_places() {
        let dir = std::env::temp_dir().join(format!("appa-basemap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let image = dir.join("map.png");
        std::fs::write(&image, b"png").unwrap();
        // 16:9 in Web Mercator around the equator: lon span 32 deg, lat span chosen to match.
        let lat = |m: f64| (2.0 * m.exp().atan() - PI / 2.0).to_degrees();
        let n = lat(32f64.to_radians() * 9.0 / 32.0);
        let base = json!({"image":image,"bbox":[-16.0, -n, 16.0, n],"projection":"web-mercator","attribution":"Source: test imagery"});
        let places = json!([{"name":"A","lat":0.0,"lon":0.0},{"name":"B","lat":0.0,"lon":8.0}]);
        let block = json!({"marker":{"radius":10,"color":"#FFFFFF"},"labels":{"size":30},"routes":[{"from":"A","to":"B","bend":0}]});
        let (bottom, top) = map_layers(&block, &places, "DM Sans", Some(&base), [1920.0, 1080.0], None).unwrap();
        assert_eq!(bottom[0]["key"], "map-basemap");
        let dims = bottom[0]["dimensions"].as_array().unwrap();
        assert!((dims[0].as_f64().unwrap() - 1920.0).abs() < 1e-6 && (dims[1].as_f64().unwrap() - 1080.0).abs() < 1e-6, "{dims:?}");
        close(&bottom[0]["position"][0], 960.0);
        close(&bottom[0]["position"][1], 540.0);
        let get = |k: &str| top.iter().find(|l| l["key"] == k).unwrap();
        close(&get("map-place/0")["position"][0], 960.0);
        close(&get("map-place/0")["position"][1], 540.0);
        close(&get("map-place/1")["position"][0], 960.0 + 1920.0 / 4.0);
        assert_eq!(get("map-route/0")["path"]["vertices"][1][0].as_f64().unwrap().round(), 1440.0);
        assert_eq!(get("map-basemap/source")["text"], "Source: test imagery");
        assert!(get("map-label/0")["shadow"].is_object(), "labels carry a dark halo");
        // No basemap, a wrong projection or a stretched view: refused.
        assert!(map_layers(&block, &places, "DM Sans", None, [1920.0, 1080.0], None).is_err());
        let mut wrong = base.clone();
        wrong["projection"] = json!("equirectangular");
        assert!(map_layers(&block, &places, "DM Sans", Some(&wrong), [1920.0, 1080.0], None).is_err());
        let mut stretched = block.clone();
        stretched["view"] = json!({"width":1000,"height":1000});
        assert!(map_layers(&stretched, &places, "DM Sans", Some(&base), [1920.0, 1080.0], None).unwrap_err().contains("stretches"));
        let _ = std::fs::remove_dir_all(dir);
    }
    /// A 16:9 equator map (lon -16..16) with two places, an area, a pipeline and a shipping lane.
    pub(crate) fn beats_map(canvas: [f64; 2]) -> (Vec<Value>, Vec<Value>, Value) {
        let shapes = json!({"source":"test","areas":[{"name":"Basin","points":[[-10,4],[-6,4],[-6,0],[-10,0]]},{"name":"Far","points":[[100,4],[106,4],[106,0]]}],
            "lines":[{"name":"Pipe","kind":"pipeline","points":[[-8,2],[-1,0],[6,-3]]},{"name":"Lane","kind":"shipping_lane","points":[[-14,-4],[14,-4]]}],
            "labels":[{"name":"Gulf","lon":0,"lat":-6}]});
        beats_map_with(canvas, &shapes).unwrap()
    }
    fn beats_map_with(canvas: [f64; 2], shapes: &Value) -> R<(Vec<Value>, Vec<Value>, Value)> {
        let dir = std::env::temp_dir().join(format!("appa-beats-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let image = dir.join("map.png");
        let mut png = image::RgbaImage::new(64, 36);
        for (x, _, p) in png.enumerate_pixels_mut() {
            *p = image::Rgba([20, 40 + x as u8, 70, 255]);
        }
        png.save(&image).unwrap();
        let lat = |m: f64| (2.0 * m.exp().atan() - PI / 2.0).to_degrees();
        let n = lat(32f64.to_radians() * 9.0 / 32.0);
        let base = json!({"image":image,"bbox":[-16.0, -n, 16.0, n],"projection":"web-mercator","attribution":"Source: test imagery"});
        let places = json!([{"name":"A","lat":2.0,"lon":-8.0},{"name":"B","lat":-3.0,"lon":6.0}]);
        let block = json!({"marker":{"radius":10,"color":"#F2C14E"},"labels":{"size":30,"color":"#FFFFFF"},"route":{"color":"#4FD1C5"}});
        let (bottom, top) = map_layers(&block, &places, "DM Sans", Some(&base), canvas, Some(shapes))?;
        let view = json!({"bbox":[-16.0, -n, 16.0, n],"width":canvas[0],"height":canvas[1]});
        Ok((bottom, top, view))
    }
    fn get<'a>(layers: &'a [Value], k: &str) -> &'a Value {
        layers.iter().find(|l| l["key"] == k).unwrap_or_else(|| panic!("{k}"))
    }
    fn keys<'a>(l: &'a Value, path: &str) -> Vec<&'a Value> {
        l["keys"].as_array().into_iter().flatten().filter(|k| k["path"] == path).collect()
    }
    #[test]
    fn map_shapes_sit_on_their_coordinates() {
        let (_, top, view) = beats_map([1920.0, 1080.0]);
        let want = map_positions(
            &view,
            &json!([{"name":"","lon":-10,"lat":4},{"name":"","lon":-6,"lat":4},{"name":"","lon":-6,"lat":0},{"name":"","lon":-10,"lat":0}]),
        )
        .unwrap();
        let area = get(&top, "map-area/Basin");
        for (v, p) in area["path"]["vertices"].as_array().unwrap().iter().zip(want["places"].as_array().unwrap()) {
            close(&v[0], p["x"].as_f64().unwrap());
            close(&v[1], p["y"].as_f64().unwrap());
        }
        assert_eq!(area["path"]["closed"], true);
        assert!((area["fill"][3].as_f64().unwrap() - 0.35).abs() < 1e-9);
        let (core, casing) = (get(&top, "map-line/Pipe"), get(&top, "map-line/Pipe/casing"));
        assert!(casing["stroke_width"].as_f64() > core["stroke_width"].as_f64(), "the casing is wider than the core");
        let order: Vec<&str> = top.iter().filter_map(|l| l["key"].as_str()).collect();
        assert!(order.iter().position(|k| *k == "map-line/Pipe/casing") < order.iter().position(|k| *k == "map-line/Pipe"));
        assert!(get(&top, "map-line/Lane")["stroke_width"].as_f64() < core["stroke_width"].as_f64());
        assert_eq!(get(&top, "map-name/0")["text"], "Gulf");
        assert!(top.iter().all(|l| l["key"] != "map-area/Far"), "shapes outside the view are left out");
        assert!(beats_map_with([1920.0, 1080.0], &json!({"lines":[{"name":"X","kind":"canal","points":[[0,0],[1,1]]}]})).unwrap_err().contains("kind"));
    }
    /// A region name a later beat shows stays inside the zoomed map (the zoom frames it too).
    #[test]
    fn the_zoom_keeps_names_shown_later_in_frame() {
        let (bottom, top, _) = beats_map([1920.0, 1080.0]);
        let mut layers: Vec<Value> = bottom.into_iter().chain(top).collect();
        // B's label set above its dot (a recipe's labels offset [0, -40]).
        if let Some(l) = layers.iter_mut().find(|l| l["key"] == "map-label/1") {
            l["position"][1] = json!(l["position"][1].as_f64().unwrap() - 40.0);
        }
        let beats =
            [(0.0, json!({"do":"zoom","to":["A"]})), (3.0, json!({"do":"place","name":"Gulf"})), (5.0, json!({"do":"stat","text":"1 a day","near":"B"}))];
        beat_keys(&mut layers, &beats, 20.0, &json!({"canvas":[1920, 1080],"fps":30})).unwrap();
        // The statistic's panel ends above B's label.
        let panel = get(&layers, "map-stat/0");
        let bottom = panel["position"][1].as_f64().unwrap() + panel["rect"][1].as_f64().unwrap() / 2.0;
        let label = get(&layers, "map-label/1");
        assert!(bottom <= label["position"][1].as_f64().unwrap() - label["size"].as_f64().unwrap(), "{bottom} {label}");
        for key in ["map-name/0", "map-place/1"] {
            let p = get(&layers, key)["position"].clone();
            let (x, y) = (p[0].as_f64().unwrap(), p[1].as_f64().unwrap());
            assert!((0.0..=1920.0).contains(&x) && (0.0..=1080.0).contains(&y), "{key} at {x}, {y}");
        }
    }
    #[test]
    fn map_beats_zoom_draw_and_move_along_the_lines() {
        let (bottom, top, _) = beats_map([1920.0, 1080.0]);
        let mut layers: Vec<Value> = bottom.into_iter().chain(top).collect();
        let pipe_before = get(&layers, "map-line/Pipe")["path"]["vertices"].clone();
        let beats = [
            (0.0, json!({"do":"zoom","to":["A","Basin"]})),
            (2.0, json!({"do":"area","name":"Basin"})),
            (3.0, json!({"do":"line","name":"Pipe"})),
            (5.0, json!({"do":"place","name":"A"})),
            (6.0, json!({"do":"move","icon":"tanker","along":"Pipe","seconds":2,"repeat":2})),
            (11.0, json!({"do":"stat","text":"2,000,000 barrels a day","near":"B"})),
        ];
        beat_keys(&mut layers, &beats, 20.0, &json!({"canvas":[1920, 1080],"fps":30})).unwrap();
        // Zoom: basemap only, at most 2x, framed from the start (one key at 0); the overlays moved into the zoomed view.
        let base = get(&layers, "map-basemap");
        let zoom = keys(base, "transform/scale");
        assert_eq!((zoom.len(), zoom[0]["time"].as_f64()), (1, Some(0.0)));
        let s = zoom[0]["value"][0].as_f64().unwrap();
        assert!(s > 100.0 && s <= 200.0, "{s}");
        let pipe = get(&layers, "map-line/Pipe");
        assert_ne!(pipe["path"]["vertices"], pipe_before);
        // Draw-on: trim end 0 -> 100 from the beat over 1.5 s, casing too.
        for k in ["map-line/Pipe", "map-line/Pipe/casing"] {
            let t = keys(get(&layers, k), "paint/trimEnd");
            assert_eq!((t[0]["time"].as_f64(), t[0]["value"].as_f64()), (Some(3.0), Some(0.0)));
            assert_eq!((t[1]["time"].as_f64(), t[1]["value"].as_f64()), (Some(4.5), Some(100.0)));
            assert!(t[0]["easing"]["in"]["influence"] == 60, "house ease");
        }
        assert_eq!(keys(get(&layers, "map-area/Basin"), "transform/opacity")[0]["time"], 2.0);
        assert_eq!(keys(get(&layers, "map-place/0"), "transform/scale")[0]["value"], json!([0, 0, 100]));
        // The tanker starts and ends on the line's ends and heads along it.
        let v: Vec<[f64; 2]> = serde_json::from_value(pipe["path"]["vertices"].clone()).unwrap();
        let icon = get(&layers, "map-icon/0");
        let pos = keys(icon, "transform/position");
        let rot = keys(icon, "transform/rotation");
        close(&pos[0]["value"][0], v[0][0]);
        close(&pos[0]["value"][1], v[0][1]);
        let last = pos.last().unwrap();
        close(&last["value"][0], v[2][0]);
        close(&last["value"][1], v[2][1]);
        close(&rot[0]["value"], (v[1][1] - v[0][1]).atan2(v[1][0] - v[0][0]).to_degrees());
        close(&rot.last().unwrap()["value"], (v[2][1] - v[1][1]).atan2(v[2][0] - v[1][0]).to_degrees());
        assert_eq!(pos[0]["time"], 6.0);
        // Two trips: the first ends on a hold, then the second starts back at the beginning.
        let held: Vec<&&Value> = pos.iter().filter(|k| k["hold"] == true).collect();
        assert_eq!(held.len(), 1);
        close(&held[0]["value"][0], v[2][0]);
        assert_eq!(pos.len(), 2 * 31);
        // The statistic sits near B, inside the frame.
        let panel = get(&layers, "map-stat/0");
        assert_eq!(get(&layers, "map-stat/0/text")["text"], "2,000,000 barrels a day");
        assert!(panel["position"][0].as_f64().unwrap() < 1920.0);
        // B's dot had no beat: it is base (no keys here; the caller fades the base in and out together).
        assert!(keys(get(&layers, "map-place/1"), "transform/opacity").is_empty());
        // Bad beats: a late zoom, unknown names, past out_at.
        for bad in [
            vec![(0.0, json!({"do":"area","name":"Basin"})), (1.0, json!({"do":"zoom","to":["A"]}))],
            vec![(1.0, json!({"do":"place","name":"Nowhere"}))],
            vec![(25.0, json!({"do":"area","name":"Basin"}))],
            vec![(1.0, json!({"do":"move","icon":"tanker","along":"Pipe","seconds":2,"repeat":9}))],
        ] {
            let (b, t, _) = beats_map([1920.0, 1080.0]);
            let mut l: Vec<Value> = b.into_iter().chain(t).collect();
            assert!(beat_keys(&mut l, &bad, 20.0, &json!({})).is_err(), "{bad:?}");
        }
    }
    #[test]
    fn chart_beats_reveal_to_the_category_and_label_the_peak() {
        let data = json!({"source":"S","values":[{"label":"a","value":3},{"label":"b","value":13.2},{"label":"c","value":7}]});
        let block = json!({"kind":"line","box":[200,200,900,500],"colors":["#4FD1C5"],"axes":{"color":"#FFFFFF"}});
        let mut layers = chart_layers(&block, &data, "DM Sans", 1080.0).unwrap();
        let beats = [
            (0.0, json!({"do":"chart_base"})),
            (1.0, json!({"do":"chart_draw","to":"b"})),
            (2.0, json!({"do":"chart_draw"})),
            (4.0, json!({"do":"peak","category":"b"})),
        ];
        beat_keys(&mut layers, &beats, 8.0, &json!({"data":data})).unwrap();
        let geo = chart("line", &data_values(&data), [200.0, 200.0, 900.0, 500.0], None).unwrap();
        let reveal = get(&layers, "chart/reveal");
        let w = reveal["rect"][0].as_f64().unwrap();
        let p = keys(reveal, "transform/position");
        close(&json!(p[1]["value"][0].as_f64().unwrap() + w / 2.0), geo["axes"]["x"][1].as_f64().unwrap());
        // The second draw waits for the first and continues from its edge to the last category.
        assert_eq!(p[2]["time"], 2.5);
        close(&json!(p[3]["value"][0].as_f64().unwrap() + w / 2.0), geo["axes"]["x"][2].as_f64().unwrap());
        assert_eq!(get(&layers, "chart/0")["matte"]["layer"], "chart/reveal");
        assert!(keys(get(&layers, "chart/axis-x"), "transform/opacity").is_empty(), "the axes are base");
        assert_eq!(get(&layers, "chart/peak/text")["text"], tick_label(13.2, 0.1));
        assert_eq!(get(&layers, "chart/peak/text")["text"], "13.2");
        assert_eq!(get(&layers, "chart/peak")["position"], geo["points"][1]);
        // Bars reveal to the bar's right side.
        let mut bars = chart_layers(&json!({"kind":"bar","box":[200,200,900,500],"colors":["#4FD1C5"]}), &data, "DM Sans", 1080.0).unwrap();
        beat_keys(&mut bars, &[(0.0, json!({"do":"chart_draw","to":0}))], 4.0, &json!({"data":data})).unwrap();
        let r = get(&bars, "chart/reveal");
        close(&json!(keys(r, "transform/position")[1]["value"][0].as_f64().unwrap() + r["rect"][0].as_f64().unwrap() / 2.0), 200.0 + 300.0 * 0.9);
        // A re-entry: an earlier part's beats are on screen from 0 (end state, one key a property); later beats wait.
        let mut again = chart_layers(&block, &data, "DM Sans", 1080.0).unwrap();
        let all = [(0.0, json!({"do":"chart_draw","to":"b"})), (3.0, json!({"do":"peak","category":"b"})), (9.0, json!({"do":"chart_draw"}))];
        beat_keys(&mut again, &all, 8.0, &json!({"data":data,"drawn":1,"later":1})).unwrap();
        let p = keys(get(&again, "chart/reveal"), "transform/position");
        assert_eq!((p.len(), p[0]["time"].as_f64()), (1, Some(0.0)));
        close(&json!(p[0]["value"][0].as_f64().unwrap() + w / 2.0), geo["axes"]["x"][1].as_f64().unwrap());
        assert_eq!(keys(get(&again, "chart/peak"), "transform/opacity")[0]["time"], 3.0);
        assert_eq!(value_label(2_000_000.0), "2,000,000");
        assert_eq!(value_label(-0.125), "-0.125");
    }
    #[test]
    fn layout_regions_and_bounds() {
        assert_eq!(layout_region("corner_card", 1920.0, 1080.0), Some([76.8, 486.0, 806.4, 518.4]));
        assert_eq!(layout_region("full_screen", 1920.0, 1080.0), Some([0.0, 0.0, 1920.0, 1080.0]));
        assert_eq!(layout_region("half_right", 1920.0, 1080.0), Some([960.0, 0.0, 960.0, 1080.0]));
        assert_eq!(layout_region("sideways", 1.0, 1.0), None);
        let scene = json!({"layers":[{"key":"plate","kind":"rect","rect":[600,200],"position":[400,700]},
            {"key":"word","kind":"text","text":"Crack spread","size":40,"position":[120,700]},
            {"key":"wide","kind":"rect","rect":[1200,100],"position":[700,700]}]});
        let out = outside_region(&scene, layout_region("corner_card", 1920.0, 1080.0).unwrap());
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(out[0].starts_with("wide spans x 100..1300"));
    }
}

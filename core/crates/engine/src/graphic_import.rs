//! `graphics.import`: a design file becomes a motion graphic of native layers at the playhead.
//! Lottie (`.json` / `.lottie`): shapes, text, masks, precomps and keyframes stay editable. SVG and
//! PDF / Illustrator / EPS: every file layer becomes an editable shape layer (fills, strokes,
//! gradients, clips). Photoshop: text layers become native text, groups nested compositions,
//! adjustment layers effects, layer styles styles; pixel layers stay pixels (one picture layer each).
//! Pictures the graphic needs (Lottie and vector images, Photoshop layer pixels) are written as PNG
//! files in `<file name> assets/` next to the file. The answer counts the layers by kind and names
//! the flat ones, never dropping anything silently.
use crate::commands::{CommandSpec, bad, has_seq};
use crate::{Result, Session};
use assembly_motion_engine as ec;
use ec::project::{Comp, FootageKind, ItemId, ItemKind, Layer, LayerSource, Project, build};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const ID: &str = "graphics.import";
/// Largest file read (Photoshop documents run large).
const MAX_FILE: u64 = 256_000_000;
/// How long a still design (SVG, PDF, Photoshop) lasts on the timeline unless `seconds` says otherwise.
const STILL_SECONDS: f64 = 5.0;

/// Files written for an imported graphic: `<dir>/<file stem> assets/<name>.<ext>`.
pub(crate) struct Assets {
    dir: PathBuf,
    services: Arc<dyn crate::Services>,
    used: std::collections::HashSet<String>,
}
impl Assets {
    pub(crate) fn next_to(s: &Session, path: &str) -> Self {
        let p = Path::new(path);
        let stem = p.file_stem().map_or_else(|| "graphic".into(), |n| n.to_string_lossy().into_owned());
        let dir = p.parent().unwrap_or(Path::new(".")).join(format!("{stem} assets"));
        Assets { dir, services: s.services.clone(), used: Default::default() }
    }
    /// Write `bytes` as `<name>.<ext>` (a unique, file-safe name); the absolute path, or None.
    pub(crate) fn write(&mut self, name: &str, ext: &str, bytes: &[u8]) -> Option<String> {
        let safe: String = name.chars().map(|c| if c.is_alphanumeric() || matches!(c, '_' | '-' | ' ') { c } else { '_' }).take(80).collect();
        let safe = if safe.trim().is_empty() { "image".to_string() } else { safe.trim().to_string() };
        let mut file = format!("{safe}.{ext}");
        let mut k = 2;
        while !self.used.insert(file.to_lowercase()) {
            file = format!("{safe} {k}.{ext}");
            k += 1;
        }
        #[cfg(not(target_arch = "wasm32"))]
        std::fs::create_dir_all(&self.dir).ok()?;
        let path = self.dir.join(file).to_string_lossy().into_owned();
        self.services.write_file(&path, bytes).ok().map(|_| path)
    }
    fn png(&mut self, name: &str, rgba: &[u8], w: u32, h: u32) -> Option<String> {
        use image::ImageEncoder;
        let mut out = vec![];
        image::codecs::png::PngEncoder::new(&mut out).write_image(rgba, w, h, image::ExtendedColorType::Rgba8).ok()?;
        self.write(name, "png", &out)
    }
}

/// A Lottie document as a native project: (project, root composition, warnings). From a file,
/// embedded images are saved in its assets folder and external ones resolve next to it.
pub(crate) fn lottie(s: &Session, bytes: &[u8], path: Option<&str>) -> std::result::Result<(Project, ItemId, Vec<String>), String> {
    crate::podcast_scene::register_fonts();
    let mut project = Project::default();
    let mut assets = path.map(|p| Assets::next_to(s, p));
    let base = path.and_then(|p| Path::new(p).parent()).map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    let mut store = |img: &assembly_motion_lottie::ImportedImage| assets.as_mut()?.write(&img.id, &img.ext, &img.bytes);
    let imp = assembly_motion_lottie::import(&mut project, bytes, "Lottie animation", &base, &mut store).map_err(|e| e.to_string())?;
    let mut warnings = imp.warnings;
    if path.is_none() && project.items.values().any(|i| matches!(&i.kind, ItemKind::Footage(f) if f.kind == FootageKind::Still)) {
        warnings.push("inline Lottie: images are not kept (import the file by path to keep them)".into());
    }
    Ok((project, imp.comp, warnings))
}

/// What one file holds.
#[derive(Clone, Copy, PartialEq)]
enum Format {
    Lottie,
    Svg,
    Vector,
    Psd,
}
fn format_of(path: &str, bytes: &[u8]) -> Option<Format> {
    let ext = Path::new(path).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if assembly_motion_psd::is_psd(bytes) {
        Some(Format::Psd)
    } else if ext == "svg" || assembly_motion_svg::looks_like_svg(bytes) {
        Some(Format::Svg)
    } else if assembly_motion_pdf::sniff(bytes).is_some() {
        Some(Format::Vector)
    } else if ext == "lottie" || ext == "json" || bytes.trim_ascii_start().starts_with(b"{") {
        Some(Format::Lottie)
    } else {
        None
    }
}

/// The layers (top first) drawing `doc` in a composition the document's size: one shape layer,
/// or with pictures or editable text lines inside, shape layers split around picture and text layers in paint
/// order (the pictures saved as PNG files). Notes say what could not be carried over.
fn vector_layers(proj: &mut Project, comp: &Comp, doc: &assembly_motion_svg::Doc, name: &str, assets: &mut Assets, notes: &mut Vec<String>) -> Vec<Layer> {
    notes.extend(doc.skipped.iter().map(|k| format!("{name}: {k} not imported")));
    let mut outlined = doc.outlined.clone();
    let (w, h) = doc.pixel_size();
    // A stand-in source whose layer space is document pixels (as Paste SVG as Shapes places it).
    let mut src = build::layer(proj, comp, name, LayerSource::Shape, (w, h), None);
    if let Some(a) = src.props.prop_mut("transform/anchor") {
        a.value = ec::keyframe::Value::Vec3([doc.width / 2.0, doc.height / 2.0, 0.0]);
    }
    let (pieces, masks) = ec::vector::vector_pieces(doc);
    if masks > 0 {
        notes.push(format!("{name}: {masks} soft mask(s) not converted"));
    }
    // each piece's footage item (pictures); texts need none
    let mut items: Vec<Option<ItemId>> = vec![];
    let mut images = 0;
    for p in &pieces {
        let ec::vector::VectorPiece::Image(img) = p else {
            items.push(None);
            continue;
        };
        images += 1;
        let Some(path) = assets.png(&format!("{name} image {images}"), &img.rgba, img.width, img.height) else {
            notes.push(format!("{name}: image {images} could not be saved"));
            items.push(None);
            continue;
        };
        let f = ec::project::Footage {
            path,
            kind: FootageKind::Still,
            width: img.width,
            height: img.height,
            pixel_aspect: 1.0,
            frame_rate: comp.frame_rate,
            has_video: true,
            alpha: ec::project::AlphaMode::Straight,
            loop_count: 1,
            codec: "PNG".into(),
            ..Default::default()
        };
        items.push(Some(proj.add_item(&format!("{name} image {images}"), ec::color::Label::Lavender, None, ItemKind::Footage(f))));
        if img.clipped {
            notes.push(format!("{name}: image {images} is clipped or masked; its picture layer is not"));
        }
    }
    let segments = if pieces.is_empty() { vec![doc.clone()] } else { ec::vector::split_at_pieces(doc) };
    let mut top = ec::vector::shapes_from_vector(proj, comp, &src, segments.last().unwrap_or(doc));
    top.name = name.to_string();
    let mut out = vec![];
    for k in (0..segments.len().saturating_sub(1)).rev() {
        match (&pieces[k], items[k]) {
            (ec::vector::VectorPiece::Image(img), Some(item)) => {
                let (l, note) = ec::vector::image_layer(proj, comp, item, img, &top);
                notes.extend(note);
                out.push(l);
            }
            (ec::vector::VectorPiece::Text(t), _) => {
                for f in &t.text.missing_fonts {
                    let note = format!("{name}: font \"{f}\" is not installed; \"{}\" uses the bundled Inter", t.text.name);
                    if !notes.contains(&note) {
                        notes.push(note);
                    }
                }
                match ec::vector::text_layer(proj, comp, t, &top) {
                    Some(l) => out.push(l),
                    None => {
                        // a skewed, mirrored, clipped or blended line keeps its outlines
                        outlined.push("skewed, clipped or blended".into());
                        let mut d = doc.clone();
                        d.root =
                            assembly_motion_svg::Group { transform: t.transform, children: t.text.outline.clone(), ..assembly_motion_svg::Group::new("text") };
                        let mut l = ec::vector::shapes_from_vector(proj, comp, &src, &d);
                        l.name = t.text.name.clone();
                        out.push(l);
                    }
                }
            }
            _ => {}
        }
        if !segments[k].root.children.is_empty() {
            let mut l = ec::vector::shapes_from_vector(proj, comp, &src, &segments[k]);
            l.name = format!("{name} {}", k + 1);
            out.push(l);
        }
    }
    out.insert(0, top);
    if !outlined.is_empty() {
        outlined.sort();
        outlined.dedup();
        notes.push(format!("{name}: some text kept as shapes, not editable ({})", outlined.join(", ")));
    }
    out
}

/// A composition of `layers` (top first) the size of a vector document.
fn vector_comp(
    proj: &mut Project,
    name: &str,
    (w, h): (u32, u32),
    rate: ec::time::FrameRate,
    seconds: f64,
    layers: impl FnOnce(&mut Project, &Comp) -> Vec<Layer>,
) -> ItemId {
    let mut comp = Comp::new(w, h, rate, rate.snap_nearest(ec::time::Tick::from_seconds_f64(seconds)));
    let mut ls = layers(proj, &comp);
    for l in &mut ls {
        l.name = comp.unique_layer_name(&l.name);
        comp.layers.push(l.clone());
    }
    proj.add_item(name, ec::color::Label::Sandstone, None, ItemKind::Comp(Arc::new(comp)))
}

/// Photoshop: the native import, then every layer's pixels saved as a PNG so the graphic needs no
/// Photoshop decoder (text, groups, adjustments, masks and styles stay native).
fn psd(
    proj: &mut Project,
    bytes: Vec<u8>,
    path: &str,
    name: &str,
    rate: ec::time::FrameRate,
    seconds: f64,
    assets: &mut Assets,
    notes: &mut Vec<String>,
) -> std::result::Result<ItemId, String> {
    let doc = assembly_motion_psd::Psd::parse(bytes).map_err(|e| e.to_string())?;
    let duration = rate.snap_nearest(ec::time::Tick::from_seconds_f64(seconds));
    let r = ec::psd_import::import(proj, &doc, path, name, true, rate, duration);
    notes.extend(r.warnings);
    let ids: Vec<ItemId> = proj.items.keys().copied().collect();
    for id in ids {
        let Some(item) = proj.items.get(&id) else { continue };
        let ItemKind::Footage(f) = &item.kind else { continue };
        let Some(l) = f.layer.clone() else { continue };
        let pixels = match &l.embedded {
            Some(uuid) => embedded_pixels(&doc, uuid, &l, (f.width, f.height)),
            None => doc.layer_pixels(l.index as usize, !l.layer_size).map_err(|e| e.to_string()),
        };
        let saved = pixels.and_then(|px| {
            let rgba: Vec<u8> = px.data.iter().flatten().map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8).collect();
            assets.png(&l.name, &rgba, px.width, px.height).map(|p| (p, px.width, px.height)).ok_or_else(|| "could not be saved".to_string())
        });
        let Some(ItemKind::Footage(f)) = proj.items.get_mut(&id).map(|i| &mut i.kind) else { continue };
        match saved {
            Ok((p, w, h)) => {
                (f.path, f.width, f.height, f.layer, f.codec) = (p, w, h, None, "PNG".into());
            }
            Err(e) => {
                notes.push(format!("{}: pixels not imported ({e})", l.name));
                f.path = String::new();
                f.layer = None;
            }
        }
    }
    Ok(r.comp)
}

/// A smart object's picture: the embedded file (a Photoshop document's merged image, or an
/// image), baked as placed when it is warped or in perspective.
fn embedded_pixels(
    doc: &assembly_motion_psd::Psd,
    uuid: &str,
    l: &ec::project::SourceLayer,
    size: (u32, u32),
) -> std::result::Result<assembly_motion_psd::Pixels, String> {
    let data = doc.linked_data(uuid).ok_or("the embedded file is missing")?;
    let px = if assembly_motion_psd::is_psd(data) {
        assembly_motion_psd::Psd::parse(data.to_vec()).and_then(|d| d.composite()).map_err(|e| e.to_string())?
    } else {
        let img = image::load_from_memory(data).map_err(|e| e.to_string())?.to_rgba32f();
        assembly_motion_psd::Pixels { width: img.width(), height: img.height(), data: img.pixels().map(|p| p.0).collect() }
    };
    if l.placed
        && let Some(so) = doc.layers.get(l.index as usize).and_then(|pl| pl.smart_object.as_ref())
    {
        let bb = so.placed_bounds(px.width as f64, px.height as f64);
        let k = size.0 as f64 / (bb[2] - bb[0]).max(1e-9);
        if let Some((baked, _)) = so.render_placed(&px, k, Some(size)) {
            return Ok(baked);
        }
    }
    Ok(px)
}

/// The graphic size limits, said plainly with the way out (before the shared checks refuse it).
fn check_limits(p: &Project, bytes: usize) -> Result<()> {
    const PICTURE: &str = "or flatten it to a PNG or JPEG and place it as a picture with graphics.newFromFile";
    let mb = crate::podcast_composition::MAX_COMPOSITION_BYTES / 1_000_000;
    if bytes as u64 > crate::podcast_composition::MAX_COMPOSITION_BYTES {
        return Err(bad(
            ID,
            format!(
                "this design is too detailed to import as editable layers: it makes {} MB of layers and the limit is {mb} MB. Simplify it (fewer paths or layers, merge or rasterize busy parts), {PICTURE}",
                bytes / 1_000_000
            ),
        ));
    }
    for (_, c) in p.comps() {
        if c.width > 3840 || c.height > 3840 || c.width as u64 * c.height as u64 > 8_294_400 {
            return Err(bad(
                ID,
                format!(
                    "this design is {}×{} pixels and graphics can be at most 4K (3840×2160, or 3840 pixels on a side). Scale it down in the design app and export again, {PICTURE}",
                    c.width, c.height
                ),
            ));
        }
        if c.layers.len() > crate::podcast_composition::MAX_LAYERS {
            return Err(bad(
                ID,
                format!(
                    "this design has {} layers in one group and the limit is {}. Merge or flatten some layers, {PICTURE}",
                    c.layers.len(),
                    crate::podcast_composition::MAX_LAYERS
                ),
            ));
        }
    }
    Ok(())
}

/// Layer counts by kind over the graphic (nested compositions included) and the flat layers' names.
fn summary(p: &Project, root: ItemId) -> Value {
    let (mut shape, mut text, mut picture, mut group, mut other, mut flat) = (0, 0, 0, 0, 0, vec![]);
    let mut todo = vec![root];
    let mut seen = std::collections::HashSet::new();
    while let Some(id) = todo.pop() {
        let Some(c) = p.comp(id).filter(|_| seen.insert(id)) else { continue };
        for l in &c.layers {
            match &l.source {
                LayerSource::Shape => shape += 1,
                LayerSource::Text => text += 1,
                LayerSource::Comp { item } => {
                    group += 1;
                    todo.push(*item);
                }
                LayerSource::Footage { .. } => {
                    picture += 1;
                    flat.push(l.name.clone());
                }
                _ => other += 1,
            }
        }
    }
    json!({"shape": shape, "text": text, "picture": picture, "group": group, "other": other, "flat": flat})
}

fn import(s: &mut Session, p: &Value) -> Result<Value> {
    let path = p.get("path").and_then(Value::as_str).ok_or_else(|| bad(ID, "need `path` (.json/.lottie, .svg, .pdf, .ai, .eps or .psd)"))?;
    #[cfg(not(target_arch = "wasm32"))]
    let path = std::path::absolute(path).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| path.to_string());
    #[cfg(target_arch = "wasm32")]
    let path = path.to_string();
    if s.services.file_size(&path).map_err(|e| bad(ID, format!("{path}: {e}")))? > MAX_FILE {
        return Err(bad(ID, "file exceeds 256 MB"));
    }
    let bytes = s.services.read_file(&path).map_err(|e| bad(ID, format!("{path}: {e}")))?;
    let format = format_of(&path, &bytes)
        .ok_or_else(|| bad(ID, "not a Lottie, SVG, PDF, Illustrator, EPS or Photoshop file (pictures and video: graphics.newFromFile or file.import)"))?;
    let kind = match format {
        Format::Lottie => "lottie",
        Format::Svg => "svg",
        Format::Vector => assembly_motion_pdf::codec(&path, &bytes).unwrap_or("PDF"),
        Format::Psd => "psd",
    };
    let stem = Path::new(&path).file_stem().map_or_else(|| "Graphic".into(), |n| n.to_string_lossy().into_owned());
    let q = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    let rate = ec::time::FrameRate::new(q.settings.frame_rate.num, q.settings.frame_rate.den);
    let seconds = match p.get("seconds") {
        None | Some(Value::Null) => STILL_SECONDS,
        Some(v) => v.as_f64().filter(|x| (0.1..=3600.0).contains(x)).ok_or_else(|| bad(ID, "seconds: how long a still design lasts, 0.1-3600"))?,
    };
    let mut assets = Assets::next_to(s, &path);
    let mut notes = vec![];
    let (project, comp) = match format {
        Format::Lottie => {
            let (project, comp, w) = lottie(s, &bytes, Some(&path)).map_err(|e| bad(ID, format!("Lottie: {e}")))?;
            notes = w;
            (project, comp)
        }
        Format::Svg => {
            let doc = assembly_motion_svg::parse(&bytes).map_err(|e| bad(ID, format!("SVG: {e}")))?;
            let mut project = Project::default();
            let comp =
                vector_comp(&mut project, &stem, doc.pixel_size(), rate, seconds, |proj, c| vector_layers(proj, c, &doc, &stem, &mut assets, &mut notes));
            (project, comp)
        }
        Format::Vector => {
            let page = match p.get("page") {
                None | Some(Value::Null) => 0,
                Some(v) => v.as_u64().filter(|n| *n >= 1).ok_or_else(|| bad(ID, "page: a page number from 1"))? as usize - 1,
            };
            let doc = assembly_motion_pdf::parse_page(&bytes, page).map_err(|e| bad(ID, format!("{path}: {e}")))?;
            let mut project = Project::default();
            let comp = vector_comp(&mut project, &stem, doc.pixel_size(), rate, seconds, |proj, c| {
                // File layers come bottom first; the composition lists the top layer first.
                let names = assembly_motion_pdf::layer_names(&doc);
                let mut out = vec![];
                for (i, n) in names.iter().enumerate() {
                    let mut ls = vector_layers(proj, c, &assembly_motion_pdf::layer_doc(&doc, i), n, &mut assets, &mut notes);
                    ls.append(&mut out);
                    out = ls;
                }
                out
            });
            (project, comp)
        }
        Format::Psd => {
            let mut project = Project::default();
            let comp = psd(&mut project, bytes, &path, &stem, rate, seconds, &mut assets, &mut notes).map_err(|e| bad(ID, format!("Photoshop: {e}")))?;
            (project, comp)
        }
    };
    let layers = summary(&project, comp);
    let name = p.get("name").and_then(Value::as_str).map(str::to_string).or_else(|| project.item(comp).map(|i| i.name.clone())).unwrap_or(stem);
    let file_json = project.to_file_json().map_err(|e| bad(ID, e.to_string()))?;
    check_limits(&project, file_json.len())?;
    let json_project = serde_json::from_str::<Value>(&file_json).map_err(|e| bad(ID, e.to_string()))?;
    let mut params = json!({"project": json_project, "comp": comp.0, "name": name});
    if let Some(t) = p.get("time") {
        params["time"] = t.clone();
    }
    // The shared graphic checks name the embedded-graphic command; say it as this one.
    let mut out = crate::podcast_composition::import_composition(s, &params).map_err(|e| match e {
        crate::EngineError::BadParams { msg, .. } => bad(ID, msg),
        e => e,
    })?;
    if let Some(o) = out.as_object_mut() {
        o.insert("format".into(), json!(kind.to_ascii_lowercase()));
        o.insert("layers".into(), layers);
        o.insert("warnings".into(), json!(notes));
    }
    Ok(out)
}

pub fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: ID,
        label: "Import Design File as Layers…",
        menu: &[],
        shortcut: None,
        params: "{path: .json/.lottie (Lottie), .svg, .pdf, .ai, .eps or .psd, page? PDF page from 1, name?, time? ticks, seconds? (a still design's length, default 5; Lottie keeps its own)} a motion graphic of editable native layers at the playhead (Lottie animation kept; vector paths as shape layers; SVG and Photoshop text as text, pixel layers as pictures); returns item, clip, format, layers {shape,text,picture,group,other,flat}, warnings",
        enabled: has_seq,
        run: import,
        journal: true,
    }]
}

#[cfg(test)]
#[path = "graphic_import_tests.rs"]
mod tests;

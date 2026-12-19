//! Prepared map artifacts become native scene proposals, never direct edits.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs, io::Read, path::Path};

pub const MAX_ENVELOPE_BYTES: usize = 4 * 1024 * 1024;
const MAX_RASTER_BYTES: u64 = 20 * 1024 * 1024;
#[derive(Clone, Debug)]
pub struct PreparedMap {
    pub scene: Value,
    pub raster_path: String,
    pub raster_sha256: String,
}
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn fields(value: &Value, allowed: &[&str]) -> Result<(), String> {
    let object = value.as_object().ok_or("Expected object")?;
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err("Unsupported prepared map scene field".into());
    }
    Ok(())
}
/// Revalidate immediately before preview and again before Apply. Native preview still
/// validates scene semantics and decodes the image; this adapter grants no authority.
pub fn prepare_map(envelope: &Value) -> Result<PreparedMap, String> {
    if serde_json::to_vec(envelope).map_err(|e| e.to_string())?.len() > MAX_ENVELOPE_BYTES {
        return Err("Map envelope exceeds limit".into());
    }
    if envelope["version"] != 1
        || envelope["status"] != "prepared"
        || !matches!(envelope["mode"].as_str(), Some("sample" | "live"))
        || envelope["prepared"]["status"] != "succeeded"
    {
        return Err("Map preparation is not successful".into());
    }
    let scene_json = envelope["sceneJson"].as_str().ok_or("Missing exact scene JSON")?;
    let scene: Value = serde_json::from_str(scene_json).map_err(|e| e.to_string())?;
    if scene != envelope["scene"] || Some(hash(scene_json.as_bytes()).as_str()) != envelope["sceneSha256"].as_str() {
        return Err("Map scene integrity mismatch".into());
    }
    let artifacts = envelope["prepared"]["artifacts"].as_array().filter(|v| v.len() <= 32).ok_or("Missing bounded prepared artifacts")?;
    if envelope["artifacts"] != envelope["prepared"]["artifacts"] {
        return Err("Map artifact records disagree".into());
    }
    let rasters: Vec<_> = artifacts.iter().filter(|a| a["kind"] == "raster-basemap").collect();
    if rasters.len() != 1 {
        return Err("Map needs exactly one basemap raster".into());
    }
    let raster = rasters.first().ok_or("Missing map raster")?;
    if raster["mimeType"] != "image/png" {
        return Err("Map raster MIME must be image/png".into());
    }
    let path = raster["path"].as_str().ok_or("Map raster path missing")?;
    let file_path = Path::new(path);
    if !file_path.is_absolute()
        || file_path.file_name().and_then(|s| s.to_str()) != Some("map.png")
        || file_path.components().any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("Map raster must be an absolute prepared map.png path".into());
    }
    let metadata = fs::symlink_metadata(file_path).map_err(|e| format!("Cannot inspect prepared map: {e}"))?;
    if !metadata.is_file() || metadata.len() > MAX_RASTER_BYTES || Some(metadata.len()) != raster["byteLength"].as_u64() {
        return Err("Map raster byte length/type mismatch".into());
    }
    let file = fs::File::open(file_path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_RASTER_BYTES + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let digest = hash(&bytes);
    if bytes.len() as u64 != metadata.len() || Some(digest.as_str()) != raster["sha256"].as_str() {
        return Err("Prepared map raster integrity mismatch".into());
    }
    let header = bytes.get(..24).ok_or("Truncated PNG header")?;
    if header.get(..8) != Some(b"\x89PNG\r\n\x1a\n") || header.get(8..16) != Some(b"\0\0\0\rIHDR") {
        return Err("Prepared map is not a PNG raster".into());
    }
    let width = u32::from_be_bytes(header.get(16..20).ok_or("Missing PNG width")?.try_into().map_err(|_| "Invalid PNG width")?);
    let height = u32::from_be_bytes(header.get(20..24).ok_or("Missing PNG height")?.try_into().map_err(|_| "Invalid PNG height")?);
    if width == 0
        || height == 0
        || width > 3840
        || height > 3840
        || u64::from(width) * u64::from(height) > 8_294_400
        || raster["metadata"]["width"].as_u64() != Some(u64::from(width))
        || raster["metadata"]["height"].as_u64() != Some(u64::from(height))
    {
        return Err("Map raster dimensions disagree or exceed native bounds".into());
    }
    let canvas_width = scene["width"].as_u64().ok_or("Missing integer map canvas width")?;
    let canvas_height = scene["height"].as_u64().ok_or("Missing integer map canvas height")?;
    if canvas_width == 0 || canvas_height == 0 || canvas_width > 3840 || canvas_height > 3840 || canvas_width * canvas_height > 8_294_400 {
        return Err("Map canvas exceeds native bounds".into());
    }
    fields(&scene, &["version", "width", "height", "fps", "duration", "source", "warnings", "layers"])?;
    if scene["version"] != 2
        || scene["source"]["format"] != "appa-prepared-map-v1"
        || scene["source"]["rasterSha256"] != digest
        || scene["source"]["timingUnit"] != "seconds"
    {
        return Err("Unsupported map scene source/clock".into());
    }
    if !scene["fps"].as_f64().is_some_and(|fps| (1.0..=120.0).contains(&fps))
        || !scene["duration"].as_f64().is_some_and(|duration| (0.01..=43200.0).contains(&duration))
        || scene["source"]["coordinateProjection"] != "EPSG:3857"
    {
        return Err("Unsupported map frame rate, duration or coordinate projection".into());
    }
    let layers = scene["layers"].as_array().filter(|v| !v.is_empty() && v.len() <= 256).ok_or("Invalid map layer count")?;
    let mut keys = BTreeSet::new();
    let mut image_count = 0;
    for layer in layers {
        fields(
            layer,
            &[
                "key",
                "name",
                "kind",
                "parent",
                "asset",
                "text",
                "font",
                "style",
                "size",
                "position",
                "dimensions",
                "fill",
                "stroke",
                "stroke_width",
                "path",
                "rect",
                "radius",
                "keys",
                "transform",
            ],
        )?;
        let key = layer["key"].as_str().filter(|k| k.starts_with("map/") && k.len() <= 200).ok_or("Map layer needs stable semantic key")?;
        if !keys.insert(key) {
            return Err("Duplicate map layer key".into());
        }
        if !matches!(layer["kind"].as_str(), Some("group" | "image" | "text" | "rect" | "path")) {
            return Err("Unsupported map layer kind".into());
        }
        if layer["kind"] == "image" {
            image_count += 1;
            let displayed = layer["dimensions"].as_array().filter(|dimensions| dimensions.len() == 2).ok_or("Missing displayed map dimensions")?;
            let displayed_width = displayed.first().and_then(Value::as_f64).ok_or("Invalid displayed map width")?;
            let displayed_height = displayed.get(1).and_then(Value::as_f64).ok_or("Invalid displayed map height")?;
            let aspect_error = (displayed_width * f64::from(height) - displayed_height * f64::from(width)).abs();
            let aspect_tolerance = (displayed_width * f64::from(height)).abs().max(1.0) * 1e-6;
            if layer["asset"].as_str() != Some(path)
                || !displayed_width.is_finite()
                || !displayed_height.is_finite()
                || displayed_width <= 0.0
                || displayed_height <= 0.0
                || displayed_width > canvas_width as f64 + 1e-6
                || displayed_height > canvas_height as f64 + 1e-6
                || aspect_error > aspect_tolerance
            {
                return Err("Map scene references an unverified image".into());
            }
        } else if layer.get("asset").is_some() {
            return Err("Only basemap image may reference an asset".into());
        }
        if let Some(transform) = layer.get("transform") {
            fields(transform, &["position", "anchor", "scale", "orientation", "rotation", "rotationX", "rotationY", "opacity"])?;
        }
        if let Some(path) = layer.get("path") {
            fields(path, &["vertices", "in_tangents", "out_tangents", "closed"])?;
        }
        if let Some(frames) = layer.get("keys") {
            for frame in frames.as_array().filter(|v| v.len() <= 4096).ok_or("Invalid map keyframes")? {
                fields(frame, &["path", "time", "value", "hold"])?;
                if !matches!(frame["path"].as_str(), Some("transform/position" | "transform/scale" | "transform/opacity")) {
                    return Err("Unsupported map animation property".into());
                }
            }
        }
    }
    if image_count != 1 {
        return Err("Map scene needs exactly one verified image layer".into());
    }
    for layer in layers {
        if let Some(parent) = layer.get("parent")
            && !parent.as_str().is_some_and(|p| keys.contains(p))
        {
            return Err("Unknown map parent".into());
        }
    }
    Ok(PreparedMap { scene, raster_path: path.into(), raster_sha256: digest })
}

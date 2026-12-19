use assembly_engine::{Session, podcast_graphics, workflow::maps::prepare_map};
use assembly_project::ItemId;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(1);
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
struct Fixture {
    root: PathBuf,
    envelope: Value,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
fn fixture() -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-map-native-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&root).unwrap();
    let path = root.join("map.png");
    image::RgbaImage::from_pixel(320, 180, image::Rgba([25, 65, 90, 255])).save(&path).unwrap();
    let bytes = fs::read(&path).unwrap();
    let sha = digest(&bytes);
    let scene = json!({"version":2,"width":320,"height":180,"fps":30,"duration":4,"source":{"format":"appa-prepared-map-v1","rasterSha256":sha,"timingUnit":"seconds","ingredientId":"test","coordinateProjection":"EPSG:3857"},"warnings":["Synthetic offline test map"],"layers":[
        {"key":"map/test/camera","name":"Map camera","kind":"group","position":[0,0],"transform":{"anchor":[0,0,0]},"keys":[{"path":"transform/position","time":0,"value":[0,0,0]},{"path":"transform/position","time":2,"value":[-10,0,0]}]},
        {"key":"map/test/raster","name":"Basemap","kind":"image","parent":"map/test/camera","asset":path,"dimensions":[320,180],"position":[160,90]},
        {"key":"map/test/title","name":"Map title","kind":"text","text":"Harbor","font":"Inter","style":"Bold","size":24,"position":[30,60],"fill":[1,1,1,1]}
    ]});
    let artifact = json!({"id":"map-raster","kind":"raster-basemap","mimeType":"image/png","path":path,"sha256":sha,"byteLength":bytes.len(),"metadata":{"width":320,"height":180}});
    let mut envelope =
        json!({"version":1,"status":"prepared","mode":"sample","prepared":{"status":"succeeded","artifacts":[artifact]},"artifacts":[artifact],"scene":scene});
    resign(&mut envelope);
    Fixture { root, envelope }
}
fn resign(envelope: &mut Value) {
    let raw = serde_json::to_string(&envelope["scene"]).unwrap();
    envelope["sceneSha256"] = json!(digest(raw.as_bytes()));
    envelope["sceneJson"] = json!(raw);
}
fn proposal(s: &mut Session, scene: Value, target: Option<(ItemId, u64)>) -> Value {
    let context = s.execute("podcast.assistant.context", json!({})).unwrap();
    let mut params = json!({"scene":scene,"time":0});
    if let Some((item, revision)) = target {
        params["item"] = json!(item.0);
        params["expectedRevision"] = json!(revision);
    }
    json!({"revision":context["revision"],"sequence":context["sequence"],"state":context["state"],"commands":[{"id":"podcast.graphic.importScene","params":params}]})
}
#[test]
fn prepared_map_preview_apply_manual_edits_regeneration_undo_and_stale_guard() {
    let mut f = fixture();
    let prepared = prepare_map(&f.envelope).unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30,"video":2})).unwrap();
    let request = proposal(&mut s, prepared.scene, None);
    let before = s.project.clone();
    let history = s.history.undo.len();
    let revision = s.revision;
    let preview = assembly_engine::podcast_assistant::preview_batch(&mut s, &request).unwrap();
    assert_eq!(preview["applied"], false);
    let render = s.execute("podcast.assistant.render", json!({"time":0,"width":320,"height":180,"request":request})).unwrap();
    assert_eq!(render["frames"].as_array().unwrap().len(), 2);
    assert_ne!(render["frames"][0]["data"], render["frames"][1]["data"]);
    assert_eq!(s.project, before);
    assert_eq!((s.history.undo.len(), s.revision), (history, revision));
    let applied = assembly_engine::podcast_assistant::apply_batch(&mut s, &request).unwrap();
    let item = ItemId(applied["results"][0]["item"].as_u64().unwrap());
    assert_eq!(s.history.undo.len(), history + 1);
    let applied_project = s.project.clone();
    let applied_history = s.history.undo.len();
    assert!(assembly_engine::podcast_assistant::apply_batch(&mut s, &request).is_err());
    assert_eq!(s.project, applied_project);
    assert_eq!(s.history.undo.len(), applied_history);
    let info = podcast_graphics::describe(&s, item).unwrap();
    let title = info["generation"]["layers"]["map/test/title"].as_u64().unwrap();
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"expectedRevision":1,"commands":[
            {"id":"layer.setText","params":{"layer":title,"text":"Hand edited harbor"}},
            {"id":"prop.set","params":{"layer":title,"path":"transform/position","value":[70,80,0]}},
            {"id":"prop.addKey","params":{"layer":title,"path":"transform/position","time":2,"value":[100,90,0]}}
        ]}),
    )
    .unwrap();
    let edited = s.project.clone();
    let edited_info = podcast_graphics::describe(&s, item).unwrap();
    let expected = edited_info["generation"]["revision"].as_u64().unwrap();
    f.envelope["scene"]["layers"][2]["text"] = json!("Generated replacement");
    resign(&mut f.envelope);
    let fresh = prepare_map(&f.envelope).unwrap();
    let rerun = proposal(&mut s, fresh.scene, Some((item, expected)));
    assembly_engine::podcast_assistant::preview_batch(&mut s, &rerun).unwrap();
    assert_eq!(s.project, edited);
    let merged = assembly_engine::podcast_assistant::apply_batch(&mut s, &rerun).unwrap();
    assert_eq!(merged["results"][0]["item"], item.0);
    assert!(!merged["results"][0]["conflicts"].as_array().unwrap().is_empty());
    let current = podcast_graphics::describe(&s, item).unwrap();
    let layer = current["layers"].as_array().unwrap().iter().find(|l| l["id"] == title).unwrap();
    assert_eq!(layer["text"], "Hand edited harbor");
    // All edited layer values, including exact-time keyframes, survive the merge.
    assert_eq!(current["composition"]["items"], edited_info["composition"]["items"]);
    s.undo().unwrap();
    assert_eq!(s.project, edited);
}
#[test]
fn map_artifact_and_scene_tampering_leave_native_state_and_history_untouched() {
    let f = fixture();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30})).unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    let mut changed = f.envelope.clone();
    changed["scene"]["layers"][2]["text"] = json!("tamper");
    assert!(prepare_map(&changed).is_err());
    let mut changed = f.envelope.clone();
    changed["scene"]["layers"][1]["asset"] = json!("/tmp/arbitrary.png");
    resign(&mut changed);
    assert!(prepare_map(&changed).is_err());
    let mut changed = f.envelope.clone();
    changed["scene"]["layers"][0]["script"] = json!("forbidden");
    resign(&mut changed);
    assert!(prepare_map(&changed).is_err());
    let mut changed = f.envelope.clone();
    changed["prepared"]["artifacts"][0]["metadata"]["width"] = json!(1);
    changed["artifacts"] = changed["prepared"]["artifacts"].clone();
    assert!(prepare_map(&changed).is_err());
    fs::write(f.root.join("map.png"), b"replaced after preparation").unwrap();
    assert!(prepare_map(&f.envelope).is_err());
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), history);
}

#[test]
fn raster_fits_a_different_canvas_without_cropping_or_stretching() {
    let mut f = fixture();
    // Intrinsic 320x180 PNG fits inside a taller 320x240 sequence, centered.
    f.envelope["scene"]["height"] = json!(240);
    f.envelope["scene"]["layers"][1]["position"] = json!([160, 120]);
    resign(&mut f.envelope);
    let prepared = prepare_map(&f.envelope).unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":320,"height":240,"fps":30,"video":2})).unwrap();
    let request = proposal(&mut s, prepared.scene, None);
    let before = s.project.clone();
    let rendered = s.execute("podcast.assistant.render", json!({"time":0,"width":320,"height":240,"request":request})).unwrap();
    let bytes = assembly_project::gtemplate::base64_decode(rendered["frames"][1]["data"].as_str().unwrap()).unwrap();
    let image = image::load_from_memory(&bytes).unwrap().to_rgba8();
    assert_eq!(image.dimensions(), (320, 240));
    // All four inset image corners remain visible; letterbox bands sit outside.
    for (x, y) in [(2, 32), (317, 32), (2, 207), (317, 207)] {
        let color = image.get_pixel(x, y).0;
        assert!(color[2] > color[0] + 20, "missing basemap corner {x},{y}: {color:?}");
    }
    let title_pixels = (20..85)
        .flat_map(|y| (20..220).map(move |x| (x, y)))
        .filter(|(x, y)| {
            let p = image.get_pixel(*x, *y).0;
            p[0] > 180 && p[1] > 180 && p[2] > 180
        })
        .count();
    assert!(title_pixels > 10, "native map title should remain visible");
    assert_eq!(s.project, before);
    // The same raster may also downscale; aspect distortion must be rejected.
    f.envelope["scene"]["width"] = json!(160);
    f.envelope["scene"]["height"] = json!(120);
    f.envelope["scene"]["layers"][1]["dimensions"] = json!([160, 90]);
    f.envelope["scene"]["layers"][1]["position"] = json!([80, 60]);
    resign(&mut f.envelope);
    assert!(prepare_map(&f.envelope).is_ok());
    f.envelope["scene"]["layers"][1]["dimensions"] = json!([160, 100]);
    resign(&mut f.envelope);
    assert!(prepare_map(&f.envelope).is_err());
}

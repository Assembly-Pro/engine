use std::path::PathBuf;

use assembly_engine::Session;
use assembly_media::{FrameRequest, MediaKind};
use assembly_project::{ItemId, MediaRef};
use serde_json::json;

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn media_named_folder_imports_unicode_image_sequence_and_reopens() {
    let scratch = Scratch(std::env::temp_dir().join(format!(
        "assembly-quality-media-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    )));
    let folder = scratch.0.join("Session.wav");
    std::fs::create_dir_all(&folder).unwrap();
    let first = folder.join("Café東京0001.png");
    let second = folder.join("Café東京0002.png");
    image::RgbaImage::from_pixel(4, 3, image::Rgba([180u8, 20, 30, 255])).save(&first).unwrap();
    image::RgbaImage::from_pixel(4, 3, image::Rgba([25u8, 140, 60, 255])).save(&second).unwrap();

    let mut session = Session::default();
    let parent = session.execute("mediaBrowser.list", json!({"path": scratch.0})).unwrap();
    assert!(parent["entries"].as_array().unwrap().iter().any(|entry| entry["name"] == "Session.wav" && entry["isDir"] == true));
    let listing = session.execute("mediaBrowser.list", json!({"path": folder})).unwrap();
    assert_eq!(listing["entries"].as_array().unwrap().len(), 2);

    let imported = session.execute("mediaBrowser.import", json!({"path": folder, "imageSequence": true})).unwrap();
    let id = ItemId(imported["items"][0].as_u64().unwrap());
    assert_eq!(imported["imageSequences"][0]["frames"], 2);
    let media = session.project.item(id).unwrap().as_media().unwrap();
    assert_eq!(media.info.kind, MediaKind::ImageSequence);
    assert!(matches!(&media.media, MediaRef::File { path } if path == first.to_str().unwrap()));
    let source = session.source(id).unwrap();
    let rate = source.info().frame_rate();
    assert_eq!(&source.video_frame(FrameRequest::full(rate.tick_of(0))).unwrap().to_rgba8()[..4], &[180, 20, 30, 255]);
    assert_eq!(&source.video_frame(FrameRequest::full(rate.tick_of(1))).unwrap().to_rgba8()[..4], &[25, 140, 60, 255]);

    let project = scratch.0.join("sequence.assembly");
    session.execute("file.saveAs", json!({"path": project})).unwrap();
    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path": project})).unwrap();
    let media = reopened.project.item(id).unwrap().as_media().unwrap();
    assert_eq!(media.info.kind, MediaKind::ImageSequence);
    assert!(matches!(&media.media, MediaRef::File { path } if path == first.to_str().unwrap()));
    let source = reopened.source(id).unwrap();
    let rate = source.info().frame_rate();
    assert_eq!(&source.video_frame(FrameRequest::full(rate.tick_of(1))).unwrap().to_rgba8()[..4], &[25, 140, 60, 255]);
}

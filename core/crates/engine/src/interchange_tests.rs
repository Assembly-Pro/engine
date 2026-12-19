//! Interchange import end to end: linked media open streamed (never read whole) and an imported
//! timeline saves and reopens.

use std::sync::Arc;

use assembly_media::DemoScene;
use assembly_project::{ItemKind, ParamValue};
use serde_json::json;

use crate::media_test_util::{make_movie, tmp_dir};
use crate::{FsServices, Services, Session};

/// The native filesystem, except whole-file reads of the media fail (they must be streamed).
struct NoWholeMedia;
impl Services for NoWholeMedia {
    fn reader(&self, path: &str) -> Option<std::io::Result<assembly_media::SharedReader>> {
        FsServices.reader(path)
    }
    fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
        if path.ends_with(".mov") {
            return Err(std::io::Error::other("whole-file read of media"));
        }
        FsServices.read_file(path)
    }
    fn write_file(&self, path: &str, data: &[u8]) -> std::io::Result<()> {
        FsServices.write_file(path, data)
    }
    fn file_size(&self, path: &str) -> std::io::Result<u64> {
        FsServices.file_size(path)
    }
}

/// An OTIO timeline (1920x1080 guessed by the document) cutting a 160x90 movie onto V1/A1.
fn otio(movie: &str) -> String {
    let rt = |v: f64| json!({"OTIO_SCHEMA": "RationalTime.1", "rate": 24.0, "value": v});
    let tr = |s: f64, d: f64| json!({"OTIO_SCHEMA": "TimeRange.1", "start_time": rt(s), "duration": rt(d)});
    let clip = || {
        json!({"OTIO_SCHEMA": "Clip.1", "name": "a", "source_range": tr(2.0, 6.0),
               "media_reference": {"OTIO_SCHEMA": "ExternalReference.1", "name": "a.mov", "target_url": format!("file://{movie}"),
                                   "available_range": tr(0.0, 12.0), "metadata": {}}})
    };
    let track = |kind: &str| json!({"OTIO_SCHEMA": "Track.1", "name": "", "kind": kind, "children": [clip()], "metadata": {}});
    json!({"OTIO_SCHEMA": "Timeline.1", "name": "cut", "global_start_time": rt(0.0), "metadata": {},
           "tracks": {"OTIO_SCHEMA": "Stack.1", "name": "", "children": [track("Video"), track("Audio")], "metadata": {}}})
    .to_string()
}

#[test]
fn otio_import_streams_media_and_saves_and_reopens() {
    let root = tmp_dir("interchange-import");
    let movie = root.join("a.mov");
    make_movie(&movie, DemoScene::Aurora, 160, 90, 12);
    let doc = root.join("cut.otio");
    std::fs::write(&doc, otio(&movie.to_string_lossy())).unwrap();

    let mut s = Session::new(Arc::new(NoWholeMedia));
    let r = s.execute("file.import", json!({"paths": [doc.to_string_lossy()]})).unwrap();
    let r = &r["documents"][0];
    assert_eq!(r["linkedMedia"], 1, "{r}");
    assert_eq!(r["offlineMedia"], json!([]), "{r}");

    // Auto points resolved like a native edit: position = frame centre, anchor = source centre.
    let seq = s.state.active_sequence.unwrap();
    let q = s.project.sequence(seq).unwrap();
    let motion = q.video_tracks[0].items[0].effects.iter().find(|e| e.effect == "motion").unwrap();
    let pt = |k: &str| match motion.params[k].value {
        ParamValue::Vec2(v) => (v.x, v.y),
        ref o => panic!("{k}: {o:?}"),
    };
    assert_eq!(pt("position"), (q.settings.width as f64 / 2.0, q.settings.height as f64 / 2.0));
    assert_eq!(pt("anchor"), (80.0, 45.0));

    let path = root.join("p.assembly").to_string_lossy().into_owned();
    s.execute("file.save", json!({"path": path})).unwrap();
    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path": path})).unwrap();
    let q = reopened.project.sequence(seq).unwrap();
    assert_eq!(q.video_tracks[0].items.len(), 1);
    assert!(reopened.project.items.values().any(|i| matches!(&i.kind, ItemKind::Media(m) if !m.offline)));
}

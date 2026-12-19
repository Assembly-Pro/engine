//! Missing media during a headless render: a project whose files were deleted opens, renders
//! the offline slate quickly (no hang, no panic) and says which files are missing and how to fix it.

use assembly_engine::{Session, relink};
use serde_json::json;
use std::time::{Duration, Instant};

/// A 1 s mono 16-bit 48 kHz silent WAV.
fn wav() -> Vec<u8> {
    let data = vec![0u8; 96_000];
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&48_000u32.to_le_bytes());
    b.extend_from_slice(&96_000u32.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(data.len() as u32).to_le_bytes());
    b.extend_from_slice(&data);
    b
}

#[test]
fn missing_media_renders_the_slate_with_a_clear_warning() {
    let dir = std::env::temp_dir().join(format!("assembly-offline-render-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("still.png");
    let rgba: Vec<u8> = (0..64 * 36).flat_map(|_| [200u8, 30, 30, 255]).collect();
    std::fs::write(&png, assembly_engine::export::encode_still(assembly_engine::export::Format::PngSequence, rgba, 64, 36).unwrap()).unwrap();
    let tone = dir.join("tone.wav");
    std::fs::write(&tone, wav()).unwrap();
    let project = dir.join("offline.assembly");

    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width": 320, "height": 180, "fps": 30})).unwrap();
    let imported = s.execute("file.import", json!({"paths": [png.to_string_lossy(), tone.to_string_lossy()]})).unwrap();
    let items: Vec<u64> = s.project.items.values().filter(|i| i.as_media().is_some()).map(|i| i.id.0).collect();
    assert_eq!(items.len(), 2, "{imported}");
    for (k, item) in items.iter().enumerate() {
        s.execute("timeline.place", json!({"item": item, "seconds": k as f64, "insert": false})).unwrap();
    }
    let seq = s.state.active_sequence.unwrap();
    assert_eq!(relink::offline_warning(&s, seq), None, "all media online");
    s.execute("file.saveAs", json!({"path": project.to_string_lossy()})).unwrap();

    // the files go away; a new session opens the project
    std::fs::remove_file(&png).unwrap();
    std::fs::remove_file(&tone).unwrap();
    let mut s = Session::default();
    s.execute("file.open", json!({"path": project.to_string_lossy()})).unwrap();
    let seq = s.state.active_sequence.expect("the saved sequence opens");

    let t0 = Instant::now();
    let img = s.render_program(1.0).expect("a frame");
    assert!(t0.elapsed() < Duration::from_secs(20), "render took {:?}", t0.elapsed());
    assert_eq!((img.w, img.h), (320, 180));

    let w = relink::offline_warning(&s, seq).expect("a warning");
    assert!(w.contains("still.png (missing") && w.contains("tone.wav (missing") && w.contains("media.relink"), "{w}");

    // the stills read (used by agents to look) carries the same warning
    let stills = s.execute("file.exportStills", json!({"times": [0.5], "inline": true})).unwrap();
    assert!(stills["warning"].as_str().is_some_and(|x| x.contains("offline slate")), "{stills}");
    assert!(stills["image"]["data"].as_str().is_some_and(|d| !d.is_empty()));

    let _ = std::fs::remove_dir_all(&dir);
}

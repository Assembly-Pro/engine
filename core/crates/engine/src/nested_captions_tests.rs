//! Captions inside a nested sequence (bench episode, 2026-12-03): a short built as its own sequence with its captions, then
//! nested on a "Final" sequence (push-out, end card), lost its captions in the parent. They now draw in the parent,
//! unless the parent shows captions of its own over the nest; an export that leaves them out says so.
use serde_json::json;

use crate::Session;
use assembly_project::ItemId;
use assembly_time::Tick;

fn render(s: &Session, seq: u64, seconds: f64, captions: bool) -> Vec<u8> {
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let opts = assembly_render::RenderOptions { scale: 1.0, captions, ..Default::default() };
    assembly_render::render_sequence(&s.project, ItemId(seq), Tick::from_seconds_f64(seconds), opts, &provider).over_black_rgba8()
}

/// Short (a matte + a caption 0.5-2.5 s) nested on Final at 0. Returns (short, final, the nest clip).
fn short_on_final() -> (Session, u64, u64, u64) {
    let mut s = Session::default();
    let short = s.execute("file.newSequence", json!({"name": "Short", "width": 320, "height": 180, "fps": 30})).unwrap()["sequence"].as_u64().unwrap();
    let matte = s.execute("file.newColorMatte", json!({"color": "#204060", "seconds": 4})).unwrap()["item"].as_u64().unwrap();
    s.execute("timeline.place", json!({"item": matte, "track": "V1", "seconds": 0})).unwrap();
    s.execute("captions.add", json!({"text": "I'm, I'm there.", "seconds": 0.5, "durationSeconds": 2.0})).unwrap();
    let fin = s.execute("file.newSequence", json!({"name": "Final", "width": 320, "height": 180, "fps": 30})).unwrap()["sequence"].as_u64().unwrap();
    let r = s.execute("timeline.place", json!({"item": short, "track": "V1", "seconds": 0})).unwrap();
    let nest = r["clips"][0].as_u64().unwrap();
    (s, short, fin, nest)
}

#[test]
fn captions_inside_a_nest_draw_in_the_parent() {
    let (s, short, fin, _) = short_on_final();
    // inside the short itself the caption draws (unchanged)
    assert_ne!(render(&s, short, 1.0, true), render(&s, short, 1.0, false));
    // in the parent: drawn with captions on (it was identical to the picture alone before), not with captions off
    let with = render(&s, fin, 1.0, true);
    assert_ne!(with, render(&s, fin, 1.0, false), "the nested caption shows in the parent");
    assert_eq!(with, render(&s, short, 1.0, true), "the same as in the short itself");
    // outside the caption's time: the picture only
    assert_eq!(render(&s, fin, 3.0, true), render(&s, fin, 3.0, false));
}

#[test]
fn a_parent_with_its_own_captions_over_the_nest_shows_only_those() {
    let (mut s, _, fin, _) = short_on_final();
    // the parent carries a copy (shorts review timelines, assembled cuts): one caption late in the nest's span
    s.execute("captions.add", json!({"text": "copy", "seconds": 3.0, "durationSeconds": 0.5})).unwrap();
    assert_eq!(render(&s, fin, 1.0, true), render(&s, fin, 1.0, false), "the nest's own caption is not drawn twice");
    assert_ne!(render(&s, fin, 3.2, true), render(&s, fin, 3.2, false), "the parent's caption draws");
}

#[test]
fn an_export_that_leaves_nested_captions_out_names_them() {
    let (s, _, fin, _) = short_on_final();
    let mut settings = assembly_export::ExportSettings { burn_captions: true, ..Default::default() };
    assert_eq!(crate::export_tools::captions_left_out(&s.project, ItemId(fin), &settings), None, "burned in: shown");
    settings.burn_captions = false;
    settings.caption_sidecar = Some("srt".into());
    let w = crate::export_tools::captions_left_out(&s.project, ItemId(fin), &settings).expect("named");
    assert!(w.contains("\"Short\"") && w.contains("caption files"), "{w}");
}

#[test]
fn an_export_of_a_parent_burns_its_nests_captions_by_default() {
    // bench episode V3: "Final" nests a captioned "Short" and has no captions of its own; the export left them out
    let (s, _, fin, _) = short_on_final();
    let (_, settings) = crate::export_tools::settings_from_params(&s, &json!({"sequence": fin}), "file.exportMedia").unwrap();
    assert!(settings.burn_captions, "the nest's captions are burned in");
    assert_eq!(crate::export_tools::captions_left_out(&s.project, ItemId(fin), &settings), None);
    // the caller's own choice still wins
    let (_, off) = crate::export_tools::settings_from_params(&s, &json!({"sequence": fin, "burnCaptions": false}), "file.exportMedia").unwrap();
    assert!(!off.burn_captions);
}

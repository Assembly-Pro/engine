//! In / hold / out and exposed slots on a placed design (editability rules MG3 and MG6).
use assembly_engine::Session;
use assembly_engine::workflow::graphic_steps::{self, SlotValue};
use assembly_engine::workflow::show_library::{Design, Slot, SlotKind, Status};
use assembly_time::Tick;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn lower_third() -> Design {
    Design {
        name: "Lower third".into(),
        status: Status::Approved,
        version: 1,
        slots: vec![
            Slot { name: "name".into(), kind: SlotKind::Text, layer: "name".into(), ..Default::default() },
            Slot { name: "accent".into(), kind: SlotKind::Color, layer: "plate".into(), default: Some("#E8424F".into()), ..Default::default() },
        ],
        scene: json!({"version":1,"width":640,"height":360,"fps":30,"duration":4,"source":{},"layers":[
            {"key":"plate","name":"Plate","kind":"rect","rect":[300,60],"position":[200,300],"fill":[0.9,0.25,0.3,1]},
            {"key":"name","name":"Name","kind":"text","text":"Name","font":"Inter","style":"Bold","size":30,"position":[80,305],"fill":[1,1,1,1],
             "keys":[{"path":"transform/opacity","time":0,"value":0},{"path":"transform/opacity","time":0.5,"value":100},
                     {"path":"transform/opacity","time":3.5,"value":100},{"path":"transform/opacity","time":4,"value":0}]}]}),
        motion: vec![],
        out_at: Some(3.5),
        provenance: json!({}),
    }
}
fn secs(t: f64) -> Tick {
    Tick::from_seconds_f64(t)
}
fn frame(s: &Session, t: f64) -> Vec<u8> {
    let provider = s.media.full_res_provider(s.project.clone(), s.services.clone());
    let opts = assembly_render::RenderOptions { scale: 0.5, ..Default::default() };
    assembly_render::render_sequence(&s.project, s.state.active_sequence.unwrap(), secs(t), opts, &provider).to_rgba8()
}
fn clip(s: &Session) -> assembly_project::TrackItem {
    s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| t.items.iter()).next().unwrap().clone()
}

/// Every marker in the stored composition project, as (name, protected).
fn collect_markers(v: &Value, out: &mut Vec<(String, bool)>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                if k == "markers" {
                    out.extend(x.as_array().into_iter().flatten().map(|m| (m["comment"].as_str().unwrap_or("").to_owned(), m["protected"] == true)));
                } else {
                    collect_markers(x, out);
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| collect_markers(x, out)),
        _ => {}
    }
}

#[test]
fn a_placed_design_protects_its_in_and_out_and_exposes_its_slots() {
    let values = BTreeMap::from([("name".to_string(), SlotValue::One("Eric".into()))]);
    let scene = graphic_steps::fill(&lower_third(), &values, Some(4.5), 0.0).unwrap();
    assert_eq!(scene["hold"], json!([0.5, 4.0]), "the hold runs from the last entrance key to the moved out_at");
    assert_eq!(scene["slots"], json!([{"name":"name","layer":"name","type":"text"},{"name":"accent","layer":"plate","type":"color"}]));

    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30,"video":2})).unwrap();
    s.execute("podcast.graphic.importScene", json!({"scene":scene,"time":0})).unwrap();
    let c = clip(&s);
    let meta = c.graphic.as_deref().expect("protected intro and outro on the clip");
    assert_eq!((meta.intro, meta.outro, meta.design_duration), (secs(0.5), secs(0.5), c.duration));

    let graphic: Value = serde_json::from_str(&s.project.podcast_graphics[&c.item].project).unwrap();
    let text = graphic.to_string();
    let mut markers = vec![];
    collect_markers(&graphic, &mut markers);
    assert_eq!(markers, [("In".into(), true), ("Hold".into(), false), ("Out".into(), true)], "{text:.400}");
    for name in ["\"name\":\"name\"", "\"name\":\"accent\""] {
        assert!(text.contains("\"essential\"") && text.contains(name), "slot {name} exposed");
    }

    // Changing the clip's length stretches only the hold: the entrance and the exit play as designed.
    let entrance = frame(&s, 0.25);
    let exit = frame(&s, 4.25);
    let held = frame(&s, 2.0);
    let empty = frame(&s, 9.0);
    assert!(entrance != empty && exit != empty && held != empty && exit != held && entrance != held);
    s.execute("timeline.trim", json!({"clip":c.id.0,"edge":"out","mode":"regular","delta":secs(3.0).0})).unwrap();
    assert_eq!(clip(&s).duration, c.duration + secs(3.0));
    assert_eq!(frame(&s, 0.25), entrance);
    assert_eq!(frame(&s, 7.25), exit, "the exit moves to the new end");
    assert_eq!(frame(&s, 5.0), held, "the hold holds");
    s.execute("timeline.trim", json!({"clip":c.id.0,"edge":"out","mode":"regular","delta":-secs(5.5).0})).unwrap();
    assert_eq!(frame(&s, 0.25), entrance);
    assert_eq!(frame(&s, 1.75), exit, "a shorter clip still plays its exit");
}

#[test]
fn a_scene_without_a_hold_keeps_a_plain_clip_and_a_bad_hold_is_refused() {
    let mut scene = lower_third().scene;
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30,"video":2})).unwrap();
    s.execute("podcast.graphic.importScene", json!({"scene":scene,"time":0})).unwrap();
    assert!(clip(&s).graphic.is_none());
    for hold in [json!([2, 1]), json!([0, 9]), json!([-1, 2])] {
        scene["hold"] = hold;
        assert!(s.execute("podcast.graphic.importScene", json!({"scene":scene,"time":secs(5.0).0})).is_err());
    }
    scene["hold"] = json!([0.5, 3.5]);
    scene["slots"] = json!([{"name":"x","layer":"missing","type":"text"}]);
    assert!(s.execute("podcast.graphic.importScene", json!({"scene":scene,"time":secs(5.0).0})).is_err());
}

use serde_json::{Value, json};

use super::{FINALE_SHOTS, Scene};
use crate::Session;

fn run(s: &mut Session, id: &str, p: Value) -> Value {
    s.execute(id, p.clone()).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
}

/// A tiny stand-in for the finale: an Assembled clip with Light 1..Light 9 at opacity 20.
fn fixture() -> (Session, assembly_project::ItemId) {
    let mut s = Session::default();
    run(&mut s, "file.newSequence", json!({"name": "Finale", "width": 640, "height": 360, "fps": 30}));
    let r = run(&mut s, "podcast.graphic.new", json!({"duration": 4.0}));
    let (item, clip) = (r["item"].as_u64().unwrap(), r["clip"].as_u64().unwrap());
    let mut c = vec![];
    for n in 1..=9 {
        c.push(json!({"id": "layer.newSolid", "params": {"name": format!("Light {n}"), "color": "#ffd23f"}}));
        c.push(json!({"id": "prop.set", "params": {"layer": format!("Light {n}"), "path": "transform/opacity", "value": 20.0}}));
    }
    run(&mut s, "podcast.graphic.command", json!({"item": item, "commands": c}));
    run(&mut s, "clip.rename", json!({"clip": clip, "name": FINALE_SHOTS[0]}));
    (s, assembly_project::ItemId(item))
}

fn opacity(s: &Session, item: assembly_project::ItemId, layer: &str) -> f64 {
    let scene = Scene::item(s, item).unwrap();
    let ctx = scene.ctx(1.0).unwrap();
    let l = scene.layer(layer).unwrap();
    ctx.f(l, l.transform().unwrap(), "opacity", -1.0)
}

#[test]
fn light_is_one_journaled_undo_step() {
    let (mut s, item) = fixture();
    let undo = s.history.undo.len();
    let journal = s.journal.len();
    let r = run(&mut s, "demo.light", json!({"lesson": 3, "on": true}));
    assert_eq!(r["message"], "Lit square 3 in the finale.");
    assert_eq!((r["clips"].as_u64(), r["changed"].as_u64()), (Some(1), Some(1)));
    assert_eq!(opacity(&s, item, "Light 3"), 100.0);
    assert_eq!(opacity(&s, item, "Light 4"), 20.0, "only square 3");
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
    assert_eq!(s.history.undo.last().unwrap().0, "Light Square 3");
    assert_eq!(s.journal.len(), journal + 1, "journaled");
    // Lighting a lit square changes nothing.
    run(&mut s, "demo.light", json!({"lesson": 3, "on": true}));
    assert_eq!(s.history.undo.len(), undo + 1);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(opacity(&s, item, "Light 3"), 20.0, "undo dims it again");
    run(&mut s, "edit.redo", json!({}));
    run(&mut s, "demo.light", json!({"lesson": 3, "on": false}));
    assert_eq!(opacity(&s, item, "Light 3"), 20.0);
}

#[test]
fn light_refuses_bad_params_and_needs_a_finale() {
    let (mut s, _) = fixture();
    for p in [json!({"lesson": 11, "on": true}), json!({"lesson": 0, "on": true}), json!({"lesson": 1}), json!({"lesson": "x", "on": 1}), json!({})] {
        assert!(s.execute("demo.light", p.clone()).is_err(), "{p}");
    }
    let mut empty = Session::default();
    run(&mut empty, "file.newSequence", json!({"name": "Empty"}));
    let undo = empty.history.undo.len();
    let r = run(&mut empty, "demo.light", json!({"lesson": 1, "on": true}));
    assert_eq!(r["clips"], 0);
    assert_eq!(empty.history.undo.len(), undo, "nothing to light, no undo step");
}

#[test]
fn hostile_lesson_params_are_errors_not_crashes() {
    let (mut s, _) = fixture();
    for p in [json!({"lesson": -1}), json!({"lesson": 1e30}), json!({"lesson": [1]}), json!({"lesson": "seven"})] {
        assert!(s.execute("demo.check", p.clone()).is_err(), "{p}");
        assert!(s.execute("demo.hint", p.clone()).is_err(), "{p}");
    }
    // Not the demo: the check says what is missing instead of failing.
    let v = run(&mut s, "demo.check", json!({"lesson": 1}));
    assert_eq!(v["solved"], false);
    assert!(v["found"].as_str().unwrap().contains("1 Bounce"), "{v}");
}

#[test]
fn every_lesson_file_parses() {
    let lessons = super::lessons().unwrap();
    assert_eq!(lessons.len(), 10);
    for l in &lessons {
        assert!(l.hints.is_empty() || l.hints.len() == 3, "lesson {} needs three hints", l.n);
        for text in std::iter::once(&l.task).chain(&l.hints).chain(std::iter::once(&l.title)) {
            for banned in ["Premiere", "After Effects", "-style"] {
                assert!(!text.contains(banned), "lesson {}: {banned} in {text}", l.n);
            }
            assert!(!text.split(|c: char| !c.is_alphanumeric()).any(|w| w == "AE"), "lesson {}: AE in {text}", l.n);
        }
    }
}

/// `demo.light` turns off every `Hint ...` layer of lesson N's scene, in nested compositions too
/// (scenes 6, 8 and 9 precompose), and lesson 10's hint clip; `on: false` brings them back.
#[test]
fn light_hides_every_hint_layer_including_nested_and_the_gap_hint_clip() {
    let mut s = Session::default();
    run(&mut s, "file.openDemoProject", json!({}));
    let lessons = super::lessons().unwrap();
    // (hint layers, of them on) across every composition of lesson n's scene.
    let hints = |s: &Session, n: usize| {
        let marker = lessons[n - 1].marker();
        let item = s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).find(|c| c.name == marker).unwrap().item;
        let work = crate::podcast_graphics::load(s.project.podcast_graphics.get(&item).unwrap()).unwrap();
        let v: Vec<bool> =
            work.project.comps().flat_map(|(_, c)| c.layers.iter().filter(|l| l.name.starts_with(super::HINT_PREFIX)).map(|l| l.switches.video)).collect();
        (v.len(), v.iter().filter(|on| **on).count())
    };
    for n in 1..=9 {
        let (count, on) = hints(&s, n);
        assert!(count >= 3 && on == count, "lesson {n}: {on} of {count} hints on before");
        run(&mut s, "demo.light", json!({"lesson": n, "on": true}));
        assert_eq!(hints(&s, n), (count, 0), "lesson {n}: all hints off once solved");
        run(&mut s, "demo.light", json!({"lesson": n, "on": false}));
        assert_eq!(hints(&s, n), (count, count), "lesson {n}: back on");
    }
    let gap = |s: &Session| s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).find(|c| c.name == "Hint gap").unwrap().enabled;
    assert!(gap(&s));
    let undo = s.history.undo.len();
    run(&mut s, "demo.light", json!({"lesson": 10, "on": true}));
    assert!(!gap(&s), "lesson 10's gap hint is off once solved");
    assert_eq!(s.history.undo.len(), undo + 1);
    run(&mut s, "demo.light", json!({"lesson": 10, "on": true}));
    assert_eq!(s.history.undo.len(), undo + 1, "no change, no undo step");
    run(&mut s, "demo.light", json!({"lesson": 10, "on": false}));
    assert!(gap(&s));
}

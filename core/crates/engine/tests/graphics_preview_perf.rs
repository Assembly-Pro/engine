//! Embedded motion-graphic preview speed (PRV): a heavy synthetic 50-layer graphic (blurred and
//! glowing shapes, text, transform animation, expressions) rendered through the same media
//! source the timeline uses. Prints ms/frame; asserts every frame matches a fresh, uncached CPU
//! render of the same composition, within the GPU compositor's parity tolerance ([`same`]):
//! graphics composite on the GPU when the machine has one.
//! `GRAPHIC_BENCH_FRAMES=60 cargo test -p assembly-engine --test graphics_preview_perf -- --nocapture`
use assembly_engine::Session;
use assembly_media::FrameRequest;
use assembly_motion_engine as ec;
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::json;
use std::time::Instant;

const W: u32 = 1280;
const H: u32 = 720;

fn heavy() -> (Session, ItemId, ec::Session) {
    let mut c = ec::Session::new();
    c.execute("comp.new", json!({"width":W,"height":H,"duration":4,"frameRate":30})).unwrap();
    let comp = c.state.active_comp.unwrap();
    for i in 0..50u32 {
        let (x, y) = (60.0 + (i % 10) as f64 * 120.0, 80.0 + (i / 10) as f64 * 130.0);
        let layer = match i % 5 {
            0 | 3 => c.execute("layer.newShape", json!({"kind":"rect","size":[90,70],"fill":"#E04020","position":[x,y]})),
            1 => c.execute("layer.newShape", json!({"kind":"ellipse","size":[80,80],"fill":"#20A0E0","position":[x,y]})),
            _ => c.execute("layer.newText", json!({"text":format!("Layer {i}"),"size":28,"fill":"#FFFFFF","position":[x,y]})),
        }
        .unwrap()["layer"]
            .as_u64()
            .unwrap();
        let effect = match i % 5 {
            0 => Some("ec.blur.gaussian"),
            1 => Some("ec.stylize.glow"),
            _ => None,
        };
        if let Some(effect) = effect {
            c.execute("effect.apply", json!({"layers":[layer],"effect":effect})).unwrap();
        }
        let project = std::sync::Arc::make_mut(&mut c.project);
        let l = project.comp_mut(comp).unwrap().layer_mut(ec::project::LayerId(layer)).unwrap();
        if let Some(fx) = l.props.sub_mut("effects") {
            for node in &mut fx.children {
                if let ec::project::Node::Group(g) = node
                    && let Some(p) = g.get_mut("blurriness")
                {
                    p.value = ec::keyframe::Value::Scalar(12.0);
                }
            }
        }
        let expr = match i % 5 {
            3 => Some(("transform/rotation", "time * 90")),
            4 => Some(("transform/position", "value + [Math.sin(time * 3) * 20, 0, 0]")),
            2 => Some(("transform/opacity", "50 + 50 * Math.cos(time)")),
            _ => None,
        };
        if let Some((path, text)) = expr {
            l.props.prop_mut(path).unwrap().expr = Some(ec::project::Expression { text: text.into(), enabled: true });
        }
    }
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":W,"height":H,"fps":30})).unwrap();
    let r = assembly_engine::podcast_composition::import_composition(&mut s, &json!({"project":&*c.project,"comp":comp.0})).unwrap();
    (s, ItemId(r["item"].as_u64().unwrap()), c)
}

/// The pre-cache preview path: a fresh, uncached CPU renderer for every frame.
fn uncached(project: &ec::project::Project, comp: ec::project::ItemId, t: Tick) -> Vec<u8> {
    let mut r = ec::render::Renderer::new(project, &ec::render::NoFootage, ec::render::RenderOpts::default());
    r.expr = Some(&assembly_motion_expr::Expressions);
    r.comp_frame(comp, ec::time::Tick(t.0)).to_rgba8()
}

fn saved(s: &Session, item: ItemId) -> ec::project::Project {
    ec::project::Project::from_json(&s.project.podcast_graphics[&item].project).unwrap()
}

/// `a` and `b` (straight RGBA8) are the same picture: per premultiplied channel at most 5 steps
/// apart and at most 0.3 % of values more than 2 steps apart (appa-motion's GPU parity tolerance,
/// The motion engine `crates/gpu/src/tests.rs`, plus a step for straight 8-bit colour). Stale pixels
/// (a missed invalidation) fail it by far.
fn same(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let (mut over, mut max) = (0usize, 0f32);
    for (p, q) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
        let (pa, qa) = (f32::from(p[3]) / 255.0, f32::from(q[3]) / 255.0);
        for k in 0..4 {
            let d = if k == 3 { (f32::from(p[3]) - f32::from(q[3])).abs() } else { (f32::from(p[k]) * pa - f32::from(q[k]) * qa).abs() };
            max = max.max(d);
            over += usize::from(d > 2.0 + 1e-3);
        }
    }
    over as f64 <= a.len() as f64 * 0.003 && max <= 5.0 + 1e-3
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

/// Old and new paths are timed interleaved, frame by frame, so machine load hits both alike.
#[test]
fn heavy_graphic_preview_ms_per_frame_and_exact_pixels() {
    let frames: i64 = std::env::var("GRAPHIC_BENCH_FRAMES").ok().and_then(|v| v.parse().ok()).unwrap_or(12);
    let (mut s, item, c) = heavy();
    let comp = c.state.active_comp.unwrap();
    let at = |f: i64| Tick::from_seconds_f64(f as f64 / 30.0);
    // Playback (first visit of each frame), then replay (revisited frames).
    let (mut old, mut new) = ([0.0; 2], [0.0; 2]);
    for pass in 0..2 {
        for f in 0..frames {
            let start = Instant::now();
            let reference = uncached(&c.project, comp, at(f));
            old[pass] += ms(start);
            let start = Instant::now();
            let bytes = s.source(item).unwrap().video_frame(FrameRequest::full(at(f))).unwrap().to_rgba8();
            new[pass] += ms(start);
            assert!(same(&reference, &bytes), "frame {f} differs from an uncached CPU render");
        }
    }
    // Canvas drag: each pointer move commits a position edit and re-renders the held frame.
    let layer = c.project.comp(comp).unwrap().layers[0].id.0;
    let edit = |s: &mut Session, id: &str, params: serde_json::Value| {
        s.execute("podcast.graphic.command", json!({"item":item.0,"commands":[{"id":id,"params":params}]})).unwrap();
    };
    let check = |s: &Session, what: &str| -> (f64, f64) {
        let start = Instant::now();
        let reference = uncached(&saved(s, item), comp, at(5));
        let old = ms(start);
        let start = Instant::now();
        let bytes = s.source(item).unwrap().video_frame(FrameRequest::full(at(5))).unwrap().to_rgba8();
        let new = ms(start);
        assert!(same(&reference, &bytes), "{what}: cached preview differs from an uncached CPU render");
        (old, new)
    };
    let moves = 10;
    let (mut drag_old, mut drag_new) = (0.0, 0.0);
    for i in 0..moves {
        edit(&mut s, "prop.set", json!({"layer":layer,"path":"transform/position","value":[100.0 + i as f64 * 7.0, 300.0, 0.0]}));
        let (o, n) = check(&s, "drag");
        drag_old += o;
        drag_new += n;
    }
    // Invalidation: content edits, expression edits and undo all miss the stale pixels.
    // Layers are listed top first: index k is the shape or text added as i = 49 - k.
    let blurred = c.project.comp(comp).unwrap().layers[4].id.0;
    edit(&mut s, "prop.setExpression", json!({"layer":blurred,"path":"transform/opacity","expression":"time * 40"}));
    check(&s, "expression set");
    edit(&mut s, "layer.setText", json!({"layer":c.project.comp(comp).unwrap().layers[2].id.0,"text":"Changed"}));
    check(&s, "text edit");
    s.execute("edit.undo", json!({})).unwrap();
    check(&s, "undo");
    s.execute("edit.undo", json!({})).unwrap();
    check(&s, "second undo");
    let n = frames as f64;
    println!(
        "graphic preview 50 layers {W}x{H}, {frames} frames (ms/frame, old -> new): playback {:.1} -> {:.1}, replay {:.1} -> {:.1}, drag {:.1} -> {:.1} ms/move",
        old[0] / n,
        new[0] / n,
        old[1] / n,
        new[1] / n,
        drag_old / moves as f64,
        drag_new / moves as f64
    );
}

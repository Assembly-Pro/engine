//! Text and shape layers rasterised on the GPU (`vector`) against the CPU's direct path.

use assembly_motion_keyframe::{TextDoc, Value};
use assembly_motion_project::build::{self, Ids};
use assembly_motion_project::{BitDepth, LayerSource};
use assembly_motion_render::RenderOpts;
use assembly_motion_time::Tick;

use crate::tests::{Diff, Scene, check, compare_at, gpu, opts, set, v3};

/// [`check`], printing the largest difference.
fn check_v(label: &str, d: Option<Diff>) {
    if let Some(d) = &d {
        eprintln!("{label}: max {:.6}, {} of {} values over", d.max, d.over, d.total);
    }
    check(label, d, 0.0);
}

/// The GPU drew the frame's vector layers itself: nothing was uploaded.
fn uploads_during(f: impl FnOnce()) -> u64 {
    let Some(g) = gpu() else { return 0 };
    let before = g.ctx.transfer_stats().uploads;
    f();
    g.ctx.transfer_stats().uploads - before
}

/// The timing probe's title sequence (text sliding and fading in, shapes with fill and stroke
/// turning over a background), at several times, at Full and Half, 8 and 32 bpc.
#[test]
fn title_sequence_matches_the_cpu() {
    for depth in [BitDepth::Bpc8, BitDepth::Bpc32] {
        let mut s = crate::tests_perf::mograph_scene();
        s.p.settings.bit_depth = depth;
        for scale in [1.0, 0.5] {
            for t in [0.0, 0.37, 1.2, 4.9] {
                let o = RenderOpts { scale, ..opts() };
                let n = uploads_during(|| check_v(&format!("titles {depth:?} scale {scale} t {t}"), compare_at(&s, o, Tick::from_seconds_f64(t))));
                // Only the background solid is uploaded (at most once).
                assert!(n <= 1, "{depth:?} scale {scale} t {t}: {n} uploads");
            }
        }
    }
}

/// Even-odd fills, overlapping subpaths, a scaled and skewed group, a stroke with round joins,
/// a star, opacity in the paints, a layer partly off the frame; Faux Bold and stroked text.
#[test]
fn vector_paints_match_the_cpu() {
    for depth in [BitDepth::Bpc8, BitDepth::Bpc16, BitDepth::Bpc32] {
        let mut s = Scene::new(depth);
        let bg = s.footage(97, 61);
        s.push(bg);
        let mut l = build::layer(&mut s.p, &s.comp, "Shape", LayerSource::Shape, (97, 61), None);
        let mut next = s.p.next_id;
        let mut ids = Ids(&mut next);
        let mut fill = build::shape_fill(&mut ids, [0.9, 0.4, 0.1, 0.8]);
        fill.prop_mut("rule").unwrap().value = Value::Enum(1);
        fill.prop_mut("opacity").unwrap().value = Value::Scalar(70.0);
        let mut stroke = build::shape_stroke(&mut ids, [0.2, 0.9, 0.6, 1.0], 2.5);
        stroke.prop_mut("join").unwrap().value = Value::Enum(1);
        let items = vec![build::shape_star(&mut ids, true, 5.0, [0.0, 0.0], 22.0, 9.0), build::shape_ellipse(&mut ids, [30.0, 18.0], [6.0, 2.0]), stroke, fill];
        let mut g = build::shape_group(&mut ids, "Group", items);
        let tr = g.sub_mut("transform").unwrap();
        tr.prop_mut("scale").unwrap().value = Value::Vec2([120.0, 85.0]);
        tr.prop_mut("skew").unwrap().value = Value::Scalar(12.0);
        s.p.next_id = next;
        l.props.sub_mut("contents").unwrap().children.push(g.into());
        set(&mut l, "transform/anchor", v3(0.0, 0.0));
        set(&mut l, "transform/position", v3(30.37, 25.81));
        set(&mut l, "transform/rotation", Value::Scalar(17.3));
        set(&mut l, "transform/opacity", Value::Scalar(85.0));
        s.push(l);
        // Partly off the right edge.
        let mut off = build::layer(&mut s.p, &s.comp, "Off", LayerSource::Shape, (97, 61), None);
        let mut next = s.p.next_id;
        let mut ids = Ids(&mut next);
        let items = vec![build::shape_rect(&mut ids, [50.0, 20.0], [0.0, 0.0], 6.0), build::shape_fill(&mut ids, [0.3, 0.3, 1.0, 1.0])];
        let g = build::shape_group(&mut ids, "R", items);
        s.p.next_id = next;
        off.props.sub_mut("contents").unwrap().children.push(g.into());
        set(&mut off, "transform/anchor", v3(0.0, 0.0));
        set(&mut off, "transform/position", v3(90.6, 50.2));
        set(&mut off, "transform/rotation", Value::Scalar(-31.0));
        s.push(off);
        for (i, (bold, stroke)) in [(false, 0.0), (true, 0.0), (false, 1.5)].into_iter().enumerate() {
            let doc = TextDoc {
                text: "Wave 8".into(),
                size: 17.0 + i as f64 * 3.0,
                fill: [1.0, 0.95, 0.4, 1.0],
                stroke: [0.1, 0.1, 0.6, 1.0],
                stroke_width: stroke,
                apply_stroke: stroke > 0.0,
                faux_bold: bold,
                ..Default::default()
            };
            let mut t = build::layer(&mut s.p, &s.comp, "Text", LayerSource::Text, (97, 61), None);
            t.props.sub_mut("text").unwrap().prop_mut("sourceText").unwrap().value = Value::Text(Box::new(doc));
            set(&mut t, "transform/anchor", v3(0.0, 0.0));
            set(&mut t, "transform/position", v3(4.3 + i as f64 * 7.1, 18.6 + i as f64 * 17.2));
            set(&mut t, "transform/rotation", Value::Scalar(-6.0 + i as f64 * 9.0));
            set(&mut t, "transform/scale", Value::Vec3([104.0, 97.0, 100.0]));
            s.push(t);
        }
        for scale in [1.0, 0.5] {
            let o = RenderOpts { scale, ..opts() };
            let n = uploads_during(|| check_v(&format!("vector paints {depth:?} scale {scale}"), compare_at(&s, o, Tick::ZERO)));
            assert!(n <= 1, "{depth:?} scale {scale}: {n} uploads (the footage only)");
        }
    }
}

//! Finishing over 3D Scene layers (Assembly Pro Engine `docs/compose-3d.md`, lane finishing): the host's
//! scene frame enters the comp's working space like untagged sRGB footage, so a 3D layer and a 2D
//! layer of the same colour look the same in every colour mode and comp-level effects (adjustment
//! layers) treat them alike.

use std::sync::Arc;

use assembly_motion_color::{ColorSpace, Conversion, Label};
use assembly_motion_keyframe::Value;
use assembly_motion_project::build::{self, Ids};
use assembly_motion_project::scene3d::Scene3dLayer;
use assembly_motion_project::{BitDepth, Comp, Footage, ItemId, ItemKind, LayerSource, Project, Solid};
use assembly_motion_time::{FrameRate, Tick};

use crate::scene3d::SceneRequest;
use crate::{FootageSource, Image, RenderOpts, Renderer};

const C: [f32; 3] = [0.2, 0.5, 0.9];

/// A 3D host that draws colour `C` (display sRGB) on the left half of the comp.
struct Host;
impl FootageSource for Host {
    fn frame(&self, _: ItemId, _: &Footage, _: Tick) -> Option<Arc<Image>> {
        None
    }
    fn scene3d_frame(&self, req: &SceneRequest) -> Option<Arc<Image>> {
        let mut img = Image::new(req.width, req.height);
        for y in 0..req.height {
            for x in 0..req.width / 2 {
                img.set(x, y, [C[0], C[1], C[2], 1.0]);
            }
        }
        Some(Arc::new(img))
    }
}

/// 3D Scene layer (left half) + a 2D solid of the same colour (right half), optional adjustment
/// layer on top with `fx`.
fn comp(ws: Option<ColorSpace>, linearize: bool, blend_linear: bool, fx: &[(&str, &[(&str, f64)])]) -> (Project, ItemId) {
    let mut p = Project::default();
    p.settings.bit_depth = BitDepth::Bpc32;
    p.settings.working_space = ws;
    p.settings.linearize = linearize;
    p.settings.blend_linear = blend_linear;
    let comp = Comp::new(40, 20, FrameRate::FPS_30, Tick::from_seconds_f64(2.0));
    let cid = p.add_item("Comp", Label::Sandstone, None, ItemKind::Comp(comp.clone().into()));
    let scene = build::layer(&mut p, &comp, "Scene", LayerSource::Scene3d(Box::new(Scene3dLayer::new(serde_json::json!({})))), (40, 20), None);
    // The 2D solid is authored in the working space: C (display sRGB) expressed there.
    let authored = ws.and_then(|w| Conversion::new(ColorSpace::Srgb, false, w, false)).map_or(C, |c| c.apply(C));
    let sid = p.add_item("S", Label::Red, None, ItemKind::Solid(Solid { color: authored, width: 20, height: 20, pixel_aspect: 1.0 }));
    let mut solid = build::layer(&mut p, &comp, "Solid", LayerSource::Solid { item: sid }, (20, 20), None);
    solid.props.prop_mut("transform/position").unwrap().value = Value::Vec3([30.0, 10.0, 0.0]);
    let mut layers = vec![solid, scene];
    if !fx.is_empty() {
        let aid = p.add_item("A", Label::Red, None, ItemKind::Solid(Solid { color: [1.0; 3], width: 40, height: 20, pixel_aspect: 1.0 }));
        let mut adj = build::layer(&mut p, &comp, "Adjust", LayerSource::Solid { item: aid }, (40, 20), None);
        adj.switches.adjustment = true;
        let mut next = p.next_id;
        let fxg = adj.props.sub_mut("effects").unwrap();
        for (id, params) in fx {
            let spec = assembly_motion_effects::lookup(id).unwrap();
            let mut g = assembly_motion_effects::instantiate(spec, &mut Ids(&mut next), spec.name, [40.0, 20.0]);
            for (k, v) in *params {
                g.prop_mut(k).unwrap().value = Value::Scalar(*v);
            }
            fxg.children.push(g.into());
        }
        p.next_id = next;
        layers.insert(0, adj);
    }
    p.comp_mut(cid).unwrap().layers = layers;
    (p, cid)
}

/// (3D layer pixel, 2D layer pixel), mirror images about the comp centre (vignettes, blurs).
fn pair(p: &Project, cid: ItemId) -> ([f32; 4], [f32; 4]) {
    let img = Renderer::new(p, &Host, RenderOpts::default()).comp_frame(cid, Tick::ZERO);
    (img.get(5, 10), img.get(34, 10))
}

fn close(a: [f32; 4], b: [f32; 4], tol: f32) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < tol)
}

/// Colour modes: unmanaged, unmanaged + 1.0-gamma blending, linearised sRGB, Rec. 2020, ACEScg.
const MODES: [(Option<ColorSpace>, bool, bool); 5] = [
    (None, false, false),
    (None, false, true),
    (Some(ColorSpace::Srgb), true, false),
    (Some(ColorSpace::Rec2020), false, false),
    (Some(ColorSpace::AcesCg), false, false),
];

#[test]
fn scene_layer_round_trips_through_every_working_space() {
    for (ws, lin, bl) in MODES {
        let (p, cid) = comp(ws, lin, bl, &[]);
        let (s3, s2) = pair(&p, cid);
        let want = [C[0], C[1], C[2], 1.0];
        assert!(close(s3, want, 2e-3), "{ws:?} lin {lin} blend {bl}: 3D layer shows {s3:?}, authored {want:?}");
        assert!(close(s3, s2, 2e-3), "{ws:?} lin {lin} blend {bl}: 3D {s3:?} vs 2D {s2:?}");
    }
}

#[test]
fn comp_effects_treat_3d_and_2d_layers_alike() {
    let fx: &[(&str, &[(&str, f64)])] = &[
        ("ec.color.lumetri", &[("basicCorrection/tone/exposure", 0.5), ("basicCorrection/tone/contrast", 20.0)]),
        ("ec.color.curves", &[]),
        ("ec.color.lumetri", &[("vignette/vignetteAmount", -2.0)]),
        ("ec.stylize.glow", &[("threshold", 30.0), ("radius", 6.0)]),
        ("ec.blur.gaussian", &[("blurriness", 3.0)]),
    ];
    for (ws, lin, bl) in MODES {
        let (p, cid) = comp(ws, lin, bl, fx);
        let (s3, s2) = pair(&p, cid);
        assert!(close(s3, s2, 2e-3), "{ws:?} lin {lin} blend {bl}: 3D {s3:?} vs 2D {s2:?}");
        assert!(!close(s3, [C[0], C[1], C[2], 1.0], 1e-2), "{ws:?}: the grade did nothing: {s3:?}");
    }
}

//! Code layers in the compositor (`docs/compose-3d.md` code-layer lane notes in Assembly Pro Engine). Like a
//! 3D Scene layer (see [`crate::scene3d`]) the host draws the pixels:
//! [`FootageSource::code_frame`](crate::FootageSource::code_frame), default "nothing", so hosts
//! without a script engine (the stand-alone the motion engine app, tests, WASM) draw an empty layer.

use assembly_motion_effects::Buf;
use assembly_motion_project::code::CodeLayer;
use assembly_motion_project::{ItemId, Layer, LayerId};
use assembly_motion_time::{FrameRate, Tick};

use crate::{EvalCtx, Renderer};

/// One frame of a code layer asked of the host.
#[derive(Clone, Debug)]
pub struct CodeRequest<'a> {
    /// The comp holding the layer and the layer itself (stable keys for host-side caches).
    pub comp: ItemId,
    pub layer: LayerId,
    pub code: &'a CodeLayer,
    /// Layer time (layer time 0 = script frame 0; time remap honoured).
    pub time: Tick,
    /// The comp's size: the script's canvas covers the whole comp.
    pub comp_size: (u32, u32),
    /// The comp's frame rate (script frames) and the layer's length in layer time.
    pub rate: FrameRate,
    pub duration: Tick,
    /// Pixels to render (comp size × render scale).
    pub width: u32,
    pub height: u32,
}

impl<'a> Renderer<'a> {
    /// The pixels of a code layer (layer space = comp space; `None` = nothing to draw).
    pub(crate) fn code_source(&self, ctx: &EvalCtx, layer: &Layer, code: &CodeLayer) -> Option<Buf> {
        let s = self.opts.scale;
        let (cw, ch) = (ctx.comp.width, ctx.comp.height);
        let width = ((cw as f64 * s).ceil() as u32).max(1);
        let height = ((ch as f64 * s).ceil() as u32).max(1);
        // ponytail: the length ignores time stretch (layer time = comp time from start for new layers).
        let duration = (layer.out_point - layer.start_time).max(Tick(1));
        let req = CodeRequest {
            comp: ctx.comp_id,
            layer: layer.id,
            code,
            time: ctx.source_time(layer),
            comp_size: (cw, ch),
            rate: ctx.comp.frame_rate,
            duration,
            width,
            height,
        };
        let img = self.footage.code_frame(&req)?;
        // A host may answer at another size (a capped failure card): stretched over the comp.
        let scale = if img.width != width && img.width > 0 && cw > 0 { img.width as f64 / cw as f64 } else { s };
        Some(Buf { img: (*img).clone(), offset: [0.0; 2], scale })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use assembly_motion_project::code::CodeLayer;
    use assembly_motion_project::{Comp, ItemId, ItemKind, LayerSource, Project, build};
    use assembly_motion_time::{FrameRate, Tick};

    use crate::{FootageSource, Image, RenderOpts, Renderer};

    /// Draws opaque green with the asked size, remembering (time, size, code).
    #[derive(Default)]
    struct Host(Mutex<Vec<(Tick, u32, u32, String)>>);
    impl FootageSource for Host {
        fn frame(&self, _: ItemId, _: &assembly_motion_project::Footage, _: Tick) -> Option<Arc<Image>> {
            None
        }
        fn code_frame(&self, req: &super::CodeRequest) -> Option<Arc<Image>> {
            self.0.lock().ok()?.push((req.time, req.width, req.height, req.code.code.clone()));
            Some(Arc::new(Image::filled(req.width, req.height, [0.0, 1.0, 0.0, 1.0])))
        }
    }

    #[test]
    fn a_code_layer_is_drawn_by_the_host_at_comp_size_and_layer_time() {
        let mut p = Project::default();
        let c = Comp::new(40, 20, FrameRate::FPS_30, Tick::from_seconds_f64(2.0));
        let cid = p.add_item("Comp", assembly_motion_color::Label::Sandstone, None, ItemKind::Comp(c.clone().into()));
        let mut l = build::layer(&mut p, &c, "Code", LayerSource::Code(Box::new(CodeLayer::new("x"))), (40, 20), None);
        l.start_time = Tick::from_seconds_f64(0.5);
        p.comp_mut(cid).unwrap().layers.push(l);
        let host = Host::default();
        let img = Renderer::new(&p, &host, RenderOpts { scale: 0.5, ..Default::default() }).comp_frame(cid, Tick::from_seconds_f64(1.0));
        assert_eq!((img.width, img.height), (20, 10));
        assert!(img.get(10, 5)[1] > 0.99, "{:?}", img.get(10, 5));
        assert_eq!(host.0.lock().unwrap().as_slice(), [(Tick::from_seconds_f64(0.5), 20, 10, "x".to_string())]);
        // No host: an empty layer.
        let empty = Renderer::new(&p, &crate::NoFootage, RenderOpts::default()).comp_frame(cid, Tick::from_seconds_f64(1.0));
        assert_eq!(empty.get(20, 10)[3], 0.0);
    }
}

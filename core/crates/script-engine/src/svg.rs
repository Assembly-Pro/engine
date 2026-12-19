//! SVG in code layers (CLIP-CONTRACT.md "SVG output"): a `render` that returns SVG markup is
//! rasterized per frame at the clip size; `ctx.svgAt` turns an animated SVG file into the static
//! SVG at one time (`svg_anim`); SVG bytes decode as images (`decodeImage`, `Image`,
//! TextureLoader); `DOMParser` (for SVGLoader) gets its XML tree from here. Rasterizing is
//! The motion engine's SVG renderer (`assembly-motion-svg`), the same one SVG footage uses.

use std::collections::HashSet;

use assembly_motion_svg::{Affine, BlendMode, Doc, Group, Node};
use deno_core::{OpState, op2};
use deno_error::JsErrorBox;
use serde_json::{Value, json};

use crate::{Frame, put_frame};

/// Largest side (pixels) an SVG image decodes to; bigger documents are scaled down to fit.
const MAX_IMAGE_SIDE: f64 = 4096.0;
/// Deepest element nesting `DOMParser` accepts.
const MAX_XML_DEPTH: usize = 512;

/// Elements the motion engine's renderer skipped that were already reported (one warning each).
#[derive(Default)]
struct Warned(HashSet<String>);

fn parse(state: &mut OpState, svg: &[u8]) -> Result<Doc, JsErrorBox> {
    let doc = assembly_motion_svg::parse(svg).map_err(|e| JsErrorBox::type_error(format!("svg output: {e}")))?;
    if !(doc.width > 0.0 && doc.height > 0.0) {
        return Err(JsErrorBox::type_error("svg output: the SVG has no size (set width/height or a viewBox)"));
    }
    if !state.has::<Warned>() {
        state.put(Warned::default());
    }
    let warned = state.borrow_mut::<Warned>();
    for s in &doc.skipped {
        if warned.0.insert(s.clone()) {
            eprintln!("[script] warn: svg: <{s}> is not drawn (supported: shapes, paths, text, groups, use, gradients, CSS styles)");
        }
    }
    Ok(doc)
}

/// Most memory one SVG draw may use for its images (16 bytes a pixel): the frame, plus up to three
/// full-size offscreens for each nested group with opacity, a blend mode, a clip or a mask. The
/// draw runs inside one op the time limit cannot stop, so it is refused up front.
const MAX_RASTER_BYTES: u64 = 2 << 30;

/// Offscreen images the deepest chain of groups in `g` holds at once (an upper bound).
fn offscreens(g: &Group) -> u64 {
    let own = if !g.clip.is_empty() || g.mask.is_some() || g.blend != BlendMode::Normal || g.opacity < 1.0 || g.knockout { 3 } else { 0 };
    let kids = g.children.iter().filter_map(|c| if let Node::Group(k) = c { Some(offscreens(k)) } else { None });
    own + kids.chain(g.mask.as_ref().map(|m| offscreens(&m.content))).max().unwrap_or(0)
}

fn rgba(doc: &Doc, w: u32, h: u32, m: Affine) -> Result<Vec<u8>, JsErrorBox> {
    let bytes = (1 + offscreens(&doc.root)) * u64::from(w) * u64::from(h) * 16;
    if bytes > MAX_RASTER_BYTES {
        return Err(JsErrorBox::range_error(format!(
            "svg: drawing this at {w}x{h} needs {} MB (nested groups with opacity, blend, clip or mask each draw offscreen); the limit is {} MB",
            bytes >> 20,
            MAX_RASTER_BYTES >> 20
        )));
    }
    Ok(assembly_motion_svg::rasterize_with(doc, w, h, m).to_rgba8())
}

/// Draw SVG markup as this frame, fitted into `w`x`h` and centered (like `preserveAspectRatio`
/// meet; a `viewBox` of `0 0 w h` maps 1:1 to clip pixels).
#[op2(fast)]
pub fn op_appa_svg_frame(state: &mut OpState, #[string] svg: &str, w: u32, h: u32) -> Result<(), JsErrorBox> {
    let doc = parse(state, svg.as_bytes())?;
    let s = (f64::from(w) / doc.width).min(f64::from(h) / doc.height);
    let m = Affine::translate(((f64::from(w) - doc.width * s) / 2.0, (f64::from(h) - doc.height * s) / 2.0)) * Affine::scale(s);
    put_frame(state, Frame { width: w, height: h, rgba: rgba(&doc, w, h, m)? });
    Ok(())
}

/// The static SVG of an animated SVG file at `t` seconds.
#[op2]
#[string]
pub fn op_appa_svg_at(#[string] svg: &str, t: f64) -> Result<String, JsErrorBox> {
    crate::svg_anim::at_time(svg, t).map_err(JsErrorBox::type_error)
}

/// SVG bytes -> (width, height, straight RGBA8) at the document's own size (capped).
pub(crate) fn decode_image(state: &mut OpState, bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), JsErrorBox> {
    let doc = parse(state, bytes)?;
    let k = (MAX_IMAGE_SIDE / doc.width.max(doc.height)).min(1.0);
    let (w, h) = (((doc.width * k).ceil() as u32).max(1), ((doc.height * k).ceil() as u32).max(1));
    Ok((w, h, rgba(&doc, w, h, Affine::scale(k))?))
}

/// Most nodes one parsed XML document may have (memory grows with them).
const MAX_XML_NODES: u32 = 1_000_000;

/// roxmltree on script-supplied XML: nesting is checked before parsing (the parser recurses per
/// level and overflows the stack at a few thousand, as the motion engine's own parse notes) and the
/// node count is capped.
pub(crate) fn parse_xml(text: &str) -> Result<roxmltree::Document<'_>, String> {
    if assembly_motion_svg::xml_depth(text) > MAX_XML_DEPTH {
        return Err(format!("elements nested more than {MAX_XML_DEPTH} levels deep"));
    }
    let opts = roxmltree::ParsingOptions { allow_dtd: true, nodes_limit: MAX_XML_NODES, ..Default::default() };
    roxmltree::Document::parse_with_options(text, opts).map_err(|e| e.to_string())
}

/// XML text -> a JSON tree for `DOMParser`: an element is `[name, [[local, value, xlink?]...],
/// children]`, text is a string.
#[op2]
#[string]
pub fn op_appa_parse_xml(#[string] text: &str) -> Result<String, JsErrorBox> {
    let doc = parse_xml(text).map_err(|e| JsErrorBox::type_error(format!("DOMParser: invalid XML: {e}")))?;
    fn node(n: roxmltree::Node, depth: usize) -> Result<Value, JsErrorBox> {
        if depth > MAX_XML_DEPTH {
            return Err(JsErrorBox::range_error(format!("DOMParser: elements nested more than {MAX_XML_DEPTH} levels deep")));
        }
        let attrs: Vec<Value> = n.attributes().map(|a| json!([a.name(), a.value(), a.namespace() == Some("http://www.w3.org/1999/xlink")])).collect();
        let mut kids = vec![];
        for c in n.children() {
            if c.is_element() {
                kids.push(node(c, depth + 1)?);
            } else if c.is_text() {
                kids.push(json!(c.text().unwrap_or_default()));
            }
        }
        Ok(json!([n.tag_name().name(), attrs, kids]))
    }
    Ok(node(doc.root_element(), 0)?.to_string())
}

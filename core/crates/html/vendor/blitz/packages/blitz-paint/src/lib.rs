//! Paint a [`blitz_dom::BaseDocument`] by pushing [`anyrender`] drawing commands into
//! an impl [`anyrender::PaintScene`].

#![allow(clippy::collapsible_if)]

mod blend;
mod color;
mod debug_overlay;
mod filters;
mod gradient;
mod kurbo_css;
mod layers;
mod render;
mod sizing;
mod text;
/// `-webkit-text-stroke` read back from its custom-property form (no-browser patch)
pub use text::text_stroke;
mod text_decorations;

use std::collections::HashMap;

use anyrender::{PaintScene, Scene};
use blitz_dom::{BaseDocument, NodeId, util::Color};
use render::BlitzDomPainter;
pub use render::SoloMode;

const FONT_EMBOLDEN_ENABLED: bool = cfg!(any(
    feature = "font-embolden",
    all(feature = "apple-font-embolden", target_os = "macos"),
    all(feature = "apple-font-embolden", target_os = "ios"),
));

/// The default color for text selection highlights
const SELECTION_COLOR: Color = Color::from_rgb8(180, 213, 255);

/// Pre-computed `Scene`s for each CustomWidget, keyed by `(document id, node id)`
type CustomWidgetSceneMap = HashMap<(usize, NodeId), Scene>;

/// Paint a [`blitz_dom::BaseDocument`] by pushing drawing commands into
/// an impl [`anyrender::PaintScene`].
///
/// This function assumes that the styles and layout in the [`BaseDocument`] are already
/// resolved. Please ensure that this is the case before trying to paint.
///
/// The implementation of [`PaintScene`] is responsible for handling the commands that are pushed into it.
/// Generally this will involve executing them to draw a rasterized image/texture. But in some cases it may choose to
/// transform them to a vector format (e.g. SVG/PDF) or serialize them in raw form for later use.
pub fn paint_scene(
    scene: &mut impl PaintScene,
    doc: &mut BaseDocument,
    scale: f64,
    width: u32,
    height: u32,
    x_offset: u32,
    y_offset: u32,
) {
    // Run `.paint()` on every custom widget in the document (and all subdocuments) ahead of time.
    // This helps us avoid borrow-checker issues as we recurse down the tree (`.paint()` require `&mut self`).
    //
    // TODO: Take widget and sub-document visibility into account
    #[allow(unused_mut)]
    let mut custom_widget_scenes: CustomWidgetSceneMap = HashMap::new();
    #[cfg(feature = "custom-widget")]
    build_custom_widget_scenes(&mut custom_widget_scenes, doc, scene, scale);

    let generator = BlitzDomPainter::new(
        doc,
        scale,
        width,
        height,
        x_offset as f64,
        y_offset as f64,
        &custom_widget_scenes,
    );
    generator.paint_scene(scene);

    // println!(
    //     "Rendered using {} clips (depth: {}) (wanted: {})",
    //     CLIPS_USED.load(atomic::Ordering::SeqCst),
    //     CLIP_DEPTH_USED.load(atomic::Ordering::SeqCst),
    //     CLIPS_WANTED.load(atomic::Ordering::SeqCst)
    // );
}

/// What [`paint_scene_solo`] drew.
#[derive(Debug, Clone, Copy)]
pub struct SoloOutcome {
    /// The element was reached and drawn (else the scene holds nothing of it: an inline element painted with its
    /// parent's text, say).
    pub found: bool,
    /// Its border box on screen (for `Raster` / `Box`: untransformed), when it is an HTML element.
    pub rect: Option<kurbo::Rect>,
}

/// The paint tree's children of `id`, in paint order (no-browser patch).
fn paint_kids(doc: &BaseDocument, id: NodeId) -> Vec<NodeId> {
    let Some(node) = doc.get_node(id) else {
        return vec![];
    };
    let mut out = vec![];
    if let Some(h) = &node.stacking_context {
        out.extend(h.neg_z_hoisted_children().map(|c| c.node_id));
    }
    if let Some(children) = &*node.paint_children.borrow() {
        out.extend(children.iter().copied());
    }
    if let Some(h) = &node.stacking_context {
        out.extend(h.pos_z_hoisted_children().map(|c| c.node_id));
    }
    out
}

/// Paint one element alone (no-browser patch): what the capture tools get by restyling the page so only that
/// element shows, without changing the document. `target` may be an element inside an inline `<svg>`.
#[allow(clippy::too_many_arguments)]
pub fn paint_scene_solo(
    scene: &mut impl PaintScene,
    doc: &mut BaseDocument,
    scale: f64,
    width: u32,
    height: u32,
    target: NodeId,
    mode: SoloMode,
) -> SoloOutcome {
    let none = SoloOutcome {
        found: false,
        rect: None,
    };
    // an element inside an inline <svg> is reached through its outermost <svg>
    let mut html_target = target;
    let mut cur = doc.get_node(target).and_then(|n| n.parent);
    let mut in_svg = None;
    while let Some(id) = cur {
        let Some(n) = doc.get_node(id) else { break };
        if n.data
            .is_element_with_tag_name(&blitz_dom::local_name!("svg"))
        {
            in_svg = Some(id);
        }
        cur = n.parent;
    }
    let svg = match in_svg {
        Some(root) => {
            html_target = root;
            match doc.svg_solo(root, target) {
                Some(t) => Some((root, t)),
                None => return none,
            }
        }
        None => None,
    };
    let Some(root) = doc.try_root_element().map(|r| r.id) else {
        return none;
    };
    // the paint-tree path down to it (anonymous boxes and hoisted children included)
    let mut path: Vec<(NodeId, Vec<NodeId>)> = vec![(root, paint_kids(doc, root))];
    let mut ancestors = std::collections::HashSet::new();
    let mut seen = 0usize;
    if root != html_target {
        loop {
            seen += 1;
            if seen > 1_000_000 {
                return none;
            }
            let Some((_, kids)) = path.last_mut() else {
                return none;
            };
            match kids.pop() {
                Some(k) if k == html_target => break,
                Some(k) => {
                    let kk = paint_kids(doc, k);
                    path.push((k, kk));
                }
                None => {
                    path.pop();
                    if path.is_empty() {
                        return none;
                    }
                }
            }
        }
        ancestors.extend(path.iter().map(|(id, _)| *id));
    }
    if html_target != target {
        ancestors.insert(html_target);
    }
    let mut inside = std::collections::HashSet::new();
    if html_target == target {
        let mut stack = paint_kids(doc, target);
        while let Some(k) = stack.pop() {
            if inside.insert(k) && inside.len() < 1_000_000 {
                stack.extend(paint_kids(doc, k));
            }
        }
    }
    // An element shot for its own pixels is drawn untransformed, at its layout position: when that position lies
    // outside the frame (an end card laid out below the frame and moved in by a transform), the view is moved onto
    // it so it is not culled (no-browser patch; the caller crops the returned rect, offsets cancel out).
    let (mut ox, mut oy) = (0.0, 0.0);
    if matches!(mode, SoloMode::Raster | SoloMode::Box) && svg.is_none() {
        let (mut x, mut y) = (0.0f64, 0.0f64);
        for id in path.iter().skip(1).map(|(id, _)| *id).chain([html_target]) {
            if let Some(n) = doc.get_node(id) {
                let l = n.final_layout();
                x += f64::from(l.location.x);
                y += f64::from(l.location.y);
            }
        }
        if let Some(n) = doc.get_node(html_target) {
            let sz = n.final_layout().size;
            let (bw, bh) = (f64::from(sz.width) * scale, f64::from(sz.height) * scale);
            let (x, y) = (x * scale, y * scale);
            let inside =
                x >= 0.0 && y >= 0.0 && x + bw <= f64::from(width) && y + bh <= f64::from(height);
            if !inside {
                (ox, oy) = (
                    x.min(x + bw - f64::from(width)).max(x.min(0.0)),
                    y.min(y + bh - f64::from(height)).max(y.min(0.0)),
                );
                if x >= 0.0 && x + bw <= f64::from(width) {
                    ox = 0.0;
                }
                if y >= 0.0 && y + bh <= f64::from(height) {
                    oy = 0.0;
                }
            }
        }
    }
    let custom_widget_scenes: CustomWidgetSceneMap = HashMap::new();
    let mut generator =
        BlitzDomPainter::new(doc, scale, width, height, -ox, -oy, &custom_widget_scenes);
    generator.solo = Some(render::SoloState {
        mode,
        target,
        ancestors,
        inside,
        svg,
        found: std::cell::Cell::new(false),
        rect: std::cell::Cell::new(None),
        moved_view: ox != 0.0 || oy != 0.0,
    });
    generator.paint_scene(scene);
    let s = generator.solo.as_ref();
    SoloOutcome {
        found: s.is_some_and(|s| s.found.get()),
        rect: s.and_then(|s| s.rect.get()),
    }
}

#[cfg(feature = "custom-widget")]
fn build_custom_widget_scenes(
    custom_widget_scenes: &mut CustomWidgetSceneMap,
    doc: &mut BaseDocument,
    render_ctx: &mut impl anyrender::RenderContext,
    scale: f64,
) {
    let doc_id = doc.id();

    // Process scenes for every custom widget in the document
    let custom_widget_node_ids = doc.custom_widget_node_ids();
    for node_id in custom_widget_node_ids.into_iter() {
        if let Some(scene) = process_custom_widget_node(doc, render_ctx, node_id, scale) {
            custom_widget_scenes.insert((doc_id, node_id), scene);
        }
    }

    // Recurse into sub documents
    let sub_document_node_ids = doc.sub_document_node_ids();
    for node_id in sub_document_node_ids.into_iter() {
        if let Some(sub_doc) = doc.get_node_mut(node_id).and_then(|node| node.subdoc_mut()) {
            let mut inner = sub_doc.inner_mut();
            build_custom_widget_scenes(custom_widget_scenes, &mut inner, render_ctx, scale);
        }
    }
}

#[cfg(feature = "custom-widget")]
fn process_custom_widget_node(
    doc: &mut BaseDocument,
    render_ctx: &mut impl anyrender::RenderContext,
    node_id: NodeId,
    scale: f64,
) -> Option<Scene> {
    use blitz_dom::node::{CustomWidgetStatus, ProxyRenderContext};

    let node = doc.get_node_mut(node_id)?;
    let width = (node.final_layout().size.width as f64 * scale) as u32;
    let height = (node.final_layout().size.height as f64 * scale) as u32;

    if width == 0 || height == 0 {
        return None;
    }

    let style = (*node.stylo_element_data().primary_styles()?).clone();
    let element = node.data.downcast_element_mut()?;
    let widget_data = element.custom_widget_data_mut()?;

    let mut render_ctx = ProxyRenderContext {
        inner: render_ctx,
        resource_ids: &mut widget_data.active_resource_ids,
    };

    if widget_data.status == CustomWidgetStatus::Suspended {
        widget_data.widget.can_create_surfaces(&mut render_ctx);
        widget_data.status = CustomWidgetStatus::Active;
    }

    let widget_scene = widget_data
        .widget
        .paint(&mut render_ctx, &style, width, height, scale);

    Some(widget_scene)
}

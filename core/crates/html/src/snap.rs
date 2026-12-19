//! Native snapshot: one frame's draw state as `appa-capture-1` items, read straight from Blitz's tree (computed
//! styles, layout boxes, transforms, Parley text lines). It is the Rust counterpart of `__capSnap()` in
//! tools/capture/capture-page.js and writes the same item shapes, so replay.mjs maps them to the same native layers.
//!
//! Differences from the browser snapshot (kept deliberate and visible):
//! - inline `<svg>`, `clip-path`, `mask-image` and `url()` filters are shot as flat images per frame (`tag: 'flat'`)
//!   instead of native vector layers / masks;
//! - a page that declares a transparent background is detected from its source text, not its style sheets.

use std::collections::{HashMap, HashSet};

use blitz_dom::{BaseDocument, Node, NodeId};
use peniko::kurbo::{self, Affine};
use serde_json::{Value, json};

/// What a frame's snapshot asks the capture to shoot besides recording items.
#[derive(Default)]
pub struct Shots {
    /// flat elements this frame: (key, element signature, element)
    pub flat: Vec<(String, String, NodeId)>,
    /// raster elements (img, raster backgrounds, page background): (key, signature, opacity, element; None: the
    /// page background)
    pub raster: Vec<(String, String, f64, Option<NodeId>)>,
    /// elements whose pixels are taken every frame (canvas): (key, element)
    pub live: Vec<(String, NodeId)>,
}

pub struct Snapshot {
    pub items: Vec<Value>,
    pub flags: Vec<String>,
    pub body_bg: String,
    pub html_bg: String,
    /// body's box covers the frame: with a background of its own on html too, body's colour paints over html's
    /// (CSS propagates body's background to the page only when html has none)
    pub body_covers: bool,
    /// html or body says `background: transparent` in its own style attribute (capture-page.js `saysClear`)
    pub inline_clear: bool,
    pub shots: Shots,
    /// a feature the no-browser route does not support at all (the capture falls back to the browser)
    pub unsupported: Option<String>,
}

const SKIP_TAGS: &[&str] = &["script", "style", "link", "meta", "title", "head", "audio", "source", "br", "template", "noscript"];
const FILTER_FNS: &[&str] = &["blur", "drop-shadow", "brightness", "contrast", "saturate", "grayscale", "sepia", "hue-rotate", "invert", "opacity"];

fn r4(v: f64) -> f64 {
    (v * 1e4).round() / 1e4
}
fn rm(m: Affine) -> Value {
    json!(m.as_coeffs().map(r4))
}
fn px(s: &str) -> f64 {
    let t = s.trim();
    let end = t.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == 'e' || c == '+')).unwrap_or(t.len());
    t[..end].parse().unwrap_or(0.0)
}
fn clear(c: &str) -> bool {
    c.is_empty()
        || c == "transparent"
        || (c.starts_with("rgba(") && c.trim_end_matches(')').rsplit(',').next().is_some_and(|a| a.trim().parse::<f64>().is_ok_and(|a| a == 0.0)))
}

struct Ctx<'a> {
    doc: &'a BaseDocument,
    w: f64,
    h: f64,
    world: HashMap<NodeId, Affine>,
    rects: HashMap<NodeId, [f64; 4]>,
    sigs: HashMap<NodeId, String>,
    op: HashMap<NodeId, f64>,
    clip: HashMap<NodeId, Option<([f64; 4], String)>>,
    flags: HashSet<String>,
    /// CSS 3D: each element's 3D scene (None: drawn flat, as before)
    scene: HashMap<NodeId, Option<Scene3>>,
    by_sig: HashMap<String, NodeId>,
}

impl<'a> Ctx<'a> {
    fn node(&self, id: NodeId) -> Option<&'a Node> {
        self.doc.get_node(id)
    }
    fn css(&self, id: NodeId, p: &str) -> String {
        self.doc.resolved_style_value(id, p)
    }
    /// SVG `text-anchor`: the style engine has no SVG text layout and always computes `start`, so the element's
    /// own attribute or inline style, else an ancestor's (it inherits), decides, as the SVG renderer does.
    fn text_anchor(&self, id: NodeId) -> String {
        let css = self.css(id, "text-anchor");
        if !css.is_empty() && css != "start" {
            return css;
        }
        let mut cur = Some(id);
        let mut depth = 0;
        while let Some(e) = cur.filter(|_| depth < 64) {
            let inline = self
                .attr(e, "style")
                .and_then(|st| st.split(';').find_map(|d| d.split_once(':').filter(|(k, _)| k.trim() == "text-anchor").map(|(_, v)| v.trim().to_string())));
            if let Some(v) = inline.or_else(|| self.attr(e, "text-anchor")).filter(|v| !v.is_empty() && v != "inherit") {
                return v;
            }
            cur = self.parent_el(e).filter(|&p| self.is_svg(p));
            depth += 1;
        }
        "start".to_string()
    }
    fn tag(&self, id: NodeId) -> String {
        self.node(id).and_then(|n| n.element_data()).map(|e| e.name.local.to_string()).unwrap_or_default()
    }
    fn attr(&self, id: NodeId, name: &str) -> Option<String> {
        let n = self.node(id)?;
        n.attrs()?.iter().find(|a| &*a.name.local == name).map(|a| a.value.clone())
    }
    fn parent_el(&self, id: NodeId) -> Option<NodeId> {
        let p = self.node(id)?.parent?;
        self.node(p).filter(|n| n.is_element()).map(|n| n.id)
    }
    fn is_svg(&self, id: NodeId) -> bool {
        self.node(id).and_then(|n| n.element_data()).is_some_and(|e| &*e.name.ns == "http://www.w3.org/2000/svg")
    }
    /// stable element id: its DOM path (same rule as capture-page.js `sig`)
    fn sig(&mut self, id: NodeId) -> String {
        if let Some(s) = self.sigs.get(&id) {
            return s.clone();
        }
        let tag = self.tag(id);
        let s = match self.parent_el(id) {
            None => tag,
            Some(_) if tag == "body" => tag,
            Some(p) => {
                let eid = self.attr(id, "id").filter(|v| !v.is_empty() && !v.starts_with(|c: char| c.is_ascii_digit()));
                match eid {
                    Some(v) => format!("#{v}"),
                    None => {
                        let cls = |c: NodeId| self.attr(c, "class").unwrap_or_default().split_whitespace().next().unwrap_or("").to_string();
                        let mine = cls(id);
                        let mut i = 0;
                        for &c in self.node(p).map(|n| n.children.as_slice()).unwrap_or(&[]) {
                            if c == id {
                                break;
                            }
                            if self.node(c).is_some_and(|n| n.is_element()) && self.tag(c) == tag && cls(c) == mine {
                                i += 1;
                            }
                        }
                        let ps = self.sig(p);
                        format!(
                            "{ps}>{tag}{}{}",
                            if mine.is_empty() { String::new() } else { format!(".{mine}") },
                            if i > 0 { format!(":{i}") } else { String::new() }
                        )
                    }
                }
            }
        };
        self.sigs.insert(id, s.clone());
        self.by_sig.insert(s.clone(), id);
        s
    }
    /// border box in page space with transforms off: [x, y, w, h]
    fn rect(&mut self, id: NodeId) -> [f64; 4] {
        if let Some(r) = self.rects.get(&id) {
            return *r;
        }
        let r = self.doc.get_client_bounding_rect(id).map(|b| [b.x, b.y, b.width, b.height]).unwrap_or([0.0; 4]);
        self.rects.insert(id, r);
        r
    }
    /// local box space -> stage, with every ancestor's transform
    fn world(&mut self, id: NodeId) -> Affine {
        if let Some(m) = self.world.get(&id) {
            return *m;
        }
        let parent = self.parent_el(id).filter(|&p| self.tag(p) != "html");
        let mut m = parent.map(|p| self.world(p)).unwrap_or(Affine::IDENTITY);
        if let Some(t) = self.node(id).filter(|n| n.is_element()).and_then(|n| n.transform().as_deref().copied()) {
            let r = self.rect(id);
            m = m * Affine::translate((r[0], r[1])) * t * Affine::translate((-r[0], -r[1]));
        }
        self.world.insert(id, m);
        m
    }
    fn eff_opacity(&mut self, id: NodeId) -> f64 {
        if let Some(o) = self.op.get(&id) {
            return *o;
        }
        let own = self.css(id, "opacity").parse::<f64>().unwrap_or(1.0);
        let up = match self.parent_el(id) {
            Some(p) if self.tag(p) != "html" => self.eff_opacity(p),
            _ => 1.0,
        };
        let o = own * up;
        self.op.insert(id, o);
        o
    }
    /// stage-space AABB clip from overflow ancestors, with the signature of the innermost clipping one
    fn clip_of(&mut self, id: NodeId) -> Option<([f64; 4], String)> {
        let p = self.parent_el(id)?;
        let pt = self.tag(p);
        if pt == "html" || pt == "body" {
            return None;
        }
        if let Some(c) = self.clip.get(&p) {
            return c.clone();
        }
        let mut c = self.clip_of(p);
        if self.css(p, "overflow-x") != "visible" || self.css(p, "overflow-y") != "visible" {
            let r = self.rect(p);
            let m = self.world(p);
            let pts = [(0.0, 0.0), (r[2], 0.0), (r[2], r[3]), (0.0, r[3])].map(|(x, y)| m * kurbo::Point::new(r[0] + x, r[1] + y));
            let c0 = m.as_coeffs();
            if c0[1].abs() > 1e-6 || c0[2].abs() > 1e-6 {
                self.flags.insert("clip-under-rotation(aabb)".into());
            }
            let b = [
                pts.iter().map(|p| p.x).fold(f64::INFINITY, f64::min),
                pts.iter().map(|p| p.y).fold(f64::INFINITY, f64::min),
                pts.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max),
                pts.iter().map(|p| p.y).fold(f64::NEG_INFINITY, f64::max),
            ];
            let s = self.sig(p);
            c = Some(match c {
                Some((a, _)) => ([a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])], s),
                None => (b, s),
            });
        }
        self.clip.insert(p, c.clone());
        c
    }
    fn up_filter(&self, id: NodeId) -> String {
        let mut out = vec![];
        let mut p = self.parent_el(id);
        while let Some(q) = p {
            if self.tag(q) == "html" {
                break;
            }
            let f = self.css(q, "filter");
            if f != "none" && !f.is_empty() {
                out.push(f);
            }
            p = self.parent_el(q);
        }
        out.join(" ")
    }
    fn mask_image(&self, id: NodeId) -> String {
        for p in ["mask-image", "-webkit-mask-image"] {
            let v = self.css(id, p);
            if !v.is_empty() && v != "none" {
                return v;
            }
        }
        String::new()
    }
    /// the element's and its ancestors' basic-shape clip-paths, stage space, inner first (capture-page.js clipChain)
    fn clip_chain(&mut self, id: NodeId) -> Vec<Value> {
        let mut out = vec![];
        let mut p = Some(id);
        while let Some(q) = p {
            if self.tag(q) == "html" {
                break;
            }
            if !(self.is_svg(q) && self.tag(q) != "svg") {
                let cp = self.css(q, "clip-path");
                if cp != "none" && !cp.is_empty() {
                    let r = self.rect(q);
                    if let Some((bez, pts)) = basic_shape(&cp, r[2], r[3]) {
                        let m = self.world(q) * Affine::translate((r[0], r[1]));
                        let sp: Vec<f64> = pts
                            .chunks(2)
                            .flat_map(|c| {
                                let pt = m * kurbo::Point::new(c[0], c[1]);
                                [r4(pt.x), r4(pt.y)]
                            })
                            .collect();
                        out.push(if bez { json!({ "bez": 1, "pts": sp }) } else { json!({ "pts": sp }) });
                    }
                }
            }
            p = self.parent_el(q);
        }
        out
    }
    /// nearest gradient mask-image (self or ancestor) with its box (capture-page.js maskOf)
    fn mask_of(&mut self, id: NodeId) -> Option<Value> {
        let mut p = Some(id);
        while let Some(q) = p {
            if self.tag(q) == "html" {
                break;
            }
            if !(self.is_svg(q) && self.tag(q) != "svg") {
                let g = self.mask_image(q);
                if !g.is_empty() {
                    let r = self.rect(q);
                    let m = self.world(q) * Affine::translate((r[0], r[1]));
                    return Some(json!({ "src": self.sig(q), "g": g, "w": r4(r[2]), "h": r4(r[3]), "m": rm(m) }));
                }
            }
            p = self.parent_el(q);
        }
        None
    }
    /// why an element (with everything inside) has to be a flat image per frame, if it does
    fn flat_reason(&self, id: NodeId) -> Option<String> {
        let f = self.css(id, "filter");
        if f != "none" {
            for name in f.split('(').filter_map(|s| s.rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).next()).filter(|s| !s.is_empty()) {
                if !FILTER_FNS.contains(&name) && f.contains(&format!("{name}(")) {
                    return Some(if name == "url" { "svg filter".into() } else { format!("css filter {name}()") });
                }
            }
        }
        let cp = self.css(id, "clip-path");
        if cp != "none" && !cp.is_empty() {
            let r = self.doc.get_client_bounding_rect(id).map(|b| (b.width, b.height)).unwrap_or((0.0, 0.0));
            if basic_shape(&cp, r.0, r.1).is_none() {
                return Some(format!("clip-path {}", cp.chars().take(30).collect::<String>()));
            }
        }
        let mk = self.mask_image(id);
        if !mk.is_empty() {
            if mk.contains("url(") {
                return Some("image mask-image".into());
            }
            let one = split_top(&mk, ',').len() == 1 && (mk.starts_with("linear-gradient(") || mk.starts_with("radial-gradient("));
            let size = {
                let a = self.css(id, "mask-size");
                if a.is_empty() { self.css(id, "-webkit-mask-size") } else { a }
            };
            let pos = {
                let a = self.css(id, "mask-position");
                if a.is_empty() { self.css(id, "-webkit-mask-position") } else { a }
            };
            let full = ["auto", "auto auto", "100% 100%", ""].contains(&size.as_str())
                && (pos.is_empty() || {
                    let v: Vec<&str> = pos.split_whitespace().collect();
                    v.len() == 2 && ["0%", "0px", "left"].contains(&v[0]) && ["0%", "0px", "top"].contains(&v[1])
                });
            if !one || !full {
                return Some(format!("mask-image {}", mk.chars().take(30).collect::<String>()));
            }
            let mut p = self.parent_el(id);
            while let Some(q) = p {
                if self.tag(q) == "html" {
                    break;
                }
                if !self.mask_image(q).is_empty() {
                    return Some("nested mask-image".into());
                }
                p = self.parent_el(q);
            }
        }
        None
    }
}

/// One text line segment of an element, from its inline root's Parley layout (page space).
struct Seg {
    line: usize,
    text: String,
    x0: f64,
    x1: f64,
    baseline: f64,
    ascent: f64,
    descent: f64,
}

fn text_segments(doc: &BaseDocument, root: &Node, out: &mut HashMap<NodeId, Vec<Seg>>) {
    use parley::PositionedLayoutItem;
    let tl = match &root.data {
        blitz_dom::NodeData::Element(d) | blitz_dom::NodeData::AnonymousBlock(d) => d.inline_layout_data.as_deref(),
        _ => None,
    };
    let Some(tl) = tl else { return };
    let Some(b) = doc.get_client_bounding_rect(root.id) else { return };
    let l = root.unrounded_layout();
    let ox = b.x + (l.padding.left + l.border.left) as f64;
    let oy = b.y + (l.padding.top + l.border.top + tl.block_offset) as f64;
    let scale = tl.layout.scale() as f64;
    let scale = if scale > 0.0 { scale } else { 1.0 };
    for (li, line) in tl.layout.lines().enumerate() {
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(gr) = item else { continue };
            // text styled by an anonymous box belongs to the element around it
            let mut id = gr.style().brush.id;
            while let Some(n) = doc.get_node(id).filter(|n| matches!(n.data, blitz_dom::NodeData::AnonymousBlock(_))) {
                match n.parent {
                    Some(p) => id = p,
                    None => break,
                }
            }
            let run = gr.run();
            let range = gr.text_range();
            let text = tl.text.get(range).unwrap_or("").to_string();
            let m = run.font_metrics();
            let seg = Seg {
                line: li,
                text,
                x0: ox + gr.offset() as f64 / scale,
                x1: ox + (gr.offset() + gr.advance()) as f64 / scale,
                baseline: oy + gr.baseline() as f64 / scale,
                ascent: m.ascent as f64 / scale,
                descent: m.descent as f64 / scale,
            };
            let v = out.entry(id).or_default();
            match v.last_mut() {
                Some(last) if last.line == li && (seg.x0 - last.x1).abs() < 0.5 => {
                    last.text.push_str(&seg.text);
                    last.x1 = seg.x1;
                    last.ascent = last.ascent.max(seg.ascent);
                    last.descent = last.descent.max(seg.descent);
                }
                _ => v.push(seg),
            }
        }
    }
}

fn walk_elements(doc: &BaseDocument, id: NodeId, out: &mut Vec<NodeId>) {
    let Some(n) = doc.get_node(id) else { return };
    for &c in n.children.iter() {
        if doc.get_node(c).is_some_and(|n| n.is_element()) {
            out.push(c);
            walk_elements(doc, c, out);
        }
    }
}

/// The frame's items, in the shapes capture-page.js writes.
pub fn snapshot(doc: &BaseDocument, w: u32, h: u32, page_src: &str) -> Snapshot {
    let mut cx = Ctx {
        doc,
        w: w as f64,
        h: h as f64,
        world: HashMap::new(),
        rects: HashMap::new(),
        sigs: HashMap::new(),
        op: HashMap::new(),
        clip: HashMap::new(),
        flags: HashSet::new(),
        scene: HashMap::new(),
        by_sig: HashMap::new(),
    };
    let mut items: Vec<Value> = vec![];
    let mut shots = Shots::default();
    let mut unsupported = None;
    let Some(root) = doc.try_root_element() else {
        return Snapshot {
            items,
            flags: vec![],
            body_bg: String::new(),
            html_bg: String::new(),
            body_covers: false,
            inline_clear: false,
            shots,
            unsupported: Some("no document".into()),
        };
    };
    let html_id = root.id;
    let body_id = root.children.iter().copied().find(|&c| cx.tag(c) == "body");
    let mut all = vec![];
    if let Some(b) = body_id {
        walk_elements(doc, b, &mut all);
    }
    // text lines of every inline root
    let mut segs: HashMap<NodeId, Vec<Seg>> = HashMap::new();
    for &id in std::iter::once(&body_id.unwrap_or(html_id)).chain(all.iter()) {
        if let Some(n) = doc.get_node(id) {
            text_segments(doc, n, &mut segs);
            // text in anonymous boxes (a flex / grid item made of bare text, a block of inline content beside blocks)
            let mut anon: Vec<NodeId> = n.anonymous_blocks.iter().copied().collect();
            if let Some(lc) = n.layout_children.borrow().as_ref() {
                anon.extend(lc.iter().copied().filter(|&c| doc.get_node(c).is_some_and(|c| matches!(c.data, blitz_dom::NodeData::AnonymousBlock(_)))));
            }
            anon.sort_unstable();
            anon.dedup();
            for a in anon {
                if let Some(an) = doc.get_node(a) {
                    text_segments(doc, an, &mut segs);
                }
            }
        }
    }
    let mut hidden: HashSet<NodeId> = HashSet::new();
    let mut flat_of: HashMap<NodeId, NodeId> = HashMap::new(); // element -> its flat root
    let mut flat_done: HashSet<NodeId> = HashSet::new();
    // the items each element adds get its CSS 3D placement when the next one starts (items from, element, turned away)
    let mut pend: Option<(usize, NodeId, bool)> = None;
    for (idx, &id) in all.iter().enumerate() {
        if let Some(p) = pend.take() {
            cx.mark3d(&mut items, p);
        }
        pend = Some((items.len(), id, false));
        let order = (idx + 1) as f64;
        let parent = cx.parent_el(id);
        if let Some(p) = parent {
            if hidden.contains(&p) {
                hidden.insert(id);
                continue;
            }
            if let Some(&fr) = flat_of.get(&p) {
                flat_of.insert(id, fr);
                continue;
            }
        }
        let tag = cx.tag(id);
        if cx.is_svg(id) && tag != "svg" {
            continue;
        }
        if SKIP_TAGS.contains(&tag.as_str()) {
            continue;
        }
        // a 2D canvas is drawn natively (canvas.rs); one it cannot draw (WebGL, toDataURL, an image it cannot
        // decode drawn into it) carries the reason
        if tag == "canvas"
            && unsupported.is_none()
            && let Some(why) = cx.attr(id, "data-nb-unsupported")
        {
            unsupported = Some(why);
        }
        // a layout page's footage slot (`data-slot`): never painted; its box is recorded every frame and becomes
        // ordinary video clips (engine page_layout.rs). A caption probe (`data-cap-probe`) is never painted either.
        if cx.attr(id, "data-cap-probe").is_some() {
            hidden.insert(id);
            continue;
        }
        if let Some(name) = cx.attr(id, "data-slot") {
            hidden.insert(id);
            if cx.css(id, "display") != "none" {
                items.push(slot_record(&mut cx, id, order, &name));
            }
            continue;
        }
        if matches!(tag.as_str(), "video" | "iframe") && unsupported.is_none() {
            unsupported = Some(format!("<{tag}> element"));
        }
        let display = cx.css(id, "display");
        if display == "none" {
            hidden.insert(id);
            continue;
        }
        let position = cx.css(id, "position");
        let r = cx.rect(id);
        // screen-reader-only content is not painted
        if position == "absolute" || position == "fixed" {
            let clipv = cx.css(id, "clip");
            let sr = clipv.replace([' ', ','], "") == "rect(0px0px0px0px)" || (r[2] <= 1.0 && r[3] <= 1.0 && cx.css(id, "overflow-x") != "visible");
            if sr {
                hidden.insert(id);
                continue;
            }
        }
        // CSS 3D: an element turned away with `backface-visibility: hidden` is not drawn (with what is flat on it)
        if cx.backface_away(id) {
            if cx.css(id, "transform-style") != "preserve-3d" {
                hidden.insert(id);
                continue;
            }
            if let Some(p) = pend.as_mut() {
                p.2 = true;
            }
        }
        if let Some(why) = cx.flat_reason(id) {
            flat_of.insert(id, id);
            if flat_done.insert(id) {
                let op = cx.eff_opacity(id);
                if op > 0.001 {
                    let key = format!("{}|flat", cx.sig(id));
                    shots.flat.push((key.clone(), cx.sig(id), id));
                    items.push(
                        json!({ "key": key, "k": "raster", "tag": "flat", "flat": why, "w": cx.w, "h": cx.h, "m": [1, 0, 0, 1, 0, 0], "op": 1, "z": order }),
                    );
                }
            }
            continue;
        }
        let op = cx.eff_opacity(id);
        let vis = cx.css(id, "visibility") == "visible";
        let m = cx.world(id) * Affine::translate((r[0], r[1]));
        let clip = cx.clip_of(id);
        let sig = cx.sig(id);
        let mut common = json!({ "m": rm(m), "op": r4(op), "z": order });
        if let Some((c, by)) = &clip {
            common["clip"] = json!(c.map(r4));
            common["clipBy"] = json!(by);
        }
        let blend = cx.css(id, "mix-blend-mode");
        if blend != "normal" && !blend.is_empty() {
            common["blend"] = json!(blend);
        }
        let filter = cx.css(id, "filter");
        if filter != "none" && !filter.is_empty() {
            common["filter"] = json!(filter);
        }
        let fu = cx.up_filter(id);
        if !fu.is_empty() {
            common["filterUp"] = json!(fu);
        }
        let cpv = cx.css(id, "clip-path");
        if cpv != "none" && !cpv.is_empty() {
            common["clipPath"] = json!(cpv);
        }
        let mkv = cx.mask_image(id);
        if !mkv.is_empty() {
            common["maskImage"] = json!(mkv);
        }
        let cps = cx.clip_chain(id);
        if !cps.is_empty() {
            common["cps"] = json!(cps);
        }
        if let Some(mk) = cx.mask_of(id) {
            common["mk"] = mk;
        }
        let bd = cx.css(id, "backdrop-filter");
        if bd != "none" && !bd.is_empty() {
            common["backdrop"] = json!(bd);
        }
        let with = |base: &Value, extra: Value| -> Value {
            let mut o = base.clone();
            if let (Some(o), Value::Object(e)) = (o.as_object_mut(), extra) {
                for (k, v) in e {
                    o.insert(k, v);
                }
            }
            o
        };
        if let Some(of) = cx.attr(id, "data-captions") {
            items.push(captions_record(&mut cx, id, order, &of));
        }
        if tag == "canvas" {
            // like the browser capture: its pixels every frame at its box size (an image sequence when they
            // change), and a still of it at its most visible frame
            if vis && op > 0.001 {
                let key = format!("{sig}|canvas");
                shots.raster.push((key.clone(), sig.clone(), op, Some(id)));
                shots.live.push((key.clone(), id));
                items.push(with(&common, json!({ "key": key, "k": "raster", "tag": "canvas", "w": r4(r[2]), "h": r4(r[3]) })));
            }
            continue;
        }
        if tag == "img" {
            if vis && op > 0.001 {
                let src = cx.attr(id, "src").unwrap_or_default();
                let key = format!("{sig}|img");
                shots.raster.push((key.clone(), sig.clone(), op, Some(id)));
                items.push(with(&common, json!({ "key": key, "k": "img", "tag": "img", "w": r4(r[2]), "h": r4(r[3]), "src": src })));
            }
            continue;
        }
        if vis && op > 0.001 {
            // box paint
            let bgc = cx.css(id, "background-color");
            let mut bgi = cx.css(id, "background-image");
            if bgi != "none" && bgi.contains(", none") {
                bgi = split_top(&bgi, ',').into_iter().filter(|x| x != "none").collect::<Vec<_>>().join(", ");
                if bgi.is_empty() {
                    bgi = "none".into();
                }
            }
            let sides = ["top", "right", "bottom", "left"];
            let bw: Vec<f64> = sides.iter().map(|s| px(&cx.css(id, &format!("border-{s}-width")))).collect();
            let bs: Vec<String> = sides.iter().map(|s| cx.css(id, &format!("border-{s}-style"))).collect();
            let bc: Vec<String> = sides.iter().map(|s| cx.css(id, &format!("border-{s}-color"))).collect();
            let has_border = (0..4).any(|i| bw[i] > 0.0 && bs[i] != "none" && !clear(&bc[i]));
            let clip_text = cx.css(id, "background-clip") == "text" || cx.css(id, "-webkit-background-clip") == "text";
            let has_bg = !clip_text && (!clear(&bgc) || bgi != "none");
            let shadow = cx.css(id, "box-shadow");
            let shadow = (shadow != "none" && !shadow.is_empty()).then_some(shadow);
            if (has_bg || has_border || shadow.is_some()) && r[2] > 0.0 && r[3] > 0.0 {
                let rad: Vec<f64> = ["top-left", "top-right", "bottom-right", "bottom-left"]
                    .iter()
                    .map(|c| {
                        let v = cx.css(id, &format!("border-{c}-radius"));
                        let p = v.split_whitespace().next().unwrap_or("0").to_string();
                        r4(if p.ends_with('%') { px(&p) / 100.0 * r[2].min(r[3]) } else { px(&p) })
                    })
                    .collect();
                let mut raster_box = Value::Null;
                let (bsz, brp, bps) = (cx.css(id, "background-size"), cx.css(id, "background-repeat"), cx.css(id, "background-position"));
                if has_bg && bgi != "none" {
                    let commas = split_top(&bgi, ',').len() - 1;
                    let sz_ok = bsz.split(", ").all(|z| ["auto", "auto auto", "100% 100%", "cover"].contains(&z));
                    if commas > 0 || bgi.contains("url(") || bgi.contains("repeating-") || bgi.contains("conic-") || !sz_ok {
                        raster_box = json!(format!("{}{}", if commas > 0 { "multiple layers " } else { "" }, bgi.chars().take(30).collect::<String>()));
                        shots.raster.push((format!("{sig}|box"), sig.clone(), op, Some(id)));
                    }
                }
                let mut it = with(&common, json!({ "key": format!("{sig}|box"), "k": "box", "w": r4(r[2]), "h": r4(r[3]), "rad": rad, "z": order - 0.5 }));
                if !raster_box.is_null() {
                    it["rasterBox"] = raster_box;
                }
                if has_bg {
                    it["bg"] = json!(bgc);
                    if bgi != "none" {
                        it["bgi"] = json!(bgi);
                    }
                }
                if bgi != "none" {
                    it["bgSize"] = json!(bsz);
                    it["bgRepeat"] = json!(brp);
                    it["bgPos"] = json!(bps);
                }
                if has_border {
                    it["border"] = json!({ "w": bw, "c": bc, "s": bs });
                }
                if let Some(s) = &shadow {
                    it["shadow"] = json!(s);
                }
                items.push(it);
            }
            // ::before / ::after with a box of their own
            for (pe, pid) in [("before", cx.node(id).and_then(|n| n.before())), ("after", cx.node(id).and_then(|n| n.after()))] {
                let Some(pid) = pid else { continue };
                let content = cx.css(pid, "content");
                if content == "none" || content == "normal" || cx.css(pid, "display") == "none" || cx.css(pid, "visibility") != "visible" {
                    continue;
                }
                let paints = content.trim() != "\"\""
                    || !clear(&cx.css(pid, "background-color"))
                    || cx.css(pid, "background-image") != "none"
                    || {
                        let bs = cx.css(pid, "box-shadow");
                        !bs.is_empty() && bs != "none"
                    }
                    || ["top", "right", "bottom", "left"].iter().any(|sd| {
                        px(&cx.css(pid, &format!("border-{sd}-width"))) > 0.0
                            && cx.css(pid, &format!("border-{sd}-style")) != "none"
                            && !clear(&cx.css(pid, &format!("border-{sd}-color")))
                    });
                if !paints {
                    continue; // a clearfix / spacer
                }
                let moved = ["transform", "translate", "rotate", "scale"].iter().any(|p| {
                    let v = cx.css(pid, p);
                    !v.is_empty() && v != "none"
                });
                if cx.css(pid, "position") != "absolute" || position == "static" || moved {
                    cx.flags.insert(format!("unsupported: ::{pe} {}", if moved { "transform" } else { "(not position:absolute in a positioned parent)" }));
                    continue;
                }
                let pr = cx.rect(pid);
                let pbg = cx.css(pid, "background-color");
                let pbgi = cx.css(pid, "background-image");
                let pop = op * cx.css(pid, "opacity").parse::<f64>().unwrap_or(1.0);
                if pop <= 0.001 || pr[2] <= 0.0 || pr[3] <= 0.0 {
                    continue;
                }
                let pm = cx.world(id) * Affine::translate((pr[0], pr[1]));
                let desc = all
                    .iter()
                    .skip(idx + 1)
                    .take_while(|&&d| {
                        let mut q = cx.parent_el(d);
                        while let Some(x) = q {
                            if x == id {
                                return true;
                            }
                            q = cx.parent_el(x);
                        }
                        false
                    })
                    .count();
                let z = if pe == "before" { order - 0.4 } else { order + desc as f64 + 0.4 };
                if !clear(&pbg) || pbgi != "none" {
                    let rad: Vec<f64> = ["top-left", "top-right", "bottom-right", "bottom-left"]
                        .iter()
                        .map(|c| {
                            let v = cx.css(pid, &format!("border-{c}-radius"));
                            let p = v.split_whitespace().next().unwrap_or("0").to_string();
                            r4(if p.ends_with('%') { px(&p) / 100.0 * pr[2].min(pr[3]) } else { px(&p) })
                        })
                        .collect();
                    let mut it = with(
                        &common,
                        json!({ "key": format!("{sig}|{pe}|box"), "k": "box", "w": r4(pr[2]), "h": r4(pr[3]), "rad": rad, "m": rm(pm), "op": r4(pop), "z": z }),
                    );
                    if !clear(&pbg) {
                        it["bg"] = json!(pbg);
                    }
                    if pbgi != "none" {
                        it["bgi"] = json!(pbgi);
                        it["bgSize"] = json!(cx.css(pid, "background-size"));
                        it["bgRepeat"] = json!(cx.css(pid, "background-repeat"));
                        it["bgPos"] = json!(cx.css(pid, "background-position"));
                    }
                    items.push(it);
                }
                // text from `content: "..."` (first line), from the pseudo-element's own text layout
                let mut psegs: HashMap<NodeId, Vec<Seg>> = HashMap::new();
                if let Some(pn) = cx.node(pid) {
                    text_segments(doc, pn, &mut psegs);
                }
                let first =
                    psegs.into_values().flatten().filter(|sg| !sg.text.trim().is_empty()).min_by(|a, b| a.line.cmp(&b.line).then(a.x0.total_cmp(&b.x0)));
                if let Some(sg) = first {
                    let ls = {
                        let l = cx.css(pid, "letter-spacing");
                        if l == "normal" { 0.0 } else { px(&l) }
                    };
                    let tx = json!({
                        "key": format!("{sig}|{pe}|t1l1"), "k": "text", "text": collapse_ws(&sg.text).trim().to_string(),
                        "x": r4(sg.x0 - pr[0]), "y": r4(sg.baseline - pr[1]), "tw": r4(sg.x1 - sg.x0), "lh": r4(sg.ascent + sg.descent),
                        "font": { "family": quote_families(&cx.css(pid, "font-family")), "weight": cx.css(pid, "font-weight"), "style": cx.css(pid, "font-style"), "size": px(&cx.css(pid, "font-size")), "ls": ls },
                        "color": cx.css(pid, "color"), "fillColor": cx.css(pid, "-webkit-text-fill-color"),
                    });
                    let mut it = with(&common, tx);
                    it["m"] = rm(pm);
                    it["op"] = json!(r4(pop));
                    it["z"] = json!(z + 0.05);
                    items.push(it);
                } else if !content.trim_matches(|c: char| c == '"' || c.is_whitespace()).is_empty() {
                    cx.flags.insert(format!("::{pe} content {} (no text drawn)", content.chars().take(30).collect::<String>()));
                }
            }
        }
        // text lines of this element's own text
        if !vis || op <= 0.001 {
            continue;
        }
        if let Some(v) = segs.get(&id) {
            let ls = cx.css(id, "letter-spacing");
            let ls = if ls == "normal" { 0.0 } else { px(&ls) };
            let font = json!({
                "family": quote_families(&cx.css(id, "font-family")), "weight": cx.css(id, "font-weight"), "style": cx.css(id, "font-style"),
                "size": px(&cx.css(id, "font-size")), "ls": ls,
            });
            let mut font = font;
            let fvn = cx.css(id, "font-variant-numeric");
            if fvn != "normal" && !fvn.is_empty() {
                font["variant"] = json!(fvn);
            }
            let align = cx.css(id, "text-align");
            let pre = cx.css(id, "white-space").starts_with("pre");
            let stroke = blitz_paint::text_stroke(doc, id);
            let stroke_w = stroke.map(|x| x.0).unwrap_or(0.0);
            let tshadow = cx.css(id, "text-shadow");
            let fill = cx.css(id, "-webkit-text-fill-color");
            let color = cx.css(id, "color");
            let clip_text = cx.css(id, "background-clip") == "text" || cx.css(id, "-webkit-background-clip") == "text";
            // which of the element's own text nodes each line belongs to (keys `t<node>l<line>`, as the browser
            // snapshot numbers them): consume each node's characters in order
            let own: Vec<usize> = cx
                .node(id)
                .map(|n| {
                    n.children
                        .iter()
                        .filter_map(|&c| cx.node(c).and_then(|c| c.text_data()).map(|t| collapse_ws(&t.content).trim().chars().count()))
                        .filter(|&n| n > 0)
                        .collect()
                })
                .unwrap_or_default();
            let (mut ti, mut left, mut li) = (1usize, own.first().copied().unwrap_or(usize::MAX), 0usize);
            for s in v {
                let text = if pre { s.text.clone() } else { collapse_ws(&s.text).trim_end().to_string() };
                if text.trim().is_empty() {
                    continue;
                }
                if left == 0 && ti < own.len() {
                    ti += 1;
                    left = own[ti - 1];
                    li = 0;
                }
                left = left.saturating_sub(text.trim().chars().count());
                li += 1;
                let mut it = with(
                    &common,
                    json!({
                        "key": format!("{sig}|t{ti}l{li}"), "k": "text", "text": text,
                        "x": r4(s.x0 - r[0]), "y": r4(s.baseline - r[1]), "tw": r4(s.x1 - s.x0), "lh": r4(s.ascent + s.descent),
                        "font": font, "color": color, "fillColor": fill,
                    }),
                );
                if align != "start" && align != "left" {
                    it["align"] = json!(align);
                }
                if stroke_w > 0.0 {
                    let c = stroke
                        .map(|x| x.1.to_rgba8())
                        .map(|c| {
                            if c.a == 255 {
                                format!("rgb({}, {}, {})", c.r, c.g, c.b)
                            } else {
                                format!("rgba({}, {}, {}, {})", c.r, c.g, c.b, (c.a as f64 / 255.0 * 1000.0).round() / 1000.0)
                            }
                        })
                        .unwrap_or_default();
                    it["tstroke"] = json!({ "w": stroke_w, "c": c, "fill": fill });
                    // `paint-order: stroke` (or `markers stroke`): the stroke under the fill
                    if cx.css(id, "--nb-paint-order").split_whitespace().find(|w| *w == "fill" || *w == "stroke") == Some("stroke") {
                        it["tstroke"]["under"] = json!(true);
                    }
                }
                if tshadow != "none" && !tshadow.is_empty() {
                    it["tshadow"] = json!(tshadow);
                }
                if clip_text {
                    let bgi = cx.css(id, "background-image");
                    if bgi != "none" {
                        it["gradText"] = json!(bgi);
                    }
                    it["ebox"] = json!([r4(r[2]), r4(r[3])]);
                }
                items.push(it);
            }
        }
    }
    if let Some(p) = pend.take() {
        cx.mark3d(&mut items, p);
    }
    svg_records(&mut cx, &all, &hidden, &flat_of, &mut items, &mut shots);
    let body_bg = body_id.map(|b| cx.css(b, "background-color")).unwrap_or_default();
    let html_bg = cx.css(html_id, "background-color");
    let body_covers = body_id.is_some_and(|b| {
        let r = cx.rect(b);
        r[0] <= 0.5 && r[1] <= 0.5 && r[0] + r[2] >= cx.w - 0.5 && r[1] + r[3] >= cx.h - 0.5
    });
    let inline_clear = [Some(html_id), body_id].into_iter().flatten().any(|e| cx.attr(e, "style").is_some_and(|st| says_clear(&st.to_ascii_lowercase())));
    // a background image on html or body paints the whole page
    {
        let own = |c: &Ctx, id: NodeId| c.css(id, "background-image") != "none" || !clear(&c.css(id, "background-color"));
        let pick = if own(&cx, html_id) { Some(html_id) } else { body_id };
        if let Some(p) = pick {
            let bgi = cx.css(p, "background-image");
            if bgi != "none" {
                let name = if p == html_id { "html" } else { "body" };
                let bsz = cx.css(p, "background-size");
                let commas = split_top(&bgi, ',').len() - 1;
                let mut it = json!({ "key": format!("{name}|page-bg"), "k": "box", "w": cx.w, "h": cx.h, "rad": [0, 0, 0, 0], "bg": cx.css(p, "background-color"), "bgi": bgi,
                    "bgSize": bsz, "bgRepeat": cx.css(p, "background-repeat"), "bgPos": cx.css(p, "background-position"), "m": [1, 0, 0, 1, 0, 0], "op": 1, "z": 0 });
                if commas > 0
                    || bgi.contains("url(")
                    || bgi.contains("repeating-")
                    || bgi.contains("conic-")
                    || !bsz.split(", ").all(|z| ["auto", "auto auto", "100% 100%", "cover"].contains(&z))
                {
                    it["rasterBox"] = json!(format!("page {}", bgi.chars().take(30).collect::<String>()));
                    shots.raster.push((format!("{name}|page-bg"), "page-bg".into(), 1.0, None));
                }
                items.insert(0, it);
            }
        }
    }
    let _ = page_src;
    let mut flags: Vec<String> = cx.flags.into_iter().collect();
    flags.sort();
    Snapshot { items, flags, body_bg, html_bg, body_covers, inline_clear, shots, unsupported }
}

/// A page that declares html or body `background: transparent` is an overlay (capture-page.js `saysClear`), read
/// here from the page's own text.
pub fn says_transparent(src: &str) -> bool {
    let s = src.to_ascii_lowercase();
    let mut rest = s.as_str();
    while let Some(i) = rest.find('{') {
        let sel = &rest[..i];
        let sel = sel.rsplit(['}', '>', ';']).next().unwrap_or(sel);
        let Some(j) = rest[i..].find('}') else { break };
        let body = &rest[i + 1..i + j];
        let names_root = sel.split(',').any(|x| matches!(x.trim(), "html" | "body" | ":root"));
        if names_root && says_clear(body) {
            return true;
        }
        rest = &rest[i + j + 1..];
    }
    false
}

/// Declarations (lower case) that set the background to transparent.
fn says_clear(decls: &str) -> bool {
    decls.split(';').any(|d| {
        let d = d.trim().replace(' ', "");
        (d.starts_with("background:") || d.starts_with("background-color:")) && (d.contains("transparent") || (d.contains("rgba(") && d.contains(",0)")))
    })
}

fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut sp = false;
    for c in s.chars() {
        if c.is_whitespace() {
            if !sp {
                out.push(' ');
            }
            sp = true;
        } else {
            out.push(c);
            sp = false;
        }
    }
    out
}

fn split_top(s: &str, sep: char) -> Vec<String> {
    let mut out = vec![];
    let mut d = 0i32;
    let mut cur = String::new();
    for ch in s.chars() {
        if ch == '(' {
            d += 1;
        } else if ch == ')' {
            d -= 1;
        }
        if d == 0 && ch == sep {
            out.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    if !cur.trim().is_empty() || out.is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// font-family as browsers serialize it: names with spaces quoted
/// A footage slot's box this frame (`k: "slot"`): local box `w` x `h` mapped by `m`, corner radii, the CSS that
/// decides how the footage fills it, and anything on it that has no native form for footage (`refuse`).
fn slot_record(cx: &mut Ctx, id: NodeId, order: f64, name: &str) -> Value {
    let r = cx.rect(id);
    let m = cx.world(id) * Affine::translate((r[0], r[1]));
    let rad: Vec<f64> = ["top-left", "top-right", "bottom-right", "bottom-left"]
        .iter()
        .map(|c| {
            let v = cx.css(id, &format!("border-{c}-radius"));
            let p = v.split_whitespace().next().unwrap_or("0").to_string();
            r4(if p.ends_with('%') { px(&p) / 100.0 * r[2].min(r[3]) } else { px(&p) })
        })
        .collect();
    let vis = cx.css(id, "visibility") == "visible";
    let mut it = json!({
        "key": format!("{}|slot", cx.sig(id)), "k": "slot", "tag": "slot", "slot": name, "w": r4(r[2]), "h": r4(r[3]), "m": rm(m),
        "op": r4(if vis { cx.eff_opacity(id) } else { 0.0 }), "z": order, "rad": rad,
        "fit": cx.css(id, "object-fit"), "pos": cx.css(id, "object-position"),
    });
    if let Some(f) = cx.attr(id, "data-focus") {
        it["focus"] = json!(f);
    }
    if let Some((c, _)) = cx.clip_of(id) {
        it["clip"] = json!(c.map(r4));
    }
    let mut refuse = Vec::new();
    let filter = cx.css(id, "filter");
    if filter != "none" && !filter.is_empty() {
        it["filter"] = json!(filter);
    }
    for (p, what) in [("clip-path", "clip-path"), ("mask-image", "mask"), ("-webkit-mask-image", "mask"), ("backdrop-filter", "backdrop-filter")] {
        let v = cx.css(id, p);
        if v != "none" && !v.is_empty() {
            refuse.push(format!("{what} `{}`", v.chars().take(40).collect::<String>()));
        }
    }
    let up = cx.up_filter(id);
    if !up.is_empty() {
        refuse.push(format!("a filter on a parent ({})", up.chars().take(40).collect::<String>()));
    }
    if cx.css(id, "perspective") != "none" || cx.css(id, "transform-style") == "preserve-3d" || cx.css(id, "transform").contains("matrix3d") {
        refuse.push("CSS 3D".into());
    }
    let blend = cx.css(id, "mix-blend-mode");
    if blend != "normal" && !blend.is_empty() {
        it["blend"] = json!(blend);
    }
    if !refuse.is_empty() {
        it["refuse"] = json!(refuse);
    }
    it
}

/// A caption region (`data-captions`, `k: "slot"`, `tag: "captions"`): its box this frame and the text look its CSS
/// gives a word and the spoken word (read from the probes the engine put in it: `data-cap-probe="word"` /
/// `"active"`), plus the colour behind it (its own background, else the nearest painted ancestor's).
fn captions_record(cx: &mut Ctx, id: NodeId, order: f64, of: &str) -> Value {
    let r = cx.rect(id);
    let m = cx.world(id) * Affine::translate((r[0], r[1]));
    let look = |cx: &mut Ctx, e: NodeId| -> Value {
        let stroke = blitz_paint::text_stroke(cx.doc, e).map(|x| {
            let c = x.1.to_rgba8();
            json!({ "w": x.0, "c": format!("rgba({}, {}, {}, {})", c.r, c.g, c.b, (c.a as f64 / 255.0 * 1000.0).round() / 1000.0) })
        });
        json!({
            "family": quote_families(&cx.css(e, "font-family")), "weight": cx.css(e, "font-weight"), "style": cx.css(e, "font-style"),
            "size": px(&cx.css(e, "font-size")), "ls": cx.css(e, "letter-spacing"), "color": cx.css(e, "color"),
            "fill": cx.css(e, "-webkit-text-fill-color"), "transform": cx.css(e, "text-transform"), "shadow": cx.css(e, "text-shadow"),
            "stroke": stroke, "bg": cx.css(e, "background-color"), "align": cx.css(e, "text-align"), "lh": cx.css(e, "line-height"),
        })
    };
    let probe = |cx: &mut Ctx, kind: &str| -> Option<NodeId> {
        let kids: Vec<NodeId> = cx.node(id).map(|n| n.children.iter().copied().collect()).unwrap_or_default();
        kids.into_iter().find(|&c| cx.attr(c, "data-cap-probe").as_deref() == Some(kind))
    };
    let word_el = probe(cx, "word").unwrap_or(id);
    let word = look(cx, word_el);
    let active = probe(cx, "active").map(|p| look(cx, p));
    let mut behind = String::new();
    let mut cur = Some(id);
    while let Some(e) = cur {
        let bg = cx.css(e, "background-color");
        if !clear(&bg) {
            behind = bg;
            break;
        }
        cur = cx.parent_el(e);
    }
    let vis = cx.css(id, "visibility") == "visible";
    json!({
        "key": format!("{}|captions", cx.sig(id)), "k": "slot", "tag": "captions", "captions": of, "w": r4(r[2]), "h": r4(r[3]), "m": rm(m),
        "op": r4(if vis { cx.eff_opacity(id) } else { 0.0 }), "z": order + 0.5, "word": word, "active": active, "behind": behind,
        "words": cx.attr(id, "data-words"), "lines": cx.attr(id, "data-lines"),
    })
}

fn quote_families(s: &str) -> String {
    split_top(s, ',')
        .into_iter()
        .map(|f| if f.contains(' ') && !f.starts_with('"') && !f.starts_with('\'') { format!("\"{f}\"") } else { f })
        .collect::<Vec<_>>()
        .join(", ")
}

// ---------------------------------------------------------------- SVG (capture-page.js svgRecord)

const SVG_SHAPES: &[&str] = &["rect", "circle", "ellipse", "line", "polyline", "polygon", "path", "text", "image", "use"];
const SVG_CONTAINERS_SKIP: &[&str] = &["defs", "clipPath", "clippath", "mask", "pattern", "marker", "symbol"];

fn parse_transform_list(s: &str) -> Affine {
    let mut m = Affine::IDENTITY;
    let mut rest = s;
    while let Some(open) = rest.find('(') {
        let name = rest[..open].trim().trim_start_matches(',').trim();
        let Some(close) = rest[open..].find(')') else { break };
        let args: Vec<f64> =
            rest[open + 1..open + close].split(|c: char| c == ',' || c.is_whitespace()).filter(|x| !x.is_empty()).filter_map(|x| x.parse().ok()).collect();
        let g = |i: usize, d: f64| args.get(i).copied().unwrap_or(d);
        let t = match name {
            "matrix" if args.len() >= 6 => Affine::new([args[0], args[1], args[2], args[3], args[4], args[5]]),
            "translate" => Affine::translate((g(0, 0.0), g(1, 0.0))),
            "scale" => Affine::scale_non_uniform(g(0, 1.0), g(1, g(0, 1.0))),
            "rotate" => {
                let a = g(0, 0.0).to_radians();
                if args.len() >= 3 {
                    Affine::translate((args[1], args[2])) * Affine::rotate(a) * Affine::translate((-args[1], -args[2]))
                } else {
                    Affine::rotate(a)
                }
            }
            "skewX" => Affine::new([1.0, 0.0, g(0, 0.0).to_radians().tan(), 1.0, 0.0, 0.0]),
            "skewY" => Affine::new([1.0, g(0, 0.0).to_radians().tan(), 0.0, 1.0, 0.0, 0.0]),
            _ => Affine::IDENTITY,
        };
        m *= t;
        rest = &rest[open + close + 1..];
    }
    m
}

/// a CSS computed transform ("matrix(a, b, c, d, e, f)" / "none")
fn css_matrix(s: &str) -> Option<Affine> {
    let s = s.trim();
    if s == "none" || s.is_empty() {
        return None;
    }
    if s.starts_with("matrix(") { Some(parse_transform_list(s)) } else { None }
}

fn num_attr(cx: &Ctx, id: NodeId, k: &str, rel: f64) -> f64 {
    let v = cx.attr(id, k).unwrap_or_default();
    let v = v.trim();
    if let Some(p) = v.strip_suffix('%') { p.trim().parse::<f64>().map(|x| x / 100.0 * rel).unwrap_or(0.0) } else { px(v) }
}

impl<'a> Ctx<'a> {
    fn svg_tag(&self, id: NodeId) -> String {
        self.node(id).and_then(|n| n.element_data()).map(|e| e.name.local.to_string()).unwrap_or_default()
    }
    /// the outermost <svg> of an SVG element
    fn svg_root(&self, id: NodeId) -> Option<NodeId> {
        let mut root = None;
        let mut p = Some(id);
        while let Some(q) = p {
            if !self.is_svg(q) {
                break;
            }
            if self.svg_tag(q) == "svg" {
                root = Some(q);
            }
            p = self.parent_el(q);
        }
        root
    }
    /// (viewBox size for percentages, user space -> the element's viewport box)
    fn viewbox(&self, id: NodeId, w: f64, h: f64) -> ((f64, f64), Affine) {
        let vb: Vec<f64> = self
            .attr(id, "viewBox")
            .unwrap_or_default()
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|x| !x.is_empty())
            .filter_map(|x| x.parse().ok())
            .collect();
        if vb.len() != 4 || vb[2] <= 0.0 || vb[3] <= 0.0 {
            return ((w, h), Affine::IDENTITY);
        }
        let par = self.attr(id, "preserveAspectRatio").unwrap_or_default();
        let (sx, sy) = (w / vb[2], h / vb[3]);
        if par.trim() == "none" {
            return ((vb[2], vb[3]), Affine::scale_non_uniform(sx, sy) * Affine::translate((-vb[0], -vb[1])));
        }
        let s = if par.contains("slice") { sx.max(sy) } else { sx.min(sy) };
        let al = par.split_whitespace().next().unwrap_or("xMidYMid");
        let fx = if al.contains("xMin") {
            0.0
        } else if al.contains("xMax") {
            1.0
        } else {
            0.5
        };
        let fy = if al.contains("YMin") {
            0.0
        } else if al.contains("YMax") {
            1.0
        } else {
            0.5
        };
        let tx = (w - vb[2] * s) * fx;
        let ty = (h - vb[3] * s) * fy;
        ((vb[2], vb[3]), Affine::translate((tx, ty)) * Affine::scale(s) * Affine::translate((-vb[0], -vb[1])))
    }
    /// user space of an SVG element -> stage (getScreenCTM), and the viewBox size its percentages resolve against
    fn svg_ctm(&mut self, id: NodeId) -> (Affine, (f64, f64)) {
        let tag = self.svg_tag(id);
        let parent = self.parent_el(id);
        let outer = tag == "svg" && parent.is_none_or(|p| !self.is_svg(p));
        let own = {
            let a = self.attr(id, "transform").map(|t| parse_transform_list(&t));
            let c = css_matrix(&self.css(id, "transform"));
            match (a, c) {
                (_, Some(c)) => c,
                (Some(a), None) => a,
                _ => Affine::IDENTITY,
            }
        };
        if outer {
            let r = self.rect(id);
            let (vbs, vbm) = self.viewbox(id, r[2], r[3]);
            return (self.world(id) * Affine::translate((r[0], r[1])) * vbm, vbs);
        }
        let (pm, pvb) = match parent {
            Some(p) => self.svg_ctm(p),
            None => (Affine::IDENTITY, (self.w, self.h)),
        };
        if tag == "svg" {
            let (x, y) = (num_attr(self, id, "x", pvb.0), num_attr(self, id, "y", pvb.1));
            let w = self.attr(id, "width").map(|_| num_attr(self, id, "width", pvb.0)).unwrap_or(pvb.0);
            let h = self.attr(id, "height").map(|_| num_attr(self, id, "height", pvb.1)).unwrap_or(pvb.1);
            let (vbs, vbm) = self.viewbox(id, w, h);
            return (pm * Affine::translate((x, y)) * vbm, vbs);
        }
        (pm * own, pvb)
    }
    fn svg_opacity(&self, id: NodeId) -> f64 {
        let mut op = 1.0;
        let mut p = Some(id);
        while let Some(q) = p {
            if self.tag(q) == "html" {
                break;
            }
            op *= self.css(q, "opacity").parse::<f64>().unwrap_or(1.0);
            p = self.parent_el(q);
        }
        op
    }
    fn gradient(&self, gid: &str, bbox: Option<[f64; 4]>) -> Value {
        let Some(g) = self.find_id(gid) else { return Value::Null };
        let tag = self.svg_tag(g).to_ascii_lowercase();
        if tag != "lineargradient" && tag != "radialgradient" {
            return json!({ "kind": tag });
        }
        // stops, following href
        let mut sg = Some(g);
        let mut guard = 0;
        let has_stop = |c: &Ctx, n: NodeId| c.node(n).is_some_and(|n| n.children.iter().any(|&k| c.svg_tag(k) == "stop"));
        while let Some(q) = sg {
            if has_stop(self, q) || guard > 5 {
                break;
            }
            guard += 1;
            sg = self.attr(q, "href").or_else(|| self.attr(q, "xlink:href")).and_then(|h| self.find_id(h.trim_start_matches('#')));
        }
        let stops: Vec<Value> = sg
            .and_then(|q| self.node(q))
            .map(|n| {
                n.children
                    .iter()
                    .copied()
                    .filter(|&k| self.svg_tag(k) == "stop")
                    .map(|k| {
                        let off = self.attr(k, "offset").unwrap_or_else(|| "0".into());
                        let off = if let Some(p) = off.trim().strip_suffix('%') { px(p) / 100.0 } else { px(&off) };
                        let col = {
                            let c = self.css(k, "stop-color");
                            if c.is_empty() { self.attr(k, "stop-color").unwrap_or_else(|| "black".into()) } else { c }
                        };
                        let so = {
                            let c = self.css(k, "stop-opacity");
                            if c.is_empty() { self.attr(k, "stop-opacity").unwrap_or_else(|| "1".into()) } else { c }
                        };
                        json!([off.clamp(0.0, 1.0), col, so.trim().parse::<f64>().unwrap_or(1.0)])
                    })
                    .collect()
            })
            .unwrap_or_default();
        let units = self.attr(g, "gradientUnits").unwrap_or_else(|| "objectBoundingBox".into());
        let a = |n: &str, d: f64| self.attr(g, n).map(|v| if let Some(p) = v.trim().strip_suffix('%') { px(p) / 100.0 } else { px(&v) }).unwrap_or(d);
        let mut rec = json!({ "kind": if tag == "lineargradient" { "linear" } else { "radial" }, "units": units, "stops": stops });
        if let Some(gt) = self.attr(g, "gradientTransform") {
            rec["gt"] = json!(gt);
        }
        if let Some(sp) = self.attr(g, "spreadMethod") {
            rec["spread"] = json!(sp);
        }
        if tag == "lineargradient" {
            for (k, d) in [("x1", 0.0), ("y1", 0.0), ("x2", 1.0), ("y2", 0.0)] {
                rec[k] = json!(a(k, d));
            }
        } else {
            for (k, d) in [("cx", 0.5), ("cy", 0.5), ("r", 0.5)] {
                rec[k] = json!(a(k, d));
            }
            if self.attr(g, "fx").is_some() {
                rec["fx"] = json!(a("fx", 0.5));
            }
            if self.attr(g, "fy").is_some() {
                rec["fy"] = json!(a("fy", 0.5));
            }
        }
        if let (true, Some(b)) = (units == "objectBoundingBox", bbox) {
            {
                rec["bbox"] = json!(b.map(r4));
            }
        }
        rec
    }
    fn find_id(&self, want: &str) -> Option<NodeId> {
        self.doc.get_element_by_id(want)
    }
}

fn url_id(v: &str) -> Option<String> {
    let i = v.find("url(")?;
    let rest = &v[i + 4..];
    let j = rest.find(')')?;
    let inner = rest[..j].trim().trim_matches(|c| c == '"' || c == '\'');
    inner.rsplit_once('#').map(|(_, id)| id.to_string())
}

/// SVG shape records for every SVG graphics element (and flat items for the SVG effects replay cannot draw).
fn svg_records(cx: &mut Ctx, all: &[NodeId], hidden: &HashSet<NodeId>, flat_html: &HashMap<NodeId, NodeId>, items: &mut Vec<Value>, shots: &mut Shots) {
    let mut flat_done: HashSet<NodeId> = HashSet::new();
    // CSS 3D: a shape's items lie in its outer <svg>'s plane
    let mut pend: Option<(usize, NodeId, bool)> = None;
    for (idx, &id) in all.iter().enumerate() {
        if let Some(p) = pend.take() {
            cx.mark3d(items, p);
        }
        if !cx.is_svg(id) {
            continue;
        }
        if let Some(root) = cx.svg_root(id) {
            pend = Some((items.len(), root, false));
        }
        let tag = cx.svg_tag(id);
        if !SVG_SHAPES.contains(&tag.as_str()) {
            continue;
        }
        // inside defs / clipPath / mask / pattern / marker / symbol: not drawn here
        let mut p = cx.parent_el(id);
        let mut skip = false;
        let mut chain = vec![id];
        while let Some(q) = p {
            if !cx.is_svg(q) {
                break;
            }
            if SVG_CONTAINERS_SKIP.contains(&cx.svg_tag(q).as_str()) {
                skip = true;
                break;
            }
            chain.push(q);
            p = cx.parent_el(q);
        }
        if skip {
            continue;
        }
        let Some(root) = cx.svg_root(id) else { continue };
        if hidden.contains(&root) || flat_html.contains_key(&root) || !all.contains(&root) {
            continue;
        }
        // any ancestor (inside the svg or outside it) hidden
        let mut q = Some(id);
        let mut gone = false;
        while let Some(n) = q {
            if hidden.contains(&n) || cx.css(n, "display") == "none" {
                gone = true;
                break;
            }
            q = cx.parent_el(n);
        }
        if gone {
            continue;
        }
        // flat roots: SVG effects replay has no native form for (outermost in the svg first)
        let mut flat: Option<(NodeId, String)> = None;
        for &e in chain.iter().rev() {
            let et = cx.svg_tag(e);
            let has_filter_url = {
                let f = cx.css(e, "filter");
                f.contains("url(") || cx.attr(e, "filter").is_some_and(|a| a.contains("url("))
            };
            let has_mask = {
                let m = cx.css(e, "mask");
                (!m.is_empty() && m != "none") || cx.attr(e, "mask").is_some_and(|a| a.contains("url("))
            };
            let has_complex_clip = {
                let c = cx.css(e, "clip-path");
                c != "none" && !c.is_empty() && simple_rect_clip(cx, e).is_none()
            };
            let why = if et == "image" {
                Some("svg image".to_string())
            } else if has_filter_url {
                Some("svg filter".into())
            } else if has_mask {
                Some("svg mask".into())
            } else if radial_on_oblong(cx, e) {
                Some("svg radial gradient on an oblong shape".into())
            } else if has_complex_clip {
                Some("svg clip-path".into())
            } else if ["fill", "stroke"].iter().any(|p| url_id(&cx.css(e, p)).and_then(|g| cx.find_id(&g)).is_some_and(|g| cx.svg_tag(g) == "pattern")) {
                Some("svg pattern fill".into())
            } else {
                None
            };
            if let Some(w) = why {
                flat = Some((e, w));
                break;
            }
        }
        if let Some((fr, why)) = flat {
            if flat_done.insert(fr) && cx.svg_opacity(fr) > 0.001 {
                let key = format!("{}|flat", cx.sig(fr));
                let z = all.iter().position(|&x| x == fr).map(|i| i + 1).unwrap_or(idx + 1);
                shots.flat.push((key.clone(), cx.sig(fr), fr));
                items.push(json!({ "key": key, "k": "raster", "tag": "flat", "flat": why, "w": cx.w, "h": cx.h, "m": [1, 0, 0, 1, 0, 0], "op": 1, "z": z }));
            }
            continue;
        }
        if cx.css(id, "visibility") != "visible" {
            continue;
        }
        let op = cx.svg_opacity(id);
        if op <= 0.001 {
            continue;
        }
        let (mut m, vbs) = cx.svg_ctm(id);
        let mut gtag = tag.clone();
        let mut gid = id;
        if tag == "use" {
            let Some(r) = cx.attr(id, "href").or_else(|| cx.attr(id, "xlink:href")).and_then(|h| cx.find_id(h.trim_start_matches('#'))) else { continue };
            let rt = cx.svg_tag(r);
            if !["rect", "circle", "ellipse", "line", "polyline", "polygon", "path"].contains(&rt.as_str()) {
                continue;
            }
            m *= Affine::translate((num_attr(cx, id, "x", vbs.0), num_attr(cx, id, "y", vbs.1)));
            if let Some(t) = cx.attr(r, "transform") {
                m *= parse_transform_list(&t);
            }
            gtag = rt;
            gid = r;
        }
        let sig_id = cx.sig(id);
        let n = |k: &str, rel: f64| num_attr(cx, gid, k, rel);
        let mut rec = json!({ "key": format!("{sig_id}|svg"), "k": "svg", "tag": gtag, "m": rm(m), "op": r4(op), "z": idx + 1 });
        let mut bbox: Option<[f64; 4]> = None;
        let mut d_for_len: Option<String> = None;
        match gtag.as_str() {
            "rect" => {
                let (x, y, w, h) = (n("x", vbs.0), n("y", vbs.1), n("width", vbs.0), n("height", vbs.1));
                let rx = {
                    let a = n("rx", vbs.0);
                    if a > 0.0 { a } else { n("ry", vbs.1) }
                };
                rec["rect"] = json!([x, y, w, h].map(r4));
                rec["rx"] = json!(r4(rx));
                bbox = Some([x, y, w, h]);
            }
            "circle" | "ellipse" => {
                let (cxv, cyv) = (n("cx", vbs.0), n("cy", vbs.1));
                let (rx, ry) = if gtag == "circle" {
                    let r = n("r", (vbs.0.hypot(vbs.1)) / std::f64::consts::SQRT_2);
                    (r, r)
                } else {
                    (n("rx", vbs.0), n("ry", vbs.1))
                };
                rec["ellipse"] = json!([cxv, cyv, rx, ry].map(r4));
                bbox = Some([cxv - rx, cyv - ry, 2.0 * rx, 2.0 * ry]);
            }
            "line" => {
                let d = format!("M{} {}L{} {}", r4(n("x1", vbs.0)), r4(n("y1", vbs.1)), r4(n("x2", vbs.0)), r4(n("y2", vbs.1)));
                d_for_len = Some(d.clone());
                rec["d"] = json!(d);
            }
            "polyline" | "polygon" => {
                let v: Vec<f64> = cx
                    .attr(gid, "points")
                    .unwrap_or_default()
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter(|x| !x.is_empty())
                    .filter_map(|x| x.parse().ok())
                    .collect();
                let pts: Vec<String> = v.chunks(2).filter(|c| c.len() == 2).map(|c| format!("{} {}", r4(c[0]), r4(c[1]))).collect();
                let d = format!("M{}{}", pts.join("L"), if gtag == "polygon" { "Z" } else { "" });
                d_for_len = Some(d.clone());
                rec["d"] = json!(d);
            }
            "path" => {
                let d = cx.attr(gid, "d").unwrap_or_default();
                if d.len() > 150_000 {
                    rec["heavy"] = json!(true);
                }
                d_for_len = Some(d.clone());
                rec["d"] = json!(d);
            }
            _ => {}
        }
        if let Some(Ok(bp)) = d_for_len.as_deref().map(kurbo::BezPath::from_svg) {
            {
                use kurbo::Shape;
                let b = bp.bounding_box();
                bbox = Some([b.x0, b.y0, b.width(), b.height()]);
            }
        }
        let paint = |cx: &Ctx, prop: &str| -> Value {
            let v = cx.css(id, prop);
            if v.is_empty() || v == "none" {
                return Value::Null;
            }
            match url_id(&v) {
                Some(g) => json!({ "grad": cx.gradient(&g, bbox) }),
                None => json!(v),
            }
        };
        let mut fill = paint(cx, "fill");
        let mut stroke = paint(cx, "stroke");
        if let Some(g) = fill.get("grad").cloned() {
            rec["grad"] = g;
            fill = json!("grad");
        }
        if let Some(g) = stroke.get("grad").cloned() {
            rec["sgrad"] = g;
            stroke = json!("grad");
        }
        rec["fill"] = fill;
        rec["stroke"] = stroke;
        rec["fillOp"] = json!(r4(cx.css(id, "fill-opacity").parse::<f64>().unwrap_or(1.0)));
        let fr = cx.css(id, "fill-rule");
        if fr != "nonzero" && !fr.is_empty() {
            rec["fillRule"] = json!(fr);
        }
        rec["strokeOp"] = json!(r4(cx.css(id, "stroke-opacity").parse::<f64>().unwrap_or(1.0)));
        let mut sw = px(&cx.css(id, "stroke-width"));
        if cx.css(id, "vector-effect") == "non-scaling-stroke" {
            let c = m.as_coeffs();
            let sc = (c[0] * c[3] - c[1] * c[2]).abs().sqrt();
            if sc > 0.0 {
                sw /= sc;
            }
        }
        rec["sw"] = json!(r4(sw));
        rec["cap"] = json!(cx.css(id, "stroke-linecap"));
        rec["join"] = json!(cx.css(id, "stroke-linejoin"));
        // dashes written in pathLength units -> real lengths
        let plen = cx
            .attr(gid, "pathLength")
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| *v > 0.0)
            .and_then(|pl| {
                d_for_len.as_ref().and_then(|d| kurbo::BezPath::from_svg(d).ok()).map(|bp| {
                    use kurbo::ParamCurveArclen;
                    bp.segments().map(|s| s.arclen(0.01)).sum::<f64>() / pl
                })
            })
            .unwrap_or(1.0);
        let dash = cx.css(id, "stroke-dasharray");
        if dash != "none" && !dash.is_empty() {
            rec["dash"] = json!(if plen == 1.0 {
                dash
            } else {
                dash.split(|c: char| c == ',' || c.is_whitespace())
                    .filter(|x| !x.is_empty())
                    .map(|x| r4(px(x) * plen).to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            });
        }
        rec["dashOff"] = json!(px(&cx.css(id, "stroke-dashoffset")) * plen);
        let f = cx.css(id, "filter");
        if f != "none" && !f.is_empty() {
            rec["filter"] = json!(f);
        }
        let fu = cx.up_filter(id);
        if !fu.is_empty() {
            rec["filterUp"] = json!(fu);
        }
        let bl = cx.css(id, "mix-blend-mode");
        if bl != "normal" && !bl.is_empty() {
            rec["blend"] = json!(bl);
        }
        if ["marker-start", "marker-mid", "marker-end"].iter().any(|k| {
            let v = cx.css(id, k);
            !v.is_empty() && v != "none"
        }) {
            rec["markers"] = json!(true);
        }
        // clips: simple user-space rect clip-paths (self and svg ancestors), the outer svg's viewport, HTML ancestors
        let mut cps = vec![];
        for &e in chain.iter() {
            if let Some(p) = simple_rect_clip(cx, e) {
                cps.push(p);
            }
        }
        if !cps.is_empty() {
            rec["cps"] = json!(cps);
        }
        let mut c = cx.clip_of(root).map(|x| x.0);
        if cx.css(root, "overflow-x") != "visible" {
            let r = cx.rect(root);
            let wm = cx.world(root);
            let a = wm * kurbo::Point::new(r[0], r[1]);
            let b = wm * kurbo::Point::new(r[0] + r[2], r[1] + r[3]);
            let bb = [a.x.min(b.x), a.y.min(b.y), a.x.max(b.x), a.y.max(b.y)];
            c = Some(match c {
                Some(c) => [c[0].max(bb[0]), c[1].max(bb[1]), c[2].min(bb[2]), c[3].min(bb[3])],
                None => bb,
            });
        }
        if gtag == "text" {
            let txt = collapse_ws(&text_content(cx, id)).trim().to_string();
            if txt.is_empty() {
                continue;
            }
            let size = px(&cx.css(id, "font-size"));
            let ls = {
                let l = cx.css(id, "letter-spacing");
                if l == "normal" { 0.0 } else { px(&l) }
            };
            let family = quote_families(&cx.css(id, "font-family"));
            let weight = cx.css(id, "font-weight");
            let style = cx.css(id, "font-style");
            let tt = cx.css(id, "text-transform");
            let first_tspan_pos = cx
                .node(id)
                .and_then(|nd| nd.children.iter().copied().find(|&k| cx.svg_tag(k) == "tspan" && (cx.attr(k, "x").is_some() || cx.attr(k, "y").is_some())));
            let tspans: Vec<NodeId> = cx.node(id).map(|nd| nd.children.iter().copied().filter(|&k| cx.svg_tag(k) == "tspan").collect()).unwrap_or_default();
            let positioned = tspans.iter().any(|&k| cx.attr(k, "x").is_some() || cx.attr(k, "y").is_some() || cx.attr(k, "dy").is_some());
            let anchor = cx.text_anchor(id);
            let start = |cx: &Ctx, s: &str, x: f64, anchor: &str, fam: &str, w: &str, sz: f64| -> f64 {
                let width = measure(cx, s, fam, w, sz, ls);
                match anchor {
                    "middle" => x - width / 2.0,
                    "end" => x - width,
                    _ => x,
                }
            };
            let font = json!({ "family": family, "weight": weight, "style": style, "size": size, "ls": ls });
            let x0 = {
                let v = cx.attr(id, "x").unwrap_or_default();
                px(v.split(|c: char| c == ',' || c.is_whitespace()).next().unwrap_or("0"))
            };
            let y0 = {
                let v = cx.attr(id, "y").unwrap_or_default();
                px(v.split(|c: char| c == ',' || c.is_whitespace()).next().unwrap_or("0"))
            };
            let _ = first_tspan_pos;
            if positioned {
                let (mut x, mut y) = (x0, y0);
                for (i, &k) in tspans.iter().enumerate() {
                    let s = collapse_ws(&text_content(cx, k)).trim().to_string();
                    if let Some(v) = cx.attr(k, "x") {
                        x = px(&v);
                    }
                    if let Some(v) = cx.attr(k, "y") {
                        y = px(&v);
                    }
                    if let Some(v) = cx.attr(k, "dy") {
                        y += px(&v);
                    }
                    if s.is_empty() {
                        continue;
                    }
                    let ksz = px(&cx.css(k, "font-size"));
                    let kw = cx.css(k, "font-weight");
                    let ka = cx.text_anchor(k);
                    let mut r = rec.clone();
                    r["key"] = json!(format!("{}s{}", rec["key"].as_str().unwrap_or(""), i));
                    r["text"] = json!(text_transform(&s, &tt));
                    r["x"] = json!(r4(start(cx, &s, x, &ka, &family, &kw, ksz)));
                    r["y"] = json!(r4(y));
                    r["multiTspan"] = json!(true);
                    let fill = cx.css(k, "fill");
                    if url_id(&fill).is_none() && fill != "none" {
                        r["fill"] = json!(fill);
                    }
                    r["font"] = json!({ "family": family, "weight": kw, "style": style, "size": ksz, "ls": ls });
                    if let Some(c) = c {
                        r["clip"] = json!(c.map(r4));
                    }
                    items.push(r);
                }
                continue;
            }
            rec["text"] = json!(text_transform(&txt, &tt));
            rec["x"] = json!(r4(start(cx, &txt, x0, &anchor, &family, &weight, size)));
            rec["y"] = json!(r4(y0));
            rec["font"] = font;
            if tspans.iter().any(|&k| cx.css(k, "fill") != cx.css(id, "fill")) {
                rec["mixedFill"] = json!(true);
            }
        }
        if let Some(c) = c {
            rec["clip"] = json!(c.map(r4));
        }
        if rec.get("heavy").is_some() {
            // too big for one native shape: drawn as an image instead (the browser capture rasterizes it too)
            let key = format!("{}|flat", cx.sig(id));
            shots.flat.push((key.clone(), cx.sig(id), id));
            items.push(json!({ "key": key, "k": "raster", "tag": "flat", "flat": "heavy svg path", "w": cx.w, "h": cx.h, "m": [1, 0, 0, 1, 0, 0], "op": 1, "z": idx + 1 }));
            continue;
        }
        items.push(rec);
    }
    if let Some(p) = pend.take() {
        cx.mark3d(items, p);
    }
}

fn text_content(cx: &Ctx, id: NodeId) -> String {
    let mut out = String::new();
    fn go(cx: &Ctx, id: NodeId, out: &mut String) {
        let Some(n) = cx.node(id) else { return };
        if let Some(t) = n.text_data() {
            out.push_str(&t.content);
        }
        for &c in n.children.iter() {
            go(cx, c, out);
        }
    }
    go(cx, id, &mut out);
    out
}

fn text_transform(s: &str, tt: &str) -> String {
    match tt {
        "uppercase" => s.to_uppercase(),
        "lowercase" => s.to_lowercase(),
        _ => s.to_string(),
    }
}

/// a clip-path url(#id) whose <clipPath> is one plain user-space <rect>: that rectangle in stage space
fn simple_rect_clip(cx: &mut Ctx, e: NodeId) -> Option<Value> {
    let v = cx.css(e, "clip-path");
    let id = url_id(&v)?;
    let cp = cx.find_id(&id)?;
    if !cx.svg_tag(cp).eq_ignore_ascii_case("clippath") {
        return None;
    }
    if cx.attr(cp, "clipPathUnits").is_some_and(|u| u != "userSpaceOnUse") || cx.attr(cp, "transform").is_some() {
        return None;
    }
    let kids: Vec<NodeId> = cx.node(cp)?.children.iter().copied().filter(|&k| cx.node(k).is_some_and(|n| n.is_element())).collect();
    if kids.len() != 1 || cx.svg_tag(kids[0]) != "rect" || cx.attr(kids[0], "transform").is_some() {
        return None;
    }
    let (m, vbs) = cx.svg_ctm(e);
    let r = kids[0];
    let (x, y, w, h) = (num_attr(cx, r, "x", vbs.0), num_attr(cx, r, "y", vbs.1), num_attr(cx, r, "width", vbs.0), num_attr(cx, r, "height", vbs.1));
    let pts: Vec<f64> = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)]
        .iter()
        .flat_map(|&(a, b)| {
            let p = m * kurbo::Point::new(a, b);
            [r4(p.x), r4(p.y)]
        })
        .collect();
    Some(json!({ "pts": pts }))
}

/// width of a text run in the document's fonts (Parley), for SVG text-anchor
fn measure(cx: &Ctx, s: &str, family: &str, weight: &str, size: f64, ls: f64) -> f64 {
    use parley::{FontFamily, FontWeight, StyleProperty};
    let fcx = cx.doc.font_context();
    let Ok(mut fcx) = fcx.lock() else { return 0.0 };
    let mut lcx: parley::LayoutContext<()> = parley::LayoutContext::new();
    let mut b = lcx.ranged_builder(&mut fcx, s, 1.0, true);
    let fam = family.replace('"', "'");
    b.push_default(StyleProperty::FontFamily(FontFamily::Source(fam.as_str().into())));
    b.push_default(StyleProperty::FontSize(size as f32));
    b.push_default(StyleProperty::FontWeight(FontWeight::new(weight.parse::<f32>().unwrap_or(400.0))));
    b.push_default(StyleProperty::LetterSpacing(ls as f32));
    let mut layout = b.build(s);
    layout.break_all_lines(None);
    layout.full_width() as f64
}

/// an objectBoundingBox radial gradient on a shape that is not square: the browser draws an oval, replay a circle
fn radial_on_oblong(cx: &mut Ctx, e: NodeId) -> bool {
    for prop in ["fill", "stroke"] {
        let v = cx.css(e, prop);
        let Some(g) = url_id(&v).and_then(|g| cx.find_id(&g)) else { continue };
        if !cx.svg_tag(g).eq_ignore_ascii_case("radialGradient") || cx.attr(g, "gradientUnits").is_some_and(|u| u != "objectBoundingBox") {
            continue;
        }
        let tag = cx.svg_tag(e);
        let (_, vbs) = cx.svg_ctm(e);
        let (w, h) = match tag.as_str() {
            "rect" => (num_attr(cx, e, "width", vbs.0), num_attr(cx, e, "height", vbs.1)),
            "ellipse" => (num_attr(cx, e, "rx", vbs.0), num_attr(cx, e, "ry", vbs.1)),
            "path" | "polygon" | "polyline" => {
                let d = if tag == "path" { cx.attr(e, "d").unwrap_or_default() } else { format!("M{}", cx.attr(e, "points").unwrap_or_default()) };
                match kurbo::BezPath::from_svg(&d) {
                    Ok(bp) => {
                        use kurbo::Shape;
                        let b = bp.bounding_box();
                        (b.width(), b.height())
                    }
                    Err(_) => (0.0, 0.0),
                }
            }
            _ => (1.0, 1.0),
        };
        if (w - h).abs() > 1.0 {
            return true;
        }
    }
    false
}

/// a computed length: px, %, calc(% +- px) against `rf`
fn css_len(v: &str, rf: f64) -> Option<f64> {
    let v = v.trim();
    if let Some(inner) = v.strip_prefix("calc(").and_then(|x| x.strip_suffix(')')) {
        let mut total = 0.0;
        let mut sign = 1.0;
        for tok in inner.split_whitespace() {
            match tok {
                "+" => sign = 1.0,
                "-" => sign = -1.0,
                t => total += sign * css_len(t, rf)?,
            }
        }
        return Some(total);
    }
    if let Some(p) = v.strip_suffix('%') {
        return p.parse::<f64>().ok().map(|x| x * rf / 100.0);
    }
    let n = v.strip_suffix("px").unwrap_or(v);
    n.parse::<f64>().ok()
}

/// a CSS basic shape on a w x h box -> (cubic outline?, points), local box space (capture-page.js basicShape)
fn basic_shape(s: &str, w: f64, h: f64) -> Option<(bool, Vec<f64>)> {
    let s = s.trim().trim_end_matches(" border-box");
    let open = s.find('(')?;
    let name = &s[..open];
    let body = s.get(open + 1..s.len().checked_sub(1)?)?;
    let kw = |x: &str| match x {
        "left" | "top" => "0%".to_string(),
        "center" => "50%".into(),
        "right" | "bottom" => "100%".into(),
        o => o.to_string(),
    };
    const K: f64 = 0.5522847498;
    let ellipse = |cx: f64, cy: f64, rx: f64, ry: f64| -> Vec<f64> {
        vec![
            cx,
            cy - ry,
            cx + K * rx,
            cy - ry,
            cx + rx,
            cy - K * ry,
            cx + rx,
            cy,
            cx + rx,
            cy + K * ry,
            cx + K * rx,
            cy + ry,
            cx,
            cy + ry,
            cx - K * rx,
            cy + ry,
            cx - rx,
            cy + K * ry,
            cx - rx,
            cy,
            cx - rx,
            cy - K * ry,
            cx - K * rx,
            cy - ry,
            cx,
            cy - ry,
        ]
    };
    match name {
        "inset" => {
            let (a, round) = match body.split_once(" round ") {
                Some((a, r)) => (a, Some(r)),
                None => (body, None),
            };
            let t: Vec<String> = split_top(a, ' ').into_iter().filter(|x| !x.is_empty()).collect();
            let g = |i: usize| t.get(i).map(|x| x.as_str());
            let tt = [g(0)?, g(1).or(g(0))?, g(2).or(g(0))?, g(3).or(g(1)).or(g(0))?];
            let (it, ir, ib, il) = (css_len(tt[0], h)?, css_len(tt[1], w)?, css_len(tt[2], h)?, css_len(tt[3], w)?);
            let (x0, y0) = (il, it);
            let (x1, y1) = ((w - ir).max(x0), (h - ib).max(y0));
            match round {
                None => Some((false, vec![x0, y0, x1, y0, x1, y1, x0, y1])),
                Some(r) if !r.contains('/') => {
                    let q: Vec<String> = split_top(r, ' ').into_iter().filter(|x| !x.is_empty()).collect();
                    let qg = |i: usize| q.get(i).cloned();
                    let qq = [qg(0)?, qg(1).or(qg(0))?, qg(2).or(qg(0))?, qg(3).or(qg(1)).or(qg(0))?];
                    let lim = (x1 - x0).min(y1 - y0) / 2.0;
                    let rr: Vec<f64> = qq.iter().map(|v| css_len(v, w.min(h)).map(|x| x.max(0.0).min(lim))).collect::<Option<_>>()?;
                    let (a1, a2, a3, a4) = (rr[0], rr[1], rr[2], rr[3]);
                    let l = |ax: f64, ay: f64, bx: f64, by: f64| [ax, ay, bx, by, bx, by];
                    let c = |ax: f64, ay: f64, bx: f64, by: f64, cx: f64, cy: f64| [ax, ay, bx, by, cx, cy];
                    let mut v = vec![x0 + a1, y0];
                    v.extend(l(x0 + a1, y0, x1 - a2, y0));
                    v.extend(c(x1 - a2 + K * a2, y0, x1, y0 + a2 - K * a2, x1, y0 + a2));
                    v.extend(l(x1, y0 + a2, x1, y1 - a3));
                    v.extend(c(x1, y1 - a3 + K * a3, x1 - a3 + K * a3, y1, x1 - a3, y1));
                    v.extend(l(x1 - a3, y1, x0 + a4, y1));
                    v.extend(c(x0 + a4 - K * a4, y1, x0, y1 - a4 + K * a4, x0, y1 - a4));
                    v.extend(l(x0, y1 - a4, x0, y0 + a1));
                    v.extend(c(x0, y0 + a1 - K * a1, x0 + a1 - K * a1, y0, x0 + a1, y0));
                    Some((true, v))
                }
                _ => None,
            }
        }
        "circle" | "ellipse" => {
            let (rs, ps) = match body.split_once(" at ") {
                Some((r, p)) => (r.trim(), Some(p.trim())),
                None => {
                    if body.trim_start().starts_with("at ") {
                        ("", Some(body.trim_start().trim_start_matches("at ").trim()))
                    } else {
                        (body.trim(), None)
                    }
                }
            };
            let at: Vec<String> = ps
                .map(|p| split_top(p, ' ').into_iter().filter(|x| !x.is_empty()).map(|x| kw(&x)).collect())
                .unwrap_or_else(|| vec!["50%".into(), "50%".into()]);
            if at.len() != 2 {
                return None;
            }
            let (cx, cy) = (css_len(&at[0], w)?, css_len(&at[1], h)?);
            let r: Vec<String> = split_top(rs, ' ').into_iter().filter(|x| !x.is_empty()).collect();
            let side = |k: Option<&String>, rf: f64, lo: f64, hi: f64| -> Option<f64> {
                match k.map(|s| s.as_str()) {
                    Some("farthest-side") => Some(lo.max(hi)),
                    Some("closest-side") | None => Some(lo.min(hi)),
                    Some(v) => css_len(v, rf),
                }
            };
            if name == "circle" {
                let v = match r.first().map(|s| s.as_str()) {
                    Some("farthest-side") => cx.max(cy).max(w - cx).max(h - cy),
                    Some("closest-side") | None => cx.min(cy).min(w - cx).min(h - cy),
                    Some(v) => css_len(v, w.hypot(h) / std::f64::consts::SQRT_2)?,
                };
                Some((true, ellipse(cx, cy, v, v)))
            } else {
                Some((true, ellipse(cx, cy, side(r.first(), w, cx, w - cx)?, side(r.get(1), h, cy, h - cy)?)))
            }
        }
        "polygon" => {
            let mut pts = vec![];
            for p in split_top(body, ',') {
                if p == "nonzero" || p == "evenodd" {
                    continue;
                }
                let t: Vec<String> = split_top(&p, ' ').into_iter().filter(|x| !x.is_empty()).collect();
                if t.len() != 2 {
                    return None;
                }
                pts.push(css_len(&t[0], w)?);
                pts.push(css_len(&t[1], h)?);
            }
            (pts.len() >= 6).then_some((false, pts))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------- CSS 3D (2026-12-17)
// `perspective`, `transform-style: preserve-3d`, 3D transform functions and `backface-visibility`. The page is laid
// out and painted flat (the renderer drops a transform that is not 2D), so every item keeps its flat matrix `m`; an
// item inside a 3D scene also gets `p3` (flat stage -> the scene's 3D space, CSS axes: y down, z towards the viewer)
// and `c3` (the scene: `k` its key, `d` the perspective distance, 0 = none, `o` the perspective origin and `g` the
// scene element's own flat stage matrix). replay.mjs makes each scene a composition of 3D layers seen by a camera at
// `o`, `d` in front, so depth sorting and perspective are the motion engine's.

/// 4x4 matrix, row-major, acting on column vectors (x, y, z, 1)
type M4 = [[f64; 4]; 4];
const I4: M4 = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

fn m4_mul(a: &M4, b: &M4) -> M4 {
    let mut o = [[0.0; 4]; 4];
    for (r, row) in o.iter_mut().enumerate() {
        for (c, v) in row.iter_mut().enumerate() {
            *v = (0..4).map(|k| a[r][k] * b[k][c]).sum();
        }
    }
    o
}
fn m4_aff(m: Affine) -> M4 {
    let [a, b, c, d, e, f] = m.as_coeffs();
    [[a, c, 0.0, e], [b, d, 0.0, f], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]]
}
fn m4_tr(x: f64, y: f64, z: f64) -> M4 {
    [[1.0, 0.0, 0.0, x], [0.0, 1.0, 0.0, y], [0.0, 0.0, 1.0, z], [0.0, 0.0, 0.0, 1.0]]
}
/// the matrix keeps z = 0 at z = 0 and moves nothing in depth (a 2D transform)
fn m4_flat(m: &M4) -> bool {
    let e = 1e-9;
    [m[0][2], m[1][2], m[2][0], m[2][1], m[2][3], m[3][0], m[3][1], m[3][2]].iter().all(|v| v.abs() < e)
        && (m[2][2] - 1.0).abs() < e
        && (m[3][3] - 1.0).abs() < e
}
/// a computed `transform` (`matrix(...)`, `matrix3d(...)`, `none`)
fn css_m4(s: &str) -> M4 {
    let s = s.trim();
    let nums = |t: &str| -> Vec<f64> { t.split(|c: char| c == ',' || c.is_whitespace()).filter(|x| !x.is_empty()).filter_map(|x| x.parse().ok()).collect() };
    if let Some(b) = s.strip_prefix("matrix3d(").and_then(|b| b.strip_suffix(')')) {
        let v = nums(b);
        if v.len() == 16 {
            let mut m = [[0.0; 4]; 4];
            for (k, x) in v.iter().enumerate() {
                m[k % 4][k / 4] = *x; // CSS lists it column by column
            }
            return m;
        }
    } else if let Some(m) = css_matrix(s) {
        return m4_aff(m);
    }
    I4
}
/// an angle token in radians (deg, rad, turn, grad)
fn css_angle(t: &str) -> Option<f64> {
    let t = t.trim();
    let (n, k) = [("deg", 1f64.to_radians()), ("grad", std::f64::consts::PI / 200.0), ("rad", 1.0), ("turn", std::f64::consts::TAU)]
        .iter()
        .find_map(|(u, k)| t.strip_suffix(u).map(|n| (n, *k)))?;
    n.trim().parse::<f64>().ok().map(|v| v * k)
}
/// rotation by `a` radians about the axis (x, y, z) (CSS `rotate3d`)
fn m4_rot(x: f64, y: f64, z: f64, a: f64) -> M4 {
    let l = (x * x + y * y + z * z).sqrt();
    if l < 1e-12 {
        return I4;
    }
    let (x, y, z) = (x / l, y / l, z / l);
    let (s, c) = a.sin_cos();
    let t = 1.0 - c;
    [
        [c + x * x * t, x * y * t - z * s, x * z * t + y * s, 0.0],
        [y * x * t + z * s, c + y * y * t, y * z * t - x * s, 0.0],
        [z * x * t - y * s, z * y * t + x * s, c + z * z * t, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}
/// an `x y z` position (`transform-origin`, `perspective-origin`) in a w x h box: px, % or keywords
fn css_origin(s: &str, w: f64, h: f64) -> (f64, f64, f64) {
    let v: Vec<&str> = s.split_whitespace().collect();
    let one = |t: Option<&&str>, len: f64| -> f64 {
        match t.copied() {
            Some("left" | "top") => 0.0,
            Some("right" | "bottom") => len,
            Some("center") | None => len / 2.0,
            Some(t) if t.ends_with('%') => px(t) / 100.0 * len,
            Some(t) => px(t),
        }
    };
    // `top left` / `bottom right`: keywords in the other order
    let swap = matches!(v.first().copied(), Some("top" | "bottom")) || matches!(v.get(1).copied(), Some("left" | "right"));
    let (a, b) = if swap { (v.get(1), v.first()) } else { (v.first(), v.get(1)) };
    (one(a, w), one(b, h), v.get(2).map(|t| px(t)).unwrap_or(0.0))
}

/// The 3D scene an element is drawn in.
#[derive(Clone)]
struct Scene3 {
    /// the scene's key (one composition per scene)
    key: String,
    /// the element whose flat stage matrix places the scene (its perspective element, or the 3D element's parent)
    base: NodeId,
    /// perspective distance (0: none, seen straight on)
    d: f64,
    /// perspective origin, page layout pixels
    o: (f64, f64),
    /// the element's layout box space (page pixels, transforms off) -> the scene's 3D space
    a: M4,
}

impl Ctx<'_> {
    /// the element's own 3D transform about its transform origin, in page layout pixels (translate, rotate, scale,
    /// then transform, as CSS applies them)
    fn local3(&mut self, id: NodeId) -> M4 {
        let mut m = I4;
        let tl = self.css(id, "translate");
        if !tl.is_empty() && tl != "none" {
            let r = self.rect(id);
            let v: Vec<&str> = tl.split_whitespace().collect();
            let pc = |t: Option<&&str>, len: f64| t.map(|t| if t.ends_with('%') { px(t) / 100.0 * len } else { px(t) }).unwrap_or(0.0);
            m = m4_mul(&m, &m4_tr(pc(v.first(), r[2]), pc(v.get(1), r[3]), pc(v.get(2), 0.0)));
        }
        let ro = self.css(id, "rotate");
        if !ro.is_empty() && ro != "none" {
            let v: Vec<&str> = ro.split_whitespace().collect();
            if let Some(a) = v.last().and_then(|t| css_angle(t)) {
                let (x, y, z) = match v[..v.len() - 1] {
                    ["x"] => (1.0, 0.0, 0.0),
                    ["y"] => (0.0, 1.0, 0.0),
                    [x, y, z] => (px(x), px(y), px(z)),
                    _ => (0.0, 0.0, 1.0),
                };
                m = m4_mul(&m, &m4_rot(x, y, z, a));
            }
        }
        let sc = self.css(id, "scale");
        if !sc.is_empty() && sc != "none" {
            let v: Vec<f64> = sc.split_whitespace().map(|t| if t.ends_with('%') { px(t) / 100.0 } else { px(t) }).collect();
            let sx = v.first().copied().unwrap_or(1.0);
            let mut s = I4;
            s[0][0] = sx;
            s[1][1] = v.get(1).copied().unwrap_or(sx);
            s[2][2] = v.get(2).copied().unwrap_or(1.0);
            m = m4_mul(&m, &s);
        }
        m = m4_mul(&m, &css_m4(&self.css(id, "transform")));
        if m == I4 {
            return I4;
        }
        let r = self.rect(id);
        let (ox, oy, oz) = css_origin(&self.css(id, "transform-origin"), r[2], r[3]);
        let (x, y) = (r[0] + ox, r[1] + oy);
        m4_mul(&m4_mul(&m4_tr(x, y, oz), &m), &m4_tr(-x, -y, -oz))
    }
    /// the 3D scene the element is drawn in, if any: under an element with `perspective`, inside a `preserve-3d`
    /// one, or the element has a 3D transform of its own
    fn scene_of(&mut self, id: NodeId) -> Option<Scene3> {
        if let Some(s) = self.scene.get(&id) {
            return s.clone();
        }
        self.scene.insert(id, None); // a cycle guard; replaced below
        let s = self.scene_new(id);
        self.scene.insert(id, s.clone());
        s
    }
    fn scene_new(&mut self, id: NodeId) -> Option<Scene3> {
        let p = self.parent_el(id).filter(|&p| self.tag(p) != "html")?;
        if self.tag(id) == "body" {
            return None;
        }
        let up = self.scene_of(p);
        let mut l = self.local3(id);
        // `perspective()` first in the element's own transform: a camera of its own at its transform origin.
        // About the origin, l = Persp(d) M with M affine, so row 3 = (0, 0, 0, 1) - row 2 / d.
        let mut own_d = None;
        if l[3][..3].iter().any(|v| v.abs() > 1e-12) {
            let r = self.rect(id);
            let (ox, oy, _) = css_origin(&self.css(id, "transform-origin"), r[2], r[3]);
            let (x, y) = (r[0] + ox, r[1] + oy);
            let n = m4_mul(&m4_mul(&m4_tr(-x, -y, 0.0), &l), &m4_tr(x, y, 0.0));
            let j = (0..3).max_by(|&a, &b| n[3][a].abs().total_cmp(&n[3][b].abs())).unwrap_or(2);
            let d = -n[2][j] / n[3][j];
            let fits = d.is_finite() && d > 0.0 && (0..4).all(|k| (n[3][k] + n[2][k] / d - if k == 3 { 1.0 } else { 0.0 }).abs() < 1e-4);
            if fits {
                let mut un = I4;
                un[3][2] = 1.0 / d;
                l = m4_mul(&m4_mul(&m4_mul(&m4_tr(x, y, 0.0), &un), &m4_tr(-x, -y, 0.0)), &l);
                l[3] = [0.0, 0.0, 0.0, 1.0]; // what is left is the serialised matrix's rounding
                own_d = Some((d, (x, y)));
            }
        }
        if l[3].iter().zip([0.0, 0.0, 0.0, 1.0]).any(|(a, b)| (a - b).abs() > 1e-9) {
            self.flags.insert("CSS 3D: a matrix3d with perspective (drawn without it)".into());
            l[3] = [0.0, 0.0, 0.0, 1.0];
        }
        let pd = px(&self.css(p, "perspective"));
        if pd > 0.0 {
            if up.is_some() {
                self.flags.insert("CSS 3D: a perspective inside a 3D scene (that scene drawn flat in it)".into());
            }
            let r = self.rect(p);
            let (ox, oy, _) = css_origin(&self.css(p, "perspective-origin"), r[2], r[3]);
            return Some(Scene3 { key: self.sig(p), base: p, d: pd, o: (r[0] + ox, r[1] + oy), a: l });
        }
        if let Some(up) = &up
            && own_d.is_none()
        {
            // a parent that is not preserve-3d flattens what is in it onto its plane
            let a = if self.css(p, "transform-style") == "preserve-3d" {
                up.a
            } else {
                let mut z = I4;
                z[2][2] = 0.0;
                m4_mul(&up.a, &z)
            };
            return Some(Scene3 { a: m4_mul(&a, &l), ..up.clone() });
        }
        if up.is_some() {
            self.flags.insert("CSS 3D: perspective() inside a 3D scene (that element drawn flat in it)".into());
        }
        // preserve-3d alone starts a scene for what is in it, unless the element's own perspective already does
        if m4_flat(&l) && own_d.is_none() && (self.css(id, "transform-style") != "preserve-3d" || px(&self.css(id, "perspective")) > 0.0) {
            return None;
        }
        let r = self.rect(id);
        let (d, o) = own_d.unwrap_or((0.0, (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0)));
        Some(Scene3 { key: format!("{}|3d", self.sig(id)), base: p, d, o, a: l })
    }
    /// flat stage -> the scene's 3D space, for the items an element draws (None: not in a 3D scene, or squashed flat)
    fn p3(&mut self, id: NodeId) -> Option<(M4, Scene3)> {
        let s = self.scene_of(id)?;
        let inv = self.world(id);
        if inv.determinant().abs() < 1e-12 {
            return None;
        }
        Some((m4_mul(&s.a, &m4_aff(inv.inverse())), s))
    }
    /// the element whose plane this one is drawn on: itself when it is placed in the scene on its own (a 3D transform,
    /// a preserve-3d parent, the scene's first level), else its parent's (a flat parent's content lies on its plane, in
    /// the same flat layout the renderer painted)
    fn plane_of(&mut self, id: NodeId) -> NodeId {
        let Some(s) = self.scene_of(id) else { return id };
        if !m4_flat(&self.local3(id)) {
            return id;
        }
        match self.parent_el(id) {
            Some(p) if self.scene_of(p).is_some_and(|q| q.key == s.key) && self.css(p, "transform-style") != "preserve-3d" => self.plane_of(p),
            _ => id,
        }
    }
    /// `backface-visibility: hidden` and the element's back is towards the viewer
    fn backface_away(&mut self, id: NodeId) -> bool {
        if self.css(id, "backface-visibility") != "hidden" {
            return false;
        }
        let Some(s) = self.scene_of(id) else { return false };
        let r = self.rect(id);
        let a = &s.a;
        let ap = |x: f64, y: f64| [0, 1, 2].map(|i| a[i][0] * x + a[i][1] * y + a[i][3]);
        let c = ap(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        let (ex, ey) = ([a[0][0], a[1][0], a[2][0]], [a[0][1], a[1][1], a[2][1]]);
        let n = [ex[1] * ey[2] - ex[2] * ey[1], ex[2] * ey[0] - ex[0] * ey[2], ex[0] * ey[1] - ex[1] * ey[0]];
        let to_eye = if s.d > 0.0 { [s.o.0 - c[0], s.o.1 - c[1], s.d - c[2]] } else { [0.0, 0.0, 1.0] };
        n[0] * to_eye[0] + n[1] * to_eye[1] + n[2] * to_eye[2] < -1e-9
    }
    /// give the items `items[from..]` that element `id` drew their place in its 3D scene; `away`: it is turned
    /// away with its back hidden, so they go
    fn mark3d(&mut self, items: &mut Vec<Value>, (from, id, away): (usize, NodeId, bool)) {
        if away {
            items.truncate(from);
            return;
        }
        if from >= items.len() {
            return;
        }
        let Some((p, s)) = self.p3(id) else { return };
        let p3: Vec<f64> = p.iter().flatten().map(|v| (v * 1e7).round() / 1e7).collect();
        let g = self.world(s.base);
        let c3 = json!({ "k": s.key, "d": r4(s.d), "o": [r4(s.o.0), r4(s.o.1)], "g": rm(g) });
        let pl = self.plane_of(id);
        let pl = self.sig(pl);
        for it in &mut items[from..] {
            it["p3"] = json!(p3);
            it["c3"] = c3.clone();
            it["pl"] = json!(pl);
            // an overflow clip from an element in another plane can't be drawn as a mask in this one
            if let Some(by) = it.get("clipBy").and_then(Value::as_str).and_then(|b| self.by_sig.get(b).copied()) {
                // same plane: the same map for points of the page plane (z in, column 2, does not matter)
                let same = self.p3(by).is_some_and(|(q, t)| {
                    t.key == s.key && (0..4).all(|r| [0, 1, 3].iter().all(|&c| (q[r][c] - p[r][c]).abs() < 1e-4 * (1.0 + p[r][c].abs())))
                });
                if !same {
                    if let Some(o) = it.as_object_mut() {
                        o.remove("clip");
                        o.remove("clipBy");
                    }
                    self.flags.insert("CSS 3D: overflow clip across 3D planes (not clipped)".into());
                }
            }
        }
    }
}

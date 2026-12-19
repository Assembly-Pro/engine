//! Graphic clips: text and shape layers.
//!
//! A graphic clip is a track item whose project item is an [`ItemKind::Graphic`](crate::ItemKind)
//! source (a transparent canvas the size of the sequence frame). Its **layers** are effect
//! instances of the hidden effects [`TEXT_LAYER`] and [`SHAPE_LAYER`] in the clip's effect list,
//! in paint order (first = back). Being effect instances, layers serialize with the project, get
//! keyframes for every animatable property (Source Text holds), show in Effect Controls, and copy
//! with the clip — like the reference editor's Text / Shape components. Standard effects on the clip apply to
//! the composed graphic; Motion and Opacity apply last.
//!
//! [`eval_layer`] evaluates a layer at a clip time into a plain [`LayerSpec`] that renderers and
//! editors use.

use assembly_geom::Vec2;
use assembly_time::Tick;

use crate::effect::{EffectDef, EffectInstance, EffectKind, ParamDef, ParamKind};
use crate::keyframe::{Param, ParamValue};

pub const TEXT_LAYER: &str = "graphic_text";
pub const SHAPE_LAYER: &str = "graphic_shape";
/// GFX-056: an image or video from the project shown as a layer inside the graphic.
pub const MEDIA_LAYER: &str = "graphic_media";

pub const ALIGN_OPTS: &[&str] = &["Left", "Center", "Right", "Justify", "Justify Center", "Justify Right", "Justify All"];
pub const CAPS_OPTS: &[&str] = &["Normal", "All Caps", "Small Caps"];
pub const SCRIPT_OPTS: &[&str] = &["Normal", "Superscript", "Subscript"];
pub const STROKE_OPTS: &[&str] = &["Outer", "Center", "Inner"];
pub const JOIN_OPTS: &[&str] = &["Miter", "Round", "Bevel"];
pub const CAP_OPTS: &[&str] = &["Butt", "Round", "Square"];
pub const FILL_OPTS: &[&str] = &["Solid", "Linear Gradient", "Radial Gradient"];
pub const VALIGN_OPTS: &[&str] = &["Top", "Center", "Bottom"];
pub const SHAPE_OPTS: &[&str] = &["Rectangle", "Ellipse", "Polygon", "Path"];

/// Whether an effect instance is a graphic layer.
pub fn is_layer_id(id: &str) -> bool {
    id == TEXT_LAYER || id == SHAPE_LAYER || id == MEDIA_LAYER
}

pub fn is_layer(e: &EffectInstance) -> bool {
    is_layer_id(&e.effect)
}

fn p(id: &'static str, label: &'static str, kind: ParamKind, default: ParamValue, animatable: bool, group: &'static str) -> ParamDef {
    ParamDef { id, label, kind, default, animatable, group: if group.is_empty() { None } else { Some(group) } }
}
fn fl(id: &'static str, label: &'static str, def: f64, (min, max): (f64, f64), (smin, smax): (f64, f64), unit: &'static str, group: &'static str) -> ParamDef {
    p(id, label, ParamKind::Float { min, max, soft_min: smin, soft_max: smax, unit, decimals: 1 }, ParamValue::Float(def), true, group)
}
fn bo(id: &'static str, label: &'static str, v: bool, group: &'static str) -> ParamDef {
    p(id, label, ParamKind::Bool, ParamValue::Bool(v), false, group)
}
fn co(id: &'static str, label: &'static str, c: [f32; 4], group: &'static str) -> ParamDef {
    p(id, label, ParamKind::Color, ParamValue::Color(c), true, group)
}
fn chc(id: &'static str, label: &'static str, opts: &'static [&'static str], def: u32, group: &'static str) -> ParamDef {
    p(id, label, ParamKind::Choice(opts), ParamValue::Choice(def), false, group)
}
fn tx(id: &'static str, label: &'static str, def: &str, animatable: bool, group: &'static str) -> ParamDef {
    p(id, label, ParamKind::Text, ParamValue::Text(def.into()), animatable, group)
}

fn appearance() -> Vec<ParamDef> {
    const A: &str = "Appearance";
    vec![
        bo("fill", "Fill", true, A),
        co("fill_color", "Fill Color", [1.0, 1.0, 1.0, 1.0], A),
        chc("fill_type", "Fill Type", FILL_OPTS, 0, A),
        co("fill_color2", "Gradient End Color", [0.0, 0.0, 0.0, 1.0], A),
        p("gradient_angle", "Gradient Angle", ParamKind::Angle, ParamValue::Float(90.0), true, A),
        bo("stroke", "Stroke", false, A),
        co("stroke_color", "Stroke Color", [0.0, 0.0, 0.0, 1.0], A),
        fl("stroke_width", "Stroke Width", 4.0, (0.0, 1000.0), (0.0, 100.0), "", A),
        chc("stroke_type", "Stroke Type", STROKE_OPTS, 0, A),
        bo("stroke2", "Stroke 2", false, A),
        co("stroke2_color", "Stroke 2 Color", [1.0, 0.85, 0.2, 1.0], A),
        fl("stroke2_width", "Stroke 2 Width", 10.0, (0.0, 1000.0), (0.0, 100.0), "", A),
        chc("stroke2_type", "Stroke 2 Type", STROKE_OPTS, 0, A),
        // GFX-011: Round / Round keeps the look of projects saved before joins and caps existed
        chc("line_join", "Line Join", JOIN_OPTS, 1, A),
        chc("line_cap", "Line Cap", CAP_OPTS, 1, A),
        fl("miter_limit", "Miter Limit", 4.0, (1.0, 100.0), (1.0, 20.0), "", A),
        bo("background", "Background", false, A),
        co("background_color", "Background Color", [0.0, 0.0, 0.0, 1.0], A),
        fl("background_opacity", "Background Opacity", 75.0, (0.0, 100.0), (0.0, 100.0), "%", A),
        fl("background_size", "Background Size", 12.0, (0.0, 1000.0), (0.0, 100.0), "", A),
        fl("background_radius", "Background Corner Radius", 0.0, (0.0, 1000.0), (0.0, 100.0), "", A),
        bo("shadow", "Shadow", false, A),
        co("shadow_color", "Shadow Color", [0.0, 0.0, 0.0, 1.0], A),
        fl("shadow_opacity", "Shadow Opacity", 75.0, (0.0, 100.0), (0.0, 100.0), "%", A),
        p("shadow_angle", "Shadow Angle", ParamKind::Angle, ParamValue::Float(135.0), true, A),
        fl("shadow_distance", "Shadow Distance", 10.0, (0.0, 1000.0), (0.0, 100.0), "", A),
        fl("shadow_size", "Shadow Size", 0.0, (0.0, 1000.0), (0.0, 100.0), "", A),
        fl("shadow_blur", "Shadow Blur", 40.0, (0.0, 1000.0), (0.0, 200.0), "", A),
        bo("mask", "Mask with Layer", false, A),
        bo("mask_invert", "Invert Mask", false, A),
    ]
}

fn transform() -> Vec<ParamDef> {
    const T: &str = "Transform";
    vec![
        p("position", "Position", ParamKind::Point, ParamValue::Vec2(Vec2::new(f64::NAN, f64::NAN)), true, T),
        p("anchor", "Anchor Point", ParamKind::Point, ParamValue::Vec2(Vec2::new(0.0, 0.0)), true, T),
        fl("scale", "Scale", 100.0, (0.0, 100_000.0), (0.0, 400.0), "%", T),
        fl("scale_width", "Scale Width", 100.0, (0.0, 100_000.0), (0.0, 400.0), "%", T),
        bo("uniform_scale", "Uniform Scale", true, T),
        p("rotation", "Rotation", ParamKind::Angle, ParamValue::Float(0.0), true, T),
        fl("opacity", "Opacity", 100.0, (0.0, 100.0), (0.0, 100.0), "%", T),
    ]
}

fn layer_def(id: &'static str, name: &'static str, mut params: Vec<ParamDef>) -> EffectDef {
    params.extend(appearance());
    params.extend(transform());
    EffectDef { id, name, kind: EffectKind::Video, category: &[], params, intrinsic: false, accelerated: true, float32: true, yuv: false }
}

/// Definitions of the two layer kinds (appended to the effect registry; not in the Effects panel).
pub(crate) fn layer_defs() -> Vec<EffectDef> {
    const X: &str = "Text";
    const S: &str = "Shape";
    vec![
        layer_def(
            TEXT_LAYER,
            "Text",
            vec![
                tx("name", "Layer Name", "", false, ""),
                tx("text", "Source Text", "", true, ""),
                tx("font", "Font", "Inter", false, X),
                tx("font_style", "Font Style", "Regular", false, X),
                fl("size", "Font Size", 100.0, (1.0, 2000.0), (6.0, 400.0), "", X),
                chc("align", "Alignment", ALIGN_OPTS, 0, X),
                fl("tracking", "Tracking", 0.0, (-1000.0, 10_000.0), (-200.0, 1000.0), "", X),
                bo("kerning", "Metrics Kerning", true, X),
                bo("ligatures", "Ligatures", true, X),
                fl("leading", "Leading", 0.0, (-5000.0, 5000.0), (-100.0, 400.0), "", X),
                fl("baseline_shift", "Baseline Shift", 0.0, (-5000.0, 5000.0), (-100.0, 100.0), "", X),
                bo("faux_bold", "Faux Bold", false, X),
                bo("faux_italic", "Faux Italic", false, X),
                chc("caps", "Capitalisation", CAPS_OPTS, 0, X),
                chc("script", "Superscript / Subscript", SCRIPT_OPTS, 0, X),
                bo("underline", "Underline", false, X),
                fl("box_width", "Text Box Width", 0.0, (0.0, 100_000.0), (0.0, 3840.0), "", X),
                fl("box_height", "Text Box Height", 0.0, (0.0, 100_000.0), (0.0, 2160.0), "", X),
                chc("valign", "Vertical Alignment", VALIGN_OPTS, 0, X),
                bo("vertical", "Vertical Text", false, X),
            ],
        ),
        layer_def(
            SHAPE_LAYER,
            "Shape",
            vec![
                tx("name", "Layer Name", "", false, ""),
                chc("shape", "Shape", SHAPE_OPTS, 0, S),
                p("size", "Size", ParamKind::Point, ParamValue::Vec2(Vec2::new(400.0, 200.0)), true, S),
                fl("sides", "Polygon Sides", 6.0, (3.0, 64.0), (3.0, 16.0), "", S),
                fl("corner_radius", "Corner Radius", 0.0, (0.0, 10_000.0), (0.0, 200.0), "", S),
                p("points", "Path Points", ParamKind::Curve { hue: false }, ParamValue::Curve(vec![]), false, S),
                p("handles", "Path Handles", ParamKind::Curve { hue: false }, ParamValue::Curve(vec![]), false, S),
                bo("closed", "Closed Path", true, S),
            ],
        ),
        // GFX-056: name and transform only (the picture is in `LayerExtra::media`)
        EffectDef {
            id: MEDIA_LAYER,
            name: "Media",
            kind: EffectKind::Video,
            category: &[],
            params: std::iter::once(tx("name", "Layer Name", "", false, "")).chain(transform()).collect(),
            intrinsic: false,
            accelerated: true,
            float32: true,
            yuv: false,
        },
    ]
}

/// Fill / strokes / background / shadow of a layer (colours are sRGB-encoded straight RGBA).
#[derive(Clone, Debug, PartialEq)]
pub struct Appearance {
    pub fill: Option<[f32; 4]>,
    /// (colour, width px, type: 0 outer, 1 centre, 2 inner), outermost last.
    pub strokes: Vec<([f32; 4], f32, u32)>,
    /// GFX-011 stroke line join (0 miter, 1 round, 2 bevel), cap of open paths (0 butt, 1 round,
    /// 2 square) and miter limit (miter length / stroke width).
    pub join: u32,
    pub cap: u32,
    pub miter_limit: f32,
    /// (colour with opacity in alpha, padding px, corner radius px).
    pub background: Option<([f32; 4], f32, f32)>,
    pub shadow: Option<Shadow>,
    /// Gradient fill (from `fill` to `end`); None = solid.
    pub gradient: Option<Gradient>,
    /// GFX-055 "Mask with Text / Shape": the layer is not drawn; it cuts out the layers below it
    /// in the graphic (Some(invert)).
    pub mask: Option<bool>,
}

/// A two-stop gradient across the layer's content box.
#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    pub radial: bool,
    /// End colour (sRGB-encoded straight RGBA); the start is the fill colour.
    pub end: [f32; 4],
    /// Linear direction in degrees: 0 runs left → right, 90 top → bottom.
    pub angle: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shadow {
    /// Colour with opacity in alpha.
    pub color: [f32; 4],
    /// Offset in layer pixels (from angle and distance; 135° casts down-right).
    pub offset: (f32, f32),
    pub size: f32,
    pub blur: f32,
}

/// Layer → graphic-source transform parameters.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerTransform {
    pub position: Vec2,
    pub anchor: Vec2,
    pub scale: Vec2,
    pub rotation: f64,
    pub opacity: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextProps {
    pub text: String,
    pub font: String,
    pub style: String,
    pub size: f32,
    /// 0 left, 1 centre, 2 right, 3 justify.
    pub align: u32,
    pub tracking: f32,
    pub kerning: bool,
    pub ligatures: bool,
    pub leading: f32,
    pub baseline_shift: f32,
    pub faux_bold: bool,
    pub faux_italic: bool,
    /// 0 normal, 1 all caps, 2 small caps.
    pub caps: u32,
    /// 0 normal, 1 superscript, 2 subscript (GFX-047).
    pub script: u32,
    pub underline: bool,
    /// Area-text width (0 = point text).
    pub box_width: f32,
    /// Area-text box height (0 = grows with the text). With a height the box's top-left corner is
    /// the layer origin and text outside the box is hidden.
    pub box_height: f32,
    /// Vertical alignment in a box with a height: 0 top, 1 centre, 2 bottom.
    pub valign: u32,
    /// Vertical text (characters stacked top to bottom; columns right to left).
    pub vertical: bool,
    /// Per-character style overrides as *byte* ranges of `text` (sorted, non-overlapping).
    pub runs: Vec<(std::ops::Range<usize>, crate::graphic_design::CharStyle)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShapeProps {
    /// 0 rectangle, 1 ellipse, 2 polygon, 3 path.
    pub shape: u32,
    pub size: (f32, f32),
    pub sides: u32,
    pub corner_radius: f32,
    /// Path vertices in layer pixels (shape 3), closed.
    pub points: Vec<[f32; 2]>,
    /// Bézier handles of the path (GFX-018): entries `2i` / `2i+1` are point `i`'s in / out handle,
    /// offsets from the point. Missing or zero = a corner.
    pub handles: Vec<[f32; 2]>,
    /// A closed path (GFX-018); an open one's strokes follow only its drawn segments.
    pub closed: bool,
}

/// GFX-056: a media layer's picture: the project item and its size in layer pixels (the picture
/// is centred on the layer origin).
#[derive(Clone, Debug, PartialEq)]
pub struct MediaProps {
    pub item: crate::ItemId,
    pub size: (f32, f32),
}

#[derive(Clone, Debug, PartialEq)]
pub enum LayerContent {
    Text(TextProps),
    Shape(ShapeProps),
    Media(MediaProps),
}

/// A layer evaluated at one time.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerSpec {
    pub name: String,
    pub enabled: bool,
    /// Stable layer id within the clip (0 = none).
    pub uid: u64,
    /// Responsive Design – Position.
    pub pin: Option<crate::graphic_design::Pin>,
    pub content: LayerContent,
    pub appearance: Appearance,
    pub transform: LayerTransform,
}

fn val(e: &EffectInstance, id: &str, t: Tick) -> ParamValue {
    match e.params.get(id) {
        Some(p) => p.value_at(t),
        None => crate::effect::find_effect(&e.effect).and_then(|d| d.param(id)).map(|d| d.default.clone()).unwrap_or(ParamValue::Float(0.0)),
    }
}
fn ff(e: &EffectInstance, id: &str, t: Tick) -> f32 {
    val(e, id, t).as_f64().unwrap_or(0.0) as f32
}
fn bb(e: &EffectInstance, id: &str, t: Tick) -> bool {
    val(e, id, t).as_bool().unwrap_or(false)
}
fn cc(e: &EffectInstance, id: &str, t: Tick) -> [f32; 4] {
    val(e, id, t).as_color().unwrap_or([1.0, 1.0, 1.0, 1.0])
}
fn ch(e: &EffectInstance, id: &str, t: Tick) -> u32 {
    match val(e, id, t) {
        ParamValue::Choice(c) => c,
        v => v.as_f64().unwrap_or(0.0) as u32,
    }
}
fn ss(e: &EffectInstance, id: &str, t: Tick) -> String {
    match val(e, id, t) {
        ParamValue::Text(s) => s,
        _ => String::new(),
    }
}
fn vv(e: &EffectInstance, id: &str, t: Tick) -> Vec2 {
    val(e, id, t).as_vec2().unwrap_or_default()
}

/// Evaluate a layer at clip (media) time `t`. `frame` is the graphic's canvas size; a NaN position
/// means the canvas centre.
pub fn eval_layer(e: &EffectInstance, t: Tick, frame: (u32, u32)) -> Option<LayerSpec> {
    let content = match e.effect.as_str() {
        TEXT_LAYER => LayerContent::Text({
            let text = ss(e, "text", t);
            let runs = byte_runs(&text, e.layer.as_ref().map_or(&[][..], |x| &x.runs[..]));
            TextProps {
                text,
                runs,
                font: ss(e, "font", t),
                style: ss(e, "font_style", t),
                size: ff(e, "size", t).max(0.1),
                align: ch(e, "align", t),
                tracking: ff(e, "tracking", t),
                kerning: bb(e, "kerning", t),
                ligatures: bb(e, "ligatures", t),
                leading: ff(e, "leading", t),
                baseline_shift: ff(e, "baseline_shift", t),
                faux_bold: bb(e, "faux_bold", t),
                faux_italic: bb(e, "faux_italic", t),
                caps: ch(e, "caps", t),
                script: ch(e, "script", t),
                underline: bb(e, "underline", t),
                box_width: ff(e, "box_width", t).max(0.0),
                box_height: ff(e, "box_height", t).max(0.0),
                valign: ch(e, "valign", t),
                vertical: bb(e, "vertical", t),
            }
        }),
        SHAPE_LAYER => {
            let sz = vv(e, "size", t);
            LayerContent::Shape(ShapeProps {
                shape: ch(e, "shape", t),
                size: (sz.x.max(0.0) as f32, sz.y.max(0.0) as f32),
                sides: ff(e, "sides", t).round().clamp(3.0, 64.0) as u32,
                corner_radius: ff(e, "corner_radius", t).max(0.0),
                points: val(e, "points", t).as_curve().map(<[_]>::to_vec).unwrap_or_default(),
                handles: val(e, "handles", t).as_curve().map(<[_]>::to_vec).unwrap_or_default(),
                closed: bb(e, "closed", t),
            })
        }
        MEDIA_LAYER => {
            let m = e.layer.as_ref().and_then(|x| x.media)?;
            LayerContent::Media(MediaProps { item: m.item, size: (m.width as f32, m.height as f32) })
        }
        _ => return None,
    };
    let mut strokes = Vec::new();
    for n in 1..=stroke_count(e) {
        let [on, c, w, k] = stroke_ids(n);
        if bb(e, &on, t) && ff(e, &w, t) > 0.0 {
            strokes.push((cc(e, &c, t), ff(e, &w, t), ch(e, &k, t)));
        }
    }
    let background = bb(e, "background", t).then(|| {
        let mut c = cc(e, "background_color", t);
        c[3] *= (ff(e, "background_opacity", t) / 100.0).clamp(0.0, 1.0);
        (c, ff(e, "background_size", t).max(0.0), ff(e, "background_radius", t).max(0.0))
    });
    let shadow = bb(e, "shadow", t).then(|| {
        let mut c = cc(e, "shadow_color", t);
        c[3] *= (ff(e, "shadow_opacity", t) / 100.0).clamp(0.0, 1.0);
        // The reference editor: 135° casts the shadow down and to the right.
        let a = (ff(e, "shadow_angle", t) - 90.0).to_radians();
        let d = ff(e, "shadow_distance", t);
        Shadow { color: c, offset: (a.cos() * d, a.sin() * d), size: ff(e, "shadow_size", t).max(0.0), blur: ff(e, "shadow_blur", t).max(0.0) }
    });
    let pos = vv(e, "position", t);
    let position = if pos.x.is_nan() || pos.y.is_nan() { Vec2::new(frame.0 as f64 / 2.0, frame.1 as f64 / 2.0) } else { pos };
    let s = ff(e, "scale", t) as f64 / 100.0;
    let sw = if bb(e, "uniform_scale", t) { s } else { ff(e, "scale_width", t) as f64 / 100.0 };
    Some(LayerSpec {
        name: ss(e, "name", t),
        enabled: e.enabled,
        uid: e.layer.as_ref().map_or(0, |x| x.uid),
        pin: e.layer.as_ref().and_then(|x| x.pin.clone()).filter(|p| p.any()),
        content,
        appearance: Appearance {
            fill: bb(e, "fill", t).then(|| cc(e, "fill_color", t)),
            strokes,
            background,
            shadow,
            gradient: match ch(e, "fill_type", t) {
                k @ (1 | 2) => Some(Gradient { radial: k == 2, end: cc(e, "fill_color2", t), angle: ff(e, "gradient_angle", t) }),
                _ => None,
            },
            mask: bb(e, "mask", t).then(|| bb(e, "mask_invert", t)),
            join: ch(e, "line_join", t),
            cap: ch(e, "line_cap", t),
            miter_limit: ff(e, "miter_limit", t).max(1.0),
        },
        transform: LayerTransform {
            position,
            anchor: vv(e, "anchor", t),
            scale: Vec2::new(sw, s),
            rotation: ff(e, "rotation", t) as f64,
            opacity: (ff(e, "opacity", t) / 100.0).clamp(0.0, 1.0),
        },
    })
}

/// Character-offset style runs → byte ranges of `text` (clamped; empty runs dropped).
pub fn byte_runs(text: &str, runs: &[crate::graphic_design::StyleRun]) -> Vec<(std::ops::Range<usize>, crate::graphic_design::CharStyle)> {
    if runs.is_empty() {
        return Vec::new();
    }
    let offs: Vec<usize> = text.char_indices().map(|(b, _)| b).chain(std::iter::once(text.len())).collect();
    let at = |c: usize| offs[c.min(offs.len() - 1)];
    runs.iter().map(|r| (at(r.start)..at(r.end), r.style.clone())).filter(|(r, s)| r.start < r.end && !s.is_empty()).collect()
}

/// Parameter ids of stroke `n` (1-based): on, colour, width, type. Strokes 1 and 2 are in the
/// layer definition; GFX-011's "+" adds `stroke3…` to the instance.
pub fn stroke_ids(n: usize) -> [String; 4] {
    let s = if n <= 1 { String::new() } else { n.to_string() };
    [format!("stroke{s}"), format!("stroke{s}_color"), format!("stroke{s}_width"), format!("stroke{s}_type")]
}

/// How many strokes a layer has (two from the definition plus any added with "+").
pub fn stroke_count(e: &EffectInstance) -> usize {
    (3..).find(|&n| !e.params.contains_key(&stroke_ids(n)[0])).map_or(2, |n| n - 1)
}

/// GFX-011 "+": append a stroke (on, black, 4 px, outer) after the last one; returns its number.
pub fn add_stroke(e: &mut EffectInstance) -> usize {
    let n = stroke_count(e) + 1;
    let [on, c, w, k] = stroke_ids(n);
    set(e, &on, ParamValue::Bool(true));
    set(e, &c, ParamValue::Color([0.0, 0.0, 0.0, 1.0]));
    set(e, &w, ParamValue::Float(4.0));
    set(e, &k, ParamValue::Choice(0));
    n
}

fn set(e: &mut EffectInstance, id: &str, v: ParamValue) {
    e.params.insert(id.to_string(), Param::new(v));
}

/// A fresh instance of a built-in layer effect (bare, with no parameters, if it were ever
/// missing from the registry; `set` adds the ones the constructors fill in).
fn layer_instance(id: &str) -> EffectInstance {
    crate::effect::find_effect(id).map(crate::effect::EffectDef::instance).unwrap_or_else(|| EffectInstance {
        effect: id.to_string(),
        enabled: true,
        params: Default::default(),
        masks: Vec::new(),
        post_fader: false,
        essential: false,
        layer: None,
    })
}

/// A new text layer at `position` (graphic canvas pixels).
pub fn new_text_layer(text: &str, position: Vec2, size: f64) -> EffectInstance {
    let mut e = layer_instance(TEXT_LAYER);
    set(&mut e, "text", ParamValue::Text(text.into()));
    set(&mut e, "position", ParamValue::Vec2(position));
    set(&mut e, "size", ParamValue::Float(size));
    e
}

/// A new shape layer centred at `position`.
pub fn new_shape_layer(shape: u32, position: Vec2, size: Vec2, points: Vec<[f32; 2]>) -> EffectInstance {
    let mut e = layer_instance(SHAPE_LAYER);
    set(&mut e, "shape", ParamValue::Choice(shape.min(3)));
    set(&mut e, "position", ParamValue::Vec2(position));
    set(&mut e, "size", ParamValue::Vec2(size));
    set(&mut e, "points", ParamValue::Curve(points));
    // shapes default to a red fill (the reference editor's new-shape default is a coloured fill)
    set(&mut e, "fill_color", ParamValue::Color([0.85, 0.2, 0.25, 1.0]));
    e
}

/// GFX-056: a new media layer showing `item` (picture `size` px) centred at `position`.
pub fn new_media_layer(item: crate::ItemId, size: (u32, u32), position: Vec2) -> EffectInstance {
    let mut e = layer_instance(MEDIA_LAYER);
    set(&mut e, "position", ParamValue::Vec2(position));
    let media = crate::graphic_design::MediaRef { item, width: size.0.max(1), height: size.1.max(1) };
    e.layer = Some(Box::new(crate::graphic_design::LayerExtra { media: Some(media), ..Default::default() }));
    e
}

/// Display name of a layer: its name, else the text (first line), else "Shape 01"-style.
pub fn layer_display_name(e: &EffectInstance, index: usize) -> String {
    let name = ss(e, "name", Tick::ZERO);
    if !name.is_empty() {
        return name;
    }
    if e.effect == TEXT_LAYER {
        let t = ss(e, "text", Tick::ZERO);
        let first = t.lines().next().unwrap_or("").trim().to_string();
        if first.is_empty() { "Text".into() } else { first.chars().take(40).collect() }
    } else if e.effect == MEDIA_LAYER {
        format!("Media {:02}", index + 1)
    } else {
        format!("Shape {:02}", index + 1)
    }
}

/// GFX-056: project items shown by media layers in an effect list.
pub fn media_items(effects: &[EffectInstance]) -> impl Iterator<Item = crate::ItemId> + '_ {
    effects.iter().filter(|e| e.effect == MEDIA_LAYER).filter_map(|e| e.layer.as_ref()?.media.map(|m| m.item))
}

/// Whether a layer is locked (GFX-081).
pub fn layer_locked(e: &EffectInstance) -> bool {
    e.layer.as_ref().is_some_and(|x| x.locked)
}

/// Indices (into `effects`) of the graphic layers, in paint order.
pub fn layer_indices(effects: &[EffectInstance]) -> Vec<usize> {
    effects.iter().enumerate().filter(|(_, e)| is_layer(e)).map(|(i, _)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layers_round_trip_and_evaluate() {
        let mut e = new_text_layer("Hello", Vec2::new(100.0, 200.0), 72.0);
        e.params.get_mut("fill_color").unwrap().value = ParamValue::Color([1.0, 0.0, 0.0, 1.0]);
        let json = serde_json::to_string(&e).unwrap();
        let back: EffectInstance = serde_json::from_str(&json).unwrap();
        assert_eq!(back, e);
        let s = eval_layer(&back, Tick::ZERO, (1920, 1080)).unwrap();
        let LayerContent::Text(t) = &s.content else { panic!() };
        assert_eq!(t.text, "Hello");
        assert_eq!(t.size, 72.0);
        assert_eq!(t.font, "Inter");
        assert_eq!(s.appearance.fill, Some([1.0, 0.0, 0.0, 1.0]));
        assert_eq!(s.transform.position, Vec2::new(100.0, 200.0));
        assert!(s.appearance.strokes.is_empty() && s.appearance.shadow.is_none());
        assert!(is_layer(&e));
        assert_eq!(layer_display_name(&e, 0), "Hello");
    }

    #[test]
    fn plus_adds_strokes_beyond_the_two_defined_ones() {
        let mut e = new_text_layer("A", Vec2::new(0.0, 0.0), 50.0);
        assert_eq!(stroke_count(&e), 2);
        assert_eq!((add_stroke(&mut e), add_stroke(&mut e)), (3, 4));
        e.params.get_mut("stroke4_width").unwrap().value = ParamValue::Float(9.0);
        let back: EffectInstance = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
        let s = eval_layer(&back, Tick::ZERO, (100, 100)).unwrap();
        assert_eq!(s.appearance.strokes, vec![([0.0, 0.0, 0.0, 1.0], 4.0, 0), ([0.0, 0.0, 0.0, 1.0], 9.0, 0)]);
        // joins and caps default to round (the look of older projects)
        assert_eq!((s.appearance.join, s.appearance.cap, s.appearance.miter_limit), (1, 1, 4.0));
    }

    #[test]
    fn defaults_centre_and_shadow_direction() {
        let mut e = crate::effect::find_effect(SHAPE_LAYER).unwrap().instance();
        e.params.get_mut("shadow").unwrap().value = ParamValue::Bool(true);
        let s = eval_layer(&e, Tick::ZERO, (1920, 1080)).unwrap();
        assert_eq!(s.transform.position, Vec2::new(960.0, 540.0));
        let sh = s.appearance.shadow.unwrap();
        assert!(sh.offset.0 > 5.0 && sh.offset.1 > 5.0, "135° casts down-right: {:?}", sh.offset);
        assert_eq!(layer_display_name(&e, 2), "Shape 03");
    }

    #[test]
    fn media_layer_round_trips_and_evaluates() {
        // GFX-056: the item and picture size live in the layer extra; only transform params exist
        let mut e = new_media_layer(crate::ItemId(7), (640, 360), Vec2::new(300.0, 200.0));
        e.params.get_mut("scale").unwrap().value = ParamValue::Float(50.0);
        assert!(is_layer(&e) && e.param("fill").is_none() && e.param("rotation").is_some());
        let json = serde_json::to_string(&e).unwrap();
        assert!(json.contains(r#""media":{"item":7,"width":640,"height":360}"#), "{json}");
        let back: EffectInstance = serde_json::from_str(&json).unwrap();
        assert_eq!(back, e);
        let s = eval_layer(&back, Tick::ZERO, (1920, 1080)).unwrap();
        assert_eq!(s.content, LayerContent::Media(MediaProps { item: crate::ItemId(7), size: (640.0, 360.0) }));
        assert_eq!((s.transform.position, s.transform.scale), (Vec2::new(300.0, 200.0), Vec2::new(0.5, 0.5)));
        assert!(s.appearance.fill.is_none() && s.appearance.strokes.is_empty() && s.appearance.mask.is_none());
        assert_eq!(layer_display_name(&e, 1), "Media 02");
        // a media layer that lost its picture evaluates to nothing; older layers have no `media`
        let mut lost = e.clone();
        lost.layer = None;
        assert!(eval_layer(&lost, Tick::ZERO, (10, 10)).is_none());
        let old: crate::graphic_design::LayerExtra = serde_json::from_str(r#"{"uid":3}"#).unwrap();
        assert!(old.media.is_none());
    }

    #[test]
    fn source_text_keyframes_hold() {
        let mut e = new_text_layer("A", Vec2::new(0.0, 0.0), 50.0);
        let p = e.params.get_mut("text").unwrap();
        p.toggle_animation(Tick(0));
        p.set_at(Tick(100), ParamValue::Text("B".into()));
        let at = |t| match eval_layer(&e, Tick(t), (10, 10)).unwrap().content {
            LayerContent::Text(x) => x.text,
            _ => unreachable!(),
        };
        assert_eq!(at(50), "A");
        assert_eq!(at(150), "B");
    }
}

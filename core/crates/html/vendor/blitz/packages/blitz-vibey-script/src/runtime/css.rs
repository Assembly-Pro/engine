//! Native CSS namespace, transform parsing, and computed-style bindings.

use boa_engine::object::JsObject;
use boa_engine::{Context, JsNativeError, JsResult, JsValue, js_string};

use crate::dom::{NodeRef, dom_ctx, node_id_of_value, to_rust_string, wrap_style_object};

pub(super) fn css_property_names(
    _: &JsValue,
    _: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let names = style::properties::NonCustomPropertyId::iter()
        .map(|id| id.name())
        .filter(|name| blitz_dom::css_property_is_supported(name))
        .map(|name| JsValue::from(js_string!(name)));
    Ok(boa_engine::object::builtins::JsArray::from_iter(names, context).into())
}

pub(super) fn css_property_supported(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let name = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    Ok(JsValue::from(blitz_dom::css_property_is_supported(&name)))
}

/// `__blitz_parse_transform(string)`: parse a CSS `<transform-list>` into a
/// 4x4 matrix. Returns `[elements, is2D]` (16 column-major elements), or
/// `null` if the string is not a valid transform list.
pub(super) fn parse_transform(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let value = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let Some((elements, is_2d)) = blitz_dom::parse_transform_matrix(&value) else {
        return Ok(JsValue::null());
    };
    let elements = boa_engine::object::builtins::JsArray::from_iter(
        elements.into_iter().map(JsValue::from),
        context,
    );
    Ok(boa_engine::object::builtins::JsArray::from_iter(
        [elements.into(), JsValue::from(is_2d)],
        context,
    )
    .into())
}

/// `CSS.supports()`: the two-argument form checks a property/value declaration,
/// the one-argument form evaluates a `@supports` condition
pub(super) fn css_supports(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let supported = if args.len() >= 2 {
        let property = to_rust_string(&args[0], context)?;
        let value = to_rust_string(&args[1], context)?;
        ctx.doc.borrow().css_declaration_is_valid(&property, &value)
    } else {
        let condition = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
        ctx.doc.borrow().css_supports_condition(&condition)
    };
    Ok(JsValue::from(supported))
}

/// `CSS.registerProperty({ name, syntax = "*", inherits, initialValue })`
/// <https://drafts.css-houdini.org/css-properties-values-api-1/#the-registerproperty-function>
pub(super) fn css_register_property(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    use blitz_dom::RegisterCustomPropertyResult as Result_;

    let ctx = dom_ctx(context)?;
    let Some(descriptor) = args.first().and_then(JsValue::as_object) else {
        return Err(JsNativeError::typ()
            .with_message("CSS.registerProperty: argument must be a PropertyDefinition dictionary")
            .into());
    };
    let get = |key: &str, context: &mut Context| -> JsResult<Option<String>> {
        let value = descriptor.get(js_string!(key), context)?;
        if value.is_undefined() {
            return Ok(None);
        }
        Ok(Some(to_rust_string(&value, context)?))
    };
    let Some(name) = get("name", context)? else {
        return Err(JsNativeError::typ()
            .with_message("CSS.registerProperty: 'name' is required")
            .into());
    };
    let inherits = descriptor.get(js_string!("inherits"), context)?;
    if inherits.is_undefined() {
        return Err(JsNativeError::typ()
            .with_message("CSS.registerProperty: 'inherits' is required")
            .into());
    }
    let inherits = inherits.to_boolean();
    let syntax = get("syntax", context)?.unwrap_or_else(|| "*".to_string());
    let initial_value = get("initialValue", context)?;

    let result = ctx.doc.borrow_mut().register_custom_property(
        &name,
        &syntax,
        inherits,
        initial_value.as_deref(),
    );
    let error = match result {
        Result_::SuccessfullyRegistered => return Ok(JsValue::undefined()),
        Result_::InvalidName => JsNativeError::syntax().with_message(format!(
            "CSS.registerProperty: '{name}' is not a valid custom property name"
        )),
        Result_::AlreadyRegistered => JsNativeError::error().with_message(format!(
            "CSS.registerProperty: '{name}' is already registered"
        )),
        Result_::InvalidSyntax => JsNativeError::syntax()
            .with_message(format!("CSS.registerProperty: invalid syntax '{syntax}'")),
        Result_::NoInitialValue => JsNativeError::syntax().with_message(
            "CSS.registerProperty: 'initialValue' is required for non-universal syntax",
        ),
        Result_::InvalidInitialValue | Result_::InitialValueNotComputationallyIndependent => {
            JsNativeError::syntax().with_message("CSS.registerProperty: invalid 'initialValue'")
        }
    };
    Err(error.into())
}

pub(super) fn get_computed_style(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let Some(node_id) = args.first().and_then(node_id_of_value) else {
        return Err(boa_engine::JsNativeError::typ()
            .with_message("getComputedStyle: argument is not an Element")
            .into());
    };
    let proto = ctx.state.borrow().protos().computed_style.clone();
    let obj = JsObject::from_proto_and_data(Some(proto), NodeRef { node_id });
    Ok(wrap_style_object(obj, context))
}

/// `__blitz_measure_text(text, fontFamily, fontSizePx, fontWeight, letterSpacingPx, fontStyle)` (no-browser patch):
/// lays the text out on one line with the document's fonts and returns `[width, ascent, descent, x0, x1, ...]`,
/// the start x of every character (UTF-16 code unit) after the three metrics. Backs SVG text geometry
/// (`getComputedTextLength`, `getStartPositionOfChar`, `getBBox`) and canvas `measureText`.
pub(super) fn measure_text(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    use parley::{FontFamily, FontStyle, FontWeight, StyleProperty};
    let arg = |i: usize, context: &mut Context| -> JsResult<String> {
        Ok(args
            .get(i)
            .map(|v| v.to_string(context))
            .transpose()?
            .map(|s| s.to_std_string_escaped())
            .unwrap_or_default())
    };
    let text = arg(0, context)?;
    let family = arg(1, context)?;
    let size = args
        .get(2)
        .map(|v| v.to_number(context))
        .transpose()?
        .unwrap_or(16.0);
    let weight = args
        .get(3)
        .map(|v| v.to_number(context))
        .transpose()?
        .unwrap_or(400.0);
    let spacing = args
        .get(4)
        .map(|v| v.to_number(context))
        .transpose()?
        .unwrap_or(0.0);
    let italic = arg(5, context)?.contains("italic");
    let ctx = crate::dom::dom_ctx(context)?;
    let fcx = ctx.doc.borrow().font_context();
    let mut out: Vec<JsValue> = vec![];
    if let Ok(mut fcx) = fcx.lock() {
        let mut lcx: parley::LayoutContext<()> = parley::LayoutContext::new();
        let fam = if family.trim().is_empty() {
            "sans-serif".to_string()
        } else {
            family.replace('"', "'")
        };
        let mut b = lcx.ranged_builder(&mut fcx, &text, 1.0, true);
        b.push_default(StyleProperty::FontFamily(FontFamily::Source(
            fam.as_str().into(),
        )));
        b.push_default(StyleProperty::FontSize(size as f32));
        b.push_default(StyleProperty::FontWeight(FontWeight::new(weight as f32)));
        b.push_default(StyleProperty::LetterSpacing(spacing as f32));
        if italic {
            b.push_default(StyleProperty::FontStyle(FontStyle::Italic));
        }
        let mut layout = b.build(&text);
        layout.break_all_lines(None);
        let (mut ascent, mut descent) = (size * 0.8, size * 0.2);
        // character start positions by byte offset, from the clusters
        let mut starts: Vec<(usize, f64)> = vec![];
        for line in layout.lines() {
            for item in line.items() {
                if let parley::PositionedLayoutItem::GlyphRun(gr) = item {
                    let fm = gr.run().font_metrics();
                    ascent = fm.ascent as f64;
                    descent = fm.descent as f64;
                    let mut x = gr.offset() as f64;
                    for cl in gr.run().visual_clusters() {
                        starts.push((cl.text_range().start, x));
                        x += cl.advance() as f64;
                    }
                }
            }
        }
        starts.sort_by_key(|s| s.0);
        out.push(JsValue::from(layout.full_width() as f64));
        out.push(JsValue::from(ascent));
        out.push(JsValue::from(descent));
        let mut si = 0;
        let mut last = 0.0;
        for (bi, ch) in text.char_indices() {
            while si < starts.len() && starts[si].0 <= bi {
                last = starts[si].1;
                si += 1;
            }
            for _ in 0..ch.len_utf16() {
                out.push(JsValue::from(last));
            }
        }
    }
    Ok(boa_engine::object::builtins::JsArray::from_iter(out, context).into())
}

/// `__blitz_path_geometry(d, lengthOrNegative)` (no-browser patch): an SVG path's exact length (arcs and curves
/// included), or, given a distance, `[x, y, angle]` of the point that far along it. Backs `getTotalLength` /
/// `getPointAtLength` on <path>, <line>, <polyline>, <polygon>, <rect>, <circle> and <ellipse> (as path data).
pub(super) fn path_geometry(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    use kurbo::{ParamCurve, ParamCurveArclen, ParamCurveDeriv};
    let d = args
        .first()
        .map(|v| v.to_string(context))
        .transpose()?
        .map(|s| s.to_std_string_escaped())
        .unwrap_or_default();
    let at = args
        .get(1)
        .map(|v| v.to_number(context))
        .transpose()?
        .unwrap_or(-1.0);
    let Ok(path) = kurbo::BezPath::from_svg(&d) else {
        return Ok(JsValue::from(0.0));
    };
    const ACC: f64 = 1e-3;
    let segs: Vec<kurbo::PathSeg> = path.segments().collect();
    let lens: Vec<f64> = segs.iter().map(|s| s.arclen(ACC)).collect();
    if at < 0.0 {
        return Ok(JsValue::from(lens.iter().sum::<f64>()));
    }
    let mut left = at;
    let point = |seg: &kurbo::PathSeg, t: f64| -> (kurbo::Point, f64) {
        let p = seg.eval(t);
        let dv = match seg {
            kurbo::PathSeg::Line(l) => l.deriv().eval(t),
            kurbo::PathSeg::Quad(q) => q.deriv().eval(t),
            kurbo::PathSeg::Cubic(c) => c.deriv().eval(t),
        };
        (p, dv.y.atan2(dv.x).to_degrees())
    };
    for (seg, len) in segs.iter().zip(lens.iter()) {
        if left <= *len || std::ptr::eq(seg, segs.last().unwrap_or(seg)) {
            let t = if *len > 0.0 {
                seg.inv_arclen(left.min(*len), ACC)
            } else {
                0.0
            };
            let (p, a) = point(seg, t);
            return Ok(boa_engine::object::builtins::JsArray::from_iter(
                [JsValue::from(p.x), JsValue::from(p.y), JsValue::from(a)],
                context,
            )
            .into());
        }
        left -= len;
    }
    let p = path
        .elements()
        .first()
        .and_then(|e| e.end_point())
        .unwrap_or_default();
    Ok(boa_engine::object::builtins::JsArray::from_iter(
        [JsValue::from(p.x), JsValue::from(p.y), JsValue::from(0.0)],
        context,
    )
    .into())
}

/// `__blitz_png_data_url(width, height, rgbaTypedArray)` (no-browser patch): canvas pixels (`putImageData`) as a
/// `data:image/png;base64,...` URL, so the canvas recording (an SVG) can show them as an `<image>`.
pub(super) fn png_data_url(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    use boa_engine::object::builtins::{JsArrayBuffer, JsTypedArray};
    let w = args
        .first()
        .map(|v| v.to_number(context))
        .transpose()?
        .unwrap_or(0.0)
        .max(0.0) as u32;
    let h = args
        .get(1)
        .map(|v| v.to_number(context))
        .transpose()?
        .unwrap_or(0.0)
        .max(0.0) as u32;
    let need = (w as usize).saturating_mul(h as usize).saturating_mul(4);
    if w == 0 || h == 0 || need > (64 << 20) {
        return Ok(JsValue::from(boa_engine::js_string!("")));
    }
    let Some(obj) = args.get(2).and_then(|v| v.as_object()) else {
        return Ok(JsValue::from(boa_engine::js_string!("")));
    };
    let mut rgba = vec![0u8; need];
    if let Ok(ta) = JsTypedArray::from_object(obj.clone()) {
        let off = ta.byte_offset(context)?;
        let len = ta.byte_length(context)?;
        if let Some(buf) = ta
            .buffer(context)?
            .as_object()
            .and_then(|b| JsArrayBuffer::from_object(b.clone()).ok())
        {
            if let Some(bytes) = buf.data() {
                let src = bytes
                    .get(off..off.saturating_add(len).min(bytes.len()))
                    .unwrap_or(&[]);
                let n = src.len().min(need);
                rgba[..n].copy_from_slice(&src[..n]);
            }
        }
    }
    let mut png_bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png_bytes, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let ok = enc
            .write_header()
            .and_then(|mut wr| wr.write_image_data(&rgba));
        if ok.is_err() {
            return Ok(JsValue::from(boa_engine::js_string!("")));
        }
    }
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(22 + png_bytes.len() * 4 / 3 + 4);
    out.push_str("data:image/png;base64,");
    for c in png_bytes.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    Ok(JsValue::from(boa_engine::JsString::from(out.as_str())))
}

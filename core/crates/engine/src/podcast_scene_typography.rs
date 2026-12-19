// Inspection uses the same font resolver and vector glyph layout as text_geom.
// Included inside podcast_scene so aliases and importer registration stay shared.
pub fn text_metrics(doc: &ec::keyframe::TextDoc) -> Value {
    register_fonts();
    // Saved documents are untrusted; do not allocate an inspection layout without bounds.
    if doc.text.len() > 8000 || doc.runs.len() > 8000 || !doc.size.is_finite() || !(1.0..=2000.0).contains(&doc.size) {
        return json!({"error":"Text metrics require at most 8000 bytes and a finite 1–2000 px size"});
    }
    let runs=doc.runs();
    if runs.iter().any(|run| !run.style.size.is_finite() || !(1.0..=2000.0).contains(&run.style.size) ||
        !finite([run.style.tracking,run.style.baseline_shift,run.style.h_scale,run.style.v_scale],100_000.0)) {
        return json!({"error":"Text metrics require finite bounded character styles"});
    }
    let requested_family=SCENE_FONTS.iter().find(|(_,_,name,_)|*name==doc.font).map(|(family,_,_,_)|*family).unwrap_or(&doc.font);
    let resolved = ec::text::fonts::resolve(&doc.font, &doc.style);
    let face = ec::text::fonts::face(resolved.face);
    let layout = ec::text::layout_doc(doc);
    let mut faces = BTreeMap::new();
    let glyphs: Vec<Value> = layout.glyphs.iter().map(|g| {
        let info = ec::text::fonts::face(g.face);
        faces.entry(g.face).or_insert_with(|| json!({"family":info.info.family,"style":info.info.style,"face":info.info.postscript,"weight":info.info.weight,"origin":info.info.origin}));
        let bounds = if g.path.elements().is_empty() { Value::Null } else {
            let b = ec::text::kurbo::Shape::bounding_box(&g.path);
            json!([g.origin.x+b.x0,g.origin.y+b.y0,g.origin.x+b.x1,g.origin.y+b.y1])
        };
        json!({"character":g.char_index,"glyph":g.gid,"line":g.line_index,"origin":[g.origin.x,g.origin.y],"advance":g.advance,"bounds":bounds,"face":info.info.postscript,"syntheticBold":g.synth_bold})
    }).collect();
    let style_substitution = !doc.style.is_empty() && !face.info.style.eq_ignore_ascii_case(&doc.style);
    json!({
        "requested":{"family":requested_family,"style":doc.style,"nativeRequest":doc.font},
        "resolved":{"family":face.info.family,"style":face.info.style,"face":face.info.postscript,"fullName":face.info.full_name,"weight":face.info.weight,"origin":face.info.origin},
        "fallback":resolved.missing || style_substitution || resolved.synth_bold || resolved.synth_italic,
        "missingFamily":resolved.missing,"syntheticBold":resolved.synth_bold,"syntheticItalic":resolved.synth_italic,
        "glyphFallback":layout.glyphs.iter().any(|g|g.face != resolved.face),"faces":faces.into_values().collect::<Vec<_>>(),
        "bounds":layout.bounds,"baseline":layout.line_boxes.first().map(|line|line[1]),
        "lines":layout.line_boxes.iter().map(|line|json!({"x":line[0],"baseline":line[1],"advance":line[2],"height":line[3]})).collect::<Vec<_>>(),
        "advanceWidth":layout.line_boxes.iter().map(|line|line[2]).fold(0.0_f64,f64::max),
        "tracking":doc.tracking,"kerning":doc.kerning,"glyphs":glyphs,
        "coordinateSpace":"layer","boundsKind":"glyph outlines before character animation, stroke and effects","rasterTolerancePx":1.0
    })
}

#[cfg(test)]
mod typography_tests {
    use super::*;
    #[test]
    fn bundled_faces_and_missing_face_report_renderer_resolution() {
        for (family, style, weight) in [("Poppins","Bold",700),("DM Sans","Medium",500)] {
            let doc = ec::keyframe::TextDoc {text:"2026".into(),font:font_face(family,style).into(),style:style.into(),size:100.0,..Default::default()};
            let m = text_metrics(&doc);
            assert_eq!(m["resolved"]["weight"],weight);
            assert_eq!(m["fallback"],false);
            assert!(m["advanceWidth"].as_f64().unwrap() > 100.0);
            let b = m["bounds"].as_array().unwrap();
            assert!(b[1].as_f64().unwrap() < m["baseline"].as_f64().unwrap());
            let saved: ec::keyframe::TextDoc = serde_json::from_value(serde_json::to_value(doc).unwrap()).unwrap();
            assert_eq!(text_metrics(&saved),m);
        }
        let doc = ec::keyframe::TextDoc {font:"Unavailable Scene Face 123".into(),text:"Title".into(),..Default::default()};
        assert_eq!(text_metrics(&doc)["missingFamily"],true);
    }
    #[test]
    fn measurements_are_the_renderer_glyph_paths_and_whitespace_has_advance() {
        let doc = ec::keyframe::TextDoc {text:"AV 2026".into(),size:100.0,tracking:20.0,..Default::default()};
        let m = text_metrics(&doc);
        assert_eq!(m["bounds"],json!(ec::text::layout_doc(&doc).bounds));
        assert_eq!(m["glyphs"].as_array().unwrap().len(),7);
        assert!(m["glyphs"][2]["bounds"].is_null());
        assert!(m["glyphs"][2]["advance"].as_f64().unwrap() > 0.0);
    }
}

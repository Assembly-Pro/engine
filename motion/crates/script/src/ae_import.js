// Rebuilds an "assembly-ae-dump-v1" document (written by Assembly Pro's "Send to Assembly Pro"
// The reference motion graphics app script) through the reference motion graphics app scripting object model. Plain ES3 so the same
// code runs in the motion engine's scripting runtime (the import) and in the reference motion graphics app itself (the
// oracle round trip). Everything that cannot be rebuilt is reported, never dropped silently.
//
// __assemblyReplay(dump) -> { comp: CompItem, report: { layers, built, placeholders, props, set,
//   skipped: [{ where, what }] } }
function __assemblyReplay(dump) {
  if (!dump || dump.format !== "assembly-ae-dump-v1") throw new Error("not an assembly-ae-dump-v1 document");
  var isAE = typeof __call !== "function";
  var report = { layers: 0, built: 0, placeholders: 0, props: 0, set: 0, skipped: [] };
  var items = {}, made = {}, i;
  for (i = 0; i < dump.items.length; i++) items[dump.items[i].id] = dump.items[i];
  function skip(where, what) { report.skipped.push({ where: where, what: what }); }
  for (i = 0; i < (dump.unsupported || []).length; i++) skip(dump.unsupported[i].where, "not exported: " + dump.unsupported[i].what);

  var halfFrame = 0.5 / 30;  // of the composition being built
  var INTERP = { linear: KeyframeInterpolationType.LINEAR, bezier: KeyframeInterpolationType.BEZIER, hold: KeyframeInterpolationType.HOLD };
  var MATTE = { "alpha": TrackMatteType.ALPHA, "alpha-inverted": TrackMatteType.ALPHA_INVERTED, "luma": TrackMatteType.LUMA, "luma-inverted": TrackMatteType.LUMA_INVERTED };
  var JUST = { left: "LEFT_JUSTIFY", right: "RIGHT_JUSTIFY", center: "CENTER_JUSTIFY", fullLeft: "FULL_JUSTIFY_LASTLINE_LEFT",
    fullRight: "FULL_JUSTIFY_LASTLINE_RIGHT", fullCenter: "FULL_JUSTIFY_LASTLINE_CENTER", fullFull: "FULL_JUSTIFY_LASTLINE_FULL" };
  var ORIENT = { off: "NO_AUTO_ORIENT", alongPath: "ALONG_PATH", towardsPoi: "CAMERA_OR_POINT_OF_INTEREST", charactersTowardCamera: "CHARACTERS_TOWARD_CAMERA" };

  function textDoc(o, base) {
    var d = base || new TextDocument(o.text);
    d.text = o.text;
    function put(k, v) { try { if (v !== undefined) d[k] = v; } catch (e) {} }
    if (isAE) put("font", o.font);
    else { put("font", o.fontFamily || o.font); put("fontStyle", o.fontStyle); }
    put("fontSize", o.fontSize); put("applyFill", o.applyFill); put("applyStroke", o.applyStroke);
    if (o.applyFill) put("fillColor", o.fillColor);
    if (o.applyStroke) { put("strokeColor", o.strokeColor); put("strokeWidth", o.strokeWidth); put("strokeOverFill", o.strokeOverFill); }
    put("tracking", o.tracking);
    if (o.autoLeading === false) put("leading", o.leading); else put("autoLeading", true);
    put("baselineShift", o.baselineShift); put("fauxBold", o.fauxBold); put("fauxItalic", o.fauxItalic);
    put("allCaps", o.allCaps); put("smallCaps", o.smallCaps); put("horizontalScale", o.horizontalScale);
    put("verticalScale", o.verticalScale); put("tsume", o.tsume);
    if (o.justification) put("justification", ParagraphJustification[JUST[o.justification]]);
    if (o.boxText && o.boxTextSize) put("boxTextSize", o.boxTextSize);
    return d;
  }
  function val(p, v) {
    var t = p.propertyValueType;
    if (t === PropertyValueType.TEXT_DOCUMENT) return textDoc(v, isAE ? p.value : null);
    if (t === PropertyValueType.SHAPE) {
      var s = new Shape();
      s.vertices = v.v; s.inTangents = v.i; s.outTangents = v.o; s.closed = v.c;
      return s;
    }
    return v;
  }
  function ease(a) {
    var o = [];
    for (var j = 0; j < a.length; j++) o.push(new KeyframeEase(a[j][0], Math.max(0.1, Math.min(100, a[j][1]))));
    return o;
  }
  // Values / keyframes of one property, read back as the reference motion graphics app stored them.
  // Raw-unit percentages (the reference motion graphics app maximum 1 or 255, e.g. Fill / Drop Shadow opacity) become the
  // 0-100 percent the motion engine shows and stores.
  function unitScale(p, n) {
    if (isAE || (n.mx !== 1 && n.mx !== 255)) return 1;
    try { return p.hasMax && p.maxValue === 100 ? 100 / n.mx : 1; } catch (e) { return 1; }
  }
  function scaled(k, f) {
    if (f === 1 || typeof k.v !== "number") return k;
    var o = { t: k.t, v: k.v * f, ii: k.ii, oi: k.oi, tc: k.tc, ta: k.ta, ie: k.ie, oe: k.oe };
    function sc(a) { var r = []; for (var q = 0; q < a.length; q++) r.push([a[q][0] * f, a[q][1]]); return r; }
    if (k.ie) { o.ie = sc(k.ie); o.oe = sc(k.oe); }
    return o;
  }
  function setProp(p, n, where) {
    if (!n.d) report.props++;
    var f = unitScale(p, n);
    if (f !== 1) {
      var m = { m: n.m, n: n.n, d: n.d, sep: n.sep };
      if (n.k) { m.k = []; for (var q = 0; q < n.k.length; q++) m.k.push(scaled(n.k[q], f)); } else m.v = n.v * f;
      n = m;
    }
    if (n.sep) p.dimensionsSeparated = true;
    if (n.k) {
      var j, k, m, lost = false;
      for (j = 0; j < n.k.length; j++) p.setValueAtTime(n.k[j].t, val(p, n.k[j].v));
      // Drop keys that were there before (time remapping starts with two); removing first could
      // hide the property in the reference motion graphics app.
      for (j = p.numKeys; j >= 1; j--) {
        var keep = false, t = p.keyTime(j);
        // Half a frame: The reference motion graphics app times use its float rate (29.9700012 fps), ours the exact 30000/1001.
        for (m = 0; m < n.k.length && !keep; m++) keep = Math.abs(n.k[m].t - t) < halfFrame;
        if (!keep) p.removeKey(j);
      }
      if (p.numKeys !== n.k.length) { skip(where, "kept " + p.numKeys + " of " + n.k.length + " keyframes"); lost = true; }
      for (j = 0; j < n.k.length && j < p.numKeys; j++) {
        k = n.k[j];
        var at = j + 1;
        try {
          p.setInterpolationTypeAtKey(at, INTERP[k.ii], INTERP[k.oi]);
          if (k.si && k.so && !k.sa) p.setSpatialTangentsAtKey(at, k.si, k.so);
          if (k.sc) p.setSpatialContinuousAtKey(at, true);
          if (k.sa) p.setSpatialAutoBezierAtKey(at, true);
          if (k.tc) p.setTemporalContinuousAtKey(at, true);
          if (k.ta) p.setTemporalAutoBezierAtKey(at, true);
          else if (k.ie && k.oe && (k.ii === "bezier" || k.oi === "bezier")) p.setTemporalEaseAtKey(at, ease(k.ie), ease(k.oe));
        } catch (e) { skip(where, "key " + at + " easing: " + e.toString()); }
      }
      // Roving last: it retimes the key from its neighbours.
      for (j = 0; j < n.k.length && j < p.numKeys; j++) if (n.k[j].r) { try { p.setRovingAtKey(j + 1, true); } catch (e) { skip(where, "roving: " + e.toString()); } }
    } else if (n.v !== undefined) {
      p.setValue(val(p, n.v));
    }
    if (!n.d && !lost) report.set++;
  }

  function byName(g, name) {
    var p = g.property(name);
    if (p || isAE) return p;
    for (var a = 1; a <= g.numProperties; a++) {
      var sub = g.property(a);
      if (sub && sub.propertyType === PropertyType.NAMED_GROUP && (p = sub.property(name))) return p;
    }
    return null;
  }
  function allDefault(n) {
    if (!n.g) return !!n.d;
    for (var a = 0; a < n.g.length; a++) if (!allDefault(n.g[a])) return false;
    return true;
  }
  var expressions = [];  // [property getter, node, where]: set once every layer exists
  // Children of a property group, by match name (indexed groups: added in order). The reference motion graphics app invalidates
  // property references whenever a property is added to the layer, so every access re-resolves
  // from the layer through `get` (the group) and the child's index.
  function group(get, n, where, depth) {
    if (depth > 16) { skip(where, "property tree too deep"); return; }
    for (var j = 0; j < n.g.length; j++) {
      var c = n.g[j], w = where + "/" + c.n, p = null;
      try {
        // Text animator properties sit in a named group but are added like indexed members.
        var g = get();
        // Defaults (`d`) are never added: The reference motion graphics app lists optional members (Dash 2, Gap 2...) it has not
        // added, and adding them changes the result.
        if (n.ix || (c.g === undefined && !c.d && g.canAddProperty(c.m))) p = g.addProperty(c.m);
        // Display names stand in for unmapped match names, but never for defaults: The reference motion graphics app lists
        // optional members it has not added (Dash, Gap) whose names match live properties here.
        // Effect parameters (`<effect>-0003`) go by display name: The reference motion graphics app's numbers count topic-group
        // markers and our parameters may sit in a topic sub-group (4-Color Gradient's
        // Positions & Colors), so a number could land on the wrong parameter.
        else if (/-\d{4}$/.test(c.m)) p = byName(g, c.n);
        else p = g.property(c.m) || (c.d ? null : g.property(c.n));
      } catch (e) { p = null; }
      // `d`: The reference motion graphics app's own default inside an added item; missing it here loses nothing.
      if (!p) { if (!allDefault(c)) skip(w, "no " + c.m + " in Assembly Pro"); continue; }
      // The motion engine's references stay valid (uids); the reference motion graphics app's must be re-resolved by index.
      var child = isAE ? (function (g, i) { return function () { return g().property(i); }; })(get, p.propertyIndex)
        : (function (q) { return function () { return q; }; })(p);
      if (c.g) {
        if (n.ix) { try { child().name = c.n; } catch (e) {} }
        if (c.mask) {
          try { child().maskMode = c.mask.mode; child().inverted = c.mask.inverted; } catch (e) { skip(w, "mask mode: " + e.toString()); }
          if (c.mask.rotoBezier) skip(w, "RotoBezier mask (rebuilt as plain Bezier)");
          if (c.mask.featherFalloff === "linear") skip(w, "linear mask feather falloff (smooth used)");
        }
        group(child, c, w, depth + 1);
        if (c.off) { try { child().enabled = false; } catch (e) { skip(w, "disabled state"); } }
        continue;
      }
      try { setProp(child(), c, w); } catch (e) { if (!c.d) skip(w, "value: " + e.toString()); }
      if (c.x !== undefined) expressions.push([child, c, w]);
    }
  }

  function placeholder(comp, d, src, what) {
    var w = (src && src.width) || comp.width, h = (src && src.height) || comp.height;
    report.placeholders++;
    skip(comp.name + "/" + d.index + " " + d.name, what + " (placeholder solid)");
    return comp.layers.addSolid([0.5, 0.5, 0.5], d.name, w, h, 1);
  }

  // The reference motion graphics app applies character styles only to existing characters: create text layers with their text.
  function firstText(d) {
    for (var a = 0; a < d.props.length; a++) if (d.props[a].m === "ADBE Text Properties") {
      var g = d.props[a].g;
      for (var b = 0; b < g.length; b++) if (g[b].m === "ADBE Text Document") return g[b].k ? g[b].k[0].v.text : g[b].v.text;
    }
    return "";
  }
  function newLayer(comp, d) {
    var src = d.source !== undefined ? items[d.source] : null;
    switch (d.type) {
      case "solid": return comp.layers.addSolid(src.color, d.name, src.width, src.height, src.pixelAspect || 1);
      case "null": return comp.layers.addNull();
      case "text": return comp.layers.addText(firstText(d));
      case "shape": return comp.layers.addShape();
      case "camera": return comp.layers.addCamera(d.name, [comp.width / 2, comp.height / 2]);
      case "light":
        var lt = comp.layers.addLight(d.name, [comp.width / 2, comp.height / 2]);
        try { lt.lightType = LightType[d.lightType]; } catch (e) { skip(comp.name + "/" + d.name, "light type " + d.lightType); }
        return lt;
      case "precomp": return made[d.source] ? comp.layers.add(made[d.source]) : placeholder(comp, d, src, "missing precomp");
      case "footage": return placeholder(comp, d, src, (src && src.kind === "file" ? "footage file " + src.path : "footage"));
      default: return placeholder(comp, d, src, "layer kind " + d.type);
    }
  }

  // The motion engine creates a layer's styles on demand ("outerGlow/enabled" -> outerGlow).
  var STYLE = { frameFX: "stroke", solidFill: "colorOverlay", gradientFill: "gradientOverlay", chromeFX: "satin" };
  function addStyles(l, n) {
    for (var a = 0; a < n.g.length; a++) {
      var id = n.g[a].m.split("/")[0];
      if (n.g[a].m.indexOf("/") < 0) continue;
      try { __call("layer.style.add", { comp: l.__comp, layers: [l.__id], style: STYLE[id] || id }); } catch (e) {}
    }
    try { return l.property(n.m); } catch (e) { return null; }
  }
  function layerProps(l, d, where) {
    function sw(k, v) { if (v === undefined) return; try { if (l[k] !== v) l[k] = v; } catch (e) { skip(where, k + ": " + e.toString()); } }
    try { l.name = d.name; } catch (e) {}
    sw("startTime", d.startTime);
    sw("stretch", d.stretch);
    sw("inPoint", d.inPoint);
    sw("outPoint", d.outPoint);
    if (d.type !== "camera" && d.type !== "light") {
      sw("threeDLayer", d.threeD); sw("adjustmentLayer", d.adjustment); sw("guideLayer", d.guide); sw("motionBlur", d.motionBlur);
      sw("collapseTransformation", d.collapse); sw("effectsActive", d.effectsActive); sw("preserveTransparency", d.preserveTransparency);
      if (d.blend && d.blend !== "NORMAL") sw("blendingMode", BlendingMode[d.blend]);
      if (d.timeRemap) sw("timeRemapEnabled", true);
      if (d.frameBlending) skip(where, "frame blending");
    }
    if (d.autoOrient && d.autoOrient !== "off" && ORIENT[d.autoOrient]) sw("autoOrient", AutoOrientType[ORIENT[d.autoOrient]]);
    for (var j = 0; j < d.props.length; j++) {
      var n = d.props[j], g = null, w = where + "/" + n.n;
      try { g = l.property(n.m); } catch (e) {}
      if (!g && n.m === "ADBE Layer Styles" && !isAE) g = addStyles(l, n);
      if (!g) { skip(w, "no " + n.m + " in Assembly Pro"); continue; }
      var top = isAE ? (function (L, i) { return function () { return L.property(i); }; })(l, g.propertyIndex) : (function (q) { return function () { return q; }; })(g);
      if (n.g) group(top, n, w, 1);
      else { try { setProp(top(), n, w); } catch (e) { skip(w, "value: " + e.toString()); } if (n.x !== undefined) expressions.push([top, n, w]); }
    }
    if (d.markers) for (j = 0; j < d.markers.length; j++) {
      var m = d.markers[j].v, mv = new MarkerValue(m.comment || "", m.chapter || "", m.url || "", m.frameTarget || "", m.cuePointName || "");
      mv.duration = m.duration || 0;
      try { l.marker.setValueAtTime(d.markers[j].t, mv); } catch (e) { skip(where, "marker: " + e.toString()); }
    }
    if (d.label !== undefined) sw("label", d.label);
  }
  // Switches last: setting a track matte turns the matte layer's video off in the reference motion graphics app.
  function switches(l, d, where) {
    function sw(k, v) { if (v === undefined) return; try { if (l[k] !== v) l[k] = v; } catch (e) { skip(where, k + ": " + e.toString()); } }
    sw("enabled", d.enabled); sw("shy", d.shy); sw("solo", d.solo);
  }

  function build(c, depth) {
    if (made[c.id] || depth > 16) return;
    var j;
    for (j = 0; j < c.layers.length; j++) if (c.layers[j].type === "precomp" && items[c.layers[j].source]) build(items[c.layers[j].source], depth + 1);
    var comp = app.project.items.addComp(c.name, c.width, c.height, c.pixelAspect || 1, c.duration, c.fps);
    halfFrame = 0.5 / c.fps;
    made[c.id] = comp;
    try { comp.bgColor = c.bgColor; } catch (e) {}
    try { if (c.motionBlur) { comp.motionBlur = true; comp.shutterAngle = c.shutterAngle; comp.shutterPhase = c.shutterPhase; comp.motionBlurSamplesPerFrame = c.samples; comp.motionBlurAdaptiveSampleLimit = c.adaptiveLimit; } } catch (e) { skip(c.name, "motion blur settings: " + e.toString()); }
    if (c.renderer && c.renderer !== "ADBE Advanced 3d" && c.renderer !== "ADBE Standard 3d") skip(c.name, "renderer " + c.renderer + " (Classic 3D used)");
    var layers = [];
    for (j = c.layers.length - 1; j >= 0; j--) {  // bottom first: each new layer lands on top
      var d = c.layers[j];
      report.layers++;
      try { layers[j] = newLayer(comp, d); if (layers[j]) report.built++; } catch (e) { skip(c.name + "/" + d.index + " " + d.name, "layer: " + e.toString()); }
    }
    for (j = 0; j < c.layers.length; j++) if (layers[j]) layerProps(layers[j], c.layers[j], c.name + "/" + c.layers[j].index + " " + c.layers[j].name);
    for (j = 0; j < c.layers.length; j++) {
      var dl = c.layers[j], l = layers[j];
      if (!l) continue;
      if (dl.parent && layers[dl.parent - 1]) { try { l.setParentWithJump(layers[dl.parent - 1]); } catch (e) { skip(c.name + "/" + dl.name, "parent: " + e.toString()); } }
      if (dl.matte) { try { l.trackMatteType = MATTE[dl.matte]; } catch (e) { skip(c.name + "/" + dl.name, "track matte: " + e.toString()); } }
    }
    for (j = 0; j < c.layers.length; j++) if (layers[j]) switches(layers[j], c.layers[j], c.name + "/" + c.layers[j].index + " " + c.layers[j].name);
    if (c.markers) for (j = 0; j < c.markers.length; j++) {
      var m = c.markers[j].v, mv = new MarkerValue(m.comment || "", m.chapter || "", m.url || "", m.frameTarget || "", m.cuePointName || "");
      mv.duration = m.duration || 0;
      try { comp.markerProperty.setValueAtTime(c.markers[j].t, mv); } catch (e) { skip(c.name, "comp marker: " + e.toString()); }
    }
  }

  build(items[dump.root], 0);
  for (i = 0; i < expressions.length; i++) {
    var e = expressions[i];
    try { var xp = e[0](); xp.expression = e[1].x; if (e[1].xoff) xp.expressionEnabled = false; } catch (err) { skip(e[2], "expression: " + err.toString()); }
  }
  return { comp: made[dump.root], report: report };
}

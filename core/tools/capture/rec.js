// Shared by the browser capture and the engine code-layer wrapper (same text in both, so op
// classes match). __mkRec(real, opts) returns a 2D-context proxy that classifies every draw call
// and either records it (capture) or lets only allowed classes draw (code-layer band).
//   opts.record(op)  : called per draw op with full details (capture only)
//   opts.allow(key)  : false = skip this op (band mode). A skipped full-canvas opaque fill clears instead.
function __mkRec(real, opts) {
  var path = [];          // current path commands: [cmd, args, matrix]
  var clipDepth = 0, clipStack = [], sstack = [], clips = [], clipsStack = [];   // sstack: the matrix at each save() (parent transforms)
  var W = real.canvas.width, H = real.canvas.height;
  function M() { var t = real.getTransform(); return [t.a, t.b, t.c, t.d, t.e, t.f]; }
  function styleSig(s) {
    if (typeof s === 'string') return 'c';
    if (s && s.__grad) return 'g' + s.__grad.type[0];
    return 'p';
  }
  function styleVal(s) {
    if (typeof s === 'string') return s;
    if (s && s.__grad) return { grad: s.__grad };
    return { pattern: true };
  }
  function rle(cmds) {
    var out = '', last = '', n = 0;
    for (var i = 0; i < cmds.length; i++) {
      var c = cmds[i][0];
      if (c === last) { n++; continue; }
      if (last) out += last + (n > 1 ? n : '');
      last = c; n = 1;
    }
    if (last) out += last + (n > 1 ? n : '');
    return out;
  }
  // renderer-independent font key: weight + px size + first family (Chrome, Skia and the engine
  // each normalize ctx.font differently, and band filtering must see the same key as the capture)
  function canonFont(f) {
    var m = /(?:^|\s)(italic|oblique)?\s*(?:normal\s+|small-caps\s+)*(bold|bolder|lighter|normal|\d{3})?\s*([\d.]+)px\s*(?:\/\s*\S+\s+)?(.+)$/.exec(f || '');
    if (!m) return String(f);
    var w = m[2] === 'bold' ? '700' : !m[2] || m[2] === 'normal' ? '400' : m[2];
    var fam = m[4].split(',')[0].trim().replace(/^["']|["']$/g, '').toLowerCase();
    return (m[1] ? 'italic ' : '') + w + ' ' + (+m[3]) + 'px ' + fam;
  }
  function transparent(c) {
    if (typeof c !== 'string') return false; c = c.replace(/\s/g, '').toLowerCase();
    if (c === 'transparent') return true;
    if (/^#[0-9a-f]{8}$/.test(c)) return c.slice(7) === '00';
    var m = /rgba?\(([^)]*)\)/.exec(c); if (!m) return false; var p = m[1].split(/[,\/]/); return p.length > 3 && +p[3] === 0;
  }
  function stateSig() {
    var s = '';
    if (real.globalCompositeOperation !== 'source-over') s += '|op:' + real.globalCompositeOperation;
    if ((real.shadowBlur > 0 || real.shadowOffsetX || real.shadowOffsetY) && !transparent(real.shadowColor)) s += '|sh';
    if (real.filter && real.filter !== 'none') s += '|f:' + real.filter;
    if (clipDepth > 0) s += '|clip';
    return s;
  }
  function base(kind) {
    return { kind: kind, M: M(), alpha: real.globalAlpha, op: real.globalCompositeOperation,
      shadow: (real.shadowBlur > 0 || real.shadowOffsetX || real.shadowOffsetY) && !transparent(real.shadowColor) ? [real.shadowColor, real.shadowBlur, real.shadowOffsetX, real.shadowOffsetY] : null,
      filter: real.filter, clip: clipDepth, S: opts.record ? sstack.slice() : null, C: opts.record && clips.length ? clips.slice() : null };
  }
  function fullCover(kind, x, y, w, h) {
    // a rect covering the whole canvas in device space (identity-ish transform)
    var t = real.getTransform();
    var x0 = t.a * x + t.e, y0 = t.d * y + t.f, x1 = t.a * (x + w) + t.e, y1 = t.d * (y + h) + t.f;
    return Math.abs(t.b) < 1e-6 && Math.abs(t.c) < 1e-6 && Math.min(x0, x1) <= 0.5 && Math.min(y0, y1) <= 0.5 && Math.max(x0, x1) >= W - 0.5 && Math.max(y0, y1) >= H - 0.5;
  }
  function opaqueColor(s) {
    if (typeof s !== 'string') return false;
    if (s[0] === '#') return s.length === 7 || s.length === 4;
    var m = /rgba?\(([^)]*)\)/.exec(s); if (!m) return true;
    var p = m[1].split(/[ ,\/]+/).filter(Boolean); return p.length < 4 || +p[3] >= 0.999;
  }
  function decide(key, op, coverRect) {
    if (opts.record) opts.record(key, op);
    if (!opts.allow || opts.allow(key)) return true;
    // skipped: a full-canvas opaque background still clears what was under it (keeps trails right)
    if (coverRect && real.globalAlpha >= 0.999 && opaqueColor(real.fillStyle) && fullCover.apply(null, coverRect)) {
      real.save(); real.setTransform(1, 0, 0, 1, 0, 0); real.clearRect(0, 0, W, H); real.restore();
    }
    return false;
  }
  function textMetrics(text) {
    var m = real.measureText(text);
    var b = real.textBaseline; real.textBaseline = 'alphabetic';
    var ma = real.measureText(text); real.textBaseline = b;
    return { w: m.width, asc: m.actualBoundingBoxAscent, desc: m.actualBoundingBoxDescent,
      ascA: ma.actualBoundingBoxAscent, l: m.actualBoundingBoxLeft, r: m.actualBoundingBoxRight };
  }
  var pathCmds = { moveTo: 'M', lineTo: 'L', quadraticCurveTo: 'Q', bezierCurveTo: 'C', arc: 'A', arcTo: 'T', ellipse: 'E', rect: 'R', roundRect: 'O', closePath: 'Z' };
  var wrap = {
    beginPath: function () { path = []; return real.beginPath(); },
    save: function () { clipStack.push(clipDepth); sstack.push(M()); clipsStack.push(clips.slice()); return real.save(); },
    restore: function () { if (clipStack.length) clipDepth = clipStack.pop(); sstack.pop(); if (clipsStack.length) clips = clipsStack.pop(); return real.restore(); },
    reset: function () { clipDepth = 0; clipStack = []; sstack = []; clips = []; clipsStack = []; path = []; return real.reset(); },
    clip: function () { clipDepth++; if (opts.record) clips.push(typeof arguments[0] === 'object' ? { p2d: true } : { path: path.slice() }); return real.clip.apply(real, arguments); },
    fill: function (a, b) {
      if (a && typeof a === 'object') { // Path2D
        if (a.__cmds && !a.__cmds.some(function (c) { return c[0] === 'S' || c[0] === 'X'; })) {
          var m0 = M(); var pc = a.__cmds.map(function (c) { return [c[0], c[1], m0]; });
          var kp = 'fill|' + rle(pc) + '|' + styleSig(real.fillStyle) + stateSig();
          if (decide(kp, Object.assign(base('fill'), { path: pc, rule: b || 'nonzero', style: styleVal(real.fillStyle) }))) return real.fill(a, b);
          return;
        }
        var k1 = 'fill|P2D|' + styleSig(real.fillStyle) + stateSig();
        if (decide(k1, Object.assign(base('fill'), { p2d: true, style: styleVal(real.fillStyle) }))) return real.fill(a, b);
        return;
      }
      var key = 'fill|' + rle(path) + '|' + styleSig(real.fillStyle) + stateSig();
      if (decide(key, Object.assign(base('fill'), { path: path.slice(), rule: a || 'nonzero', style: styleVal(real.fillStyle) }))) return real.fill.apply(real, arguments);
    },
    stroke: function (a) {
      if (a && typeof a === 'object') {
        if (a.__cmds && !a.__cmds.some(function (c) { return c[0] === 'S' || c[0] === 'X'; })) {
          var m1 = M(); var pc2 = a.__cmds.map(function (c) { return [c[0], c[1], m1]; });
          var ks = 'stroke|' + rle(pc2) + '|' + styleSig(real.strokeStyle) + stateSig();
          if (decide(ks, Object.assign(base('stroke'), { path: pc2, style: styleVal(real.strokeStyle), lw: real.lineWidth, cap: real.lineCap, join: real.lineJoin, dash: real.getLineDash(), dashOff: real.lineDashOffset }))) return real.stroke(a);
          return;
        }
        var k1 = 'stroke|P2D|' + styleSig(real.strokeStyle) + stateSig();
        if (decide(k1, Object.assign(base('stroke'), { p2d: true }))) return real.stroke(a);
        return;
      }
      var key = 'stroke|' + rle(path) + '|' + styleSig(real.strokeStyle) + stateSig();
      if (decide(key, Object.assign(base('stroke'), { path: path.slice(), style: styleVal(real.strokeStyle), lw: real.lineWidth, cap: real.lineCap, join: real.lineJoin, dash: real.getLineDash(), dashOff: real.lineDashOffset }))) return real.stroke();
    },
    fillRect: function (x, y, w, h) {
      var key = 'fillRect|' + styleSig(real.fillStyle) + stateSig();
      if (decide(key, Object.assign(base('fillRect'), { r: [x, y, w, h], style: styleVal(real.fillStyle) }), [0, x, y, w, h])) return real.fillRect(x, y, w, h);
    },
    strokeRect: function (x, y, w, h) {
      var key = 'strokeRect|' + styleSig(real.strokeStyle) + stateSig();
      if (decide(key, Object.assign(base('strokeRect'), { r: [x, y, w, h], style: styleVal(real.strokeStyle), lw: real.lineWidth }))) return real.strokeRect(x, y, w, h);
    },
    clearRect: function (x, y, w, h) {
      if (opts.record) opts.record('clearRect', Object.assign(base('clearRect'), { r: [x, y, w, h] }));
      return real.clearRect(x, y, w, h);
    },
    fillText: function (t, x, y, mw) {
      t = String(t);
      var key = 'fillText|' + t + '|' + canonFont(real.font) + '|' + styleSig(real.fillStyle) + stateSig();
      if (decide(key, Object.assign(base('fillText'), { text: t, x: x, y: y, mw: mw, font: real.font, align: real.textAlign, baseline: real.textBaseline, ls: real.letterSpacing, style: styleVal(real.fillStyle), tm: opts.record ? textMetrics(t) : null }))) return real.fillText.apply(real, arguments);
    },
    strokeText: function (t, x, y, mw) {
      t = String(t);
      var key = 'strokeText|' + t + '|' + canonFont(real.font) + '|' + styleSig(real.strokeStyle) + stateSig();
      if (decide(key, Object.assign(base('strokeText'), { text: t, x: x, y: y, font: real.font, align: real.textAlign, baseline: real.textBaseline, style: styleVal(real.strokeStyle), lw: real.lineWidth }))) return real.strokeText.apply(real, arguments);
    },
    drawImage: function (img) {
      var src = img && img.tagName ? img.tagName.toLowerCase() : (img && img.constructor ? img.constructor.name : 'img');
      var key = 'drawImage|' + src + '|' + (img && img.width) + 'x' + (img && img.height) + stateSig();
      var a = Array.prototype.slice.call(arguments); if (img && img.__real) a[0] = img.__real();
      if (decide(key, Object.assign(base('drawImage'), { src: src, args: a.slice(1) }))) return real.drawImage.apply(real, a);
    },
    putImageData: function (d) {
      var key = 'putImageData|' + d.width + 'x' + d.height;
      if (decide(key, Object.assign(base('putImageData'), { w: d.width, h: d.height }))) return real.putImageData.apply(real, arguments);
    },
    createLinearGradient: function (x0, y0, x1, y1) {
      var g = real.createLinearGradient(x0, y0, x1, y1); return tagGrad(g, { type: 'linear', c: [x0, y0, x1, y1], M: M() });
    },
    createRadialGradient: function (x0, y0, r0, x1, y1, r1) {
      var g = real.createRadialGradient(x0, y0, r0, x1, y1, r1); return tagGrad(g, { type: 'radial', c: [x0, y0, r0, x1, y1, r1], M: M() });
    },
    createConicGradient: function (a, x, y) {
      var g = real.createConicGradient(a, x, y); return tagGrad(g, { type: 'conic', c: [a, x, y], M: M() });
    }
  };
  function tagGrad(g, info) {
    info.stops = [];
    var add = g.addColorStop.bind(g);
    try { Object.defineProperty(g, '__grad', { value: info }); } catch (e) {}
    g.addColorStop = function (o, c) { info.stops.push([o, c]); return add(o, c); };
    return g;
  }
  Object.keys(pathCmds).forEach(function (name) {
    wrap[name] = function () { path.push([pathCmds[name], Array.prototype.slice.call(arguments), M()]); return real[name].apply(real, arguments); };
  });
  var proxy = new Proxy(real, {
    get: function (t, k) {
      if (Object.prototype.hasOwnProperty.call(wrap, k)) return wrap[k];
      var v = t[k];
      return typeof v === 'function' ? v.bind(t) : v;
    },
    set: function (t, k, v) { t[k] = v; return true; }
  });
  return proxy;
}
// Seeded Math.random (mulberry32): same sequence in the browser and the engine.
function __seeded(seed) {
  var a = seed >>> 0;
  return function () {
    a = (a + 0x6d2b79f5) >>> 0;
    var t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

// Path2D that remembers its commands (p5 2.x draws everything through Path2D objects), so a
// fill(path) / stroke(path) can be classified and converted like a plain path.
function __mkP2D(Base) {
  if (!Base) return Base;
  var names = { moveTo: 'M', lineTo: 'L', quadraticCurveTo: 'Q', bezierCurveTo: 'C', arc: 'A', arcTo: 'T', ellipse: 'E', rect: 'R', roundRect: 'O', closePath: 'Z' };
  class P extends Base {
    constructor(a) { super(a); this.__cmds = a && a.__cmds ? a.__cmds.slice() : (typeof a === 'string' ? [['S', [a], null]] : []); }
    addPath(p, m) { super.addPath(p, m); if (p && p.__cmds) this.__cmds = this.__cmds.concat(m ? [['X', [], null]] : p.__cmds); }
  }
  Object.keys(names).forEach(function (n) { P.prototype[n] = function () { this.__cmds.push([names[n], Array.prototype.slice.call(arguments), null]); return Base.prototype[n].apply(this, arguments); }; });
  return P;
}

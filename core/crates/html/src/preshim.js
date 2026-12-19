(() => {
  const g = globalThis;
  // console warnings / errors kept for stats.json (pages and runtimes often catch and only log)
  g.__nbLog = [];
  for (const k of ['error', 'warn']) { const o = console[k] && console[k].bind(console); console[k] = (...a) => { if (g.__nbLog.length < 200) g.__nbLog.push(k + ': ' + a.map((x) => (x && x.stack) ? String(x) + ' ' + x.stack : String(x)).join(' ').slice(0, 600)); if (o) o(...a); }; }
  const stubClass = (name, base) => { if (!g[name]) { g[name] = class extends (base || Object) {}; } return g[name]; };
  const E = g.HTMLElement || g.Element || Object;
  const ME = stubClass('HTMLMediaElement', E);
  // media elements on the virtual clock: no real playback; enough of HTMLMediaElement for players and runtimes
  const MPp = ME.prototype;
  const attrProp = (k, bool) => { if (!Object.getOwnPropertyDescriptor(MPp, k)) Object.defineProperty(MPp, k, { configurable: true, get() { return bool ? this.hasAttribute(k) : (this.getAttribute(k) ?? ''); }, set(v) { if (bool) { if (v) this.setAttribute(k, ''); else this.removeAttribute(k); } else this.setAttribute(k, v); } }); };
  attrProp('loop', true); attrProp('autoplay', true); attrProp('controls', true); attrProp('preload', false);
  const field = (k, d) => { if (!Object.getOwnPropertyDescriptor(MPp, k)) Object.defineProperty(MPp, k, { configurable: true, get() { return this['__' + k] ?? (typeof d === 'function' ? d.call(this) : d); }, set(v) { this['__' + k] = v; } }); };
  field('volume', 1); field('muted', function () { return this.hasAttribute('muted'); }); field('playbackRate', 1); field('defaultPlaybackRate', 1);
  field('readyState', 4); field('networkState', 1); field('duration', NaN); field('error', null); field('seeking', false); field('crossOrigin', null);
  field('buffered', { length: 0, start() { return 0; }, end() { return 0; } }); field('seekable', { length: 0, start() { return 0; }, end() { return 0; } });
  if (!Object.getOwnPropertyDescriptor(MPp, 'src')) Object.defineProperty(MPp, 'src', { configurable: true, get() { const s = this.getAttribute('src'); try { return s ? new URL(s, document.baseURI).href : ''; } catch (e) { return s || ''; } }, set(v) { this.setAttribute('src', v); } });
  if (!Object.getOwnPropertyDescriptor(MPp, 'currentSrc')) Object.defineProperty(MPp, 'currentSrc', { configurable: true, get() { const s = this.getAttribute('src') || (this.querySelector('source') && this.querySelector('source').getAttribute('src')); try { return s ? new URL(s, document.baseURI).href : ''; } catch (e) { return s || ''; } } });
  for (const k of ['currentTime', 'paused', 'ended'])
    if (!Object.getOwnPropertyDescriptor(MPp, k)) Object.defineProperty(MPp, k, { configurable: true, get() { return k === 'currentTime' ? (this.__ct || 0) : k === 'paused'; }, set(v) { this.__ct = v; } });
  if (!MPp.play) MPp.play = function () { return Promise.resolve(); };
  if (!MPp.pause) MPp.pause = function () {};
  if (!MPp.load) MPp.load = function () {};
  if (!MPp.canPlayType) MPp.canPlayType = function () { return 'maybe'; };
  if (!MPp.fastSeek) MPp.fastSeek = function (t) { this.currentTime = t; };
  stubClass('HTMLVideoElement', ME); stubClass('HTMLAudioElement', ME);
  if (!g.Audio || !/audio/i.test(String(g.Audio))) g.Audio = function Audio(src) { const a = document.createElement('audio'); if (src !== undefined) a.setAttribute('src', src); return a; };
  for (const k of ['videoWidth', 'videoHeight']) field.call(null, k, 0);
  const CE = stubClass('HTMLCanvasElement', E);
  g.__blitz_tag_protos = { audio: g.HTMLAudioElement.prototype, video: g.HTMLVideoElement.prototype, canvas: CE.prototype };
  for (const el of g.document.querySelectorAll('audio,video,canvas')) Object.setPrototypeOf(el, g.__blitz_tag_protos[String(el.tagName).toLowerCase()]);
  // Canvas 2D, drawn natively (canvas.rs): each canvas is a pixel buffer at its own size; every state change and
  // drawing call is one native call. At paint time each drawn canvas shows as an image (__nbCanvasPaint). Pixel reads
  // (getImageData), <img> sources and patterns work; WebGL and toDataURL send the page to the browser route.
  // a canvas use the renderer cannot draw: the canvas is marked, and the snapshot sends the page to the browser
  const markUnsupported = (canvas, why) => { try { if (canvas && canvas.setAttribute && !canvas.hasAttribute('data-nb-unsupported')) canvas.setAttribute('data-nb-unsupported', why); } catch (e) { /* */ } };
  if (typeof g.ImageData !== 'function') g.ImageData = class ImageData { constructor(a, b, c) { if (a && typeof a === 'object') { this.data = a; this.width = b >>> 0; this.height = c === undefined ? ((a.length / 4 / this.width) | 0) : c >>> 0; } else { this.width = a >>> 0; this.height = b >>> 0; this.data = new Uint8ClampedArray(this.width * this.height * 4); } this.colorSpace = 'srgb'; } };
  const fontOf = (font) => { const fm = /^(.*?)(?:(\d+)\s+)?([\d.]+)px(?:\/\S+)?\s+(.+)$/.exec(font) || []; return { size: parseFloat(fm[3]) || 10, weight: parseFloat(fm[2]) || (/bold/.test(fm[1] || '') ? 700 : 400), italic: /italic|oblique/.test(fm[1] || ''), family: fm[4] || 'sans-serif' }; };
  const ruleOf = (r) => (r === 'evenodd' ? 1 : 0);
  // Path2D: its calls, replayed into the context's path when it is drawn (an SVG path string is not supported)
  const P2 = g.Path2D && /native code/.test(String(g.Path2D)) ? null : class Path2D { constructor(p) { this.__ops = []; if (p && p.__ops) this.__ops = p.__ops.slice(); else if (typeof p === 'string' && p.trim()) this.__svg = true; } addPath(p) { if (p && p.__ops) for (const o of p.__ops) this.__ops.push(o); } };
  if (P2) {
    g.Path2D = P2;
    const ops = { moveTo: 1, lineTo: 2, quadraticCurveTo: 3, bezierCurveTo: 4, closePath: 5, rect: 6, ellipse: 7, arcTo: 8 };
    for (const [k, code] of Object.entries(ops)) P2.prototype[k] = function (...a) { this.__ops.push([code, ...a]); };
    P2.prototype.arc = function (x, y, r, a0, a1, ccw) { this.__ops.push([7, x, y, r, r, 0, a0, a1, ccw ? 1 : 0]); };
    P2.prototype.roundRect = function (x, y, w, h, r) { this.__ops.push([9, x, y, w, h, Array.isArray(r) ? +(r[0] && typeof r[0] === 'object' ? r[0].x : r[0]) || 0 : (r && typeof r === 'object' ? r.x : +r || 0)]); };
  }
  class CanvasGradient { constructor(pid) { this.__pid = pid; } addColorStop(o, c) { if (this.__pid >= 0) __nbcv_stop(this.__pid, +o, String(c)); } }
  class CanvasPattern { constructor(pid) { this.__pid = pid; } setTransform() {} }
  if (!g.CanvasGradient) g.CanvasGradient = CanvasGradient;
  if (!g.CanvasPattern) g.CanvasPattern = CanvasPattern;
  const DEF = () => ({ fill: '#000000', stroke: '#000000', alpha: 1, lw: 1, cap: 'butt', join: 'miter', miter: 10, comp: 'source-over', font: '10px sans-serif', align: 'start', base: 'alphabetic',
    shc: 'rgba(0, 0, 0, 0)', shb: 0, shx: 0, shy: 0, dash: [], doff: 0, smooth: true, quality: 'low', filter: 'none', dir: 'inherit', ls: '0px', ws: '0px', kern: 'auto', stretch: 'normal', caps: 'normal', render: 'auto' });
  const ALIGN = { start: 0, left: 0, center: 1, right: 2, end: 2 };
  const BASE = { alphabetic: 0, top: 1, hanging: 2, middle: 3, bottom: 4, ideographic: 5 };
  // the pixels a drawImage / createPattern source stands for: a canvas id, an image URL, or null (cannot draw)
  const srcRef = (src) => {
    if (!src) return null;
    if (src.__nbCtx) return { ref: src.__nbCtx.__id, w: src.width, h: src.height };
    const tag = String(src.tagName || '').toLowerCase();
    if (tag === 'canvas') return { ref: -1, w: 0, h: 0 }; // never drawn: nothing to draw
    if (tag === 'img' || tag === 'image') {
      const s = src.getAttribute('src') || src.getAttribute('href') || src.getAttribute('xlink:href'); if (!s) return { ref: -1, w: 0, h: 0 };
      let url = s; try { url = new URL(s, document.baseURI).href; } catch (e) { /* */ }
      const sz = __nbcv_imgsize(url); return sz ? { ref: url, w: sz[0], h: sz[1] } : null;
    }
    return null;
  };
  class Ctx2D {
    constructor(canvas, opts) { this.canvas = canvas; this.__id = __nbcv_new(canvas.width, canvas.height); this.__s = DEF(); this.__k = []; this.__opaque = !!(opts && opts.alpha === false); if (this.__opaque) this.__black(); }
    __black() { const i = this.__id; __nbcv_save(i); __nbcv_tf(i, 2); __nbcv_sets(i, 0, '#000'); __nbcv_draw(i, 2, 0, 0, this.canvas.width, this.canvas.height); __nbcv_restore(i); }
    __resize() { __nbcv_size(this.__id, this.canvas.width, this.canvas.height); this.__s = DEF(); this.__k = []; this.__f = null; if (this.__opaque) this.__black(); }
    reset() { this.__resize(); }
    get fillStyle() { return this.__s.fill; }
    set fillStyle(v) { if (v && typeof v === 'object') { if (v.__pid >= 0) { __nbcv_setp(this.__id, 0, v.__pid); this.__s.fill = v; } return; } v = String(v); if (v !== this.__s.fill && __nbcv_sets(this.__id, 0, v)) this.__s.fill = v; }
    get strokeStyle() { return this.__s.stroke; }
    set strokeStyle(v) { if (v && typeof v === 'object') { if (v.__pid >= 0) { __nbcv_setp(this.__id, 1, v.__pid); this.__s.stroke = v; } return; } v = String(v); if (v !== this.__s.stroke && __nbcv_sets(this.__id, 1, v)) this.__s.stroke = v; }
    get globalAlpha() { return this.__s.alpha; } set globalAlpha(v) { v = +v; if (v >= 0 && v <= 1 && v !== this.__s.alpha) { this.__s.alpha = v; __nbcv_set(this.__id, 0, v); } }
    get lineWidth() { return this.__s.lw; } set lineWidth(v) { v = +v; if (v > 0 && isFinite(v) && v !== this.__s.lw) { this.__s.lw = v; __nbcv_set(this.__id, 1, v); } }
    get miterLimit() { return this.__s.miter; } set miterLimit(v) { v = +v; if (v > 0 && isFinite(v)) { this.__s.miter = v; __nbcv_set(this.__id, 2, v); } }
    get lineDashOffset() { return this.__s.doff; } set lineDashOffset(v) { v = +v; if (isFinite(v)) { this.__s.doff = v; __nbcv_set(this.__id, 3, v); } }
    get shadowBlur() { return this.__s.shb; } set shadowBlur(v) { v = +v; if (v >= 0 && isFinite(v)) { this.__s.shb = v; __nbcv_set(this.__id, 4, v); } }
    get shadowOffsetX() { return this.__s.shx; } set shadowOffsetX(v) { v = +v; if (isFinite(v)) { this.__s.shx = v; __nbcv_set(this.__id, 5, v); } }
    get shadowOffsetY() { return this.__s.shy; } set shadowOffsetY(v) { v = +v; if (isFinite(v)) { this.__s.shy = v; __nbcv_set(this.__id, 6, v); } }
    get imageSmoothingEnabled() { return this.__s.smooth; } set imageSmoothingEnabled(v) { this.__s.smooth = !!v; __nbcv_set(this.__id, 7, v ? 1 : 0); }
    get imageSmoothingQuality() { return this.__s.quality; } set imageSmoothingQuality(v) { if (/^(low|medium|high)$/.test(v)) this.__s.quality = v; }
    get globalCompositeOperation() { return this.__s.comp; } set globalCompositeOperation(v) { v = String(v); if (v !== this.__s.comp && __nbcv_sets(this.__id, 2, v)) this.__s.comp = v; }
    get lineCap() { return this.__s.cap; } set lineCap(v) { v = String(v); if (v !== this.__s.cap && __nbcv_sets(this.__id, 3, v)) this.__s.cap = v; }
    get lineJoin() { return this.__s.join; } set lineJoin(v) { v = String(v); if (v !== this.__s.join && __nbcv_sets(this.__id, 4, v)) this.__s.join = v; }
    get shadowColor() { return this.__s.shc; } set shadowColor(v) { v = String(v); if (__nbcv_sets(this.__id, 5, v)) this.__s.shc = v; }
    get filter() { return this.__s.filter; } set filter(v) { v = String(v); this.__s.filter = v; __nbcv_sets(this.__id, 6, v); }
    get font() { return this.__s.font; } set font(v) { this.__s.font = String(v); this.__f = null; }
    get textAlign() { return this.__s.align; } set textAlign(v) { if (v in ALIGN) this.__s.align = v; }
    get textBaseline() { return this.__s.base; } set textBaseline(v) { if (v in BASE) this.__s.base = v; }
    get direction() { return this.__s.dir; } set direction(v) { this.__s.dir = v; }
    get letterSpacing() { return this.__s.ls; } set letterSpacing(v) { this.__s.ls = v; }
    get wordSpacing() { return this.__s.ws; } set wordSpacing(v) { this.__s.ws = v; }
    get fontKerning() { return this.__s.kern; } set fontKerning(v) { this.__s.kern = v; }
    get fontStretch() { return this.__s.stretch; } set fontStretch(v) { this.__s.stretch = v; }
    get fontVariantCaps() { return this.__s.caps; } set fontVariantCaps(v) { this.__s.caps = v; }
    get textRendering() { return this.__s.render; } set textRendering(v) { this.__s.render = v; }
    save() { this.__k.push({ ...this.__s, dash: this.__s.dash.slice() }); __nbcv_save(this.__id); }
    restore() { if (this.__k.length) { this.__s = this.__k.pop(); this.__f = null; __nbcv_restore(this.__id); } }
    setTransform(a, b, c, d, e, f) { if (a === undefined) return this.resetTransform(); if (typeof a === 'object' && a) __nbcv_tf(this.__id, 0, a.a ?? a.m11 ?? 1, a.b ?? a.m12 ?? 0, a.c ?? a.m21 ?? 0, a.d ?? a.m22 ?? 1, a.e ?? a.m41 ?? 0, a.f ?? a.m42 ?? 0); else __nbcv_tf(this.__id, 0, +a, +b, +c, +d, +e, +f); }
    resetTransform() { __nbcv_tf(this.__id, 2); }
    transform(a, b, c, d, e, f) { __nbcv_tf(this.__id, 1, +a, +b, +c, +d, +e, +f); }
    translate(x, y) { __nbcv_tf(this.__id, 1, 1, 0, 0, 1, +x, +y); }
    scale(x, y) { __nbcv_tf(this.__id, 1, +x, 0, 0, +y, 0, 0); }
    rotate(r) { const c = Math.cos(r), s = Math.sin(r); __nbcv_tf(this.__id, 1, c, s, -s, c, 0, 0); }
    getTransform() { const [a, b, c, d, e, f] = __nbcv_gettf(this.__id); const m = { a, b, c, d, e, f, m11: a, m12: b, m21: c, m22: d, m41: e, m42: f, is2D: true, isIdentity: a === 1 && b === 0 && c === 0 && d === 1 && e === 0 && f === 0 };
      m.inverse = () => { const det = a * d - b * c; return det ? { a: d / det, b: -b / det, c: -c / det, d: a / det, e: (c * f - d * e) / det, f: (b * e - a * f) / det } : null; }; return m; }
    beginPath() { __nbcv_p(this.__id, 0); }
    moveTo(x, y) { __nbcv_p(this.__id, 1, x, y); }
    lineTo(x, y) { __nbcv_p(this.__id, 2, x, y); }
    quadraticCurveTo(a, b, x, y) { __nbcv_p(this.__id, 3, a, b, x, y); }
    bezierCurveTo(a, b, c, d, x, y) { __nbcv_p(this.__id, 4, a, b, c, d, x, y); }
    closePath() { __nbcv_p(this.__id, 5); }
    rect(x, y, w, h) { __nbcv_p(this.__id, 6, x, y, w, h); }
    roundRect(x, y, w, h, r) { __nbcv_p(this.__id, 9, x, y, w, h, Array.isArray(r) ? +(r[0] && typeof r[0] === 'object' ? r[0].x : r[0]) || 0 : (r && typeof r === 'object' ? r.x : +r || 0)); }
    arc(x, y, r, a0, a1, ccw) { __nbcv_p(this.__id, 7, x, y, r, r, 0, a0, a1, ccw ? 1 : 0); }
    ellipse(x, y, rx, ry, rot, a0, a1, ccw) { __nbcv_p(this.__id, 7, x, y, rx, ry, rot, a0, a1, ccw ? 1 : 0); }
    arcTo(x1, y1, x2, y2, r) { __nbcv_p(this.__id, 8, x1, y1, x2, y2, r); }
    // a Path2D: drawn in place of the current path, which is kept
    __with(p, f) { if (p.__svg) { markUnsupported(this.canvas, 'Path2D from SVG path data'); return; } const i = this.__id; __nbcv_p(i, 20); for (const o of p.__ops) __nbcv_p(i, ...o); f(); __nbcv_p(i, 21); }
    fill(a, b) { if (a && a.__ops) return this.__with(a, () => __nbcv_draw(this.__id, 0, ruleOf(b))); __nbcv_draw(this.__id, 0, ruleOf(a)); }
    stroke(p) { if (p && p.__ops) return this.__with(p, () => __nbcv_draw(this.__id, 1)); __nbcv_draw(this.__id, 1); }
    clip(a, b) { if (a && a.__ops) return this.__with(a, () => __nbcv_draw(this.__id, 5, ruleOf(b))); __nbcv_draw(this.__id, 5, ruleOf(a)); }
    fillRect(x, y, w, h) { __nbcv_draw(this.__id, 2, x, y, w, h); }
    strokeRect(x, y, w, h) { __nbcv_draw(this.__id, 3, x, y, w, h); }
    clearRect(x, y, w, h) { __nbcv_draw(this.__id, 4, x, y, w, h); }
    __text(stroke, t, x, y, mw) { const f = this.__f || (this.__f = fontOf(this.__s.font)); __nbcv_text(this.__id, stroke, String(t), +x, +y, f.family, f.size, f.weight, f.italic ? 1 : 0, ALIGN[this.__s.align] | 0, BASE[this.__s.base] | 0, mw === undefined ? NaN : +mw); }
    fillText(t, x, y, mw) { this.__text(0, t, x, y, mw); }
    strokeText(t, x, y, mw) { this.__text(1, t, x, y, mw); }
    measureText(s) { const f = this.__f || (this.__f = fontOf(this.__s.font)); const p = f.size;
      const m = typeof __blitz_measure_text === 'function' ? __blitz_measure_text(String(s), f.family, p, f.weight, 0, f.italic ? 'italic' : 'normal') : [String(s).length * p * 0.55, p * 0.8, p * 0.2];
      return { width: m[0], actualBoundingBoxLeft: 0, actualBoundingBoxRight: m[0], actualBoundingBoxAscent: m[1] * 0.9, actualBoundingBoxDescent: m[2] * 0.6, fontBoundingBoxAscent: m[1], fontBoundingBoxDescent: m[2], emHeightAscent: m[1], emHeightDescent: m[2], alphabeticBaseline: 0, hangingBaseline: m[1] * 0.8, ideographicBaseline: -m[2] }; }
    createImageData(w, h) { if (w && typeof w === 'object') { h = w.height; w = w.width; } return new g.ImageData(Math.abs(w | 0), Math.abs(h | 0)); }
    getImageData(x, y, w, h) { x |= 0; y |= 0; w |= 0; h |= 0; if (w < 0) { x += w; w = -w; } if (h < 0) { y += h; h = -h; } const d = new Uint8ClampedArray(w * h * 4); __nbcv_get(this.__id, d, x, y, w, h); return new g.ImageData(d, w, h); }
    putImageData(img, dx, dy, X, Y, W, H) { if (!img || !img.data) return; if (X === undefined) __nbcv_put(this.__id, img.data, img.width, img.height, dx, dy); else __nbcv_put(this.__id, img.data, img.width, img.height, dx, dy, X, Y, W, H); }
    drawImage(src, a0, a1, a2, a3, a4, a5, a6, a7) {
      const s = srcRef(src); if (!s) { markUnsupported(this.canvas, 'canvas drawImage of this source'); return; }
      if (s.ref === -1) return;
      const n = arguments.length; let sx = 0, sy = 0, sw = s.w, sh = s.h, dx, dy, dw, dh;
      if (n >= 9) { sx = a0; sy = a1; sw = a2; sh = a3; dx = a4; dy = a5; dw = a6; dh = a7; } else if (n >= 5) { dx = a0; dy = a1; dw = a2; dh = a3; } else { dx = a0; dy = a1; dw = s.w; dh = s.h; }
      if (!__nbcv_img(this.__id, 0, s.ref, +sx, +sy, +sw, +sh, +dx, +dy, +dw, +dh)) markUnsupported(this.canvas, 'canvas drawImage of an image it could not load');
    }
    createLinearGradient(x0, y0, x1, y1) { return new CanvasGradient(__nbcv_grad(0, +x0, +y0, +x1, +y1)); }
    createRadialGradient(x0, y0, r0, x1, y1, r1) { return new CanvasGradient(__nbcv_grad(1, +x0, +y0, +r0, +x1, +y1, +r1)); }
    createConicGradient() { markUnsupported(this.canvas, 'canvas conic gradient'); return new CanvasGradient(-1); }
    createPattern(src, rep) { const s = srcRef(src); if (!s) { markUnsupported(this.canvas, 'canvas pattern of this source'); return null; } if (s.ref === -1) return null; const pid = __nbcv_pat(0, s.ref, rep === 'no-repeat' ? 0 : 1); return pid >= 0 ? new CanvasPattern(pid) : null; }
    setLineDash(a) { if (!a || typeof a.length !== 'number') return; a = Array.from(a, Number); if (a.some((v) => !(v >= 0) || !isFinite(v))) return; this.__s.dash = a.length % 2 ? a.concat(a) : a; __nbcv_dash(this.__id, ...a); }
    getLineDash() { return this.__s.dash.slice(); }
    isPointInPath() { return false; } isPointInStroke() { return false; }
    drawFocusIfNeeded() {} scrollPathIntoView() {} beginLayer() { this.save(); } endLayer() { this.restore(); }
    isContextLost() { return false; } getContextAttributes() { return { alpha: !this.__opaque, colorSpace: 'srgb', desynchronized: false, willReadFrequently: false }; }
  }
  g.CanvasRenderingContext2D = g.CanvasRenderingContext2D || Ctx2D;
  if (!g.OffscreenCanvas) g.OffscreenCanvas = class OffscreenCanvas {
    constructor(w, h) { this.__w = w >>> 0; this.__h = h >>> 0; }
    get width() { return this.__w; } set width(v) { this.__w = v >>> 0; if (this.__nbCtx) this.__nbCtx.__resize(); }
    get height() { return this.__h; } set height(v) { this.__h = v >>> 0; if (this.__nbCtx) this.__nbCtx.__resize(); }
    getContext(type, opts) { return /2d/.test(type) ? (this.__nbCtx ||= new Ctx2D(this, opts)) : null; }
    transferToImageBitmap() { return this; }
  };
  // at paint: each drawn canvas shows its pixels as a background image (restored after the paint)
  let canvasSaved = [];
  g.__nbCanvasPaint = () => {
    canvasSaved = [];
    for (const cv of document.querySelectorAll('canvas')) {
      const c = cv.__nbCtx; if (!c) continue;
      const url = __nbcv_pub(c.__id); if (!url) continue;
      canvasSaved.push([cv, cv.getAttribute('style')]);
      cv.style.setProperty('background-image', `url("${url}")`);
      cv.style.setProperty('background-size', '100% 100%');
      cv.style.setProperty('background-repeat', 'no-repeat');
    }
  };
  g.__nbCanvasRestore = () => { for (const [cv, orig] of canvasSaved) { if (orig === null) cv.removeAttribute('style'); else cv.setAttribute('style', orig); } canvasSaved = []; };
  const EP = (g.Element || E).prototype;
  if (!EP.getContext) EP.getContext = function (type, opts) {
    if (String(this.tagName).toLowerCase() !== 'canvas') return null;
    if (/2d/.test(type)) return (this.__nbCtx ||= new Ctx2D(this, opts));
    markUnsupported(this, `canvas ${type} context`);
    return null;
  };
  if (!EP.toDataURL) EP.toDataURL = function () { if (this.__nbCtx) markUnsupported(this, 'canvas pixel readback (toDataURL)'); return 'data:,'; };
  if (!EP.toBlob) EP.toBlob = function (cb) { if (this.__nbCtx) markUnsupported(this, 'canvas pixel readback (toBlob)'); if (typeof cb === 'function') cb(null); };
  for (const k of ['width', 'height']) if (!Object.getOwnPropertyDescriptor(CE.prototype, k)) Object.defineProperty(CE.prototype, k, { configurable: true, get() { return parseFloat(this.getAttribute(k)) || (k === 'width' ? 300 : 150); }, set(v) { this.setAttribute(k, String(v)); if (this.__nbCtx) this.__nbCtx.__resize(); } });
  stubClass('SVGGraphicsElement', g.SVGElement || E); stubClass('SVGGeometryElement', g.SVGGraphicsElement); stubClass('SVGImageElement', g.SVGGraphicsElement);
  if (!g.document.fonts) g.document.fonts = Object.assign([], { ready: Promise.resolve(), add() {}, check() { return true; }, load() { return Promise.resolve([]); }, addEventListener() {} });
  if (!g.document.getAnimations) g.document.getAnimations = () => [];
  if (!g.matchMedia) g.matchMedia = (q) => ({ matches: false, media: q, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {} });
  if (!g.ResizeObserver) g.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
  if (!g.IntersectionObserver) g.IntersectionObserver = class { observe() {} unobserve() {} disconnect() {} };
  if (!g.MutationObserver) g.MutationObserver = class { observe() {} disconnect() {} takeRecords() { return []; } };
  // SVG geometry (getTotalLength / getPointAtLength / getBBox / getComputedTextLength): Blitz hands inline SVG to
  // usvg and has no SVG geometry API. A JS stand-in from the element's own attributes (text widths estimated).
  const num = (el, k) => parseFloat(el.getAttribute(k)) || 0;
  const flatten = (el) => { // -> array of [x, y] polylines (each sub-path)
    const tag = String(el.tagName).toLowerCase();
    const P = [];
    if (tag === 'line') return [[[num(el, 'x1'), num(el, 'y1')], [num(el, 'x2'), num(el, 'y2')]]];
    if (tag === 'rect') { const x = num(el, 'x'), y = num(el, 'y'), w = num(el, 'width'), h = num(el, 'height'); return [[[x, y], [x + w, y], [x + w, y + h], [x, y + h], [x, y]]]; }
    if (tag === 'circle' || tag === 'ellipse') { const cx = num(el, 'cx'), cy = num(el, 'cy'), rx = tag === 'circle' ? num(el, 'r') : num(el, 'rx'), ry = tag === 'circle' ? rx : num(el, 'ry'); const s = []; for (let i = 0; i <= 128; i++) { const a = i / 128 * 2 * Math.PI; s.push([cx + rx * Math.cos(a), cy + ry * Math.sin(a)]); } return [s]; }
    if (tag === 'polyline' || tag === 'polygon') { const v = (el.getAttribute('points') || '').trim().split(/[\s,]+/).map(Number); const s = []; for (let i = 0; i + 1 < v.length; i += 2) s.push([v[i], v[i + 1]]); if (tag === 'polygon' && s.length) s.push(s[0]); return [s]; }
    if (tag !== 'path') return [];
    const d = el.getAttribute('d') || ''; const toks = d.match(/[a-zA-Z]|-?(?:\d+\.?\d*|\.\d+)(?:e[-+]?\d+)?/g) || [];
    let i = 0, cmd = '', x = 0, y = 0, sx = 0, sy = 0, cx2 = 0, cy2 = 0, cur = null;
    const n = () => parseFloat(toks[i++]);
    const seg = (f) => { for (let k = 1; k <= 24; k++) cur.push(f(k / 24)); };
    while (i < toks.length) {
      if (/[a-zA-Z]/.test(toks[i])) cmd = toks[i++];
      const rel = cmd === cmd.toLowerCase(), C = cmd.toUpperCase(), ox = rel ? x : 0, oy = rel ? y : 0;
      if (C === 'M') { x = ox + n(); y = oy + n(); sx = x; sy = y; cur = [[x, y]]; P.push(cur); cmd = rel ? 'l' : 'L'; continue; }
      if (!cur) { cur = [[x, y]]; P.push(cur); }
      if (C === 'Z') { x = sx; y = sy; cur.push([x, y]); continue; }
      if (C === 'L') { x = ox + n(); y = oy + n(); cur.push([x, y]); }
      else if (C === 'H') { x = ox + n(); cur.push([x, y]); }
      else if (C === 'V') { y = oy + n(); cur.push([x, y]); }
      else if (C === 'C' || C === 'S') { let x1, y1; if (C === 'C') { x1 = ox + n(); y1 = oy + n(); } else { x1 = 2 * x - cx2; y1 = 2 * y - cy2; } const x2 = ox + n(), y2 = oy + n(), x3 = ox + n(), y3 = oy + n(), x0 = x, y0 = y;
        seg((t) => { const u = 1 - t; return [u * u * u * x0 + 3 * u * u * t * x1 + 3 * u * t * t * x2 + t * t * t * x3, u * u * u * y0 + 3 * u * u * t * y1 + 3 * u * t * t * y2 + t * t * t * y3]; }); cx2 = x2; cy2 = y2; x = x3; y = y3; continue; }
      else if (C === 'Q' || C === 'T') { let x1, y1; if (C === 'Q') { x1 = ox + n(); y1 = oy + n(); } else { x1 = 2 * x - cx2; y1 = 2 * y - cy2; } const x3 = ox + n(), y3 = oy + n(), x0 = x, y0 = y;
        seg((t) => { const u = 1 - t; return [u * u * x0 + 2 * u * t * x1 + t * t * x3, u * u * y0 + 2 * u * t * y1 + t * t * y3]; }); cx2 = x1; cy2 = y1; x = x3; y = y3; continue; }
      else if (C === 'A') { n(); n(); n(); n(); n(); x = ox + n(); y = oy + n(); cur.push([x, y]); } // arc: chord (approximation)
      else { i++; }
      cx2 = x; cy2 = y;
    }
    return P;
  };
  const lenOf = (s) => { let L = 0; for (let k = 1; k < s.length; k++) L += Math.hypot(s[k][0] - s[k - 1][0], s[k][1] - s[k - 1][1]); return L; };
  const SP = g.Element.prototype; // Blitz: SVG elements are plain Element objects
  const NP = g.Node.prototype;
  if (!NP.compareDocumentPosition) NP.compareDocumentPosition = function (other) {
    if (other === this) return 0;
    const path = (n) => { const a = []; while (n) { a.unshift(n); n = n.parentNode; } return a; };
    const a = path(this), b = path(other); if (a[0] !== b[0]) return 1;
    let i = 0; while (i < a.length && i < b.length && a[i] === b[i]) i++;
    if (i === a.length) return 20; if (i === b.length) return 10;
    const kids = [...a[i - 1].childNodes]; return kids.indexOf(a[i]) < kids.indexOf(b[i]) ? 4 : 2; };
  const fontPx = (el) => parseFloat(el.getAttribute('font-size')) || parseFloat(getComputedStyle(el).fontSize) || 16;
  // SVG text geometry from the document's fonts (native __blitz_measure_text: [width, ascent, descent, x of each char])
  const fontArgs = (el) => { const cs = getComputedStyle(el); const at = (k) => el.getAttribute && el.getAttribute(k);
    return [at('font-family') || cs.fontFamily || 'sans-serif', parseFloat(at('font-size')) || parseFloat(cs.fontSize) || 16, parseFloat(at('font-weight') === 'bold' ? 700 : at('font-weight')) || parseFloat(cs.fontWeight) || 400,
      (() => { const l = at('letter-spacing') || cs.letterSpacing; return l === 'normal' || !l ? 0 : parseFloat(l) || 0; })(), at('font-style') || cs.fontStyle || 'normal']; };
  const measCache = new Map();
  const meas = (s, el) => { const a = fontArgs(el); const k = s + '\u0000' + a.join('|'); let m = measCache.get(k); if (!m) { m = typeof __blitz_measure_text === 'function' ? __blitz_measure_text(s, ...a) : [s.length * a[1] * 0.55, a[1] * 0.8, a[1] * 0.2]; if (measCache.size > 5000) measCache.clear(); measCache.set(k, m); } return m; };
  const textW = (el) => meas(String(el.textContent || ''), el)[0];
  const anchorShift = (el, w) => { const a = (el.getAttribute('text-anchor') || getComputedStyle(el).textAnchor || '').trim(); return a === 'middle' ? -w / 2 : a === 'end' ? -w : 0; };
  const firstNum = (v) => parseFloat(String(v || '').trim().split(/[\s,]+/)[0]) || 0;
  // exact geometry from the shape as path data (native __blitz_path_geometry: kurbo arc lengths)
  const pathData = (el) => {
    const tag = String(el.tagName).toLowerCase(), n = (k) => num(el, k);
    if (tag === 'path') return el.getAttribute('d') || '';
    if (tag === 'line') return `M${n('x1')} ${n('y1')}L${n('x2')} ${n('y2')}`;
    if (tag === 'polyline' || tag === 'polygon') { const v = (el.getAttribute('points') || '').trim().split(/[\s,]+/).filter(Boolean); let d = ''; for (let i = 0; i + 1 < v.length; i += 2) d += (i ? 'L' : 'M') + v[i] + ' ' + v[i + 1]; return d + (tag === 'polygon' && d ? 'Z' : ''); }
    if (tag === 'rect') { const x = n('x'), y = n('y'), w = n('width'), h = n('height'); return `M${x} ${y}H${x + w}V${y + h}H${x}Z`; }
    if (tag === 'circle' || tag === 'ellipse') { const cx = n('cx'), cy = n('cy'), rx = tag === 'circle' ? n('r') : n('rx'), ry = tag === 'circle' ? rx : n('ry'); return `M${cx + rx} ${cy}A${rx} ${ry} 0 0 1 ${cx - rx} ${cy}A${rx} ${ry} 0 0 1 ${cx + rx} ${cy}Z`; }
    return '';
  };
  const hasGeo = typeof __blitz_path_geometry === 'function';
  SP.getTotalLength = function () { if (hasGeo) { const d = pathData(this); return d ? __blitz_path_geometry(d, -1) : 0; } return flatten(this).reduce((a, s) => a + lenOf(s), 0); };
  SP.getPointAtLength = function (L) { if (hasGeo) { const d = pathData(this); if (!d) return { x: 0, y: 0 }; const p = __blitz_path_geometry(d, Math.max(0, +L || 0)); return { x: p[0], y: p[1] }; } for (const s of flatten(this)) for (let k = 1; k < s.length; k++) { const d = Math.hypot(s[k][0] - s[k - 1][0], s[k][1] - s[k - 1][1]); if (L <= d) { const f = d ? L / d : 0; return { x: s[k - 1][0] + (s[k][0] - s[k - 1][0]) * f, y: s[k - 1][1] + (s[k][1] - s[k - 1][1]) * f }; } L -= d; } return { x: 0, y: 0 }; };
  SP.getComputedTextLength = function () { return textW(this); };
  const charX = (el, i) => { const s = String(el.textContent || ''); const m = meas(s, el); const x0 = firstNum(el.getAttribute('x')) + anchorShift(el, m[0]); return [x0, m, i < s.length ? m[3 + i] : m[0]]; };
  SP.getStartPositionOfChar = function (i) { const [x0, , cx] = charX(this, i); return { x: x0 + cx, y: firstNum(this.getAttribute('y')) }; };
  SP.getEndPositionOfChar = function (i) { const [x0, , cx] = charX(this, i + 1); return { x: x0 + cx, y: firstNum(this.getAttribute('y')) }; };
  SP.getExtentOfChar = function (i) { const [x0, m, a] = charX(this, i); const [, , b] = charX(this, i + 1); return { x: x0 + a, y: firstNum(this.getAttribute('y')) - m[1], width: b - a, height: m[1] + m[2] }; };
  SP.getSubStringLength = function (i, n) { return charX(this, i + n)[2] - charX(this, i)[2]; };
  SP.getNumberOfChars = function () { return String(this.textContent || '').length; };
  SP.getBBox = function () {
    const tag = String(this.tagName).toLowerCase();
    if (tag === 'text' || tag === 'tspan') { const m = meas(String(this.textContent || ''), this); const w = m[0]; const x = firstNum(this.getAttribute('x')) + anchorShift(this, w); return { x, y: firstNum(this.getAttribute('y')) - m[1], width: w, height: m[1] + m[2] }; }
    let pts = flatten(this).flat();
    if (!pts.length) for (const c of this.children || []) { if (c.getBBox) { const b = c.getBBox(); if (b.width || b.height) pts.push([b.x, b.y], [b.x + b.width, b.y + b.height]); } }
    if (!pts.length) return { x: 0, y: 0, width: 0, height: 0 };
    const xs = pts.map((p) => p[0]), ys = pts.map((p) => p[1]); const x = Math.min(...xs), y = Math.min(...ys);
    return { x, y, width: Math.max(...xs) - x, height: Math.max(...ys) - y };
  };
  if (!SP.getScreenCTM) SP.getScreenCTM = function () { return new (g.DOMMatrix)(); };
  if (!SP.getCTM) SP.getCTM = SP.getScreenCTM;
  // Blitz bug: <html>.parentElement is the Document; per DOM it is null (HyperFrames walks up until null)
  for (let P = g.Element.prototype; P; P = Object.getPrototypeOf(P)) {
    const dsc = Object.getOwnPropertyDescriptor(P, 'parentElement');
    if (dsc && dsc.get) { Object.defineProperty(P, 'parentElement', { configurable: true, enumerable: dsc.enumerable, get() { const v = dsc.get.call(this); return v && v.nodeType === 1 ? v : null; } }); break; }
  }
  const EPr = g.Element.prototype;
  if (!EPr.toggleAttribute) EPr.toggleAttribute = function (n, force) { const has = this.hasAttribute(n); const on = force === undefined ? !has : !!force; if (on && !has) this.setAttribute(n, ''); else if (!on && has) this.removeAttribute(n); return on; };
  if (!g.AbortController) { g.AbortSignal = class { constructor() { this.aborted = false; this.reason = undefined; this.onabort = null; } addEventListener() {} removeEventListener() {} throwIfAborted() { if (this.aborted) throw this.reason; } };
    g.AbortController = class { constructor() { this.signal = new g.AbortSignal(); } abort(r) { this.signal.aborted = true; this.signal.reason = r; } }; }
  // Blitz runs only the scripts in the parsed page: a <script> inserted later (HyperFrames compositions, loaders)
  // never runs. Run each one once when it lands in the document (inline text, or src fetched synchronously).
  const ran = new WeakSet();
  const runScripts = (n) => {
    if (!n || n.nodeType !== 1) return;
    const list = String(n.tagName).toLowerCase() === 'script' ? [n] : [...n.querySelectorAll('script')];
    for (const sc of list) {
      if (ran.has(sc) || !sc.isConnected) continue; ran.add(sc);
      const ty = (sc.getAttribute('type') || '').trim().toLowerCase();
      if (ty && !/^(text|application)\/javascript$|^module$/.test(ty)) continue;
      let code = sc.textContent || '';
      const src = sc.getAttribute('src');
      // a src script is loaded and run natively (the `<script src>` rule): its text never passes through page script
      if (src) { try { if (__blitz_load_script(new URL(src, document.baseURI).href) >= 400) continue; } catch (e2) { console.error('script src', src, e2); continue; } }
      else try { (0, eval)(code); } catch (e) { console.error(e); }
      try { sc.dispatchEvent(new Event('load')); } catch (e) {}
    }
  };
  for (const parsed of document.querySelectorAll('script')) ran.add(parsed);
  const NPr = g.Node.prototype;
  for (const m of ['appendChild', 'insertBefore', 'replaceChild']) { const o = NPr[m]; if (o) NPr[m] = function (...a) { const r = o.apply(this, a); runScripts(a[0]); return r; }; }
  for (const m of ['append', 'prepend', 'after', 'before', 'replaceWith']) { const o = EPr[m]; if (o) EPr[m] = function (...a) { const r = o.apply(this, a); for (const x of a) runScripts(x); return r; }; }
  // Number formatting without Intl (the engine's Boa is built without it): en-US grouping, fraction digits,
  // percent / currency / compact, through Number#toLocaleString and a small Intl.NumberFormat
  {
    const fmtNum = (x, o = {}) => {
      x = Number(x);
      if (!isFinite(x)) return String(x);
      const style = o.style || 'decimal';
      let v = style === 'percent' ? x * 100 : x;
      let suffix = '';
      if (o.notation === 'compact') {
        const units = [[1e12, 'T'], [1e9, 'B'], [1e6, 'M'], [1e3, 'K']];
        for (const [n, s] of units) if (Math.abs(v) >= n) { v /= n; suffix = s; break; }
        if (o.maximumFractionDigits === undefined && o.minimumFractionDigits === undefined) { const r = Math.abs(v) < 100 ? Math.round(v * 10) / 10 : Math.round(v); v = r; }
      }
      const cur = style === 'currency';
      const minF = o.minimumFractionDigits ?? (cur ? 2 : 0);
      const maxF = Math.max(minF, o.maximumFractionDigits ?? (cur ? 2 : style === 'percent' ? 0 : suffix ? 1 : 3));
      let s = Math.abs(v).toFixed(maxF);
      if (maxF > minF) s = s.replace(new RegExp('(\\.\\d{' + minF + '}\\d*?)0+$'), '$1').replace(/\.$/, '');
      let [int, frac] = s.split('.');
      if (o.useGrouping !== false) int = int.replace(/\B(?=(\d{3})+(?!\d))/g, ',');
      if (o.minimumIntegerDigits) int = int.padStart(o.minimumIntegerDigits, '0');
      let out = int + (frac ? '.' + frac : '') + suffix;
      if (cur) out = ({ USD: '$', EUR: '€', GBP: '£', JPY: '¥' }[o.currency] ?? (o.currency + ' ')) + out;
      if (style === 'percent') out += '%';
      return (v < 0 && Number(s) !== 0 ? '-' : o.signDisplay === 'always' || (o.signDisplay === 'exceptZero' && Number(s) !== 0) ? '+' : '') + out;
    };
    Number.prototype.toLocaleString = function (_l, o) { return fmtNum(this, o); };
    if (typeof g.Intl === 'undefined') {
      g.Intl = { NumberFormat: class NumberFormat { constructor(_l, o) { this.o = o || {}; } format(x) { return fmtNum(x, this.o); } formatToParts(x) { return [{ type: 'literal', value: fmtNum(x, this.o) }]; } resolvedOptions() { return { locale: 'en-US', ...this.o }; } } };
    }
  }
  // SVG SMIL (<animate>, <set>, <animateTransform>, <animateMotion>): played on the page clock. The capture's seek
  // calls svg.setCurrentTime(t) on every <svg> each frame; that sets each animated attribute to its value at t
  // (offset begins, dur, repeatCount / repeatDur, fill freeze / remove, values / from-to-by, keyTimes, calcMode
  // linear / discrete / paced / spline with keySplines, additive / accumulate="sum" for transforms, motion paths).
  {
    const clockOf = (v) => { v = String(v || '').trim(); if (!v || v === 'indefinite') return v === 'indefinite' ? Infinity : 0;
      let m; if ((m = /^(-?[\d.]+)(ms|s|min|h)?$/.exec(v))) return parseFloat(m[1]) * ({ ms: 0.001, s: 1, min: 60, h: 3600 }[m[2] || 's']);
      if ((m = /^(?:(\d+):)?(\d+):([\d.]+)$/.exec(v))) return (+(m[1] || 0)) * 3600 + (+m[2]) * 60 + parseFloat(m[3]); return NaN; };
    const nums = (s) => (String(s).match(/-?(?:\d+\.?\d*|\.\d+)(?:e[-+]?\d+)?/gi) || []).map(Number);
    const bez = (x1, y1, x2, y2, x) => { let a = 0, b = 1, t = x; for (let i = 0; i < 30; i++) { t = (a + b) / 2; const u = 1 - t; const xx = 3 * u * u * t * x1 + 3 * u * t * t * x2 + t * t * t; if (xx < x) a = t; else b = t; } const u = 1 - t; return 3 * u * u * t * y1 + 3 * u * t * t * y2 + t * t * t; };
    const hex = (c) => { const ctx = String(c).trim(); let m;
      if ((m = /^#([0-9a-f]{3,8})$/i.exec(ctx))) { let h = m[1]; if (h.length <= 4) h = [...h].map((x) => x + x).join(''); return [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16)).concat(h.length === 8 ? [parseInt(h.slice(6, 8), 16) / 255] : [1]); }
      if ((m = /^rgba?\(([^)]*)\)$/i.exec(ctx))) { const v = m[1].split(/[\s,/]+/).filter(Boolean).map(parseFloat); return [v[0], v[1], v[2], v[3] ?? 1]; } return null; };
    const lerp = (a, b, f) => {
      const ca = hex(a), cb = hex(b);
      if (ca && cb) { const c = ca.map((x, i) => x + (cb[i] - x) * f); return `rgba(${Math.round(c[0])}, ${Math.round(c[1])}, ${Math.round(c[2])}, ${+c[3].toFixed(4)})`; }
      const na = nums(a), nb = nums(b);
      if (na.length && na.length === nb.length) { let i = 0; return String(a).replace(/-?(?:\d+\.?\d*|\.\d+)(?:e[-+]?\d+)?/gi, () => { const v = na[i] + (nb[i] - na[i]) * f; i++; return String(+v.toFixed(5)); }); }
      return f < 0.5 ? a : b; };
    const TAGS = new Set(['animate', 'set', 'animatetransform', 'animatemotion']);
    const anims = new WeakMap(); // svg root -> [{el, target, ...}]
    const collect = (svg) => {
      const list = [];
      for (const el of svg.querySelectorAll('*')) {
        const tag = String(el.tagName).toLowerCase();
        if (!TAGS.has(tag)) continue;
        const href = el.getAttribute('href') || el.getAttribute('xlink:href');
        const target = href && href.startsWith('#') ? document.getElementById(href.slice(1)) : el.parentElement;
        if (!target) continue;
        const a = (k) => el.getAttribute(k) ?? el.getAttribute(k.toLowerCase());
        const begin = clockOf((a('begin') || '0s').split(';')[0]);
        const dur = clockOf(a('dur') || 'indefinite');
        const rc = a('repeatCount'), rd = a('repeatDur');
        let active = isFinite(dur) && dur > 0 ? dur : Infinity;
        if (rc === 'indefinite' || rd === 'indefinite') active = Infinity;
        else { const reps = rc ? parseFloat(rc) : NaN; const rdur = rd ? clockOf(rd) : NaN; let ad = isFinite(reps) ? dur * reps : dur; if (isFinite(rdur)) ad = isFinite(reps) ? Math.min(ad, rdur) : rdur; if (isFinite(ad)) active = ad; }
        const end = a('end') ? clockOf(a('end').split(';')[0]) : NaN;
        if (isFinite(end)) active = Math.min(active, Math.max(0, end - begin));
        const attr = tag === 'animatemotion' ? '__motion' : tag === 'animatetransform' ? 'transform' : a('attributeName');
        if (!attr || isNaN(begin)) continue;
        let values = a('values') != null ? a('values').split(';').map((s) => s.trim()).filter((s, i, arr) => s !== '' || i < arr.length - 1) : null;
        if (tag === 'set') values = [a('to')];
        list.push({ el, tag, target, attr, begin, dur, active, freeze: a('fill') === 'freeze', values, from: a('from'), to: a('to'), by: a('by'),
          keyTimes: a('keyTimes') ? a('keyTimes').split(';').map(Number) : null, keySplines: a('keySplines') ? a('keySplines').split(';').map(nums) : null,
          calc: a('calcMode') || (tag === 'animatemotion' ? 'paced' : 'linear'), type: a('type') || 'translate', additive: a('additive') === 'sum', path: a('path'),
          rotate: a('rotate'), mpath: el.querySelector('mpath') });
      }
      return list;
    };
    const valueAt = (A, f) => { // f: 0..1 progress within one iteration
      let vals = A.values;
      if (!vals) { const base = A.from ?? A.base; vals = A.to != null ? [base, A.to] : A.by != null ? [base, lerp('0', A.by, 1)] : [base]; }
      if (A.tag === 'set' || vals.length === 1) return vals[0];
      const n = vals.length;
      if (A.calc === 'discrete') { const kt = A.keyTimes; let i = Math.min(n - 1, Math.floor(f * n)); if (kt) { i = 0; while (i + 1 < n && f >= kt[i + 1]) i++; } return vals[i]; }
      const kt = A.keyTimes && A.keyTimes.length === n ? A.keyTimes : vals.map((_, i) => i / (n - 1));
      let i = 0; while (i < n - 2 && f > kt[i + 1]) i++;
      let g = kt[i + 1] > kt[i] ? (f - kt[i]) / (kt[i + 1] - kt[i]) : 1;
      g = Math.max(0, Math.min(1, g));
      if (A.calc === 'spline' && A.keySplines && A.keySplines[i]) { const s = A.keySplines[i]; g = bez(s[0], s[1], s[2], s[3], g); }
      return lerp(vals[i], vals[i + 1], g);
    };
    const tfOf = (type, v) => { const p = nums(v); if (type === 'rotate') return `rotate(${p.join(' ')})`; if (type === 'scale') return `scale(${p.join(' ')})`; if (type === 'skewX' || type === 'skewY') return `${type}(${p[0] || 0})`; return `translate(${p.join(' ')})`; };
    const pathCache = new Map(); const pathPoint = (d, f) => { let c = pathCache.get(d); if (!c) { const el = document.createElement('path'); el.setAttribute('d', d); c = { el, L: el.getTotalLength() }; pathCache.set(d, c); } const tmp = c.el, L = c.L; const p = tmp.getPointAtLength(L * f); const q = tmp.getPointAtLength(Math.min(L, L * f + 0.5)); return [p.x, p.y, Math.atan2(q.y - p.y, q.x - p.x) * 180 / Math.PI]; };
    const apply = (svg, t) => {
      let list = anims.get(svg);
      if (!list) { list = collect(svg); anims.set(svg, list); for (const A of list) { A.base = A.attr === '__motion' ? null : A.target.getAttribute(A.attr); A.hadBase = A.target.hasAttribute(A.attr); if (A.attr === 'transform' || A.attr === '__motion') { A.target.__smilTf = A.target.__smilTf ?? A.target.getAttribute('transform') ?? ''; } } }
      const tfParts = new Map(); // target -> {base, list: [string], motion}
      const sets = new Map(); // target -> Map(attr -> value | null to restore)
      for (const A of list) {
        const local = t - A.begin;
        let v = null, on = false;
        if (local >= 0 && local < A.active) { on = true; const d = isFinite(A.dur) && A.dur > 0 ? A.dur : 1; const iter = isFinite(A.dur) ? local % d : 0; v = isFinite(A.dur) ? iter / d : 0; }
        else if (local >= A.active && A.freeze && isFinite(A.active)) { on = true; const d = isFinite(A.dur) && A.dur > 0 ? A.dur : 1; const r = A.active / d; v = r - Math.floor(r) || 1; }
        const tg = A.target;
        if (A.attr === 'transform' || A.attr === '__motion') {
          let e = tfParts.get(tg); if (!e) { e = { base: tg.__smilTf || '', list: [], motion: '', replaced: false }; tfParts.set(tg, e); }
          if (!on) continue;
          if (A.attr === '__motion') {
            const d = A.path || (A.mpath && (() => { const h = A.mpath.getAttribute('href') || A.mpath.getAttribute('xlink:href'); const pe = h && document.getElementById(h.slice(1)); return pe && pe.getAttribute('d'); })());
            if (d) { const [x, y, ang] = pathPoint(d, v); e.motion = `translate(${+x.toFixed(4)} ${+y.toFixed(4)})` + (A.rotate === 'auto' ? ` rotate(${+ang.toFixed(3)})` : A.rotate === 'auto-reverse' ? ` rotate(${+(ang + 180).toFixed(3)})` : (A.rotate && isFinite(+A.rotate) ? ` rotate(${+A.rotate})` : '')); }
            else if (A.values || A.to != null) { e.motion = `translate(${nums(valueAt({ ...A, base: '0 0' }, v)).join(' ')})`; }
          } else { const s = tfOf(A.type, valueAt({ ...A, base: A.type === 'scale' ? '1' : '0' }, v)); if (A.additive) e.list.push(s); else { e.list = [s]; e.replaced = true; } }
          continue;
        }
        let m = sets.get(tg); if (!m) { m = new Map(); sets.set(tg, m); }
        if (on) m.set(A.attr, valueAt(A, v)); else if (!m.has(A.attr)) m.set(A.attr, A.hadBase ? A.base : null);
      }
      let changed = false;
      for (const [tg, m] of sets) for (const [k, val] of m) { if (val === null) { if (tg.hasAttribute(k)) { tg.removeAttribute(k); changed = true; } } else if (tg.getAttribute(k) !== String(val)) { tg.setAttribute(k, String(val)); changed = true; } }
      for (const [tg, e] of tfParts) { const s = [e.motion, e.replaced ? '' : e.base, ...e.list].filter(Boolean).join(' '); if ((tg.getAttribute('transform') || '') !== s) { if (s) tg.setAttribute('transform', s); else tg.removeAttribute('transform'); changed = true; } }
      // Blitz re-reads inline SVG when its tree changes, not when an attribute that is not a style changes (a
      // filter's stdDeviation): touch the tree so this frame's attributes are drawn
      if (changed) { svg.setAttribute('data-nb-smil', String(t)); const n = document.createElementNS ? document.createElementNS('http://www.w3.org/2000/svg', 'desc') : document.createElement('desc'); svg.appendChild(n); svg.removeChild(n); }
    };
    const EPs = g.Element.prototype;
    EPs.pauseAnimations = function () {};
    EPs.unpauseAnimations = function () {};
    EPs.animationsPaused = function () { return true; };
    EPs.setCurrentTime = function (t) { if (String(this.tagName).toLowerCase() !== 'svg' || (this.parentElement && this.parentElement.closest && this.parentElement.closest('svg'))) return; this.__smilT = +t; apply(this, +t); };
    EPs.getCurrentTime = function () { return this.__smilT || 0; };
  }
  // DOMParser (HyperFrames loads sub-compositions with fetch + parseFromString): a detached <html> with its own head
  // and body, filled through innerHTML, behind a small document-like object
  if (!g.DOMParser) g.DOMParser = class DOMParser {
    parseFromString(str, type) {
      str = String(str);
      const html = document.createElement('html'), head = document.createElement('head'), body = document.createElement('body');
      html.appendChild(head); html.appendChild(body);
      const ATTR = /\s+([^\s=>\/]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+)))?/y;
      const at = /<html\b/i.exec(str);
      let rest = str;
      if (at) {
        ATTR.lastIndex = at.index + 5;
        for (let m; (m = ATTR.exec(str));) html.setAttribute(m[1], m[2] ?? m[3] ?? m[4] ?? '');
        const close = str.indexOf('>', ATTR.lastIndex);
        rest = str.slice(close + 1);
      }
      const hm = /<head\b[^>]*>([\s\S]*?)<\/head>/i.exec(rest);
      if (hm) { head.innerHTML = hm[1]; rest = rest.slice(0, hm.index) + rest.slice(hm.index + hm[0].length); }
      const bm = /<body\b[^>]*>([\s\S]*?)(?:<\/body>|$)/i.exec(rest);
      body.innerHTML = (bm ? bm[1] : rest).replace(/<\/?html\b[^>]*>/gi, '').replace(/<!doctype[^>]*>/i, '');
      const q = (s) => html.querySelector(s);
      return { nodeType: 9, documentElement: html, head, body, children: [html], childNodes: [html], firstElementChild: html, contentType: type || 'text/html',
        querySelector: q, querySelectorAll: (s) => html.querySelectorAll(s), getElementById: (id) => html.querySelector('#' + CSS.escape(id)),
        getElementsByTagName: (n) => html.getElementsByTagName(n), createElement: (n) => document.createElement(n), get title() { const t = q('title'); return t ? t.textContent : ''; } };
    }
  };
  // a top-level page: postMessage to itself (HyperFrames reports diagnostics to its parent frame); kept in the log
  if (!g.postMessage) g.postMessage = (m) => { try { if (g.__nbLog.length < 200) g.__nbLog.push('message: ' + JSON.stringify(m).slice(0, 600)); } catch (e) {} };
  // capture isolation (capture.mjs does the same in the browser): find an element by its signature, then show only it
  const findSig = (s) => {
    const walk = (node, rest) => { if (!rest) return node; let cur = node; for (const p of rest.split('>')) { const m = /^([a-z0-9-]+)(?:\.([^:]+))?(?::(\d+))?$/.exec(p); if (!m || !cur) return null; const [, tag, cls, idx] = m; let k = +(idx || 0); let found = null; for (const c of cur.children) { const c0 = ((c.getAttribute('class') || '').trim().split(/\s+/)[0] || ''); if (String(c.tagName).toLowerCase() === tag && c0 === (cls || '')) { if (k === 0) { found = c; break; } k--; } } cur = found; } return cur; };
    if (s.startsWith('#')) { const i = s.indexOf('>'); const base = document.getElementById((i < 0 ? s : s.slice(0, i)).slice(1)); return i < 0 ? base : walk(base, s.slice(i + 1)); }
    const i = s.indexOf('>'); return i < 0 ? (s === 'body' ? document.body : null) : walk(document.body, s.slice(i + 1));
  };
  g.__nbIsolate = (sig, mode) => {
    const st = document.createElement('style'); st.id = '__nbiso';
    const NT = 'transition:none!important;';
    if (mode === 'page-bg') { st.textContent = 'body *{visibility:hidden!important;' + NT + '}'; document.head.appendChild(st); return [0, 0, innerWidth, innerHeight]; }
    const el = findSig(sig); if (!el) return null;
    if (mode === 'flat') {
      const cs = getComputedStyle(el);
      el.setAttribute('data-cap-fl', '1');
      for (let e = el; e.parentElement; e = e.parentElement) { e.parentElement.setAttribute('data-cap-fa', '1'); for (const c of e.parentElement.children) if (c !== e && String(c.tagName).toLowerCase() !== 'head') c.setAttribute('data-cap-fh', '1'); }
      st.textContent = '[data-cap-fh]{opacity:0!important;' + NT + '}[data-cap-fa]{background:transparent!important;border-color:transparent!important;box-shadow:none!important;outline-color:transparent!important;color:transparent!important;-webkit-text-fill-color:transparent!important;text-shadow:none!important;' + NT + '}' +
        `[data-cap-fl]{color:${cs.color}!important;-webkit-text-fill-color:${cs.webkitTextFillColor || cs.color}!important;${NT}}`;
      document.head.appendChild(st); return true;
    }
    st.textContent = 'html,body{background:transparent!important}*{visibility:hidden!important;' + NT + '}[data-cap-r],[data-cap-r] *{visibility:visible!important}[data-cap-r]{transform:none!important;translate:none!important;rotate:none!important;scale:none!important;opacity:1!important;filter:none!important;mix-blend-mode:normal!important}' +
      (mode === 'box' ? '[data-cap-r] *{visibility:hidden!important}' : '') + '[data-cap-ra]{transform:none!important;translate:none!important;rotate:none!important;scale:none!important;opacity:1!important;filter:none!important;background:transparent!important;border-color:transparent!important;box-shadow:none!important}';
    el.setAttribute('data-cap-r', '1');
    for (let e = el.parentElement; e && e !== document.documentElement; e = e.parentElement) e.setAttribute('data-cap-ra', '1');
    document.head.appendChild(st);
    const b = el.getBoundingClientRect(); return [b.left, b.top, b.width, b.height];
  };
  g.__nbUnisolate = () => { const st = document.getElementById('__nbiso'); if (st) st.remove(); for (const a of ['data-cap-r', 'data-cap-ra', 'data-cap-fl', 'data-cap-fa', 'data-cap-fh']) for (const e of document.querySelectorAll('[' + a + ']')) e.removeAttribute(a); };
  // crypto from the page's (seeded, so repeatable) Math.random: ids and nonces, not security
  if (!g.crypto) g.crypto = {
    getRandomValues(a) { const bytes = new Uint8Array(a.buffer, a.byteOffset, a.byteLength); for (let i = 0; i < bytes.length; i++) bytes[i] = Math.floor(Math.random() * 256); return a; },
    randomUUID() { const b = this.getRandomValues(new Uint8Array(16)); b[6] = (b[6] & 15) | 64; b[8] = (b[8] & 63) | 128; const h = [...b].map((x) => x.toString(16).padStart(2, '0')).join(''); return `${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20)}`; },
  };
  // style.webkitTextStroke* / style.paintOrder from script: the same custom properties the page CSS is rewritten to
  {
    const MAP = { webkitTextStroke: '--nb-text-stroke', webkitTextStrokeWidth: '--nb-text-stroke-width', webkitTextStrokeColor: '--nb-text-stroke-color', WebkitTextStroke: '--nb-text-stroke', WebkitTextStrokeWidth: '--nb-text-stroke-width', WebkitTextStrokeColor: '--nb-text-stroke-color', paintOrder: '--nb-paint-order' };
    const remap = (n) => String(n).replace(/^-webkit-text-stroke/, '--nb-text-stroke').replace(/^paint-order$/, '--nb-paint-order');
    const ow = g.__blitz_wrap_style;
    if (ow) g.__blitz_wrap_style = function (native) {
      const p = ow(native);
      return new Proxy(p, {
        get(t, k) {
          if (typeof k === 'string' && k in MAP) return t.getPropertyValue(MAP[k]);
          if (k === 'setProperty') return (n, v, pr) => t.setProperty(remap(n), v, pr);
          if (k === 'getPropertyValue') return (n) => t.getPropertyValue(remap(n));
          if (k === 'removeProperty') return (n) => t.removeProperty(remap(n));
          const v = Reflect.get(t, k); return typeof v === 'function' ? v.bind(t) : v;
        },
        set(t, k, v) { if (typeof k === 'string' && k in MAP) { t.setProperty(MAP[k], v == null ? '' : String(v)); return true; } t[k] = v; return true; },
      });
    };
  }
  // XMLHttpRequest for text (runtimes that load a composition with a synchronous GET), over the same loader as fetch
  if (!g.XMLHttpRequest && typeof __blitz_fetch_sync === 'function') g.XMLHttpRequest = class XMLHttpRequest {
    constructor() { this.readyState = 0; this.status = 0; this.responseText = ''; this.response = ''; this.responseType = ''; this.__h = {}; }
    open(method, url, async) { this.__url = String(url); this.__async = async !== false; this.readyState = 1; }
    setRequestHeader() {} getResponseHeader() { return null; } getAllResponseHeaders() { return ''; } abort() {} overrideMimeType() {}
    addEventListener(type, fn) { (this.__h[type] ||= []).push(fn); } removeEventListener() {}
    send() {
      let ok = true;
      try { const r = __blitz_fetch_sync(new URL(this.__url, document.baseURI).href); this.status = r[0]; this.responseURL = r[1]; this.responseText = r[2]; }
      catch (e) { ok = false; this.status = 0; }
      this.response = this.responseType === 'json' ? (() => { try { return JSON.parse(this.responseText); } catch (e) { return null; } })() : this.responseText;
      this.readyState = 4;
      const fire = () => { for (const t of ok ? ['readystatechange', 'load', 'loadend'] : ['readystatechange', 'error', 'loadend']) { const f = this['on' + t]; if (typeof f === 'function') f.call(this, { type: t, target: this }); for (const h of this.__h[t] || []) h.call(this, { type: t, target: this }); } };
      if (this.__async) Promise.resolve().then(fire); else fire();
    }
  };
  if (!g.reportError) g.reportError = (e) => console.error(e);
  if (!g.performance) g.performance = {};
  if (!g.performance.now) g.performance.now = () => 0;
})();

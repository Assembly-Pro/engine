// Canvas 2D for scripts: <canvas> / OffscreenCanvas with getContext('2d'), the browser's
// CanvasRenderingContext2D drawn by tiny-skia (src/canvas2d.rs), plus Path2D, ImageData,
// CanvasGradient / CanvasPattern, TextMetrics and FontFace / document.fonts.
// The same context serves 2D code layers (ctx.canvas.getContext('2d')) and extra canvases in 3D
// scripts (CanvasTexture labels, charts): see CLIP-CONTRACT.md "2D code".
import { core } from "ext:core/mod.js";
import {
  op_c2d_add_font,
  op_c2d_arc_to,
  op_c2d_begin_path,
  op_c2d_bezier_to,
  op_c2d_clear_rect,
  op_c2d_clip,
  op_c2d_close_path,
  op_c2d_color,
  op_c2d_dash,
  op_c2d_draw_image,
  op_c2d_ellipse,
  op_c2d_fill,
  op_c2d_fill_rect,
  op_c2d_get,
  op_c2d_get_transform,
  op_c2d_gradient,
  op_c2d_line_to,
  op_c2d_measure,
  op_c2d_move_to,
  op_c2d_new,
  op_c2d_num,
  op_c2d_parse_color,
  op_c2d_path_stash,
  op_c2d_path_unstash,
  op_c2d_pattern,
  op_c2d_pattern_new,
  op_c2d_put,
  op_c2d_quad_to,
  op_c2d_rect,
  op_c2d_reset,
  op_c2d_resize,
  op_c2d_restore,
  op_c2d_round_rect,
  op_c2d_save,
  op_c2d_set_transform,
  op_c2d_size_ok,
  op_c2d_str,
  op_c2d_stroke,
  op_c2d_stroke_rect,
  op_c2d_svg_path,
  op_c2d_text,
  op_c2d_transform,
} from "ext:core/ops";
import { imagePixels, makeBitmap, PIXELS } from "ext:appa_script/assets.js";

const { ImageData } = core.loadExtScript("ext:deno_web/16_image_data.js");
const { DOMMatrix } = core.loadExtScript("ext:deno_web/17_geometry.js");

// ---- state mirrored in JS for the getters (Rust holds the real state; both save/restore) ----
const NUM = { globalAlpha: 0, lineWidth: 1, miterLimit: 2, lineDashOffset: 3, shadowBlur: 4, shadowOffsetX: 5, shadowOffsetY: 6 };
const STR = {
  globalCompositeOperation: 0,
  lineCap: 1,
  lineJoin: 2,
  font: 3,
  textAlign: 4,
  textBaseline: 5,
  filter: 6,
  imageSmoothingQuality: 7,
  letterSpacing: 8,
};
const DEFAULTS = {
  globalAlpha: 1,
  lineWidth: 1,
  miterLimit: 10,
  lineDashOffset: 0,
  shadowBlur: 0,
  shadowOffsetX: 0,
  shadowOffsetY: 0,
  globalCompositeOperation: "source-over",
  lineCap: "butt",
  lineJoin: "miter",
  font: "10px sans-serif",
  textAlign: "start",
  textBaseline: "alphabetic",
  filter: "none",
  imageSmoothingQuality: "low",
  letterSpacing: "0px",
  imageSmoothingEnabled: true,
  fillStyle: "#000000",
  strokeStyle: "#000000",
  shadowColor: "rgba(0, 0, 0, 0)",
  direction: "inherit",
  fontKerning: "auto",
  fontStretch: "normal",
  fontVariantCaps: "normal",
  textRendering: "auto",
  wordSpacing: "0px",
  dash: [],
};

const finite = (...v) => v.every(Number.isFinite);

export class CanvasGradient {
  constructor(kind, geom) {
    this._kind = kind;
    this._geom = geom;
    this._stops = [];
  }
  addColorStop(offset, color) {
    offset = +offset;
    if (!(offset >= 0 && offset <= 1)) throw new DOMException("offset must be between 0 and 1", "IndexSizeError");
    color = String(color);
    if (!op_c2d_parse_color(color)) throw new DOMException(`'${color}' is not a valid color`, "SyntaxError");
    this._stops.push([offset, color]);
  }
}

export class CanvasPattern {
  constructor(src, m) {
    this._src = src;
    this._m = m;
  }
  setTransform(m = {}) {
    this._m = [m.a ?? 1, m.b ?? 0, m.c ?? 0, m.d ?? 1, m.e ?? 0, m.f ?? 0];
  }
}

class TextMetrics {
  constructor(m) {
    [
      this.width,
      this.actualBoundingBoxLeft,
      this.actualBoundingBoxRight,
      this.actualBoundingBoxAscent,
      this.actualBoundingBoxDescent,
      this.fontBoundingBoxAscent,
      this.fontBoundingBoxDescent,
    ] = m;
    this.emHeightAscent = this.fontBoundingBoxAscent;
    this.emHeightDescent = this.fontBoundingBoxDescent;
    this.alphabeticBaseline = 0;
  }
}

// Path methods shared by the context and Path2D (Path2D records them and replays into a context).
const PATH = ["moveTo", "lineTo", "quadraticCurveTo", "bezierCurveTo", "arc", "arcTo", "ellipse", "rect", "roundRect", "closePath"];

export class Path2D {
  constructor(src) {
    this._ops = src instanceof Path2D ? src._ops.slice() : typeof src === "string" ? [["svg", src]] : [];
  }
  addPath(p, m) {
    if (!(p instanceof Path2D)) throw new TypeError("addPath: argument is not a Path2D");
    this._ops.push(["path", p._ops.slice(), m ? [m.a ?? 1, m.b ?? 0, m.c ?? 0, m.d ?? 1, m.e ?? 0, m.f ?? 0] : null]);
  }
}
for (const name of PATH) {
  Path2D.prototype[name] = function (...a) {
    this._ops.push([name, a]);
  };
}

function negative(r) {
  if (r < 0) throw new DOMException(`radius ${r} is negative`, "IndexSizeError");
}

// roundRect radii (number | DOMPointInit | list of 1-4) -> [tl.x, tl.y, tr.x, tr.y, br.x, br.y, bl.x, bl.y]
function radii(w, h, r) {
  const list = Array.isArray(r) ? r : [r];
  if (list.length < 1 || list.length > 4) throw new RangeError("roundRect: radii must have 1 to 4 entries");
  const pts = list.map((v) => (typeof v === "object" ? [+v.x || 0, +v.y || 0] : [+v, +v]));
  for (const [x, y] of pts) if (x < 0 || y < 0) throw new RangeError("roundRect: radii must be non-negative");
  const [a, b = a, c = a, d = b] = pts;
  let [tl, tr, br, bl] = list.length === 3 ? [a, b, c, b] : [a, b, c, d];
  if (list.length === 2) [tl, tr, br, bl] = [a, b, a, b];
  // Flip for negative sizes, then scale down so neighbouring corners never overlap (spec).
  if (w < 0) [tl, tr, br, bl] = [tr, tl, bl, br];
  if (h < 0) [tl, tr, br, bl] = [bl, br, tr, tl];
  const W = Math.abs(w), H = Math.abs(h);
  const k = Math.min(1, W / (tl[0] + tr[0]) || 1, W / (bl[0] + br[0]) || 1, H / (tl[1] + bl[1]) || 1, H / (tr[1] + br[1]) || 1);
  return [tl, tr, br, bl].flatMap(([x, y]) => [x * k, y * k]);
}

export class CanvasRenderingContext2D {
  constructor(canvas, raw) {
    this.canvas = canvas;
    this._raw = raw;
    this._m = { ...DEFAULTS };
    this._stack = [];
  }
  // Clear the canvas and every piece of state (canvas.width = ..., ctx.reset(), each output frame).
  _resetMirror() {
    this._m = { ...DEFAULTS };
    this._stack = [];
  }
  reset() {
    op_c2d_reset(this._raw);
    this._resetMirror();
  }
  isContextLost() { return false; }
  getContextAttributes() { return { alpha: true, colorSpace: "srgb", desynchronized: false, willReadFrequently: false }; }

  save() { this._stack.push({ ...this._m }); op_c2d_save(this._raw); }
  restore() { if (this._stack.length) { this._m = this._stack.pop(); op_c2d_restore(this._raw); } }

  // ---- transforms ----
  translate(x, y) { op_c2d_transform(this._raw, 1, 0, 0, 1, x, y); }
  scale(x, y) { op_c2d_transform(this._raw, x, 0, 0, y, 0, 0); }
  rotate(a) { const c = Math.cos(a), s = Math.sin(a); op_c2d_transform(this._raw, c, s, -s, c, 0, 0); }
  transform(a, b, c, d, e, f) { op_c2d_transform(this._raw, a, b, c, d, e, f); }
  setTransform(a, b, c, d, e, f) {
    if (typeof a === "object" || a === undefined) {
      const m = a ?? {};
      return op_c2d_set_transform(this._raw, m.a ?? m.m11 ?? 1, m.b ?? m.m12 ?? 0, m.c ?? m.m21 ?? 0, m.d ?? m.m22 ?? 1, m.e ?? m.m41 ?? 0, m.f ?? m.m42 ?? 0);
    }
    op_c2d_set_transform(this._raw, a, b, c, d, e, f);
  }
  resetTransform() { op_c2d_set_transform(this._raw, 1, 0, 0, 1, 0, 0); }
  getTransform() { return new DOMMatrix(op_c2d_get_transform(this._raw)); }

  // ---- styles ----
  get fillStyle() { return this._m.fillStyle; }
  set fillStyle(v) { if (this.#style(false, v)) this._m.fillStyle = v; }
  get strokeStyle() { return this._m.strokeStyle; }
  set strokeStyle(v) { if (this.#style(true, v)) this._m.strokeStyle = v; }
  get shadowColor() { return this._m.shadowColor; }
  set shadowColor(v) { if (op_c2d_color(this._raw, 2, String(v))) this._m.shadowColor = String(v); }
  #style(stroke, v) {
    if (v instanceof CanvasGradient) {
      op_c2d_gradient(this._raw, stroke, v._kind, v._geom, v._stops);
      return true;
    }
    if (v instanceof CanvasPattern) {
      op_c2d_pattern(this._raw, stroke, v._src, ...v._m);
      return true;
    }
    return op_c2d_color(this._raw, stroke ? 1 : 0, String(v));
  }
  get imageSmoothingEnabled() { return this._m.imageSmoothingEnabled; }
  set imageSmoothingEnabled(v) { this._m.imageSmoothingEnabled = !!v; op_c2d_num(this._raw, 7, v ? 1 : 0); }
  setLineDash(list) {
    const v = Array.from(list, Number);
    if (v.some((x) => !Number.isFinite(x) || x < 0)) return;
    this._m.dash = v;
    op_c2d_dash(this._raw, v.length % 2 ? v.concat(v) : v);
  }
  getLineDash() { return this._m.dash.slice(); }

  createLinearGradient(x0, y0, x1, y1) {
    if (!finite(x0, y0, x1, y1)) throw new TypeError("createLinearGradient: non-finite argument");
    return new CanvasGradient(0, [x0, y0, x1, y1]);
  }
  createRadialGradient(x0, y0, r0, x1, y1, r1) {
    if (!finite(x0, y0, r0, x1, y1, r1)) throw new TypeError("createRadialGradient: non-finite argument");
    if (r0 < 0 || r1 < 0) throw new DOMException("negative radius", "IndexSizeError");
    return new CanvasGradient(1, [x0, y0, r0, x1, y1, r1]);
  }
  createConicGradient(angle, x, y) {
    if (!finite(angle, x, y)) throw new TypeError("createConicGradient: non-finite argument");
    return new CanvasGradient(2, [angle, x, y]);
  }
  createPattern(image, repetition) {
    const rep = repetition == null || repetition === "" ? "repeat" : String(repetition);
    if (!["repeat", "repeat-x", "repeat-y", "no-repeat"].includes(rep)) throw new DOMException(`bad repetition '${rep}'`, "SyntaxError");
    const src = rawOf(image);
    if (!src) return null;
    return new CanvasPattern(op_c2d_pattern_new(src.raw, rep === "no-repeat" ? 1 : 0), [1, 0, 0, 1, 0, 0]);
  }

  // ---- paths ----
  beginPath() { op_c2d_begin_path(this._raw); }
  moveTo(x, y) { op_c2d_move_to(this._raw, x, y); }
  lineTo(x, y) { op_c2d_line_to(this._raw, x, y); }
  quadraticCurveTo(cx, cy, x, y) { op_c2d_quad_to(this._raw, cx, cy, x, y); }
  bezierCurveTo(a, b, c, d, x, y) { op_c2d_bezier_to(this._raw, a, b, c, d, x, y); }
  arc(x, y, r, a0, a1, ccw = false) { negative(r); op_c2d_ellipse(this._raw, x, y, r, r, 0, a0, a1, !!ccw); }
  ellipse(x, y, rx, ry, rot, a0, a1, ccw = false) { negative(rx); negative(ry); op_c2d_ellipse(this._raw, x, y, rx, ry, rot, a0, a1, !!ccw); }
  arcTo(x1, y1, x2, y2, r) { negative(r); op_c2d_arc_to(this._raw, x1, y1, x2, y2, r); }
  rect(x, y, w, h) { op_c2d_rect(this._raw, x, y, w, h); }
  roundRect(x, y, w, h, r = 0) {
    if (!finite(x, y, w, h)) return;
    const k = radii(w, h, r);
    op_c2d_round_rect(this._raw, Math.min(x, x + w), Math.min(y, y + h), Math.abs(w), Math.abs(h), k);
  }
  closePath() { op_c2d_close_path(this._raw); }

  #replay(ops) {
    for (const [name, a, m] of ops) {
      if (name === "svg") op_c2d_svg_path(this._raw, a);
      else if (name === "path") {
        op_c2d_save(this._raw);
        if (m) op_c2d_transform(this._raw, ...m);
        this.#replay(a);
        op_c2d_restore(this._raw);
      } else this[name](...a);
    }
  }
  // fill(path?, rule?) / clip(path?, rule?) / stroke(path?): a Path2D replaces the current path
  // for this call only.
  #with(path, f) {
    if (!(path instanceof Path2D)) return f();
    op_c2d_path_stash(this._raw);
    try {
      this.#replay(path._ops);
      return f();
    } finally {
      op_c2d_path_unstash(this._raw);
    }
  }
  fill(a, b) {
    const [path, rule] = a instanceof Path2D ? [a, b] : [null, a];
    this.#with(path, () => op_c2d_fill(this._raw, rule === "evenodd"));
  }
  clip(a, b) {
    const [path, rule] = a instanceof Path2D ? [a, b] : [null, a];
    this.#with(path, () => op_c2d_clip(this._raw, rule === "evenodd"));
  }
  stroke(path) { this.#with(path, () => op_c2d_stroke(this._raw)); }
  isPointInPath() { throw new Error("isPointInPath is not supported in the script engine (there is no pointer input)"); }
  isPointInStroke() { throw new Error("isPointInStroke is not supported in the script engine (there is no pointer input)"); }
  drawFocusIfNeeded() {}

  fillRect(x, y, w, h) { op_c2d_fill_rect(this._raw, x, y, w, h); }
  strokeRect(x, y, w, h) { op_c2d_stroke_rect(this._raw, x, y, w, h); }
  clearRect(x, y, w, h) { op_c2d_clear_rect(this._raw, x, y, w, h); }

  // ---- text ----
  fillText(text, x, y, maxWidth) { this.#text(text, x, y, maxWidth, false); }
  strokeText(text, x, y, maxWidth) { this.#text(text, x, y, maxWidth, true); }
  #text(text, x, y, maxWidth, stroke) {
    if (maxWidth !== undefined && !(maxWidth > 0)) return;
    op_c2d_text(this._raw, String(text), x, y, maxWidth === undefined ? -1 : +maxWidth, stroke);
  }
  measureText(text) { return new TextMetrics(op_c2d_measure(this._raw, String(text))); }

  // ---- images ----
  drawImage(image, ...a) {
    const src = rawOf(image);
    if (!src) return;
    const { raw, width: w, height: h } = src;
    if (a.length === 2) op_c2d_draw_image(this._raw, raw, 0, 0, w, h, a[0], a[1], w, h);
    else if (a.length === 4) op_c2d_draw_image(this._raw, raw, 0, 0, w, h, a[0], a[1], a[2], a[3]);
    else if (a.length === 8) op_c2d_draw_image(this._raw, raw, ...a);
    else throw new TypeError(`drawImage: expected 3, 5 or 9 arguments, got ${a.length + 1}`);
  }
  createImageData(w, h) {
    if (w instanceof ImageData) return new ImageData(w.width, w.height);
    [w, h] = [Math.abs(w | 0), Math.abs(h | 0)];
    op_c2d_size_ok(w, h);
    return new ImageData(w, h);
  }
  getImageData(x, y, w, h) {
    if (!w || !h) throw new DOMException("getImageData: width and height must not be 0", "IndexSizeError");
    if (w < 0) [x, w] = [x + w, -w];
    if (h < 0) [y, h] = [y + h, -h];
    const d = op_c2d_get(this._raw, x | 0, y | 0, w | 0, h | 0);
    return new ImageData(new Uint8ClampedArray(d.buffer, d.byteOffset, d.length), w | 0, h | 0);
  }
  putImageData(img, dx, dy, x = 0, y = 0, w = img.width, h = img.height) {
    if (w < 0) [x, w] = [x + w, -w];
    if (h < 0) [y, h] = [y + h, -h];
    const d = img.data;
    op_c2d_put(this._raw, new Uint8Array(d.buffer, d.byteOffset, d.length), img.width, img.height, dx | 0, dy | 0, x | 0, y | 0, w | 0, h | 0);
  }
}
for (const [name, key] of Object.entries(NUM)) {
  Object.defineProperty(CanvasRenderingContext2D.prototype, name, {
    get() { return this._m[name]; },
    set(v) { if (op_c2d_num(this._raw, key, +v)) this._m[name] = +v; },
  });
}
for (const [name, key] of Object.entries(STR)) {
  Object.defineProperty(CanvasRenderingContext2D.prototype, name, {
    get() { return this._m[name]; },
    set(v) { if (op_c2d_str(this._raw, key, String(v))) this._m[name] = String(v); },
  });
}
// Accepted but without effect on drawing (left-to-right text, default kerning and rendering).
for (const name of ["direction", "fontKerning", "fontStretch", "fontVariantCaps", "textRendering", "wordSpacing"]) {
  Object.defineProperty(CanvasRenderingContext2D.prototype, name, {
    get() { return this._m[name]; },
    set(v) { this._m[name] = String(v); },
  });
}
export const OffscreenCanvasRenderingContext2D = CanvasRenderingContext2D;

// ---- image sources -> a canvas surface ----
const decoded = new WeakMap(); // decoded image pixels -> { raw } (images never change)
const scratch = new WeakMap(); // ImageData / video frame / {width,height,data} -> { raw, w, h }

function upload(px, holder) {
  const { width, height, data } = px;
  if (!holder.raw || holder.w !== width || holder.h !== height) {
    holder.raw = op_c2d_new(width, height);
    [holder.w, holder.h] = [width, height];
  }
  op_c2d_put(holder.raw, new Uint8Array(data.buffer, data.byteOffset, width * height * 4), width, height, 0, 0, 0, 0, width, height);
  return { raw: holder.raw, width, height };
}

/** Surface + size for drawImage / createPattern, or null when there is nothing to draw. */
function rawOf(image) {
  if (image instanceof CanvasElement) {
    if (image.width === 0 || image.height === 0) throw new DOMException("drawImage: the canvas has no pixels (0 width or height)", "InvalidStateError");
    if (image.kind === "2d") return { raw: image.ctx._raw, width: image.width, height: image.height };
    if (image.kind === null) return null;
    throw new TypeError("drawImage: a 'webgpu' canvas cannot be drawn into a 2D canvas (render the 3D scene to its own clip)");
  }
  if (image?.ctx instanceof CanvasRenderingContext2D) image = image.ctx.canvas;
  // <video>: its current frame (mutable, re-read below like an api.video frame).
  if (image?.[PIXELS]) image = image[PIXELS]() ?? { width: 0 };
  const px = imagePixels(image);
  if (px) {
    let d = decoded.get(px);
    if (!d) decoded.set(px, (d = {}));
    return d.raw ? { raw: d.raw, width: px.width, height: px.height } : upload(px, d);
  }
  if (image && image.data && image.width > 0 && image.height > 0) {
    // Mutable sources (ImageData, api.video frames): re-read every call.
    let s = scratch.get(image);
    if (!s) scratch.set(image, (s = {}));
    return upload(image, s);
  }
  if (image && "width" in image && (image.width === 0 || image.height === 0)) return null;
  throw new TypeError("drawImage: the image must be a canvas, Image, ImageBitmap, ImageData or api.video() frame");
}

// ---- canvases ----
let gpuContext = () => {
  throw new Error("getContext('webgpu') is not available here");
};
/** The host provides the WebGPU canvas context (host.js). */
export function setGpuContext(f) {
  gpuContext = f;
}

// canvas.width/height: values that are not a valid non-negative integer fall back to the default.
function size(v, fallback) {
  const n = v >>> 0;
  return n > 0x7fffffff ? fallback : n;
}

class CanvasElement {
  #w;
  #h;
  constructor(width, height) {
    this.#w = width >>> 0;
    this.#h = height >>> 0;
    this.ctx = null;
    this.kind = null;
    this.style = {};
  }
  get width() { return this.#w; }
  set width(v) { this.#w = size(v, 300); this.#resized(); }
  get height() { return this.#h; }
  set height(v) { this.#h = size(v, 150); this.#resized(); }
  #resized() {
    if (this.kind === "2d") {
      op_c2d_resize(this.ctx._raw, this.#w, this.#h);
      this.ctx._resetMirror();
    }
  }
  getContext(kind) {
    kind = String(kind);
    if (this.ctx) return kind === this.kind ? this.ctx : null;
    if (kind === "2d") this.ctx = new CanvasRenderingContext2D(this, op_c2d_new(this.#w, this.#h));
    else if (kind === "webgpu") this.ctx = gpuContext(this);
    else throw new Error(`getContext('${kind}') is not supported (use 'webgpu' or '2d')`);
    this.kind = kind;
    return this.ctx;
  }
  /** Straight-alpha pixels (texture upload, createImageBitmap). */
  [PIXELS]() {
    const { width, height } = this;
    if (this.kind === "2d") return { width, height, data: op_c2d_get(this.ctx._raw, 0, 0, width, height) };
    if (this.kind === null) return { width, height, data: new Uint8Array(width * height * 4) };
    throw new TypeError("a 'webgpu' canvas cannot be read back as an image");
  }
  addEventListener() {}
  removeEventListener() {}
  dispatchEvent() { return true; }
  getBoundingClientRect() {
    const { width, height } = this;
    return { x: 0, y: 0, left: 0, top: 0, right: width, bottom: height, width, height };
  }
  get clientWidth() { return this.#w; }
  get clientHeight() { return this.#h; }
  toDataURL() { throw new Error("canvas.toDataURL is not available in the script engine; draw the canvas with drawImage or use it as a texture"); }
  toBlob() { throw new Error("canvas.toBlob is not available in the script engine; draw the canvas with drawImage or use it as a texture"); }
}

export class HTMLCanvasElement extends CanvasElement {
  constructor(width = 300, height = 150) {
    super(width, height);
  }
  get tagName() { return "CANVAS"; }
  get nodeName() { return "CANVAS"; }
  setAttribute() {}
  remove() {}
}

export class OffscreenCanvas extends CanvasElement {
  constructor(width, height) {
    super(width, height);
  }
  transferToImageBitmap() {
    const bmp = makeBitmap(this[PIXELS]());
    if (this.kind === "2d") this.ctx.clearRect(0, 0, this.width, this.height);
    return bmp;
  }
  convertToBlob() { return Promise.reject(new Error("OffscreenCanvas.convertToBlob is not available in the script engine")); }
}

// ---- fonts: FontFace + document.fonts ----
const faces = new Set();
export class FontFace {
  #src;
  constructor(family, source, descriptors = {}) {
    this.family = String(family).trim().replace(/^["']|["']$/g, "");
    this.weight = descriptors.weight ?? "normal";
    this.style = descriptors.style ?? "normal";
    this.status = "unloaded";
    this.#src = source;
    let ok, bad;
    this.loaded = new Promise((a, b) => ([ok, bad] = [a, b]));
    this.loaded.catch(() => {});
    this._settle = [ok, bad];
    if (typeof source !== "string") this.#register(source);
  }
  #register(bytes) {
    const u8 = bytes instanceof ArrayBuffer ? new Uint8Array(bytes) : new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    if (!op_c2d_add_font(this.family, u8)) {
      this.status = "error";
      const e = new SyntaxError(`FontFace '${this.family}': the data is not a TrueType/OpenType font`);
      this._settle[1](e);
      throw e;
    }
    this.status = "loaded";
    this._settle[0](this);
  }
  async load() {
    if (this.status === "loaded") return this;
    const m = /^\s*url\(\s*["']?([^"')]+)["']?\s*\)/.exec(this.#src);
    if (!m) throw new SyntaxError(`FontFace '${this.family}': source must be url(file) or font bytes`);
    // fetch() reads the project assets folder only (assets.js).
    const res = await globalThis.fetch(m[1]);
    this.#register(await res.arrayBuffer());
    return this;
  }
}

export const fonts = {
  status: "loaded",
  get size() { return faces.size; },
  add(f) {
    faces.add(f);
    if (f.status === "unloaded") f.load().catch(() => {});
    return this;
  },
  delete: (f) => faces.delete(f),
  has: (f) => faces.has(f),
  clear: () => faces.clear(),
  forEach(cb) { for (const f of faces) cb(f, f, this); },
  [Symbol.iterator]: () => faces.values(),
  check: () => true,
  async load() {
    await this.ready;
    return [...faces];
  },
  get ready() {
    return Promise.allSettled([...faces].map((f) => f.loaded)).then(() => this);
  },
  addEventListener() {},
  removeEventListener() {},
};

export function installCanvas2D(g) {
  Object.assign(g, {
    HTMLCanvasElement,
    OffscreenCanvas,
    CanvasRenderingContext2D,
    OffscreenCanvasRenderingContext2D,
    CanvasGradient,
    CanvasPattern,
    Path2D,
    ImageData,
    TextMetrics,
    FontFace,
    DOMMatrix,
  });
}

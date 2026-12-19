// DOM labels lane: the small DOM subset that CSS2DRenderer / CSS3DRenderer labels need, and the
// CSS that turns their elements into draw items (src/dom.rs rasterises them over the frame).
//
// Elements: div/span/p/b/... with text nodes, className/classList/id, inline style (property or
// cssText/setProperty), innerHTML (simple tags, entities, <br>), and <style> sheets with simple
// selectors (tag, .class, #id, compounds, descendant). Layout: block boxes stack, inline content
// flows on one line (no wrapping), box size shrinks to fit unless width/height are set; margins,
// left/top/right/bottom on absolute boxes (left+right stretches), padding, uniform border, border-radius, background color, opacity, visibility, display, z-index, CSS
// transforms (2D and 3D, perspective()) with transform-origin. Labels are never hidden by meshes
// (CSS overlays sit above the canvas).
// ponytail: no wrapping, margin collapsing, gradients, shadows, images or selector specificity (rules apply
// in source order, inline style last); every element keeps its 3D (as if preserve-3d).
import { op_dom_draw, op_dom_measure } from "ext:core/ops";

const INLINE = new Set(["span", "b", "strong", "i", "em", "a", "small", "code", "label", "sup", "sub", "u", "br", "img"]);
const INHERITED = ["color", "fontFamily", "fontSize", "fontWeight", "fontStyle", "lineHeight", "textAlign", "visibility", "letterSpacing"];
const ROOT = { color: "#000000", fontFamily: "sans-serif", fontSize: 16, fontWeight: 400, fontStyle: "normal", lineHeight: "normal", textAlign: "left", visibility: "visible", letterSpacing: 0 };
const camel = (k) => k.trim().replace(/^-webkit-/, "Webkit-").replace(/-([a-z])/g, (_, c) => c.toUpperCase());
const kebab = (k) => k.replace(/[A-Z]/g, (c) => "-" + c.toLowerCase());

function parseDecls(text) {
  const out = {};
  for (const d of String(text).split(";")) {
    const i = d.indexOf(":");
    if (i > 0) out[camel(d.slice(0, i))] = d.slice(i + 1).replace(/!important/, "").trim();
  }
  return out;
}

class Style {
  get cssText() {
    return Object.entries(this).map(([k, v]) => `${kebab(k)}: ${v};`).join(" ");
  }
  set cssText(t) {
    for (const k of Object.keys(this)) delete this[k];
    Object.assign(this, parseDecls(t));
  }
  setProperty(k, v) {
    this[camel(k)] = String(v);
  }
  getPropertyValue(k) {
    return this[camel(k)] ?? "";
  }
  removeProperty(k) {
    delete this[camel(k)];
  }
}

class Node {
  constructor(doc) {
    this.ownerDocument = doc;
    this.parentNode = null;
    this.childNodes = [];
  }
  get parentElement() {
    return this.parentNode;
  }
  get firstChild() {
    return this.childNodes[0] ?? null;
  }
  get lastChild() {
    return this.childNodes.at(-1) ?? null;
  }
  get isConnected() {
    return false;
  }
  addEventListener() {}
  removeEventListener() {}
  dispatchEvent() {
    return true;
  }
  remove() {
    this.parentNode?.removeChild(this);
  }
}

class Text extends Node {
  constructor(doc, data) {
    super(doc);
    this.nodeType = 3;
    this.nodeName = "#text";
    this.data = String(data);
  }
  get textContent() {
    return this.data;
  }
  set textContent(v) {
    this.data = String(v);
  }
  get nodeValue() {
    return this.data;
  }
  cloneNode() {
    return new Text(this.ownerDocument, this.data);
  }
}

class Element extends Node {
  constructor(doc, tag) {
    super(doc);
    this.nodeType = 1;
    this.tagName = this.nodeName = String(tag).toUpperCase();
    this.style = new Style();
    this.className = "";
    this.id = "";
    this.dataset = {};
    this.attrs = {};
    const el = this;
    this.classList = {
      add: (...c) => el.#classes(new Set([...el.#list(), ...c])),
      remove: (...c) => el.#classes(el.#list().filter((x) => !c.includes(x))),
      toggle: (c, on = !el.#list().includes(c)) => (on ? this.classList.add(c) : this.classList.remove(c), on),
      contains: (c) => el.#list().includes(c),
    };
    if (this.tagName === "STYLE") doc.__appaSheets.push(this);
  }
  #list() {
    return this.className.split(/\s+/).filter(Boolean);
  }
  #classes(set) {
    this.className = [...set].join(" ");
  }
  get children() {
    return this.childNodes.filter((n) => n.nodeType === 1);
  }
  appendChild(n) {
    if (n instanceof Node) {
      n.parentNode?.removeChild(n);
      n.parentNode = this;
      this.childNodes.push(n);
    }
    return n;
  }
  append(...nodes) {
    for (const n of nodes) this.appendChild(n instanceof Node ? n : new Text(this.ownerDocument, n));
  }
  insertBefore(n, ref) {
    this.appendChild(n);
    const i = this.childNodes.indexOf(ref);
    if (i >= 0) this.childNodes.splice(i, 0, this.childNodes.pop());
    return n;
  }
  removeChild(n) {
    const i = this.childNodes.indexOf(n);
    if (i >= 0) this.childNodes.splice(i, 1);
    n.parentNode = null;
    return n;
  }
  replaceChildren(...nodes) {
    for (const n of [...this.childNodes]) this.removeChild(n);
    this.append(...nodes);
  }
  get textContent() {
    return this.childNodes.map((n) => n.textContent).join("");
  }
  set textContent(v) {
    this.replaceChildren();
    if (v !== "" && v != null) this.appendChild(new Text(this.ownerDocument, v));
  }
  // Visible text: <br> and block boundaries are line breaks, other whitespace collapses.
  get innerText() {
    const walk = (n) => {
      if (n.nodeType === 3) return n.data.replace(/[ \t\n\r]+/g, " ");
      if (n.tagName === "BR") return "\n";
      const t = n.childNodes.map(walk).join("");
      return INLINE.has(n.tagName.toLowerCase()) ? t : `\n${t}\n`;
    };
    return walk(this).split("\n").map((l) => l.trim()).filter(Boolean).join("\n");
  }
  set innerText(v) {
    this.textContent = v;
  }
  get innerHTML() {
    return this.textContent.replace(/&/g, "&amp;").replace(/</g, "&lt;");
  }
  set innerHTML(html) {
    this.replaceChildren();
    parseHTML(this, String(html));
  }
  setAttribute(k, v) {
    k = String(k).toLowerCase();
    v = String(v);
    if (k === "class") this.className = v;
    else if (k === "style") this.style.cssText = v;
    else if (k === "id") this.id = v;
    else this.attrs[k] = v;
  }
  getAttribute(k) {
    k = String(k).toLowerCase();
    if (k === "class") return this.className;
    if (k === "style") return this.style.cssText;
    if (k === "id") return this.id;
    return this.attrs[k] ?? null;
  }
  hasAttribute(k) {
    return this.getAttribute(k) !== null;
  }
  removeAttribute(k) {
    delete this.attrs[String(k).toLowerCase()];
  }
  cloneNode(deep = false) {
    const c = new Element(this.ownerDocument, this.tagName);
    Object.assign(c.style, this.style);
    Object.assign(c, { className: this.className, id: this.id, attrs: { ...this.attrs }, dataset: { ...this.dataset } });
    if (deep) for (const n of this.childNodes) c.appendChild(n.cloneNode(true));
    return c;
  }
  // Layout-backed sizes (labels are often centred with offsetWidth).
  get offsetWidth() {
    return layout(this, ROOT)?.w ?? 0;
  }
  get offsetHeight() {
    return layout(this, ROOT)?.h ?? 0;
  }
  get clientWidth() {
    return this.offsetWidth;
  }
  get clientHeight() {
    return this.offsetHeight;
  }
  getBoundingClientRect() {
    const [width, height] = [this.offsetWidth, this.offsetHeight];
    return { x: 0, y: 0, left: 0, top: 0, right: width, bottom: height, width, height };
  }
  querySelector() {
    return null;
  }
  querySelectorAll() {
    return [];
  }
  focus() {}
  blur() {}
}

const ENTITIES = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'", nbsp: "\u00a0", "#39": "'" };
const decode = (s) => s.replace(/&(#x[0-9a-f]+|#\d+|\w+);/gi, (m, e) => (e[0] === "#" ? String.fromCodePoint(e[1] === "x" || e[1] === "X" ? parseInt(e.slice(2), 16) : +e.slice(1)) : (ENTITIES[e] ?? m)));
const VOID = new Set(["br", "img", "hr", "input", "meta", "link"]);

// ponytail: tags, attributes and text only (no comments/scripts); enough for label markup.
function parseHTML(root, html) {
  const doc = root.ownerDocument;
  let cur = root;
  for (const [, close, tag, attrs, text] of html.matchAll(/<(\/?)([a-zA-Z][\w-]*)([^>]*)>|([^<]+)/g)) {
    if (text !== undefined) {
      cur.appendChild(new Text(doc, decode(text)));
    } else if (close) {
      if (cur !== root && cur.tagName === tag.toUpperCase()) cur = cur.parentNode;
    } else {
      const el = new Element(doc, tag);
      for (const [, k, , v1, v2, v3] of attrs.matchAll(/([\w-]+)(\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"']+)))?/g)) el.setAttribute(k, decode(v1 ?? v2 ?? v3 ?? ""));
      cur.appendChild(el);
      if (!VOID.has(tag.toLowerCase()) && !attrs.trim().endsWith("/")) cur = el;
    }
  }
}

// ---------------------------------------------------------------- style sheets

// In the document: under document.head or document.body (a <style> applies only once appended).
function connected(n) {
  const doc = n.ownerDocument;
  for (; n; n = n.parentNode) if (n === doc.head || n === doc.body) return true;
  return false;
}

let sheetCache = { key: null, rules: [] };
let frameRules = null; // fixed while drawOverlays lays out a frame
function rules(doc) {
  if (frameRules) return frameRules;
  const key = doc.__appaSheets.filter(connected).map((s) => s.textContent).join("\n/**/\n");
  if (key !== sheetCache.key) {
    const list = [];
    const css = key.replace(/\/\*[\s\S]*?\*\//g, "");
    for (const [, sel, body] of css.matchAll(/([^{}]+)\{([^}]*)\}/g)) {
      const decls = parseDecls(body);
      for (const s of sel.split(",")) {
        // ponytail: only tag/.class/#id compounds and descendant combinators.
        if (/^[\w\s.#*-]+$/.test(s.trim())) {
          const parts = s.trim().split(/\s+/).map(compound);
          if (parts.every(Boolean)) list.push({ parts, decls });
        }
      }
    }
    sheetCache = { key, rules: list };
  }
  return sheetCache.rules;
}

// `div.a#b` -> {tag: "DIV", classes: ["a"], ids: ["b"]}; null if not a simple compound.
function compound(c) {
  const m = c.match(/^([\w-]+|\*)?((?:[.#][\w-]+)*)$/);
  if (!m) return null;
  const tag = m[1] && m[1] !== "*" ? m[1].toUpperCase() : null;
  const sel = [...(m[2] || "").matchAll(/([.#])([\w-]+)/g)];
  return { tag, classes: sel.filter((x) => x[1] === ".").map((x) => x[2]), ids: sel.filter((x) => x[1] === "#").map((x) => x[2]) };
}

function matchesCompound(el, c) {
  if (el?.nodeType !== 1) return false;
  if (c.tag && c.tag !== el.tagName) return false;
  if (c.ids.some((id) => el.id !== id)) return false;
  if (!c.classes.length) return true;
  const list = ` ${el.className} `.replace(/\s+/g, " ");
  return c.classes.every((x) => list.includes(` ${x} `));
}

function matches(el, parts) {
  if (!matchesCompound(el, parts.at(-1))) return false;
  let i = parts.length - 2;
  for (let a = el.parentNode; a && i >= 0; a = a.parentNode) if (matchesCompound(a, parts[i])) i--;
  return i < 0;
}

// ---------------------------------------------------------------- computed style

function len(v, em, pct = 0) {
  if (v === undefined || v === null || v === "" || v === "auto" || v === "normal") return null;
  const m = String(v).trim().match(/^(-?[\d.]+)(px|em|rem|%|pt)?$/);
  if (!m) return null;
  const n = +m[1];
  return { px: n, em: n * em, rem: n * 16, "%": (n * pct) / 100, pt: (n * 4) / 3, undefined: n }[m[2]];
}

const lens = (v, em) => {
  const p = String(v ?? "0").trim().split(/\s+/).map((x) => len(x, em) ?? 0);
  const [t, r = t, b = t, l = r] = p;
  return [t, r, b, l];
};

function weight(v) {
  if (v === undefined) return undefined;
  if (v === "bold" || v === "bolder") return 700;
  if (v === "normal" || v === "lighter") return 400;
  return +v || undefined;
}

function computed(el, ps) {
  const d = {};
  for (const r of rules(el.ownerDocument)) if (matches(el, r.parts)) Object.assign(d, r.decls);
  for (const [k, v] of Object.entries(el.style)) if (v !== "" && v !== null && v !== undefined) d[k] = String(v);
  if (d.font) {
    // font: [style] [weight] size[/line-height] family
    const m = d.font.match(/^(.*?)(-?[\d.]+(?:px|em|rem|pt|%))(?:\/(\S+))?\s+(.+)$/);
    if (m) {
      for (const w of m[1].split(/\s+/)) {
        if (w === "italic" || w === "oblique") d.fontStyle ??= w;
        else if (weight(w)) d.fontWeight ??= w;
      }
      d.fontSize ??= m[2];
      if (m[3]) d.lineHeight ??= m[3];
      d.fontFamily ??= m[4];
    }
  }
  const cs = {};
  for (const k of INHERITED) cs[k] = ps[k];
  cs.fontSize = len(d.fontSize, ps.fontSize, ps.fontSize) ?? ps.fontSize;
  for (const k of ["color", "fontFamily", "fontStyle", "lineHeight", "textAlign", "visibility"]) if (d[k] && d[k] !== "inherit") cs[k] = d[k];
  if (/^currentcolor$/i.test(cs.color)) cs.color = ps.color;
  const cur = (c) => (/^currentcolor$/i.test(c ?? "") ? cs.color : c);
  cs.fontWeight = weight(d.fontWeight) ?? ps.fontWeight;
  cs.letterSpacing = len(d.letterSpacing, cs.fontSize) ?? ps.letterSpacing;
  const tag = el.tagName.toLowerCase();
  cs.display = d.display || (INLINE.has(tag) ? "inline" : "block");
  if (tag === "style" || tag === "script" || tag === "head") cs.display = "none";
  if (tag === "b" || tag === "strong") cs.fontWeight = weight(d.fontWeight) ?? 700;
  if (tag === "i" || tag === "em") cs.fontStyle = d.fontStyle ?? "italic";
  cs.position = d.position || "static";
  const bg = d.backgroundColor ?? d.background?.split(/\s+(?![^(]*\))/).find((t) => !/url\(|gradient|^\d|^(no-)?repeat|^center|^cover/.test(t));
  cs.background = cur(bg);
  cs.padding = lens(d.padding, cs.fontSize);
  ["Top", "Right", "Bottom", "Left"].forEach((s, i) => {
    const v = len(d["padding" + s], cs.fontSize);
    if (v !== null) cs.padding[i] = v;
  });
  // ponytail: uniform borders only (the border shorthand or border-width/-color).
  const border = String(d.border ?? "").trim();
  cs.border = 0;
  cs.borderColor = cs.color;
  if (border && border !== "none") {
    for (const t of border.split(/\s+(?![^(]*\))/)) {
      const n = len(t, cs.fontSize);
      if (n !== null) cs.border = n;
      else if (!["solid", "dashed", "dotted", "double"].includes(t)) cs.borderColor = t;
    }
    if (cs.border === 0 && border) cs.border = /solid|dashed|dotted|double/.test(border) ? 3 : 0;
  }
  cs.border = len(d.borderWidth, cs.fontSize) ?? cs.border;
  cs.borderColor = cur(d.borderColor ?? cs.borderColor);
  if (/none|hidden/.test(d.borderStyle ?? "")) cs.border = 0;
  cs.radius = len(String(d.borderRadius ?? "").split(/\s+/)[0], cs.fontSize) ?? 0;
  cs.width = len(d.width, cs.fontSize);
  cs.height = len(d.height, cs.fontSize);
  for (const k of ["left", "top", "right", "bottom"]) cs[k] = len(d[k], cs.fontSize);
  cs.margin = lens(d.margin, cs.fontSize);
  ["Top", "Right", "Bottom", "Left"].forEach((s, i) => {
    const v = len(d["margin" + s], cs.fontSize);
    if (v !== null) cs.margin[i] = v;
  });
  cs.opacity = d.opacity !== undefined && !isNaN(+d.opacity) ? Math.min(1, Math.max(0, +d.opacity)) : 1;
  cs.transform = d.transform ?? d.WebkitTransform ?? "";
  cs.transformOrigin = d.transformOrigin ?? "50% 50%";
  cs.zIndex = parseInt(d.zIndex) || 0;
  cs.whiteSpace = d.whiteSpace;
  return cs;
}

// ---------------------------------------------------------------- layout

// ponytail: unbounded until 10k entries, then cleared; an LRU if label text churns a lot.
const measureCache = new Map();
function measure(text, cs) {
  const font = { family: cs.fontFamily, weight: cs.fontWeight, italic: cs.fontStyle !== "normal", size: cs.fontSize, spacing: cs.letterSpacing };
  const key = JSON.stringify([text, font]);
  let m = measureCache.get(key);
  if (!m) {
    if (measureCache.size > 10000) measureCache.clear();
    measureCache.set(key, (m = JSON.parse(op_dom_measure(key))));
  }
  return { font, ...m };
}

function lineHeight(cs, m) {
  const lh = String(cs.lineHeight);
  if (lh === "normal") return m.ascent + m.descent + m.gap;
  if (/^[\d.]+$/.test(lh)) return +lh * cs.fontSize;
  return len(lh, cs.fontSize, cs.fontSize) ?? m.ascent + m.descent + m.gap;
}

// A box: {el, cs, w, h, base (baseline from the top, or null), kids: [{box, x, y}], texts: [{s, font, x, y, color}]}.
// `forceW`: content width set by the parent (an absolute box with both left and right).
function layout(el, ps, forceW) {
  const cs = computed(el, ps);
  if (forceW !== undefined) cs.width = Math.max(0, forceW);
  if (cs.display === "none") return null;
  const rows = [];
  const abs = [];
  let line = [];
  const flush = (force = false) => {
    // collapse whitespace at the line's edges
    const first = line.find((i) => i.text !== undefined);
    if (first && line[0] === first) first.text = first.text.trimStart();
    const last = line.at(-1);
    if (last?.text !== undefined) last.text = last.text.trimEnd();
    line = line.filter((i) => i.text === undefined || i.text !== "");
    if (line.length || force) rows.push({ line, empty: !line.length });
    line = [];
  };
  const pre = /^pre/.test(cs.whiteSpace ?? "");
  for (const n of el.childNodes) {
    if (n.nodeType === 3) {
      const parts = pre ? n.data.split("\n") : [n.data.replace(/\s+/g, " ")];
      parts.forEach((p, i) => {
        if (i > 0) flush(true);
        const prev = line.at(-1);
        if (!pre && prev?.text?.endsWith(" ") && p.startsWith(" ")) p = p.slice(1);
        if (p) line.push({ text: p, cs });
      });
    } else if (n.nodeType === 1) {
      if (n.tagName === "BR") {
        flush(true);
        continue;
      }
      const b = layout(n, cs);
      if (!b) continue;
      if (b.cs.position === "absolute" || b.cs.position === "fixed") abs.push(b);
      else if (/^inline/.test(b.cs.display)) line.push({ box: b });
      else {
        flush();
        rows.push({ block: b });
      }
    }
  }
  flush();
  const [pt, pr, pb, pl] = cs.padding;
  const bw = cs.border;
  const kids = [];
  const texts = [];
  // measure rows
  const measured = rows.map((r) => {
    if (r.block) {
      const [mt, mr, mb, ml] = r.block.cs.margin;
      return { w: ml + r.block.w + mr, h: mt + r.block.h + mb, r };
    }
    if (r.empty) {
      const m = measure("", cs);
      return { w: 0, h: lineHeight(cs, m), asc: lineHeight(cs, m), items: [], r };
    }
    let w = 0;
    let asc = 0;
    let desc = 0;
    const items = r.line.map((i) => {
      if (i.box) {
        // ponytail: inline boxes take horizontal margins only (as CSS does for inline elements).
        const [, mr, , ml] = i.box.cs.margin;
        const base = i.box.base ?? i.box.h;
        const it = { box: i.box, x: w + ml, w: i.box.w, base };
        asc = Math.max(asc, base);
        desc = Math.max(desc, i.box.h - base);
        w += ml + i.box.w + mr;
        return it;
      }
      const m = measure(i.text, i.cs);
      const lh = lineHeight(i.cs, m);
      const half = (lh - (m.ascent + m.descent)) / 2;
      const it = { text: i.text, m, cs: i.cs, x: w, w: m.width };
      asc = Math.max(asc, half + m.ascent);
      desc = Math.max(desc, lh - half - m.ascent);
      w += m.width;
      return it;
    });
    return { w, h: asc + desc, asc, items, r };
  });
  const cw = cs.width ?? Math.max(0, ...measured.map((m) => m.w));
  let y = 0;
  let base = null;
  for (const m of measured) {
    const ox = bw + pl;
    const oy = bw + pt + y;
    if (m.r.block) {
      const [mt, , , ml] = m.r.block.cs.margin;
      kids.push({ box: m.r.block, x: ox + ml, y: oy + mt });
      if (base === null && m.r.block.base !== null) base = oy + mt + m.r.block.base;
    } else {
      const shift = cs.textAlign === "center" ? (cw - m.w) / 2 : cs.textAlign === "right" || cs.textAlign === "end" ? cw - m.w : 0;
      for (const it of m.items) {
        if (it.box) kids.push({ box: it.box, x: ox + shift + it.x, y: oy + m.asc - it.base });
        else texts.push({ s: it.text, font: it.m.font, x: ox + shift + it.x, y: oy + m.asc, color: it.cs.color, visible: it.cs.visibility !== "hidden" });
      }
      if (base === null) base = oy + m.asc;
    }
    y += m.h;
  }
  const ch = cs.height ?? y;
  const [W, H] = [cw + pl + pr + 2 * bw, ch + pt + pb + 2 * bw];
  // ponytail: absolute boxes sit in their parent's padding box (no positioned-ancestor search),
  // margins never collapse.
  for (let b of abs) {
    const { left, right, top, bottom, margin } = b.cs;
    const [mt, mr, mb, ml] = margin;
    if (left !== null && right !== null && b.cs.width === null) {
      const edges = b.cs.padding[1] + b.cs.padding[3] + 2 * b.cs.border;
      b = layout(b.el, cs, W - 2 * bw - left - right - ml - mr - edges);
    }
    const x = left !== null || right === null ? bw + (left ?? 0) + ml : W - bw - right - mr - b.w;
    const y2 = top !== null || bottom === null ? bw + (top ?? 0) + mt : H - bw - bottom - mb - b.h;
    kids.push({ box: b, x, y: y2 });
  }
  return { el, cs, w: W, h: H, base, kids, texts };
}

// ---------------------------------------------------------------- transforms (4x4, column-major)

const I = () => [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
function mul(a, b) {
  const r = new Array(16).fill(0);
  for (let c = 0; c < 4; c++) for (let row = 0; row < 4; row++) for (let k = 0; k < 4; k++) r[c * 4 + row] += a[k * 4 + row] * b[c * 4 + k];
  return r;
}
const T = (x, y, z = 0) => [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, x, y, z, 1];
const S = (x, y, z = 1) => [x, 0, 0, 0, 0, y, 0, 0, 0, 0, z, 0, 0, 0, 0, 1];
const RZ = (a) => [Math.cos(a), Math.sin(a), 0, 0, -Math.sin(a), Math.cos(a), 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
const RX = (a) => [1, 0, 0, 0, 0, Math.cos(a), Math.sin(a), 0, 0, -Math.sin(a), Math.cos(a), 0, 0, 0, 0, 1];
const RY = (a) => [Math.cos(a), 0, -Math.sin(a), 0, 0, 1, 0, 0, Math.sin(a), 0, Math.cos(a), 0, 0, 0, 0, 1];

function angle(v) {
  const m = String(v).trim().match(/^(-?[\d.e+-]+)(deg|rad|turn|grad)?$/);
  if (!m) return 0;
  return +m[1] * { deg: Math.PI / 180, rad: 1, turn: 2 * Math.PI, grad: Math.PI / 200, undefined: Math.PI / 180 }[m[2]];
}

// `transform` -> matrix; % in translations refer to the box itself.
function parseTransform(text, w, h) {
  let m = I();
  for (const [, fn, raw] of String(text).matchAll(/([a-zA-Z0-9]+)\s*\(([^)]*)\)/g)) {
    const a = raw.split(/\s*,\s*|\s+/).filter(Boolean);
    const L = (i, ref) => len(a[i] ?? "0", 16, ref) ?? 0;
    const n = (i, d = 0) => (a[i] === undefined ? d : +a[i]);
    let f;
    switch (fn) {
      case "translate": f = T(L(0, w), L(1, h)); break;
      case "translateX": f = T(L(0, w), 0); break;
      case "translateY": f = T(0, L(0, h)); break;
      case "translateZ": f = T(0, 0, L(0, 0)); break;
      case "translate3d": f = T(L(0, w), L(1, h), L(2, 0)); break;
      case "scale": f = S(n(0, 1), n(1, n(0, 1))); break;
      case "scaleX": f = S(n(0, 1), 1); break;
      case "scaleY": f = S(1, n(0, 1)); break;
      case "scale3d": f = S(n(0, 1), n(1, 1), n(2, 1)); break;
      case "rotate": case "rotateZ": f = RZ(angle(a[0])); break;
      case "rotateX": f = RX(angle(a[0])); break;
      case "rotateY": f = RY(angle(a[0])); break;
      case "matrix": f = [n(0), n(1), 0, 0, n(2), n(3), 0, 0, 0, 0, 1, 0, n(4), n(5), 0, 1]; break;
      case "matrix3d": f = a.map(Number); break;
      case "perspective": {
        const d = L(0, 0);
        f = I();
        if (d > 0) f[11] = -1 / d;
        break;
      }
      default: continue; // ponytail: skew() and friends are ignored
    }
    if (f.length === 16 && f.every(Number.isFinite)) m = mul(m, f);
  }
  return m;
}

function origin(text, w, h) {
  const k = { left: "0%", top: "0%", center: "50%", right: "100%", bottom: "100%" };
  const p = String(text).trim().split(/\s+/).map((t) => k[t] ?? t);
  if (p.length === 1) p.push("50%");
  if (/^(top|bottom)$/.test(String(text).trim().split(/\s+/)[0])) p.reverse();
  return [len(p[0], 16, w) ?? w / 2, len(p[1], 16, h) ?? h / 2];
}

// ---------------------------------------------------------------- paint

// The homogeneous w of local point (x, y): <= 0 is at or behind the camera, larger is farther.
const wOf = (m, x, y) => m[3] * x + m[7] * y + m[15];

// Draw items of `box` (whose element-local -> frame matrix is `world`), back to front.
function paint(box, world, alpha) {
  const { cs } = box;
  alpha *= cs.opacity;
  if (alpha <= 0) return [];
  const h3 = [world[0], world[1], world[3], world[4], world[5], world[7], world[12], world[13], world[15]];
  // ponytail: an element with any corner at or behind the camera plane is skipped, not clipped.
  const behind = [[0, 0], [box.w, 0], [0, box.h], [box.w, box.h]].some(([x, y]) => wOf(world, x, y) <= 1e-6);
  const own = [];
  if (!behind && cs.visibility !== "hidden" && (cs.background || cs.border)) {
    own.push({ m: h3, alpha, box: { w: box.w, h: box.h, radius: cs.radius, fill: cs.background, border: cs.border, border_color: cs.borderColor } });
  }
  if (!behind) for (const t of box.texts) if (t.visible) own.push({ m: h3, alpha, text: { s: t.s, ...t.font, x: t.x, y: t.y, color: t.color } });
  const groups = box.kids.map(({ box: k, x, y }) => {
    const [ox, oy] = origin(k.cs.transformOrigin, k.w, k.h);
    const local = mul(mul(mul(T(x, y), T(ox, oy)), parseTransform(k.cs.transform, k.w, k.h)), T(-ox, -oy));
    const w = mul(world, local);
    return { z: k.cs.zIndex, depth: wOf(w, k.w / 2, k.h / 2), items: paint(k, w, alpha) };
  });
  // Farther (larger w) first, then z-index; Array.sort is stable.
  groups.sort((a, b) => b.depth - a.depth);
  groups.sort((a, b) => a.z - b.z);
  return own.concat(...groups.map((g) => g.items));
}

// ---------------------------------------------------------------- install

let overlays = [];

/** Elements for `document`, and the overlay roots (CSS renderers' domElements) drawn each frame. */
export function installDom(g, document) {
  document.__appaSheets = [];
  document.defaultView = g;
  document.head = new Element(document, "head");
  // compat.js's body is a plain object: give it real children so an appended <style> applies.
  Object.assign(document.body, { childNodes: [], appendChild: Element.prototype.appendChild, removeChild: Element.prototype.removeChild });
  document.createTextNode = (t) => new Text(document, t);
  // vendor/appa/css-renderers.js: a CSS renderer drew `el` this frame.
  document.__appaOverlay = (el) => overlays.includes(el) || overlays.push(el);
  Object.assign(g, { Node, Element, HTMLElement: Element, HTMLDivElement: Element, Text });
  return (tag) => new Element(document, tag);
}

export function beginOverlays() {
  overlays = [];
}

/** Draw this frame's overlays over the frame (or a transparent one). Returns whether any were drawn. */
export function drawOverlays(width, height) {
  if (!overlays.length) return false;
  const items = [];
  frameRules = rules(overlays[0].ownerDocument);
  try {
    for (const root of overlays) {
      const b = layout(root, ROOT);
      if (b) items.push(...paint(b, I(), 1));
    }
  } finally {
    frameRules = null;
  }
  op_dom_draw(JSON.stringify(items), width, height);
  return true;
}

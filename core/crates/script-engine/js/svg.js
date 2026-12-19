// SVG lane: an XML-only DOMParser (what three's SVGLoader and pasted SVG-reading code need). The
// tree comes from Rust (roxmltree, op_appa_parse_xml); elements offer the read-only DOM subset
// SVGLoader uses: attributes, childNodes, style, getElementById, querySelectorAll(tag list) and
// a <style> element's sheet.cssRules. No HTML parsing, no live DOM.
import { op_appa_parse_xml } from "ext:core/ops";

const XLINK = "http://www.w3.org/1999/xlink";

const camel = (k) => k.replace(/-([a-z])/g, (_, c) => c.toUpperCase());

function declarations(text) {
  const out = {};
  for (const d of String(text).split(";")) {
    const i = d.indexOf(":");
    if (i < 0) continue;
    const k = d.slice(0, i).trim().toLowerCase();
    const v = d.slice(i + 1).replace(/!important/, "").trim();
    if (k) out[k] = out[camel(k)] = v;
  }
  return out;
}

// CSSStyleDeclaration-like: unset properties read as "" (SVGLoader relies on it).
const styleOf = (text) => new Proxy(declarations(text), { get: (o, k) => (typeof k === "string" ? (o[k] ?? "") : undefined) });

// Top-level rules of a stylesheet; at-rule blocks (@keyframes, @media) are skipped.
function cssRules(css) {
  css = css.replace(/\/\*[\s\S]*?\*\//g, "");
  const rules = [];
  let i = 0;
  while (i < css.length) {
    const open = css.indexOf("{", i);
    if (open < 0) break;
    let depth = 0;
    let close = open;
    for (; close < css.length; close++) {
      if (css[close] === "{") depth++;
      else if (css[close] === "}" && --depth === 0) break;
    }
    const prelude = css.slice(i, open).trim();
    if (!prelude.startsWith("@")) rules.push({ type: 1, selectorText: prelude, style: declarations(css.slice(open + 1, close)) });
    i = close + 1;
  }
  return rules;
}

class Text {
  constructor(data, parent) {
    this.nodeType = 3;
    this.nodeName = "#text";
    this.data = this.nodeValue = this.textContent = data;
    this.parentNode = parent;
  }
}

class Element {
  constructor([name, attrs, kids], parent) {
    this.nodeType = 1;
    this.nodeName = this.tagName = this.localName = name;
    this.parentNode = parent;
    this.attributes = attrs.map(([local, value, xlink]) => ({
      name: xlink ? `xlink:${local}` : local,
      localName: local,
      namespaceURI: xlink ? XLINK : null,
      value,
    }));
    this.childNodes = kids.map((k) => (typeof k === "string" ? new Text(k, this) : new Element(k, this)));
    this.style = styleOf(this.getAttribute("style") ?? "");
  }
  get children() { return this.childNodes.filter((n) => n.nodeType === 1); }
  get firstChild() { return this.childNodes[0] ?? null; }
  get firstElementChild() { return this.children[0] ?? null; }
  get textContent() { return this.childNodes.map((n) => n.textContent).join(""); }
  get id() { return this.getAttribute("id") ?? ""; }
  get viewportElement() {
    let p = this.parentNode;
    while (p && p.nodeName !== "svg") p = p.parentNode;
    return p ?? null;
  }
  get ownerSVGElement() { return this.viewportElement; }
  get sheet() { return this.nodeName === "style" ? { cssRules: cssRules(this.textContent) } : null; }
  getAttribute(n) { return this.attributes.find((a) => a.name === n)?.value ?? null; }
  getAttributeNS(ns, n) { return this.attributes.find((a) => a.localName === n && a.namespaceURI === (ns || null))?.value ?? null; }
  hasAttribute(n) { return this.getAttribute(n) !== null; }
  *#all() {
    for (const c of this.children) {
      yield c;
      yield* c.#all();
    }
  }
  getElementById(id) { return [...this.#all()].find((e) => e.getAttribute("id") === id) ?? null; }
  getElementsByTagName(t) { return [...this.#all()].filter((e) => t === "*" || e.nodeName === t); }
  // ponytail: tag-name lists only ("linearGradient, radialGradient"), which is what SVGLoader asks.
  querySelectorAll(sel) {
    const tags = String(sel).split(",").map((s) => s.trim());
    if (!tags.every((t) => /^[A-Za-z][\w-]*$/.test(t))) throw new Error(`querySelectorAll(${JSON.stringify(sel)}): only tag-name selectors are supported`);
    return [...this.#all()].filter((e) => tags.includes(e.nodeName));
  }
  querySelector(sel) { return this.querySelectorAll(sel)[0] ?? null; }
}

export class DOMParser {
  parseFromString(text, type) {
    if (!/xml/.test(String(type))) throw new TypeError(`DOMParser: only XML/SVG parsing is available (got ${type}); there is no HTML DOM`);
    const doc = { nodeType: 9, nodeName: "#document", parentNode: null };
    const root = new Element(JSON.parse(op_appa_parse_xml(String(text))), doc);
    const self = (f) => (s) => (root.nodeName === s || s === "*" ? [root] : []).concat(f(s));
    Object.assign(doc, {
      documentElement: root,
      childNodes: [root],
      getElementById: (id) => (root.id === id ? root : root.getElementById(id)),
      getElementsByTagName: self((t) => root.getElementsByTagName(t)),
      querySelectorAll: (s) => (String(s).split(",").some((t) => t.trim() === root.nodeName) ? [root] : []).concat(root.querySelectorAll(s)),
      querySelector: (s) => doc.querySelectorAll(s)[0] ?? null,
    });
    return doc;
  }
}

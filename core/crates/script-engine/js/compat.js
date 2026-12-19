import { fonts } from "ext:appa_script/canvas2d.js";

// Compat lane: the few browser shims ordinary Three.js code needs to run headless, and clear
// errors for the browser features that cannot exist in a video frame (extra canvases,
// <img>). DOM elements come from js/dom.js. See compat/COMPAT.md for the corpus that justifies each one.
import { installDom } from "ext:appa_script/dom.js";

const noop = () => {};
const events = { addEventListener: noop, removeEventListener: noop, dispatchEvent: () => true };

function unsupported(what, hint) {
  return new Error(`${what} is not available in the 3D engine (there is no DOM). ${hint}`);
}

/**
 * `window`, `document` and a DOM-ish output canvas. Input/resize events simply never fire; the
 * page-load events (DOMContentLoaded, load, window.onload) fire once the script has run.
 * Returns `unclaim` (hand the output canvas out again: a sequential replay re-runs the script),
 * `fireLoad` and `htmlShown`.
 */
export function installBrowserShims(g, api) {
  const canvas = api.canvas;
  // The output canvas is either taken from api.canvas or, for copy-pasted browser code that
  // calls `new WebGPURenderer()` without one, handed out by the first createElement('canvas').
  let canvasClaimed = false;
  Object.defineProperty(api, "canvas", {
    get: () => ((canvasClaimed = true), canvas),
    enumerable: true,
  });
  const createElement = (tagName) => {
    const tag = String(tagName).toLowerCase();
    if (tag === "canvas" && !canvasClaimed && !canvas.kind) {
      canvasClaimed = true;
      return canvas;
    }
    // canvas2d lane: extra canvases are real 2D canvases (labels, CanvasTexture, charts).
    if (tag === "canvas") return new g.HTMLCanvasElement();
    // integration: assets.js provides an <img> that loads from the project assets folder.
    if (tag === "img") return new g.HTMLImageElement();
    if (tag === "video") return new g.HTMLVideoElement();
    // DOM labels lane: other elements are a small DOM (js/dom.js); CSS2D/CSS3D renderers draw them.
    return element(tag);
  };
  let onLoad = [];
  const addEventListener = (type, fn) => {
    if (type === "DOMContentLoaded" || type === "load") onLoad.push(fn);
  };
  // HTML the script puts on the page (a title, an info box, a second canvas) is not drawn here (only CSS2D/CSS3D
  // labels are): `htmlShown` names the first such element that shows something, so the engine's native page route
  // can hand the page to the browser.
  const added = [];
  const media = (n) => [g.HTMLCanvasElement, g.HTMLImageElement, g.HTMLVideoElement].some((T) => T && n instanceof T);
  const add = (n) => {
    if ((n?.nodeType === 1 || media(n)) && n !== canvas && !n.__appaLabels && !added.includes(n)) added.push(n);
    return n;
  };
  const shows = (n) =>
    n !== canvas &&
    (media(n) ||
      (n.nodeType === 1 && ["CANVAS", "IMG", "VIDEO", "SVG"].includes(n.tagName)) ||
      (n.nodeType === 1 && /\S/.test(n.textContent ?? "")) ||
      ["background", "backgroundColor", "backgroundImage", "border", "boxShadow"].some((k) => n.style?.[k]) ||
      (n.childNodes ?? []).some(shows));
  const htmlShown = () => {
    const n = added.find((e) => e.tagName !== "STYLE" && shows(e));
    return n ? `<${String(n.tagName ?? "element").toLowerCase()}${n.id ? "#" + n.id : ""}>` : null;
  };
  const body = { ...events, style: {}, appendChild: add, removeChild: (n) => n, prepend: (...ns) => void ns.forEach((n) => body.appendChild(n)), append: (...ns) => void ns.forEach((n) => body.appendChild(n)) };
  // Pasted code looks its <canvas id="c"> (or its container <div>) up in the page's HTML, which
  // is not here: every lookup gets the output canvas, which also takes children and text.
  // ponytail: a script that reads a second element's state (an <input>'s value) gets undefined.
  const lookup = () => canvas;
  const document = {
    ...events,
    addEventListener,
    readyState: "loading",
    body,
    documentElement: body,
    createElement,
    createElementNS: (_ns, tag) => createElement(tag),
    fonts,
    getElementById: lookup,
    querySelector: lookup,
  };
  // A renderer built on the looked-up output canvas owns it: the next createElement('canvas') is a
  // 2D canvas, not the output (b06 makes texture canvases before the renderer's async init).
  document.__appaClaimCanvas = (c) => {
    if (c === canvas) canvasClaimed = true;
  };
  const element = installDom(g, document);
  // installDom gave the body real children: keep recording what the script adds there
  const bodyAppend = body.appendChild;
  body.appendChild = function (n) {
    add(n);
    return bodyAppend.call(this, n);
  };
  Object.assign(canvas, {
    ...events,
    appendChild: add,
    removeChild: (n) => n,
    prepend: (...ns) => void ns.forEach(add),
    append: (...ns) => void ns.forEach(add),
    ownerDocument: document,
    getRootNode: () => document,
    setPointerCapture: noop,
    releasePointerCapture: noop,
    hasPointerCapture: () => false,
    focus: noop,
    getBoundingClientRect: () => {
      const { width, height } = canvas;
      return { x: 0, y: 0, left: 0, top: 0, right: width, bottom: height, width, height };
    },
  });
  Object.defineProperties(canvas, {
    clientWidth: { get: () => canvas.width, configurable: true },
    clientHeight: { get: () => canvas.height, configurable: true },
  });
  Object.assign(g, {
    window: g,
    document,
    innerWidth: canvas.width,
    innerHeight: canvas.height,
    devicePixelRatio: 1,
    addEventListener,
    removeEventListener: noop,
  });
  // Pages read `?render` style switches from the URL; a clip has none (b01, b03-b05).
  Object.defineProperty(g, "location", {
    value: { href: "about:blank", protocol: "about:", host: "", hostname: "", port: "", pathname: "blank", search: "", hash: "", origin: "null", reload: noop, assign: noop, replace: noop },
    configurable: true,
    writable: true,
  });
  const fireLoad = () => {
    document.readyState = "complete";
    const fns = onLoad;
    onLoad = [];
    for (const fn of fns) fn.call(g, { type: "load", target: document });
    if (typeof g.onload === "function") g.onload({ type: "load", target: document });
  };
  const unclaim = () => {
    canvasClaimed = false;
    document.readyState = "loading";
  };
  return { unclaim, fireLoad, htmlShown };
}

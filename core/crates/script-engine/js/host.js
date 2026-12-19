// SPIKE host: builds the sandboxed global scope, makes time/randomness frame-driven, provides a
// fake <canvas> (getContext 'webgpu' | '2d'), and reads back each frame.
import { core } from "ext:core/mod.js";
import {
  op_appa_asset,
  op_appa_decode_image,
  op_appa_glsl_to_wgsl,
  op_appa_print,
  op_appa_scene_overrides,
  op_appa_scene_put,
  op_appa_submit_depth,
  op_appa_submit_gpu_frame,
  op_appa_svg_at,
  op_appa_svg_frame,
  op_appa_video_frame,
  op_appa_video_size,
  op_c2d_submit,
} from "ext:core/ops";
import {
  applyValues,
  beginFrame,
  checkShot,
  clock,
  defaults,
  flushInits,
  installClock,
  markSequential,
  normalizeControls,
  patchThree,
  rejected,
  renderers,
  resetClock,
  settleTimers,
} from "ext:appa_script/contract.js";
import { installAssets } from "ext:appa_script/assets.js";
import { installBrowserShims } from "ext:appa_script/compat.js";
import { HTMLCanvasElement, installCanvas2D, setGpuContext } from "ext:appa_script/canvas2d.js";
import { beginOverlays, drawOverlays } from "ext:appa_script/dom.js";
import { DOMParser } from "ext:appa_script/svg.js";

const g = globalThis;

// ---- web platform pieces from deno_web / deno_webgpu (no fetch, no fs, no net) ----
const { DOMException } = core.loadExtScript("ext:deno_web/01_dom_exception.js");
const ev = core.loadExtScript("ext:deno_web/02_event.js");
const enc = core.loadExtScript("ext:deno_web/08_text_encoding.js");
const url = core.loadExtScript("ext:deno_web/00_url.js");
const file = core.loadExtScript("ext:deno_web/09_file.js");
const timers = core.loadExtScript("ext:deno_web/02_timers.js");
const abort = core.loadExtScript("ext:deno_web/03_abort_signal.js");
const base64 = core.loadExtScript("ext:deno_web/05_base64.js");
const { loadWebGPU } = core.loadExtScript("ext:deno_webgpu/00_init.js");
const webgpu = loadWebGPU();
webgpu.initGPU();

Object.assign(g, {
  DOMException,
  Event: ev.Event,
  EventTarget: ev.EventTarget,
  TextEncoder: enc.TextEncoder,
  TextDecoder: enc.TextDecoder,
  URL: url.URL,
  URLSearchParams: url.URLSearchParams,
  Blob: file.Blob,
  AbortController: abort.AbortController,
  AbortSignal: abort.AbortSignal,
  atob: base64.atob,
  btoa: base64.btoa,
  DOMParser,
  self: g,
});
for (const k of Object.keys(webgpu)) if (k.startsWith("GPU")) g[k] = webgpu[k];
// Canvases draw at 16-bit float; the readback dithers to 8 bits in Rust, so smooth shading does
// not band (scripts that pick their own 8-bit format still work).
webgpu.gpu.getPreferredCanvasFormat = () => "rgba16float";
g.navigator = {
  gpu: webgpu.gpu,
  userAgent: "AssemblyPro-ScriptEngine/0 (spike)",
  language: "en-US",
  hardwareConcurrency: 1,
};

const fmt = (args) =>
  args.map((a) => (typeof a === "string" ? a : a instanceof Error ? a.stack : safeJson(a))).join(" ");
function safeJson(v) {
  try {
    return JSON.stringify(v) ?? String(v);
  } catch {
    return String(v);
  }
}
g.console = {
  log: (...a) => op_appa_print(fmt(a), false),
  info: (...a) => op_appa_print(fmt(a), false),
  debug: () => {},
  warn: (...a) => op_appa_print("warn: " + fmt(a), true),
  error: (...a) => op_appa_print("error: " + fmt(a), true),
};

installAssets(g, openVideo);
installCanvas2D(g);

// ---- determinism: clock (Date, performance, rAF, timers) runs on frame time; see contract.js ----
installClock(g, timers.setTimeout);

let rngState = 0;
function seedRandom(a, b) {
  // splitmix-style hash of (seed, frame) so frame N's sequence is independent of render order
  let h = (a ^ Math.imul(b + 0x9e3779b9, 0x85ebca6b)) >>> 0;
  h = Math.imul(h ^ (h >>> 16), 0x7feb352d);
  h = Math.imul(h ^ (h >>> 15), 0x846ca68b);
  rngState = (h ^ (h >>> 16)) >>> 0;
}
Math.random = function () {
  // mulberry32
  let t = (rngState = (rngState + 0x6d2b79f5) >>> 0);
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
};
// crypto.getRandomValues is simply not provided (no entropy source inside the sandbox).

// ---- fake canvas ----
class GpuContext {
  constructor(canvas) {
    this.canvas = canvas;
    this.cfg = null;
    this.tex = null;
  }
  configure(cfg) {
    this.cfg = cfg;
    this.tex?.destroy();
    this.tex = null;
  }
  unconfigure() {
    this.cfg = null;
  }
  getConfiguration() {
    return this.cfg;
  }
  getCurrentTexture() {
    const { width, height } = this.canvas;
    if (!this.tex || this.tex.width !== width || this.tex.height !== height) {
      this.tex?.destroy();
      this.tex = this.cfg.device.createTexture({
        size: [width, height],
        format: this.cfg.format,
        usage: this.cfg.usage | GPUTextureUsage.COPY_SRC,
      });
    }
    return this.tex;
  }
}

// The clip's output canvas and every extra canvas share one class (js/canvas2d.js).
setGpuContext((canvas) => new GpuContext(canvas));
const makeCanvas = (width, height) => new HTMLCanvasElement(width, height);

// ---- readback ----
let readBuf = null;
// macOS aborts a GPU command buffer that runs too long (a heavy shader loop) without wgpu
// reporting it; the frame would silently come back stale or blank. A token copied into the tail
// of the readback in the same submission proves the GPU really ran it.
let token = null;
let tokenValue = 0;
// The script's GPU device (three asks for it at init): every frame runs in its validation scope.
let gpuDevice = null;
// The device whose scope this frame opened: a pasted page's first rAF render creates its device
// mid-frame, and that device's draws are scoped from its creation on.
let scoped = null;
let inFrame = false;
const requestDevice = g.GPUAdapter.prototype.requestDevice;
g.GPUAdapter.prototype.requestDevice = async function (...args) {
  gpuDevice = await requestDevice.apply(this, args);
  if (inFrame && !scoped) (scoped = gpuDevice).pushErrorScope("validation");
  return gpuDevice;
};
async function readGpu(ctx) {
  if (!ctx.tex) throw new Error("script did not draw anything to the canvas this frame");
  const dev = ctx.cfg.device;
  const { width: w, height: h } = ctx.tex;
  if (w !== size[0] || h !== size[1]) {
    throw new Error(
      `the renderer draws ${w}x${h} but the clip is ${size[0]}x${size[1]}; ` +
        "leave the size alone or call renderer.setSize(ctx.width, ctx.height, false) with setPixelRatio(1)",
    );
  }
  const half = ctx.cfg.format === "rgba16float";
  const bpr = Math.ceil((w * (half ? 8 : 4)) / 256) * 256;
  if (!readBuf || readBuf.size !== bpr * h + 4) {
    readBuf?.destroy();
    readBuf = dev.createBuffer({ size: bpr * h + 4, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ });
  }
  if (token?.device !== dev) token = { device: dev, buf: dev.createBuffer({ size: 4, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.COPY_SRC }) };
  tokenValue = (tokenValue + 1) >>> 0;
  dev.queue.writeBuffer(token.buf, 0, new Uint32Array([tokenValue]));
  const e = dev.createCommandEncoder();
  e.copyTextureToBuffer({ texture: ctx.tex }, { buffer: readBuf, bytesPerRow: bpr }, [w, h]);
  e.copyBufferToBuffer(token.buf, 0, readBuf, bpr * h, 4);
  dev.queue.submit([e.finish()]);
  await readBuf.mapAsync(GPUMapMode.READ);
  if (new Uint32Array(readBuf.getMappedRange(bpr * h, 4))[0] !== tokenValue) {
    readBuf.unmap();
    throw new Error("the GPU stopped this frame before it finished (macOS ends GPU work that runs too long: a shader loop that is too heavy?)");
  }
  op_appa_submit_gpu_frame(new Uint8Array(readBuf.getMappedRange(0, bpr * h)), w, h, bpr, ctx.cfg.format.startsWith("bgra"), half);
  readBuf.unmap();
}

// ---- host entry points (called from Rust) ----
let mod = null;
let specifier = "";
let runs = 0; // sequential replays so far: each re-imports the script as a fresh module
// Pasted browser code (no setup/render exports): it builds the scene at top level and draws from
// requestAnimationFrame / setAnimationLoop / timers, which the host runs once per frame.
let browserLoop = false;
let shims = null; // installBrowserShims' { unclaim, fireLoad, htmlShown }
let htmlTold = false; // the page HTML the script added was reported (once per script)
let globals = {}; // globalThis as the script found it (a replay drops what the script added)
let api = null;
// The frame size the host draws at (the clip's, or a draft size for one draw): the script's
// ctx.width/height read it but cannot change it (every rasterizer is sized from it).
let size = [0, 0];
let seed = 0;
let schema = {};
let sceneHook = null; // vendor/appa/scene.js, for Three.js (webgpu) scripts
let glsl = null; // vendor/appa/glsl.js (ShaderMaterial); holds shader errors three.js only logs
// Videos opened with api.video(name); each is refilled with frame n before render(n).
let videos = [];

function openVideo(name) {
  name = String(name);
  const [width, height] = op_appa_video_size(name);
  const v = { name, width, height, data: new Uint8Array(width * height * 4), onFrame: null };
  v.close = () => void (videos = videos.filter((x) => x !== v));
  videos.push(v);
  // Opened mid-render (e.g. <video>.src changed in render): fill frame n now, not next frame.
  if (api?.frame >= 0) op_appa_video_frame(name, Math.floor(api.frame), v.data);
  return v;
}

// `sub` (0..1): a motion-blur sub-sample between frame n and n + 1. Random numbers stay frame n's.
function setFrame(n, fps, sub = 0) {
  clock.fps = fps;
  clock.nowMs = n < 0 ? 0 : ((n + sub) * 1000) / fps;
  seedRandom(seed, n < 0 ? 0xffffffff : n);
}

// Undo what the script did to globalThis (window.* state): drop added names, restore changed ones.
function restoreGlobals() {
  for (const k of Reflect.ownKeys(g)) {
    if (!Object.hasOwn(globals, k) && Object.getOwnPropertyDescriptor(g, k).configurable) delete g[k];
  }
  for (const k of Reflect.ownKeys(globals)) {
    const was = globals[k];
    const now = Object.getOwnPropertyDescriptor(g, k);
    if (now?.value !== was.value && was.configurable) Object.defineProperty(g, k, was);
  }
}

const host = {
  // Import the script and check the contract; with runSetup, also run setup(ctx).
  async load(spec, width, height, fps, s, controlsJson, durationFrames, runSetup, page = null) {
    specifier = spec;
    seed = s >>> 0;
    htmlTold = false;
    setFrame(-1, fps);
    await patchThree();
    glsl = await import("appa/glsl");
    glsl.install(op_appa_glsl_to_wgsl);
    const canvas = makeCanvas(width, height);
    videos = [];
    size = [width, height];
    api = {
      canvas,
      get width() {
        return size[0];
      },
      get height() {
        return size[1];
      },
      aspect: width / height,
      fps,
      durationFrames,
      duration: durationFrames / fps,
      frame: -1,
      time: 0,
      controls: {},
      assets: { read: (name) => op_appa_asset(String(name)) },
      video: openVideo,
      // SVG output (CLIP-CONTRACT.md): the static SVG of an animated SVG file at `time` seconds.
      svgAt: (svg, time = api.time) => op_appa_svg_at(typeof svg === "string" ? svg : new TextDecoder().decode(svg), +time),
      svg: undefined,
      decodeImage: (bytes) => {
        const out = op_appa_decode_image(bytes);
        const dv = new DataView(out.buffer, out.byteOffset, 8);
        return { width: dv.getUint32(0, true), height: dv.getUint32(4, true), data: out.subarray(8) };
      },
    };
    shims = installBrowserShims(g, api);
    // A web page drawn natively: three.js announces each renderer it makes to its devtools hook, which makes it
    // clear to transparent (as `alpha: true` would; tools/capture/capture-page.js does the same in the browser).
    // The page's own setClearColor / scene.background, set after the constructor, still win.
    if (page != null) {
      // the page's style sheets style the elements its script makes (CSS2D / CSS3D labels)
      const sheet = g.document.createElement("style");
      sheet.textContent = page;
      g.document.head.appendChild(sheet);
      g.CustomEvent ??= ev.CustomEvent; // three dispatches `new CustomEvent("observe", { detail: renderer })`
      g.__THREE_DEVTOOLS__ = {
        dispatchEvent(e) {
          const r = e?.detail;
          if (e?.type === "observe" && r && (r.isWebGLRenderer || r.isWebGPURenderer) && typeof r.setClearAlpha === "function") r.setClearAlpha(0);
          return true;
        },
        addEventListener() {},
        removeEventListener() {},
      };
    }
    // Classic (non-module) pasted code uses a global THREE, as with <script src="three.min.js">.
    g.THREE = await import("three");
    setFrame(-1, fps); // reseed: importing three above drew random numbers (uuids); a replay does not
    globals = Object.getOwnPropertyDescriptors(g);
    mod = await import(specifier);
    const file = specifier.slice(specifier.lastIndexOf("/") + 1);
    browserLoop = mod.render === undefined && mod.setup === undefined;
    if (browserLoop) markSequential();
    else if (typeof mod.render !== "function") {
      throw rejected(`${file}: missing entry point: export function render(frame, ctx)`);
    }
    if (mod.setup !== undefined && typeof mod.setup !== "function") {
      throw rejected(`${file}: setup must be a function: export async function setup(ctx)`);
    }
    schema = normalizeControls(mod.controls, file);
    api.controls = applyValues(schema, defaults(schema), controlsJson, true);
    if (runSetup) await this.start();
    // WebGPURenderer only calls getContext("webgpu") at its first draw, so anything not 2D gets the hook.
    // ponytail: a 2D script that calls getContext lazily pays a one-off three.js import here.
    if (api.canvas.kind !== "2d") {
      const scene = await import("appa/scene");
      sceneHook = scene.install(() => Math.floor(api.frame), (f) => JSON.parse(op_appa_scene_overrides(f)));
    }
  },
  // Run what the script does at load: setup, or a browser loop's top-level code (already run by
  // the import) and the renderer inits and timers it started.
  async start() {
    if (browserLoop) shims.fireLoad();
    if (mod.setup) await mod.setup(api);
    await flushInits();
    await settleTimers();
    // WebGLRenderer starts its own init() (WebGL code never awaits one); finish it before frame 0.
    await (await import("appa/webgl")).settle();
  },
  // Sequential replay: drop the script's state and run it again from the top (frame 0 is next).
  async reset() {
    for (const r of renderers) await r.dispose();
    renderers.clear();
    resetClock();
    const c = api.canvas;
    c.ctx?.tex?.destroy();
    c.ctx = c.kind = null;
    readBuf?.destroy(); // belongs to the old renderer's device
    readBuf = null;
    shims.unclaim();
    restoreGlobals();
    videos = [];
    setFrame(-1, api.fps);
    api.frame = -1;
    api.time = 0;
    // The loader gives the script's own relative imports the same ?run=k: fresh sibling modules.
    mod = await import(`${specifier}?run=${++runs}`);
    await this.start();
  },
  // New control values (e.g. this frame's keyframed values); used from the next frame on.
  async setControls(json) {
    api.controls = applyValues(schema, api.controls, json, false);
  },
  async frame(n, draw = true, overlayJson = "null", sub = 0) {
    // The editor overlay is per frame: set for this draw only, never left behind.
    if (sceneHook) sceneHook.overlay = JSON.parse(overlayJson);
    try {
      await this.drawFrame(n, draw, sub);
    } finally {
      if (sceneHook) sceneHook.overlay = null;
    }
  },
  // sub > 0 (motion-blur sub-samples, Rust passes 0 for sequential scripts): render(n + sub).
  async drawFrame(n, draw, sub = 0) {
    setFrame(n, api.fps, sub);
    api.frame = n + sub;
    api.time = clock.nowMs / 1000;
    for (const v of videos) {
      op_appa_video_frame(v.name, n, v.data);
      v.onFrame?.(n);
    }
    // A GPU validation error (say a 60000 px render target) fails the frame instead of drawing black.
    // The scope and the overlay list open before beginFrame: a pasted browser loop draws (three.js
    // and its CSS2D/CSS3D labelRenderer.render) from the rAF callbacks beginFrame runs.
    inFrame = true;
    scoped = gpuDevice;
    scoped?.pushErrorScope("validation");
    let gpuError = null;
    try {
      beginOverlays();
      // A page's own seek function (`window.renderAt(t)`, what the browser capture calls instead of running the
      // page's requestAnimationFrame loop) draws the frame.
      const seek = browserLoop && typeof g.renderAt === "function" ? g.renderAt : null;
      beginFrame(!seek);
      if (seek) await seek.call(g, api.time);
      // Each frame starts from a clean canvas so frame N never depends on frame N-1 (also when
      // frame N-1 threw or was stopped). Pasted browser loops keep their canvas, like a browser.
      if (api.canvas.kind === "2d" && !browserLoop) api.canvas.ctx.reset();
      api.svg = undefined;
      const out = browserLoop ? undefined : await mod.render(n + sub, api);
      await settleTimers();
      await flushInits();
      const shaderError = glsl.takeError();
      if (shaderError) throw shaderError;
      if (!draw) return;
      const c = api.canvas;
      // SVG output: render returned SVG markup (or set ctx.svg); it wins over the canvas.
      const svg = typeof out === "string" ? out : api.svg;
      if (svg != null) op_appa_svg_frame(String(svg), size[0], size[1]);
      else if (c.kind === "2d") {
        if (c.width !== size[0] || c.height !== size[1]) {
          throw new Error(`the canvas is ${c.width}x${c.height} but the clip is ${size[0]}x${size[1]}; leave canvas.width/height alone`);
        }
        op_c2d_submit(c.ctx._raw);
      }
      else if (c.kind === "webgpu") {
        checkShot(api, browserLoop);
        await readGpu(c.ctx);
      }
      // CSS2D/CSS3D labels go over the picture; a page with only CSS3DRenderer draws on transparent.
      if (!drawOverlays(size[0], size[1]) && !c.kind && svg == null) {
        throw new Error("script never called canvas.getContext() (or return SVG markup from render)");
      }
      // The engine's native page route reads this line from the log (src/bin/appa-scene-helper.rs stderr).
      const html = htmlTold ? null : shims.htmlShown();
      if (html) {
        htmlTold = true;
        op_appa_print(`page html: the script adds ${html} to the page, which is not drawn here`, true);
      }
    } finally {
      inFrame = false;
      gpuError = await scoped?.popErrorScope();
      scoped = null;
    }
    if (gpuError) throw new Error(`the GPU rejected a draw: ${gpuError.message}`);
  },
  // With `run`, run render(n) with drawing skipped (capture mode); without, frame n already ran
  // (a sequential script). Then the scene it rendered can be described.
  async capture(n, run, what, sub = 0) {
    if (!sceneHook) throw new Error(`${what} needs a Three.js script (this one draws with the 2D canvas)`);
    if (!run) return;
    sceneHook.capture = true;
    try {
      await this.frame(n, false, "null", sub);
    } finally {
      sceneHook.capture = false;
    }
  },
  // Camera depth of frame n + sub (the composition camera's depth of field): one float per pixel.
  async depth(n, sub, run = true) {
    await this.capture(n, run, "depth of field", sub);
    const d = await sceneHook.depth(size[0], size[1]);
    op_appa_submit_depth(new Uint8Array(d.buffer, d.byteOffset, d.byteLength), size[0], size[1]);
  },
  // Describe the scene of frame n.
  async outline(n, run = true) {
    await this.capture(n, run, "scene outline");
    op_appa_scene_put(JSON.stringify(sceneHook.outline()));
  },
  // Describe frame n as data (code scene -> structured scene).
  async snapshot(n, full, run = true) {
    await this.capture(n, run, "converting");
    op_appa_scene_put(JSON.stringify(sceneHook.snapshot(full)));
  },
  // Editor free camera ({position, target, fov} or null = the shot camera).
  async setView(json) {
    if (!sceneHook) throw new Error("the view camera needs a Three.js script (this one draws with the 2D canvas)");
    sceneHook.view = JSON.parse(json);
  },
  // Ray-pick frame n at (x, y) (fractions from the top-left).
  async pick(n, x, y, run = true) {
    await this.capture(n, run, "picking");
    op_appa_scene_put(JSON.stringify(sceneHook.pick(x, y)));
  },
};

// User code can see this global but not use it: `as(key)` hands out the host only for the key the
// engine sent with its first call (lib.rs Engine::run, before any script ran), so a script cannot
// re-enter the host or draw at a size it picked.
let hostKey = null;
Object.defineProperty(g, "__appaHost", {
  value: Object.freeze({
    as(key) {
      hostKey ??= key;
      if (key !== hostKey) throw new Error("__appaHost is the app's, not the script's");
      return host;
    },
  }),
});

// Sandbox: drop the privileged handles user code could otherwise reach.
delete g.Deno;
delete g.__bootstrap;

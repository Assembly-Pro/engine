// 3D clip contract, runtime side: controls schema + values, the frame clock (Date,
// performance, requestAnimationFrame, setTimeout/setInterval), three.js time patches and the
// shot-camera check. Spec: CLIP-CONTRACT.md. Static lint + error format: src/contract.rs.
import { op_appa_contract_schema, op_appa_sequential } from "ext:core/ops";

export function rejected(msg) {
  const e = new Error(msg);
  e.name = "ScriptRejected";
  return e;
}

// ---------------------------------------------------------------- frame clock

// The only clock: set by the host before setup (time 0) and before each frame.
export const clock = { nowMs: 0, fps: 30 };
const EPOCH = Date.UTC(2026, 0, 1);

export function installClock(g, realSetTimeout) {
  const RealDate = Date;
  g.Date = new Proxy(RealDate, {
    construct: (T, args, nt) => Reflect.construct(T, args.length ? args : [EPOCH + clock.nowMs], nt),
    apply: () => new RealDate(EPOCH + clock.nowMs).toString(),
    get: (T, k) => (k === "now" ? () => EPOCH + clock.nowMs : Reflect.get(T, k)),
  });
  g.performance = { now: () => clock.nowMs, timeOrigin: EPOCH };

  g.requestAnimationFrame = (cb) => {
    raf.set(++rafId, cb);
    return rafId;
  };
  g.cancelAnimationFrame = (id) => raf.delete(id);

  // Timers run on frame time: a timer is due when the frame clock reaches it. Due timers fire
  // in (due time, id) order inside the current setup/frame call, which waits for them.
  const add = (cb, ms, args, repeat) => {
    if (typeof cb !== "function") throw new TypeError("setTimeout/setInterval need a function");
    const t = { id: ++timerId, at: clock.nowMs + Math.max(0, +ms || 0), ms: Math.max(0, +ms || 0), cb, args, repeat };
    timers.set(t.id, t);
    if (t.at <= clock.nowMs) schedule(t);
    return t.id;
  };
  schedule = (t) => {
    if (t.queued) return;
    t.queued = true;
    inflight++;
    realSetTimeout(() => {
      inflight--;
      t.queued = false;
      if (!timers.has(t.id)) return;
      // Intervals fire at most once per frame; the next due time stays on the frame grid.
      if (t.repeat) t.at = Math.max(t.at + t.ms, clock.nowMs + 1e-6);
      else timers.delete(t.id);
      t.cb(...t.args);
    }, 0);
  };
  g.setTimeout = (cb, ms, ...args) => add(cb, ms, args, false);
  g.setInterval = (cb, ms, ...args) => add(cb, ms, args, true);
  g.clearTimeout = g.clearInterval = (id) => timers.delete(id);
  settleWith = () => new Promise((r) => realSetTimeout(r, 0));
}

let rafId = 0;
let raf = new Map();
let timerId = 0;
const timers = new Map();

/** Forget every pending timer and animation-frame callback (a sequential replay starts over). */
export function resetClock() {
  raf = new Map();
  timers.clear();
  rafId = timerId = 0;
}
let inflight = 0;
let schedule = () => {};
let settleWith = () => Promise.resolve();

/** Start of a frame: queue due timers, then run requestAnimationFrame callbacks (unless `runRaf` is false). */
export function beginFrame(runRaf = true) {
  shot.count = 0;
  shot.camera = null;
  [...timers.values()]
    .filter((t) => t.at <= clock.nowMs)
    .sort((a, b) => a.at - b.at || a.id - b.id)
    .forEach(schedule);
  if (!runRaf) return;
  const q = raf;
  raf = new Map();
  for (const cb of q.values()) cb(clock.nowMs);
}

/** Wait until every due timer (including ones they schedule for "now") has fired. */
export async function settleTimers() {
  while (inflight > 0) await settleWith();
}

// ---------------------------------------------------------------- three.js

const shot = { count: 0, camera: null };
// Every renderer the script initialized (disposed when a sequential replay starts over), and
// draws/inits still in flight that the host awaits before reading back.
export const renderers = new Set();
const pending = [];

/** Wait for renderer inits the script started without awaiting (and the draws made before them). */
export async function flushInits() {
  while (pending.length) await Promise.all(pending.splice(0));
}

/**
 * The script keeps state from frame to frame, so frames must be rendered in order (the engine
 * replays from frame 0 when asked for an earlier frame). Browser loops always are; setup/render
 * scripts become so when they call an accumulating three.js API.
 */
export function markSequential() {
  op_appa_sequential();
}

/**
 * Make three.js time a function of the frame:
 * - TSL `time` / `deltaTime` (NodeFrame) = clip time / one frame, not accumulated wall time;
 * - THREE.Clock measures clip time (starts at clip time 0), so getElapsedTime() == ctx.time;
 * - remember which camera drew to the clip canvas (the shot camera).
 */
let patched = false;
export async function patchThree() {
  if (patched) return;
  patched = true;
  const T = await import("three");
  T.NodeFrame.prototype.update = function () {
    this.frameId++;
    this.lastTime = clock.nowMs;
    this.deltaTime = 1 / clock.fps;
    this.time = clock.nowMs / 1000;
  };
  const C = T.Clock.prototype;
  C.start = function () {
    this.startTime = 0;
    this.oldTime = clock.nowMs;
    this.elapsedTime = clock.nowMs / 1000;
    this.running = true;
  };
  C.getElapsedTime = function () {
    if (this.autoStart && !this.running) this.start();
    if (this.running) this.elapsedTime = (clock.nowMs - this.startTime) / 1000;
    return this.elapsedTime;
  };
  C.getDelta = sequentialIf(C.getDelta);
  T.Timer.prototype.update = sequentialIf(T.Timer.prototype.update);
  const M = T.AnimationMixer.prototype;
  const update = M.update;
  const setTime = M.setTime;
  M.update = function (dt) {
    // setTime(t) is stateless: it rewinds the mixer and calls update(t) itself.
    if (dt && !this.appaSetTime) markSequential();
    return update.call(this, dt);
  };
  M.setTime = function (t) {
    this.appaSetTime = true;
    try {
      return setTime.call(this, t);
    } finally {
      this.appaSetTime = false;
    }
  };
  // Damping alone is stateless without input (no input ever arrives); autoRotate turns per call.
  const { OrbitControls } = await import("three/addons/controls/OrbitControls.js");
  const orbit = OrbitControls.prototype.update;
  OrbitControls.prototype.update = function (...a) {
    if (this.autoRotate) markSequential();
    return orbit.apply(this, a);
  };
  const init = T.Renderer.prototype.init;
  T.Renderer.prototype.init = function () {
    renderers.add(this);
    const p = init.call(this);
    pending.push(p);
    return p;
  };
  // The WebGPU renderer skips LineLoops; draw them as a Line through an index that returns to
  // the first point.
  const project = T.Renderer.prototype._projectObject;
  T.Renderer.prototype._projectObject = function (object, ...rest) {
    if (object.isLineLoop || object.appaLineLoop) closeLoop(object);
    return project.call(this, object, ...rest);
  };
  // Frame 1 must match a re-render: size a pipeline's pass()/RTT targets before its first draw. Nodes
  // that read that size in updateBefore (DepthOfFieldNode) run before the pass resizes itself, and
  // resizing mid-frame is too late, so they would blur the first frame with the 1x1 start size.
  const pipeline = T.RenderPipeline.prototype.render;
  const size = new T.Vector2();
  T.RenderPipeline.prototype.render = function () {
    if (this._sizedFor !== this.outputNode) {
      this._sizedFor = this.outputNode;
      this.renderer.getDrawingBufferSize(size);
      const auto = (n) => n.isPassNode || (n.isRTTNode && n.autoResize); // convertToTexture() makes RTTs
      this.outputNode?.traverse((n) => auto(n) && n.setSize(size.width, size.height));
    }
    return pipeline.call(this);
  };
  const render = T.Renderer.prototype.render;
  T.Renderer.prototype.render = function (scene, camera) {
    // Pasted browser code draws before the (WebGPU-only) async init finished: start it, draw after.
    if (!this._initialized) {
      pending.push(this.init().then(() => this.render(scene, camera)));
      return;
    }
    if (this.getRenderTarget() === null) {
      shot.count++;
      shot.camera = camera;
    }
    return render.call(this, scene, camera);
  };
}

function sequentialIf(f) {
  return function (...a) {
    markSequential();
    return f.apply(this, a);
  };
}

// ponytail: a non-indexed geometry, or an indexed one closed once; a LineLoop whose indexed
// geometry later changes its point count is re-indexed as 0..n.
function closeLoop(o) {
  o.isLineLoop = false;
  o.appaLineLoop = true;
  const g = o.geometry;
  const n = g.attributes.position?.count ?? 0;
  if (g.appaLoop === n) return;
  const idx = g.index && g.appaLoop === undefined ? Array.from(g.index.array) : Array.from({ length: n }, (_, i) => i);
  g.setIndex(idx.length ? [...idx, idx[0]] : idx);
  g.appaLoop = n;
}

/**
 * After render(): the frame must have drawn the shot, through a camera matching the clip.
 * `keepLast`: pasted browser code may skip drawing a frame; the canvas keeps its last picture.
 */
export function checkShot(ctx, keepLast = false) {
  if (shot.count === 0 && keepLast) return;
  if (shot.count === 0) {
    throw new Error("render() did not draw the shot: call renderer.render(scene, camera) every frame");
  }
  const cam = shot.camera;
  if (cam?.isPerspectiveCamera && Math.abs(cam.aspect - ctx.aspect) > 1e-3 * ctx.aspect) {
    throw new Error(
      `the shot camera's aspect is ${cam.aspect.toFixed(3)} but the clip is ${ctx.width}x${ctx.height} ` +
        `(${ctx.aspect.toFixed(3)}); set camera.aspect = ctx.aspect and call camera.updateProjectionMatrix()`,
    );
  }
}

// ---------------------------------------------------------------- controls

const NAME = /^[A-Za-z_][A-Za-z0-9_]*$/;
const HEX = /^#[0-9a-fA-F]{6}$/;
// Extra fields each type accepts besides type/default/label.
const FIELDS = {
  number: ["min", "max", "step", "animatable"],
  color: ["animatable"],
  point: ["animatable"],
  toggle: [],
  choice: ["options"],
  text: [],
  file: ["accept"],
};
const ANIMATABLE = new Set(["number", "color", "point"]);
const isNum = Number.isFinite;

// `speed: 1` -> number, `on: true` -> toggle, `tint: "#ff8800"` -> color, `title: "Hi"` -> text,
// `at: [0, 1, 0]` -> point.
function expand(v) {
  if (typeof v === "number") return { type: "number", default: v };
  if (typeof v === "boolean") return { type: "toggle", default: v };
  if (typeof v === "string") return { type: HEX.test(v) ? "color" : "text", default: v };
  if (Array.isArray(v)) return { type: "point", default: v };
  return v;
}

// Returns a problem description, or null when `v` is a valid value for `spec`.
function badValue(spec, v) {
  switch (spec.type) {
    case "number":
      return isNum(v) ? null : "must be a finite number";
    case "color":
      return typeof v === "string" && HEX.test(v) ? null : 'must be a color like "#ff8800"';
    case "text":
      return typeof v === "string" ? null : "must be text";
    case "toggle":
      return typeof v === "boolean" ? null : "must be true or false";
    case "choice":
      return spec.options.includes(v) ? null : `must be one of ${JSON.stringify(spec.options)}`;
    case "point":
      return Array.isArray(v) && v.length === spec.size && v.every(isNum) ? null : `must be ${spec.size} numbers`;
    case "file": {
      if (typeof v !== "string") return "must be a project file name";
      const ext = v.slice(v.lastIndexOf(".") + 1).toLowerCase();
      return v === "" || !spec.accept || spec.accept.includes(ext) ? null : `must be a ${spec.accept.join("/")} file`;
    }
  }
}

/**
 * Validate the script's `controls` export; returns the normalized schema or throws ScriptRejected.
 */
export function normalizeControls(decl, file) {
  if (decl === undefined) return {};
  if (decl === null || typeof decl !== "object" || Array.isArray(decl)) {
    throw rejected(`${file}: controls must be an object like { speed: { type: "number", default: 1 } }`);
  }
  const errs = [];
  const schema = {};
  for (const [name, raw] of Object.entries(decl)) {
    const bad = (m) => errs.push(`${file}: controls.${name}: ${m}`);
    if (!NAME.test(name)) {
      bad("names may use letters, digits and _ and must not start with a digit");
      continue;
    }
    const s = expand(raw);
    if (s === null || typeof s !== "object") {
      bad('must be a value or a spec like { type: "number", default: 1 }');
      continue;
    }
    if (!Object.hasOwn(FIELDS, s.type)) {
      bad(`unknown type ${JSON.stringify(s.type)} (use ${Object.keys(FIELDS).join(", ")})`);
      continue;
    }
    const extra = Object.keys(s).filter((k) => !["type", "default", "label", ...FIELDS[s.type]].includes(k));
    if (extra.length) bad(`unknown field ${extra.join(", ")} for a ${s.type} control`);
    if (!("default" in s)) {
      bad("needs a default");
      continue;
    }
    if (s.label !== undefined && typeof s.label !== "string") bad("label must be text");
    if (s.animatable !== undefined && typeof s.animatable !== "boolean") bad("animatable must be true or false");
    const spec = {
      type: s.type,
      label: typeof s.label === "string" ? s.label : name,
      default: s.default,
      animatable: ANIMATABLE.has(s.type) && s.animatable !== false,
    };
    if (s.type === "number") {
      for (const k of ["min", "max", "step"]) {
        if (s[k] === undefined) continue;
        if (!isNum(s[k])) bad(`${k} must be a finite number`);
        else spec[k] = s[k];
      }
      if (spec.min > spec.max) bad(`min ${spec.min} is above max ${spec.max}`);
      if (spec.step <= 0) bad("step must be above 0");
    }
    if (s.type === "choice") {
      const o = s.options;
      if (!Array.isArray(o) || o.length === 0 || !o.every((x) => typeof x === "string") || new Set(o).size !== o.length) {
        bad("options must be a non-empty list of distinct strings");
        continue;
      }
      spec.options = [...o];
    }
    if (s.type === "point") {
      if (!Array.isArray(s.default) || (s.default.length !== 2 && s.default.length !== 3)) {
        bad("default must be 2 or 3 numbers, like [0, 1, 0]");
        continue;
      }
      spec.size = s.default.length;
    }
    if (s.type === "file" && s.accept !== undefined) {
      if (!Array.isArray(s.accept) || !s.accept.every((x) => typeof x === "string" && /^[a-z0-9]+$/.test(x))) {
        bad('accept must be a list of lowercase extensions like ["glb", "gltf"]');
        continue;
      }
      spec.accept = [...s.accept];
    }
    const why = badValue(spec, spec.default);
    if (why) bad(`default ${why}`);
    else if (spec.default < spec.min) bad(`default ${spec.default} is below min ${spec.min}`);
    else if (spec.default > spec.max) bad(`default ${spec.default} is above max ${spec.max}`);
    schema[name] = spec;
  }
  if (errs.length) throw rejected(errs.join("\n  "));
  op_appa_contract_schema(JSON.stringify(schema));
  return schema;
}

export function defaults(schema) {
  return Object.freeze(Object.fromEntries(Object.entries(schema).map(([k, s]) => [k, s.default])));
}

/**
 * Merge host-provided values (JSON object, e.g. evaluated keyframes for this frame) into the
 * current values. Numbers are clamped to their range (keyframe curves may overshoot). File
 * controls can only change at load, because setup reads them.
 */
export function applyValues(schema, current, json, atLoad) {
  let vals;
  try {
    vals = JSON.parse(json);
  } catch (e) {
    throw new Error(`control values are not valid JSON: ${e.message}`);
  }
  if (vals === null || typeof vals !== "object" || Array.isArray(vals)) {
    throw new Error('control values must be a JSON object like {"speed": 2}');
  }
  const next = { ...current };
  const errs = [];
  for (const [k, v] of Object.entries(vals)) {
    const spec = Object.hasOwn(schema, k) ? schema[k] : null;
    if (!spec) {
      errs.push(`unknown control "${k}"`);
      continue;
    }
    const why = badValue(spec, v);
    if (why) errs.push(`control "${k}" ${why}`);
    else if (spec.type === "file" && !atLoad && v !== current[k]) errs.push(`control "${k}" is a file; it can only change when the clip loads`);
    else if (spec.type === "number") next[k] = Math.min(spec.max ?? Infinity, Math.max(spec.min ?? -Infinity, v));
    else next[k] = spec.type === "point" ? Object.freeze([...v]) : v;
  }
  if (errs.length) throw new Error(errs.join("; "));
  return Object.freeze(next);
}

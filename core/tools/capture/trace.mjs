// Live-code tracer (LARP-29, product decision, 2026-12-14: "I want to see the code be written and the graphics that are generated
// with that line of code … see the graphic be updated by each line of logic"). Runs a captured page's REAL code once
// in a headless browser, at one frame time, and records how one <canvas> gets painted: every drawing call into that
// canvas's 2D context, tagged with the source line that made it, and ~30–60 snapshots of the canvas spread over the
// call stream (each one: the picture so far, its call index, its line and file). LARP mode replays the snapshots in
// step with the code typing in (crates/engine/src/code_trace.rs), so the picture grows line by line.
//
// usage: node trace.mjs <page.html> <outDir> --canvas ID --t SECONDS [--size WxH] [--snap-size WxH] [--control C]
//          [--unit s|frame|ms] [--start S] [--fps 30] [--snapshots 48] [--focus FILE:FIRST:LAST] [--timeout MS]
// Writes only into <outDir> (trace.json + snap_NNN.png, and the browser's profile in .browser-profile, removed at the end). Prints one JSON
// line ({ok, snaps, calls} or {error}). Nothing is installed: the browser is the capture tools' (Playwright's
// Chromium, its headless shell) or one on the machine ($APPA_CHROME first), driven over its DevTools pipe (no
// packages needed). The page is served from its own folder (http://page.local/, like capture.mjs); everything else is
// blocked (offline). Determinism: the capture's own init script (capture-page.js: virtual clock, seeded Math.random),
// a fixed time, and the same run twice (the first counts and tags calls, the second takes the snapshots).
//
// Line tags: `new Error().stack` (V8's format, "    at fn (http://page.local/lib.js:248:61)"), the first frame inside
// the --focus range (the paint function LARP mode types) and the first frame in a page file (the HUD's "lib.js
// line 248"). Drawing calls: fill / stroke / fillRect / strokeRect / clearRect / fillText / strokeText / drawImage /
// putImageData (they change pixels) and the path calls (beginPath / moveTo / lineTo / arc / rect / …; a snapshot in a
// long path shows it filled so far). save / restore / transforms and style setters are counted as state.
import fs from 'fs';
import os from 'os';
import path from 'path';
import { spawn } from 'child_process';

export const FORMAT = 'appa-code-trace-1';
export const PAINT_OPS = ['fill', 'stroke', 'fillRect', 'strokeRect', 'clearRect', 'fillText', 'strokeText', 'drawImage', 'putImageData'];
export const PATH_OPS = ['beginPath', 'closePath', 'moveTo', 'lineTo', 'arc', 'arcTo', 'rect', 'roundRect', 'ellipse', 'bezierCurveTo', 'quadraticCurveTo'];
export const STATE_OPS = ['save', 'restore', 'setTransform', 'resetTransform', 'transform', 'translate', 'rotate', 'scale', 'setLineDash', 'clip', 'reset'];
export const STATE_PROPS = ['fillStyle', 'strokeStyle', 'globalAlpha', 'lineWidth', 'font', 'globalCompositeOperation', 'lineCap', 'lineJoin', 'filter', 'shadowBlur', 'shadowColor'];
/** Most calls tagged (the rest are counted only), snapshots taken, and bytes one snapshot / all of them may take. */
export const MAX_TAGGED = 1_000_000;
export const MAX_SNAPS = 64;
const MAX_SNAP_BYTES = 32 << 20;
const MAX_OUT_BYTES = 400 << 20;
const MAX_SIDE = 8192;

/**
 * One stack frame of V8's `Error().stack`: { file (its name, no folders), line } for a frame in a page file, else null.
 * "    at drawFrame (http://page.local/lib.js:248:61)", "    at http://page.local/lib.js:248:61",
 * "    at async run (file:///x/y.js:3:4)"; frames without a page URL (native, eval, the tracer's own) are null.
 */
export function frameOf(line) {
  const m = /((?:https?|file):\/\/[^\s()]+):(\d+):(\d+)\)?\s*$/.exec(String(line));
  if (!m) return null;
  let p = m[1];
  const q = p.search(/[?#]/);
  if (q >= 0) p = p.slice(0, q);
  let file = p.slice(p.lastIndexOf('/') + 1);
  try { file = decodeURIComponent(file); } catch (e) { /* keep it raw */ }
  const n = Number(m[2]);
  return file && Number.isFinite(n) && n > 0 ? { file, line: n } : null;
}

/**
 * A call's tags from its stack text: `focus` = the line of the first frame inside the focus range (file + first..last,
 * 0 = none), `top` = the first frame in a page file ({file, line} or null), `frames` = the page frames, innermost
 * first (at most 16). The first stack line ("Error") and frames that are not page files are skipped.
 */
export function tagStack(stack, focus) {
  const lines = String(stack || '').split('\n');
  let f = 0;
  const frames = [];
  for (let i = 1; i < lines.length && i < 64 && frames.length < 16; i++) {
    const fr = frameOf(lines[i]);
    if (!fr) continue;
    frames.push(fr);
    if (!f && focus && fr.file === focus.file && fr.line >= focus.first && fr.line <= focus.last) f = fr.line;
  }
  return { focus: f, top: frames[0] || null, frames };
}

/**
 * Which calls get a snapshot (sorted call indices, at most `n`, the last call always), from the counting run:
 * `paint[i]` (1: the call changes pixels, 2: it adds to the path, 0: other path calls), `focus[i]` (its focus line, 0 =
 * none). Every point where the painting moves on
 * to another line gets one first (thinned evenly past half the budget), then the rest spread evenly over the stream,
 * each on the next pixel-changing call unless that is far off (then a path call: the snapshot shows the path filled
 * so far). Returns [{ i, preview }] (preview: the call is a path call shown filled).
 */
export function selectSnapshots(paint, focus, n) {
  const total = paint.length;
  n = Math.max(1, Math.min(MAX_SNAPS, Math.floor(n) || 1));
  if (total === 0) return [];
  const paints = [];
  for (let i = 0; i < total; i++) if (paint[i] === 1) paints.push(i);
  const chosen = new Map();
  const put = (i, preview) => { if (i >= 0 && i < total && !chosen.has(i)) chosen.set(i, preview); };
  const done = () => [...chosen.entries()].sort((a, b) => a[0] - b[0]).slice(-n).map(([i, preview]) => ({ i, preview }));
  put(total - 1, paint[total - 1] === 2);
  // few enough pixel changes: every one of them; else the points where the painting moves on to another line (a
  // pixel-changing call whose next one comes from another line), thinned evenly past half the budget
  if (paints.length < n) for (const i of paints) put(i, false);
  else {
    const bounds = [];
    for (let k = 0; k < paints.length; k++) {
      const i = paints[k], next = paints[k + 1];
      if (next === undefined || (focus[next] || 0) !== (focus[i] || 0)) bounds.push(i);
    }
    const half = Math.max(1, Math.floor(n / 2));
    const thin = (list, m) => list.length <= m ? list : Array.from({ length: m }, (_, j) => list[Math.round((j + 1) * (list.length - 1) / m)]);
    for (const i of thin(bounds, half)) put(i, false);
  }
  // the rest spread evenly over the stream where nothing is chosen nearby: on the next pixel-changing call when it
  // is close, else on a path call (shown filled so far)
  const left = n - chosen.size;
  const far = total / Math.max(1, 2 * n);
  const near = Math.max(4, far);
  const taken = () => [...chosen.keys()].sort((a, b) => a - b);
  let sorted = taken();
  const clear = (i) => {
    let lo = 0, hi = sorted.length;
    while (lo < hi) { const mid = (lo + hi) >> 1; if (sorted[mid] < i) lo = mid + 1; else hi = mid; }
    const d = Math.min(lo < sorted.length ? sorted[lo] - i : Infinity, lo > 0 ? i - sorted[lo - 1] : Infinity);
    return d >= near;
  };
  for (let j = 1; j <= left && chosen.size < n; j++) {
    const at = Math.min(total - 1, Math.floor(j * total / (left + 1)));
    if (!clear(at)) continue;
    let lo = 0, hi = paints.length;
    while (lo < hi) { const mid = (lo + hi) >> 1; if (paints[mid] < at) lo = mid + 1; else hi = mid; }
    const p = paints[lo];
    if (p !== undefined && (p - at <= far || paint[at] !== 2)) put(p, false);
    else put(at, true);
    sorted = taken();
  }
  return done();
}

// ---------------------------------------------------------------- in the page

/** The tracer's page side (added after capture-page.js, before any page script). `cfg`: { canvas, focus }. */
function pageShim(cfg, PAINT, PATH, STATE, PROPS, MAX_TAGGED, frameOfSrc, tagStackSrc) {
  // eslint-disable-next-line no-new-func
  const tagStack = new Function(`const frameOf = ${frameOfSrc}; return ${tagStackSrc};`)();
  const P = CanvasRenderingContext2D.prototype;
  const orig = {};
  const rec = { on: false, mode: 'count', i: 0, state: 0, paint: [], focus: [], topFile: [], topLine: [], op: [], files: [], stack: [], stackIds: new Map(), stackFrames: [], stackCalls: [], snapAt: [], next: 0, snaps: [], size: null, path: [], pathOverflow: false };
  const opIds = {};
  const GEOM = new Set(['lineTo', 'arc', 'arcTo', 'rect', 'roundRect', 'ellipse', 'bezierCurveTo', 'quadraticCurveTo']);
  const fileId = (f) => { let k = rec.files.indexOf(f); if (k < 0 && rec.files.length < 256) { rec.files.push(f); k = rec.files.length - 1; } return k; };
  const mine = (ctx) => { try { const c = ctx.canvas; return !!c && c.id === cfg.canvas; } catch (e) { return false; } };
  const grab = (ctx, preview, nextOp) => {
    const c = ctx.canvas, [w, h] = rec.size || [c.width, c.height];
    const out = document.createElement('canvas');
    out.width = w; out.height = h;
    const o = orig.drawImage ? out.getContext('2d') : null;
    if (!o) return;
    let src = c;
    if (preview && rec.path.length && !rec.pathOverflow) {
      // the path drawn so far, filled (or stroked) the way its paint call will, on a copy of the canvas
      const tmp = document.createElement('canvas');
      tmp.width = c.width; tmp.height = c.height;
      const t = tmp.getContext('2d');
      orig.drawImage.call(t, c, 0, 0);
      orig.beginPath.call(t);
      for (const [name, args, m] of rec.path) { t.setTransform(m); if (orig[name]) orig[name].apply(t, args); }
      t.setTransform(ctx.getTransform());
      t.globalAlpha = ctx.globalAlpha;
      t.globalCompositeOperation = ctx.globalCompositeOperation;
      if (nextOp === 'stroke') { t.strokeStyle = ctx.strokeStyle; t.lineWidth = ctx.lineWidth; orig.stroke.call(t); }
      else { t.fillStyle = ctx.fillStyle; orig.fill.call(t); }
      src = tmp;
    }
    orig.drawImage.call(o, src, 0, 0, w, h);
    rec.snaps.push(out.toDataURL('image/png'));
  };
  const after = (ctx, name, kind, args) => {
    if (kind === 'path') {
      if (name === 'beginPath') { rec.path = []; rec.pathOverflow = false; }
      else if (rec.path.length < 200000) rec.path.push([name, args, ctx.getTransform()]);
      else rec.pathOverflow = true;
    }
    const i = rec.i++;
    if (rec.mode === 'count') {
      if (i < MAX_TAGGED) {
        const tg = tagStack(new Error().stack, cfg.focus);
        rec.paint.push(kind === 'paint' ? 1 : GEOM.has(name) ? 2 : 0);
        rec.focus.push(tg.focus);
        rec.topFile.push(tg.top ? fileId(tg.top.file) : -1);
        rec.topLine.push(tg.top ? tg.top.line : 0);
        rec.op.push(opIds[name]);
        // the call's whole page stack (deduplicated): which function drew it, line by line
        const fr = tg.frames.map((x) => [fileId(x.file), x.line]);
        const sk = fr.map((x) => x[0] + ':' + x[1]).join(',');
        let sid = rec.stackIds.get(sk);
        if (sid === undefined && rec.stackFrames.length < 20000) { sid = rec.stackFrames.length; rec.stackIds.set(sk, sid); rec.stackFrames.push(fr); rec.stackCalls.push(0); }
        if (sid !== undefined) rec.stackCalls[sid]++;
        rec.stack.push(sid === undefined ? -1 : sid);
      }
    } else if (rec.next < rec.snapAt.length && rec.snapAt[rec.next].i <= i) {
      let s = rec.snapAt[rec.next++];
      while (rec.next < rec.snapAt.length && rec.snapAt[rec.next].i <= i) { rec.snaps.push(null); s = rec.snapAt[rec.next++]; }
      grab(ctx, s.preview && s.i === i, s.nextOp);
    }
  };
  const ops = [...PAINT.map((n) => [n, 'paint']), ...PATH.map((n) => [n, 'path'])];
  ops.forEach(([n], k) => { opIds[n] = k; });
  for (const [name, kind] of ops) {
    const f = P[name];
    if (typeof f !== 'function') continue;
    orig[name] = f;
    P[name] = function (...args) {
      const r = f.apply(this, args);
      if (rec.on && mine(this)) after(this, name, kind, args);
      return r;
    };
  }
  for (const name of STATE) {
    const f = P[name];
    if (typeof f !== 'function') continue;
    orig[name] = f;
    P[name] = function (...args) { if (rec.on && mine(this)) rec.state++; return f.apply(this, args); };
  }
  for (const prop of PROPS) {
    const d = Object.getOwnPropertyDescriptor(P, prop);
    if (!d || !d.set) continue;
    Object.defineProperty(P, prop, { ...d, set(v) { if (rec.on && mine(this)) rec.state++; d.set.call(this, v); } });
  }
  const opNames = ops.map((o) => o[0]);
  const seek = async (t, o) => {
    const arg = o.unit === 'frame' ? Math.round(t * o.fps) : o.unit === 'ms' ? t * 1000 : t;
    const control = o.control || 'clock';
    if (control.startsWith('fn:') && typeof window[control.slice(3)] === 'function') { window.__capSetClock(t); const r = window[control.slice(3)](arg); if (r && r.then) await r; }
    else if (control === 'hyperframes' && window.__player) { window.__capSetClock(t); const r = window.__player.renderSeek(t); if (r && r.then) await r; }
    else if (control === 'gsap' && window.gsap) { await window.__capAdvance(t); window.gsap.globalTimeline.pause(); window.gsap.globalTimeline.seek(t, false); }
    else await window.__capAdvance(t);
  };
  window.__appaTrace = {
    // o: { mode: 'count' | 'snap', t, start, fps, unit, control, snapAt: [{i, preview, nextOp}], size: [w, h] }
    async run(o) {
      const fps = o.fps > 0 ? o.fps : 30;
      // the frames before t, as the capture played them (bounded), then t itself, recorded
      const realNow = () => Object.getPrototypeOf(Date).now();
      const started = realNow();
      if (!o.control || o.control === 'auto') {
        const fnNames = ['renderAt', 'seek', '__seek', 'setTime', 'renderFrame', 'render'];
        const loop = (f) => window.__capIsLoop && window.__capIsLoop(f);
        o.control = 'clock';
        for (const n of fnNames) if (typeof window[n] === 'function' && !loop(window[n]) && (n !== 'render' || window[n].length >= 1)) { o.control = 'fn:' + n; break; }
        if (o.control === 'clock' && window.__player && typeof window.__player.renderSeek === 'function') o.control = 'hyperframes';
        else if (o.control === 'clock' && window.gsap) o.control = 'gsap';
      }
      const first = Math.max(0, Math.ceil((o.start || 0) * fps - 1e-6));
      const last = Math.floor(o.t * fps + 1e-6) - 1;
      const pre = String(o.control || '').startsWith('fn:') || o.control === 'hyperframes' || o.control === 'gsap';
      if (pre) {
        for (let f = Math.max(first, last - 299); f <= last; f++) {
          if (realNow() - started > 10000) break;
          try { await seek(f / fps, o); } catch (e) { /* the page's own error: go on */ }
        }
      } else if (o.t - 1 / fps > 0) {
        try { await seek(o.t - 1 / fps, o); } catch (e) { /* */ }
      }
      Object.assign(rec, { stack: [], stackIds: new Map(), stackFrames: [], stackCalls: [] });
      Object.assign(rec, { mode: o.mode, i: 0, state: 0, snapAt: o.snapAt || [], next: 0, snaps: [], size: o.size, path: [], pathOverflow: false });
      rec.on = true;
      let error = null;
      try { await seek(o.t, o); } catch (e) { error = String(e && e.message || e); }
      rec.on = false;
      const c = document.getElementById(cfg.canvas);
      // the finished picture (= the canvas after the frame drew)
      if (o.mode === 'snap' && c && c.getContext) {
        const ctx = c.getContext('2d');
        while (rec.snaps.length < rec.snapAt.length) rec.snaps.push(null);
        if (ctx) { rec.path = []; grab(ctx, false, null); }
      }
      const found = !!(c && c.getContext);
      if (o.mode === 'count') return { n: rec.i, state: rec.state, paint: rec.paint, focus: rec.focus, topFile: rec.topFile, topLine: rec.topLine, op: rec.op, files: rec.files, ops: opNames, stack: rec.stack, stackFrames: rec.stackFrames, stackCalls: rec.stackCalls, found, error, w: c ? c.width : 0, h: c ? c.height : 0 };
      return { n: rec.i, snaps: rec.snaps.length, found, error };
    },
    take(k) { const s = rec.snaps[k]; rec.snaps[k] = null; return s || null; },
  };
}

// ---------------------------------------------------------------- browser

/** The browser to run: $APPA_CHROME, Playwright's (its package next to these tools, or its download folder: the headless
 * shell first), else one installed on the machine. Null = none found. */
export async function findBrowser(here) {
  const isFile = (f) => { try { return fs.statSync(f).isFile(); } catch (e) { return false; } };
  if (process.env.APPA_CHROME) return isFile(process.env.APPA_CHROME) ? process.env.APPA_CHROME : null;
  if (fs.existsSync(path.join(here, 'node_modules', 'playwright'))) {
    try { const { chromium } = await import('playwright'); const p = chromium.executablePath(); if (isFile(p)) return p; } catch (e) { /* not usable */ }
  }
  const home = os.homedir();
  const caches = [process.env.PLAYWRIGHT_BROWSERS_PATH, path.join(home, 'Library/Caches/ms-playwright'), path.join(home, '.cache/ms-playwright'),
    process.env.LOCALAPPDATA && path.join(process.env.LOCALAPPDATA, 'ms-playwright')].filter(Boolean);
  const names = new Set(['chrome-headless-shell', 'chrome-headless-shell.exe', 'Chromium', 'Google Chrome for Testing', 'chrome', 'chrome.exe']);
  // an executable with one of those names, at most 5 folders down (file names only)
  const find = (dir, depth) => {
    let ents = [];
    try { ents = fs.readdirSync(dir, { withFileTypes: true }); } catch (e) { return null; }
    for (const e of ents.slice(0, 64)) if (e.isFile() && names.has(e.name)) return path.join(dir, e.name);
    if (depth <= 0) return null;
    for (const e of ents.slice(0, 64)) if (e.isDirectory()) { const f = find(path.join(dir, e.name), depth - 1); if (f) return f; }
    return null;
  };
  for (const c of caches) {
    let ents = [];
    try { ents = fs.readdirSync(c); } catch (e) { continue; }
    const rank = (n) => [n.startsWith('chromium_headless_shell-') ? 0 : n.startsWith('chromium-') ? 1 : 2, -Number((n.match(/-(\d+)$/) || [0, 0])[1])];
    const dirs = ents.filter((n) => /^chromium(_headless_shell)?-\d+$/.test(n) && fs.existsSync(path.join(c, n, 'INSTALLATION_COMPLETE')))
      .sort((a, b) => { const x = rank(a), y = rank(b); return x[0] - y[0] || x[1] - y[1]; });
    for (const d of dirs) { const f = find(path.join(c, d), 5); if (f) return f; }
  }
  const sys = ['/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', '/Applications/Chromium.app/Contents/MacOS/Chromium',
    '/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge', '/usr/bin/google-chrome', '/usr/bin/chromium', '/usr/bin/chromium-browser',
    'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe', 'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe'];
  return sys.find(isFile) || null;
}

/** A browser on its DevTools pipe: send(method, params, session) → result; on(event, fn); close(). */
function launch(exe, W, H, profile) {
  fs.mkdirSync(profile, { recursive: true });
  const args = ['--headless', '--remote-debugging-pipe', '--use-mock-keychain', '--password-store=basic', '--no-first-run', '--no-default-browser-check',
    `--user-data-dir=${profile}`, '--disable-extensions', '--disable-background-networking', '--disable-sync', '--disable-component-update', '--mute-audio',
    '--hide-scrollbars', '--force-device-scale-factor=1', `--window-size=${W},${H}`, '--use-angle=swiftshader', '--enable-unsafe-swiftshader',
    '--ignore-gpu-blocklist', 'about:blank'];
  const child = spawn(exe, args, { stdio: ['ignore', 'ignore', 'ignore', 'pipe', 'pipe'] });
  const toB = child.stdio[3], fromB = child.stdio[4];
  let id = 0, buf = Buffer.alloc(0), dead = null;
  const waiting = new Map(), handlers = new Map();
  const fail = (e) => { dead = dead || e; for (const [, w] of waiting) w.reject(dead); waiting.clear(); };
  child.on('error', (e) => fail(new Error(`could not start the browser (${exe}): ${e.message}`)));
  child.on('exit', () => fail(new Error('the browser stopped')));
  fromB.on('data', (d) => {
    buf = Buffer.concat([buf, d]);
    for (let z = buf.indexOf(0); z >= 0; z = buf.indexOf(0)) {
      const text = buf.subarray(0, z).toString('utf8');
      buf = buf.subarray(z + 1);
      let m; try { m = JSON.parse(text); } catch (e) { continue; }
      if (m.id !== undefined && waiting.has(m.id)) {
        const w = waiting.get(m.id); waiting.delete(m.id);
        if (m.error) w.reject(new Error(`${w.method}: ${m.error.message}`)); else w.resolve(m.result);
      } else if (m.method) for (const fn of handlers.get(m.method) || []) { try { fn(m.params || {}, m.sessionId); } catch (e) { /* */ } }
    }
    if (buf.length > (256 << 20)) fail(new Error('the browser sent too much'));
  });
  toB.on('error', (e) => fail(e));
  const send = (method, params = {}, sessionId) => new Promise((resolve, reject) => {
    if (dead) return reject(dead);
    const m = { id: ++id, method, params, ...(sessionId ? { sessionId } : {}) };
    waiting.set(m.id, { resolve, reject, method });
    toB.write(JSON.stringify(m) + '\0');
  });
  const on = (ev, fn) => { if (!handlers.has(ev)) handlers.set(ev, []); handlers.get(ev).push(fn); };
  let exited = false;
  child.on('exit', () => { exited = true; });
  const rmProfile = () => { try { fs.rmSync(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 }); } catch (e) { /* */ } };
  // closes the browser (asked first, killed after a second), then removes its profile once it is gone
  const close = async () => {
    try { toB.write(JSON.stringify({ id: ++id, method: 'Browser.close' }) + '\0'); } catch (e) { /* */ }
    for (let i = 0; i < 20 && !exited; i++) await new Promise((r) => setTimeout(r, 50));
    if (!exited) { try { child.kill('SIGKILL'); } catch (e) { /* */ } }
    for (let i = 0; i < 20 && !exited; i++) await new Promise((r) => setTimeout(r, 50));
    await new Promise((r) => setTimeout(r, 100));
    rmProfile();
  };
  // a run stopped from outside (its deadline, its caller): the browser goes with the process, the profile too
  process.once('exit', () => { if (!exited) { try { child.kill('SIGKILL'); } catch (e) { /* */ } } rmProfile(); });
  return { send, on, close, child };
}

const TYPES = { '.html': 'text/html', '.htm': 'text/html', '.js': 'text/javascript', '.mjs': 'text/javascript', '.json': 'application/json', '.css': 'text/css',
  '.svg': 'image/svg+xml', '.png': 'image/png', '.jpg': 'image/jpeg', '.jpeg': 'image/jpeg', '.webp': 'image/webp', '.gif': 'image/gif', '.wasm': 'application/wasm',
  '.woff2': 'font/woff2', '.woff': 'font/woff', '.ttf': 'font/ttf', '.otf': 'font/otf' };

/** Trace `page` (options as the command line takes them) into `out`. Returns the summary. */
export async function trace(page, out, o) {
  const here = path.dirname(new URL(import.meta.url).pathname);
  const exe = await findBrowser(here);
  if (!exe) throw new Error('no browser found for the code tracer (install the capture tools\' Chromium, or set APPA_CHROME)');
  const [W, H] = o.size;
  const root = path.dirname(path.resolve(page));
  // the browser's profile lives in the output folder: whatever happens to this process, the caller removes it with
  // the folder
  const b = launch(exe, W, H, path.join(out, '.browser-profile'));
  try {
    const { targetId } = await b.send('Target.createTarget', { url: 'about:blank' });
    const { sessionId: s } = await b.send('Target.attachToTarget', { targetId, flatten: true });
    // the page's files from its folder; everything else is refused (offline)
    b.on('Fetch.requestPaused', (p, sid) => {
      const u = new URL(p.request.url);
      const fail = () => b.send('Fetch.failRequest', { requestId: p.requestId, errorReason: 'BlockedByClient' }, sid).catch(() => {});
      if (u.protocol === 'data:' || u.protocol === 'blob:') return b.send('Fetch.continueRequest', { requestId: p.requestId }, sid).catch(() => {});
      if (u.host !== 'page.local') return fail();
      let rel = '';
      try { rel = decodeURIComponent(u.pathname); } catch (e) { return fail(); }
      const file = path.join(root, rel);
      let body;
      try { if (!file.startsWith(root + path.sep) || fs.statSync(file).size > (64 << 20)) return fail(); body = fs.readFileSync(file); } catch (e) { return fail(); }
      return b.send('Fetch.fulfillRequest', { requestId: p.requestId, responseCode: 200, body: body.toString('base64'),
        responseHeaders: [{ name: 'Content-Type', value: TYPES[path.extname(file).toLowerCase()] || 'application/octet-stream' }] }, sid).catch(() => {});
    });
    let loaded = null;
    b.on('Page.loadEventFired', (_, sid) => { if (sid === s && loaded) loaded(); });
    await b.send('Page.enable', {}, s);
    await b.send('Fetch.enable', { patterns: [{ urlPattern: '*' }] }, s);
    await b.send('Emulation.setDeviceMetricsOverride', { width: W, height: H, deviceScaleFactor: 1, mobile: false }, s);
    const capturePage = fs.readFileSync(path.join(here, 'capture-page.js'), 'utf8');
    const cfg = { canvas: o.canvas, focus: o.focus };
    const shim = `(${pageShim.toString()})(${JSON.stringify(cfg)}, ${JSON.stringify(PAINT_OPS)}, ${JSON.stringify(PATH_OPS)}, ${JSON.stringify(STATE_OPS)}, ${JSON.stringify(STATE_PROPS)}, ${MAX_TAGGED}, ${JSON.stringify(frameOf.toString())}, ${JSON.stringify(tagStack.toString())});`;
    await b.send('Page.addScriptToEvaluateOnNewDocument', { source: `Error.stackTraceLimit = 32;\n${capturePage}\n${shim}` }, s);
    const url = 'http://page.local/' + encodeURIComponent(path.basename(page));
    const open = async () => {
      const done = new Promise((r) => { loaded = r; });
      await b.send('Page.navigate', { url }, s);
      await Promise.race([done, new Promise((_, rej) => setTimeout(() => rej(new Error('the page did not load')), 20000))]);
      await b.send('Runtime.evaluate', { expression: 'document.fonts.ready.then(() => new Promise((r) => (window.__capRealTimeout || setTimeout)(r, 300)))', awaitPromise: true }, s);
    };
    const run = async (args) => {
      const r = await b.send('Runtime.evaluate', { expression: `window.__appaTrace.run(${JSON.stringify(args)})`, awaitPromise: true, returnByValue: true }, s);
      if (r.exceptionDetails) throw new Error(`the page failed: ${r.exceptionDetails.text || 'error'}`);
      return r.result.value;
    };
    const base = { t: o.t, start: o.start, fps: o.fps, unit: o.unit, control: o.control };
    // 1) count and tag every call
    await open();
    const c = await run({ ...base, mode: 'count' });
    if (!c || !c.found) throw new Error(`the page has no canvas #${o.canvas}`);
    if (!(c.n > 0)) throw new Error(`nothing was drawn into #${o.canvas} at ${o.t} s`);
    const snapSize = o.snapSize || [c.w, c.h];
    if (!(snapSize[0] > 0 && snapSize[1] > 0 && snapSize[0] <= MAX_SIDE && snapSize[1] <= MAX_SIDE)) throw new Error('the canvas is too large to trace');
    const picks = selectSnapshots(c.paint, c.focus, o.snapshots);
    // the paint call each path snapshot leads to (it is filled or stroked the same way)
    const snapAt = picks.map(({ i, preview }) => {
      let nextOp = null;
      if (preview) for (let k = i + 1; k < c.op.length && k < i + 400000; k++) if (c.paint[k] === 1) { nextOp = c.ops[c.op[k]]; break; }
      return { i, preview: preview && !!nextOp, nextOp };
    });
    // 2) the same run again, snapshots on the way
    await open();
    const r = await run({ ...base, mode: 'snap', snapAt, size: snapSize });
    const files = [];
    let bytes = 0;
    for (let k = 0; k < r.snaps; k++) {
      const v = await b.send('Runtime.evaluate', { expression: `window.__appaTrace.take(${k})`, returnByValue: true }, s);
      const d = v.result && v.result.value;
      const m = typeof d === 'string' ? /^data:image\/png;base64,(.*)$/.exec(d) : null;
      const png = m ? Buffer.from(m[1], 'base64') : null;
      if (!png || png.length > MAX_SNAP_BYTES || bytes + png.length > MAX_OUT_BYTES) { files.push(null); continue; }
      bytes += png.length;
      const name = `snap_${String(k).padStart(3, '0')}.png`;
      fs.writeFileSync(path.join(out, name), png);
      files.push(name);
    }
    const nf = (k) => (k >= 0 ? c.files[k] : null);
    // the call stacks (most calls first, at most 2048), and each snapshot's
    const order = c.stackCalls.map((n, k) => [n, k]).sort((a, b) => b[0] - a[0]).slice(0, 2048);
    const renum = new Map(order.map(([, k], j) => [k, j]));
    const stacks = order.map(([n, k]) => ({ n, f: c.stackFrames[k].map(([fi, l]) => [nf(fi) || '', l]) }));
    const snaps = snapAt.map((p, k) => (files[k] ? {
      file: files[k], call: p.i, line: c.focus[p.i] || 0, op: c.ops[c.op[p.i]] || '', preview: !!p.preview,
      top: nf(c.topFile[p.i]) ? { file: nf(c.topFile[p.i]), line: c.topLine[p.i] } : null,
      stack: renum.has(c.stack[p.i]) ? renum.get(c.stack[p.i]) : -1,
    } : null)).filter(Boolean);
    const final = files[snapAt.length] || null;
    // per focus line: [calls, first call, last call]
    const lines = {};
    for (let i = 0; i < c.focus.length; i++) {
      const l = c.focus[i];
      if (!l) continue;
      const e = lines[l] || (lines[l] = [0, i, i]);
      e[0]++; e[2] = i;
    }
    const result = { format: FORMAT, canvas: o.canvas, t: o.t, size: snapSize, calls: c.n, tagged: c.paint.length, paints: c.paint.reduce((a, x) => a + (x === 1 ? 1 : 0), 0),
      state: c.state, focus: o.focus || null, snaps, final, lines, stacks, deterministic: r.n === c.n, error: c.error || r.error || null, browser: path.basename(exe) };
    fs.writeFileSync(path.join(out, 'trace.json'), JSON.stringify(result));
    return { ok: true, snaps: snaps.length, calls: c.n, final: !!final };
  } finally {
    await b.close();
  }
}

// ---------------------------------------------------------------- command line

const isMain = process.argv[1] && path.resolve(process.argv[1]) === path.resolve(new URL(import.meta.url).pathname);
if (isMain) {
  const argv = process.argv.slice(2), pos = [], opt = {};
  for (let i = 0; i < argv.length; i++) { if (argv[i].startsWith('--')) opt[argv[i].slice(2)] = argv[++i]; else pos.push(argv[i]); }
  const [page, outArg] = pos;
  const size = (s, d) => { const m = /^(\d+)x(\d+)$/.exec(String(s || '')); return m ? [Number(m[1]), Number(m[2])] : d; };
  const focus = (() => { const m = /^(.+):(\d+):(\d+)$/.exec(String(opt.focus || '')); return m ? { file: m[1], first: Number(m[2]), last: Number(m[3]) } : null; })();
  const t = Number(opt.t);
  const timeout = Math.min(600000, Math.max(1000, Number(opt.timeout) || 45000));
  const say = (o) => process.stdout.write(JSON.stringify(o) + '\n');
  if (!page || !outArg || !opt.canvas || !/^[A-Za-z0-9_-]{1,128}$/.test(opt.canvas) || !Number.isFinite(t) || t < 0) {
    say({ error: 'usage: node trace.mjs <page.html> <outDir> --canvas ID --t SECONDS [--size WxH] [--snap-size WxH] [--control C] [--fps 30] [--snapshots 48] [--focus FILE:FIRST:LAST]' });
    process.exit(2);
  }
  // --watch-stdin 1: the caller closes our stdin to stop us (the browser closes with us); a deadline of our own too
  const quit = (why, code) => { say({ error: why }); process.exit(code); };
  if (opt['watch-stdin'] === '1') {
    process.stdin.on('end', () => quit('stopped', 4));
    process.stdin.on('error', () => {});
    process.stdin.resume();
  }
  setTimeout(() => quit(`the trace took longer than ${timeout} ms`, 3), timeout).unref();
  const out = path.resolve(outArg);
  fs.mkdirSync(out, { recursive: true });
  const fps = Number(opt.fps) > 0 ? Math.min(240, Number(opt.fps)) : 30;
  trace(page, out, { canvas: opt.canvas, t, size: size(opt.size, [1920, 1080]), snapSize: size(opt['snap-size'], null), control: opt.control || 'auto', unit: opt.unit || 's',
    start: Number(opt.start) || 0, fps, snapshots: Math.max(2, Math.min(MAX_SNAPS, Number(opt.snapshots) || 48)), focus })
    .then((r) => { say(r); process.exit(0); })
    .catch((e) => { say({ error: String(e && e.message || e) }); process.exit(1); });
}

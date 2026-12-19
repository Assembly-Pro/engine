// Code graphics that are not web pages, captured into the same capture format (capture.json, appa-capture-1)
// so native replay and the editor's converter read one capture:
//   canvas-node  a Node module drawing with @napi-rs/canvas (drawFrame(ctx, t), or renderFrame(t) that makes its
//                own canvas): every Canvas 2D draw call recorded per frame (calls.json, ops keyed by draw class +
//                index = stable ids) through a recording context (rec.js), and the canvas pixels per frame
//                (replayed as one image sequence)
//   svg-frames   a Node module returning one SVG string per time (t -> svg), or a compiled Elm worker that takes the
//                time as its flags and sends an SVG string out of a port, or a PostScript program that reads the time
//                from a -d parameter (Ghostscript -> PDF -> pdftocairo SVG), or a Manim scene's one-frame render script
//                (its Cairo drawing as SVG), a Pillow render script (what it draws, pixels where Pillow filters), or an ffmpeg filtergraph of drawbox / drawtext (evaluated here, ffgraph.mjs):
//                every frame's SVG kept (svg/), shown
//                in a page and captured like any page (SVG elements per frame, keyed by their element path)
//   hyperframes  a HyperFrames page (route stays 'page'): run inside the HyperFrames runtime, seeked by it
//   motion-canvas  a Motion Canvas or Revideo project: drawn by the framework's own renderer in a page (renderAt(t))
//   remotion     a Remotion project: its compositions drawn by Remotion's own player in a page with renderAt(t)
//                (esbuild bundle), then captured like any page
//   lottie       a Lottie animation (Bodymovin JSON) next to lottie-web: drawn by lottie-web's SVG renderer in a page
//                (renderAt(t)), then captured like any page (its SVG elements per frame)
//   frames       a folder of numbered PNG frames from a program the engine can't run: pixels only, one image sequence
import fs from 'fs';
import path from 'path';
import vm from 'vm';
import crypto from 'crypto';
import { createRequire } from 'module';
import { pathToFileURL } from 'url';
import { execFile, execFileSync } from 'child_process';
import * as FF from './ffgraph.mjs';

const HERE = path.dirname(new URL(import.meta.url).pathname);
const FRAME_FNS = ['drawFrame', 'renderFrame', 'frameSVG', 'renderSVG', 'svgAt', 'frame', 'draw', 'render'];
const readJson = (p) => JSON.parse(fs.readFileSync(p, 'utf8'));
const sha = (buf) => crypto.createHash('sha256').update(buf).digest('hex');

// ---------------------------------------------------------------- detect
function ownFiles(dir) {
  const out = [];
  (function walk(d, depth) {
    for (const e of fs.readdirSync(d, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
      if (e.name === 'node_modules' || e.name.startsWith('.') || e.name === 'dist' || e.name === 'out') continue;
      const p = path.join(d, e.name);
      if (e.isDirectory()) { if (depth < 3) walk(p, depth + 1); } else out.push(p);
    }
  })(dir, 0);
  return out;
}
function deps(dir) {
  try { const p = readJson(path.join(dir, 'package.json')); return { ...p.dependencies, ...p.devDependencies }; } catch (e) { return {}; }
}
// the frame function a module declares: name, parameter count, exported or not
function frameExport(src) {
  for (const fn of FRAME_FNS) {
    const decl = new RegExp(`(?:^|\\n)\\s*(?:export\\s+)?(?:async\\s+)?function\\s+${fn}\\s*\\(([^)]*)\\)`).exec(src)
      || new RegExp(`(?:^|\\n)\\s*(?:export\\s+)?(?:const|let|var)\\s+${fn}\\s*=\\s*(?:async\\s*)?(?:function\\s*)?\\(([^)]*)\\)`).exec(src);
    const exported = new RegExp(`export\\s+(?:async\\s+)?(?:function|const|let|var)\\s+${fn}\\b|module\\.exports[^;]*\\b${fn}\\b|exports\\.${fn}\\s*=|export\\s*\\{[^}]*\\b${fn}\\b`).test(src);
    if (decl) return { fn, params: decl[1].split(',').map((s) => s.trim()).filter(Boolean).length, exported };
  }
  return null;
}
function detectModule(root, files) {
  const d = deps(root);
  const nodeCanvas = d['@napi-rs/canvas'] || d.canvas || d['skia-canvas'];
  const ranked = [];
  for (const f of files) {
    const src = fs.readFileSync(f, 'utf8');
    const ex = frameExport(src);
    if (!ex) continue;
    const svg = /svg/i.test(ex.fn) || (/['"`]<svg\b/.test(src) && !/getContext|createCanvas/.test(src));
    const canvas = /createCanvas|getContext\(\s*['"]2d/.test(src) || (ex.params >= 2 && /ctx|context/i.test(src));
    if (!svg && !(canvas && (nodeCanvas || ex.params >= 2))) continue;
    // prefer the module that owns the drawing (exports the function) over the CLI that calls it
    ranked.push({ f, src, ex, svg, score: (ex.exported ? 2 : 0) + (svg ? 1 : 0) });
  }
  ranked.sort((a, b) => b.score - a.score);
  const best = ranked[0];
  if (!best) return null;
  const base = { root, module: path.relative(root, best.f), entry: best.ex.fn };
  if (best.svg) return { route: 'svg-frames', ...base };
  const esm = /\.mjs$/.test(best.f) || /^\s*(import|export)\s/m.test(best.src);
  // CLI scripts run their main() when loaded: give them a harmless argv in the style they parse
  const argv = /['"]--time['"]/.test(best.src) ? ['node', path.basename(best.f), '--time', '0', '--out', '/dev/null']
    : /['"]--frame['"]/.test(best.src) ? ['node', path.basename(best.f), '--frame', '0', '--out', '/dev/null'] : undefined;
  return { route: 'canvas-node', ...base, moduleType: esm ? 'esm' : 'cjs', nodeScript: best.ex.params < 2, argv };
}

// What `src` (a local file or folder) is: { route: 'page', page } | remotion | svg-frames | canvas-node.
export function detectSource(src) {
  const abs = path.resolve(src);
  if (fs.statSync(abs).isFile()) {
    if (/\.(m?js|cjs)$/i.test(abs)) {
      const m = detectModule(path.dirname(abs), [abs]);
      if (!m) throw new Error(`${src}: no frame function found (drawFrame(ctx, t), renderFrame(t) or one returning an SVG string)`);
      return m;
    }
    return { route: 'page', page: abs };
  }
  if (deps(abs).remotion) return { route: 'remotion', root: abs };
  const mc = motionCanvasOf(abs);
  if (mc) return { route: 'motion-canvas', root: abs, scope: mc };
  const files = ownFiles(abs);
  const m = detectModule(abs, files.filter((f) => /\.(m?js|cjs)$/.test(f)));
  if (m) return m;
  const html = files.find((f) => /(^|\/)index\.html?$/i.test(path.relative(abs, f))) || files.find((f) => /\.html?$/i.test(f));
  if (html) return { route: 'page', page: html };
  // an animated SVG file (SMIL <animate> / <set>): a page of its own
  const svg = files.find((f) => /\.svg$/i.test(f) && /<animate|<set\b/.test(fs.readFileSync(f, 'utf8')));
  if (svg) return { route: 'page', page: svg };
  const elm = elmWorkerOf(abs, files);
  if (elm) return { route: 'svg-frames', root: abs, module: elm, entry: 'elm' };
  const ps = postscriptOf(abs, files);
  if (ps) return { route: 'svg-frames', root: abs, module: path.relative(abs, ps.file), entry: 'postscript', gs: ps.gs, timeParams: ps.timeParams };
  const mn = manimOf(abs, files);
  if (mn) return { route: 'svg-frames', root: abs, module: path.relative(abs, mn.script), entry: 'manim', python: mn.python };
  const pil = !mn && pillowOf(abs, files);
  if (pil) return { route: 'svg-frames', root: abs, module: path.relative(abs, pil.script), entry: 'pillow', python: pil.python };
  const ffg = ffgraphOf(abs, files);
  if (ffg) return { route: 'svg-frames', root: abs, module: path.relative(abs, ffg), entry: 'ffgraph' };
  const lottie = lottieOf(abs, files);
  if (lottie) return { route: 'lottie', root: abs, file: lottie };
  const frames = framesOf(abs);
  if (frames) return { route: 'frames', root: abs, files: frames };
  throw new Error(`${src}: no page, frame module, Remotion project or PNG frames found`);
}

// The link back to the agent's code: the module file, or for a project folder its own source files (one hash).
export function sourceOf(d) {
  if (d.module) { const p = path.join(d.root, d.module); return { path: p, sha256: sha(fs.readFileSync(p)) }; }
  const h = crypto.createHash('sha256');
  for (const f of ownFiles(d.root)) {
    if (!/\.(m?js|cjs|jsx?|tsx?|css|svg|json|html?)$/i.test(f) || /package-lock\.json$/.test(f)) continue;
    h.update(path.relative(d.root, f) + '\0').update(fs.readFileSync(f));
  }
  return { path: d.root, sha256: h.digest('hex') };
}

// ---------------------------------------------------------------- frames
// A folder of numbered PNG frames: what a program the engine cannot run renders (Python, Processing, ffmpeg,
// Manim, Ghostscript, ...). The folder's own top-level PNGs named <prefix><number>.png with one shared prefix
// (f0001.png, frame_12.png), in number order; other files may sit next to them.
export function framesOf(dir) {
  const groups = new Map();
  for (const f of fs.readdirSync(dir)) {
    // the prefix may be empty (ffmpeg %04d.png, Blender ####.png: 0001.png); hidden files are skipped
    const m = /^(.*?)(\d+)\.png$/i.exec(f);
    if (!m || f.startsWith('.') || !fs.statSync(path.join(dir, f)).isFile()) continue;
    if (!groups.has(m[1])) groups.set(m[1], []);
    groups.get(m[1]).push([Number(m[2]), f]);
  }
  const best = [...groups.values()].sort((a, b) => b.length - a.length)[0];
  return best && best.length >= 2 ? best.sort((a, b) => a[0] - b[0]).map(([, f]) => path.join(dir, f)) : null;
}
// Capture frame i = the file for time t0 + i / fps (file k is time k / fps; the last file holds), linked into the
// capture folder as frames_0_<i>.png, replayed as one image sequence. Pixels only: nothing to track or name.
export function captureFrames(d, outDir, { W, H, fps, t0, t1, ctimes }) {
  const n = Math.round((t1 - t0) * fps);
  const h = crypto.createHash('sha256');
  for (const f of d.files) h.update(path.basename(f) + '\0').update(fs.readFileSync(f));
  const files = [], frames = [];
  for (let i = 0; i < n; i++) {
    const src = d.files[Math.min(d.files.length - 1, Math.round(t0 * fps) + i)];
    const file = path.join(outDir, `frames_0_${String(i).padStart(5, '0')}.png`);
    fs.rmSync(file, { force: true });
    try { fs.linkSync(src, file); } catch (e) { fs.copyFileSync(src, file); }
    files.push(file);
    frames.push({ t: +(t0 + i / fps).toFixed(6), items: [{ key: 'frames|frames', k: 'raster', tag: 'img', w: W, h: H, m: [1, 0, 0, 1, 0, 0], op: 1, z: 1 }] });
  }
  ctimes.forEach((ct, i) => fs.copyFileSync(files[Math.min(n - 1, Math.max(0, Math.round((ct - t0) * fps)))], path.join(outDir, `ref_${i}.png`)));
  const raster = { file: files[0], box: [0, 0, W, H], clip: [0, 0, W, H], t: t0, frames: files };
  return { source: { path: d.root, sha256: h.digest('hex') }, bg: { html: 'rgba(0, 0, 0, 0)', body: 'rgb(0, 0, 0)' }, rasters: { 'frames|frames': raster }, frames };
}

// ---------------------------------------------------------------- module as one classic script
// (the same text the editor's code layers run, so draw classes match between capture and code layers)
// Node canvas scripts (Claude's default for "render any frame to PNG"): the script makes its own
// canvas with @napi-rs/canvas and writes a PNG. Shims: createCanvas(comp size) -> the host canvas
// (__mkCanvas), fs/path no-ops, process.argv = a harmless time; the entry renderFrame(t) draws.
const NODE_SHIM = `const __shimFs = { writeFileSync() {}, existsSync: () => false, mkdirSync() {}, readFileSync() { throw new Error('no files in a code layer'); } };
const __shimPath = { join: (...a) => a.join('/'), resolve: (...a) => a.join('/'), dirname: (p) => String(p), basename: (p) => String(p), extname: () => '' };
const __shims = { '@napi-rs/canvas': { createCanvas: (w, h) => __mkCanvas(w, h), GlobalFonts: { registerFromPath: () => true, register: () => true, has: () => true, families: [] }, loadImage: async () => { throw new Error('no images'); } },
  fs: __shimFs, 'node:fs': __shimFs, path: __shimPath, 'node:path': __shimPath, url: { fileURLToPath: (u) => String(u) }, 'node:url': { fileURLToPath: (u) => String(u) } };
const require = (m) => { if (!(m in __shims)) throw new Error('module ' + m + ' is not available in a code layer'); return __shims[m]; };
const __dirname = '/', __filename = '/render.js';
const process = { argv: __ARGV, env: {}, exit() {}, cwd: () => '/', stdout: { write() {} }, stderr: { write() {} }, on() {} };
`;
export function moduleSource(itemDir, cfg, code) {
  if (code == null) code = fs.readFileSync(path.join(itemDir, cfg.module), 'utf8');
  code = code.replace(/^#!.*\n/, '\n');
  const node = !!cfg.nodeScript;
  if (cfg.moduleType === 'esm') {
    const names = [];
    code = code.replace(/^\s*import\s+(.+?)\s+from\s+['"]([^'"]+)['"];?\s*$/gm, (m, what, spec) => {
      if (!node) return '';
      what = what.trim();
      if (what.startsWith('* as ')) return `const ${what.slice(5)} = require('${spec}');`;
      if (what.startsWith('{')) return `const ${what.replace(/\s+as\s+/g, ': ')} = require('${spec}');`;
      return `const ${what} = require('${spec}');`;
    }).replace(/^\s*import\s.*$/gm, '').replace(/import\.meta\.url/g, "'file:///code-layer'")
      .replace(/^export\s+(const|let|var|function|class|async function)\s+([\w$]+)/gm, (m, k, n) => { names.push(n); return `${k} ${n}`; });
    if (node && cfg.entry && !names.includes(cfg.entry)) names.push(cfg.entry);
    return `var __scene = (function () {\n${node ? 'const __ARGV = ' + JSON.stringify(cfg.argv || ['node', 'render.js', '0', '/dev/null']) + ';\n' + NODE_SHIM : ''}${code}\nreturn { ${names.join(', ')} };\n})();`;
  }
  return `var __scene = (function () { var module = { exports: {} }; var exports = module.exports;\n${node ? 'const __ARGV = ' + JSON.stringify(cfg.argv || ['node', 'render.js', '0', '/dev/null']) + ';\n' + NODE_SHIM : ''}${code}\nreturn Object.assign({}, module.exports${node ? `, { ${cfg.entry}: typeof ${cfg.entry} === 'function' ? ${cfg.entry} : module.exports.${cfg.entry} }` : ''}); })();`;
}

// ---------------------------------------------------------------- canvas-node
const SEED = 12345;
// sample times the editor's converter checks a canvas conversion at (10 across the clip)
const sampleTimes = (d, f) => Array.from({ length: 10 }, (_, i) => Math.round((0.4 + i * (d - 0.8) / 9) * f) / f);

// Runs the module once per frame against a recording context on its own @napi-rs/canvas. Writes calls.json
// (per frame: [drawClassKey, indexInClass, op]; more than 30 ops of one class in a frame keep only key + index),
// frames_0_<n>.png (the canvas pixels; an unchanged frame is a hard link to the one before), capture.json.
export function captureCanvasNode(d, outDir, { W, H, fps, t0, t1, id, ctimes }) {
  const req = createRequire(path.join(d.root, 'package.json'));
  const { createCanvas } = req('@napi-rs/canvas');
  const scene = { name: id, module: d.module, moduleType: d.moduleType, entry: d.entry, nodeScript: d.nodeScript, argv: d.argv, itemDir: d.root, w: W, h: H, fps, dur: +(t1 - t0).toFixed(6), start: t0, seed: SEED, pure: true };
  const ctxv = vm.createContext({ console, Math: Object.create(Math), __out: {} });
  vm.runInContext(fs.readFileSync(path.join(HERE, 'rec.js'), 'utf8'), ctxv);
  vm.runInContext(`Math.random = __seeded(${SEED});`, ctxv);
  const canvas = createCanvas(W, H);
  const real = canvas.getContext('2d');
  // a script that makes its own canvas at the graphic's size gets ours (other sizes: real offscreen canvases)
  ctxv.__mkCanvas = (w, h) => (w === W && h === H ? { width: w, height: h, getContext: () => ctxv.__proxyMain, toBuffer: () => Buffer.alloc(0) } : createCanvas(w, h));
  let cur = [], counts = {};
  ctxv.__real = real;
  ctxv.__rec = (key, op) => { const i = counts[key] = (counts[key] || 0); counts[key]++; cur.push([key, i, JSON.parse(JSON.stringify(op))]); };
  ctxv.__proxyMain = vm.runInContext('__mkRec(__real, { record: __rec })', ctxv);
  // fonts: the ones the graphic's own files register (a script's GlobalFonts.registerFromPath, or font files a
  // sibling render script names), so text measures and draws as in the original (code layers keep the stubs)
  const { GlobalFonts } = req('@napi-rs/canvas');
  for (const f of ownFiles(d.root).filter((f) => /\.(m?js|cjs)$/.test(f))) {
    for (const m of fs.readFileSync(f, 'utf8').matchAll(/['"`]([^'"`\n]+\.(?:ttf|ttc|otf|woff2?))['"`]/g)) {
      const font = path.resolve(path.dirname(f), m[1]);
      if (fs.existsSync(font)) GlobalFonts.registerFromPath(font);
    }
  }
  const file = path.join(d.root, d.module);
  Object.assign(ctxv, { __hostFonts: GlobalFonts, __hostFs: fs, __hostPath: path });
  const code = moduleSource(d.root, scene)
    .replace("GlobalFonts: { registerFromPath: () => true, register: () => true, has: () => true, families: [] }", 'GlobalFonts: __hostFonts')
    .replace('existsSync: () => false', 'existsSync: (p) => __hostFs.existsSync(p)')
    .replace("readFileSync() { throw new Error('no files in a code layer'); }", 'readFileSync: (...a) => __hostFs.readFileSync(...a)')
    .replace(/const __shimPath = \{.*\};/, 'const __shimPath = __hostPath;')
    .replace("const __dirname = '/', __filename = '/render.js';", `const __dirname = ${JSON.stringify(path.dirname(file))}, __filename = ${JSON.stringify(file)};`);
  vm.runInContext(code + '\n;__out.api = __scene;', ctxv);
  const api = ctxv.__out.api;
  if (typeof api[d.entry] !== 'function') throw new Error(`${d.module} has no ${d.entry}()`);
  const n = Math.round((t1 - t0) * fps);
  const calls = [], frames = [], files = [];
  let last = null, changed = 0;
  for (let i = 0; i < n; i++) {
    const t = t0 + i / fps;
    cur = []; counts = {};
    if (real.reset) real.reset(); else real.clearRect(0, 0, W, H);
    if (d.nodeScript) api[d.entry](t); else api[d.entry](ctxv.__proxyMain, t);
    calls.push(cur.map((o) => (counts[o[0]] > 30 ? [o[0], o[1], null] : o)));
    const png = canvas.toBuffer('image/png');
    const file = path.join(outDir, `frames_0_${String(i).padStart(5, '0')}.png`);
    if (last && png.equals(last.png)) { try { fs.linkSync(last.file, file); } catch (e) { fs.copyFileSync(last.file, file); } }
    else { fs.writeFileSync(file, png); if (last) changed++; last = { png, file }; }
    files.push(file);
    frames.push({ t: +t.toFixed(6), items: [{ key: 'canvas|frames', k: 'raster', tag: 'canvas', w: W, h: H, m: [1, 0, 0, 1, 0, 0], op: 1, z: 1 }] });
  }
  const bg = 'rgb(0, 0, 0)'; // what shows through where the canvas is transparent
  fs.writeFileSync(path.join(outDir, 'calls.json'), JSON.stringify({ cfg: scene, bg, canvasSize: [W, H], errors: [], frames: calls, samples: sampleTimes(t1 - t0, fps) }));
  // reference stills = the canvas itself at those times
  ctimes.forEach((ct, i) => fs.copyFileSync(files[Math.min(n - 1, Math.max(0, Math.round((ct - t0) * fps)))], path.join(outDir, `ref_${i}.png`)));
  const raster = { file: files[0], box: [0, 0, W, H], clip: [0, 0, W, H], t: t0 };
  if (changed) raster.frames = files;
  else files.slice(1).forEach((f) => fs.rmSync(f, { force: true }));
  return { scene, draw: 'calls.json', bg: { html: 'rgba(0, 0, 0, 0)', body: bg }, rasters: { 'canvas|frames': raster }, frames, ops: calls.reduce((a, f) => a + f.length, 0) };
}

// ---------------------------------------------------------------- elm worker
// A compiled Elm program (elm make --output x.js) that is a headless worker with an outgoing port: the way an agent
// renders Elm-drawn SVG frames in Node (init with the time as flags, the port sends the frame's SVG string).
export function elmWorkerOf(dir, files = ownFiles(dir)) {
  return files.map((f) => path.relative(dir, f)).find((f) => {
    if (!/\.js$/.test(f)) return false;
    const src = fs.readFileSync(path.join(dir, f), 'utf8');
    return /_Platform_export\(/.test(src) && /_Platform_worker/.test(src) && /_Platform_outgoingPort\(/.test(src);
  }) || null;
}
// t -> that frame's SVG: a fresh worker per time (flags = t, else { t } when the program decodes a record), the first
// string starting with <svg any of its ports sends.
function elmFrame(api, file) {
  const mods = [];
  (function walk(o) { for (const v of Object.values(o || {})) { if (v && typeof v.init === 'function') mods.push(v); else if (v && typeof v === 'object') walk(v); } })(api.Elm);
  if (!mods.length) return null;
  const once = (flags) => new Promise((resolve, reject) => {
    let app;
    try { app = mods[0].init({ flags }); } catch (e) { return reject(e); }
    const timer = setTimeout(() => reject(new Error(`${file}: no SVG from any port`)), 5000);
    for (const p of Object.values(app.ports || {})) if (p && p.subscribe) p.subscribe((v) => { if (typeof v === 'string' && /^\s*(<\?xml[^>]*>\s*)?<svg\b/.test(v)) { clearTimeout(timer); resolve(v); } });
  });
  return async (t) => { try { return await once(t); } catch (e) { return once({ t }); } };
}

// ---------------------------------------------------------------- postscript
// A PostScript program (%!PS) that reads its time from a parameter with a default (`/T where { pop } { /T 0 def }
// ifelse`, set with gs -dT=<seconds>), and Ghostscript to run it (gs on the PATH only: a gs inside the project folder
// is never run), plus pdftocairo (poppler) for the SVG. Every such parameter gets the time.
const which = (cmd) => { try { return execFileSync('/bin/sh', ['-c', `command -v ${cmd}`], { encoding: 'utf8' }).trim() || null; } catch (e) { return null; } };
export function postscriptOf(dir, files = ownFiles(dir)) {
  const file = files.find((f) => /\.(ps|eps)$/i.test(f) && /^%!PS/.test(fs.readFileSync(f, 'utf8').slice(0, 64)));
  if (!file) return null;
  const src = fs.readFileSync(file, 'utf8');
  const timeParams = [...new Set([...src.matchAll(/\/([A-Za-z_]\w*)\s+where\s*\{\s*pop\s*\}\s*\{\s*\/\1\s+[-\d.]+\s+def\s*\}\s*ifelse/g)].map((m) => m[1]))];
  if (!timeParams.length) return null;
  const gs = which('gs');
  if (!gs || !which('pdftocairo')) return null;
  return { file, gs, timeParams };
}
const execAsync = (cmd, args) => new Promise((resolve, reject) => execFile(cmd, args, { maxBuffer: 1 << 26 }, (e, out, err) => (e ? reject(new Error(`${path.basename(cmd)}: ${String(err || e.message).slice(-400)}`)) : resolve(out))));
// Frame i (time t0 + i / fps) -> <dir>/f<i>.svg: Ghostscript writes the page as PDF (vectors kept), pdftocairo turns it
// into SVG, sized in px (1 point = 1 pixel, as the program's own -r72 render), 4 frames at a time.
async function postscriptFrames(d, dir, { fps, t0, t1, W, H }) {
  fs.mkdirSync(dir, { recursive: true });
  const n = Math.round((t1 - t0) * fps);
  const todo = Array.from({ length: n }, (_, i) => i);
  const one = async (i) => {
    const t = +(t0 + i / fps).toFixed(6), base = path.join(dir, `f${String(i).padStart(5, '0')}`);
    await execAsync(d.gs, ['-q', '-dSAFER', '-dBATCH', '-dNOPAUSE', '-dALLOWPSTRANSPARENCY', '-sDEVICE=pdfwrite', `-dDEVICEWIDTHPOINTS=${W}`, `-dDEVICEHEIGHTPOINTS=${H}`, '-dFIXEDMEDIA',
      ...d.timeParams.map((p) => `-d${p}=${t}`), `-sOutputFile=${base}.pdf`, path.join(d.root, d.module)]);
    await execAsync('pdftocairo', ['-svg', base + '.pdf', base + '.svg']);
    fs.rmSync(base + '.pdf', { force: true });
    pxSize(base + '.svg', W, H);
  };
  await Promise.all(Array.from({ length: 4 }, async () => { while (todo.length) await one(todo.shift()); }));
  return dir;
}

// ---------------------------------------------------------------- manim
// A Manim (Community) project with a one-frame render script that takes --time <s> --out <png> (how an agent renders
// Manim frames without a movie): the script runs once per frame in one Python process (the project's .venv when
// there is one), its Cairo drawing written as SVG (manim_svg.py).
export function manimOf(dir, files = ownFiles(dir)) {
  const py = files.filter((f) => /\.py$/.test(f));
  if (!py.some((f) => /^\s*(from manim\b|import manim\b)/m.test(fs.readFileSync(f, 'utf8')))) return null;
  const script = py.find((f) => { const s = fs.readFileSync(f, 'utf8'); return /['"]--time['"]/.test(s) && /['"]--out['"]/.test(s) && /__main__/.test(s); });
  if (!script) return null;
  const venv = path.join(dir, '.venv', 'bin', 'python');
  return { script, python: fs.existsSync(venv) ? venv : which('python3') };
}
// A Pillow (PIL) project with a one-frame render script taking --time <s> --out <png>: run once per frame in one Python
// process with Pillow watched (pillow_svg.py): drawn shapes and text as SVG, filtered / pixel-edited images as PNGs.
export function pillowOf(dir, files = ownFiles(dir)) {
  const py = files.filter((f) => /\.py$/.test(f));
  if (!py.some((f) => /^\s*(from PIL\b|import PIL\b)/m.test(fs.readFileSync(f, 'utf8')))) return null;
  const script = py.find((f) => { const s = fs.readFileSync(f, 'utf8'); return /['"]--time['"]/.test(s) && /['"]--out['"]/.test(s) && /__main__/.test(s); });
  if (!script) return null;
  const venv = path.join(dir, '.venv', 'bin', 'python');
  return { script, python: fs.existsSync(venv) ? venv : which('python3') };
}
const manimFrames = (d, dir, o) => pyFrames('manim_svg.py', d, dir, o);
async function pyFrames(tool, d, dir, { fps, t0, t1, W, H }) {
  const n = Math.round((t1 - t0) * fps);
  await execAsync(d.python, ['-W', 'ignore', path.join(HERE, tool), path.join(d.root, d.module), dir, String(fps), String(t0), String(n)]);
  for (let i = 0; i < n; i++) pxSize(path.join(dir, `f${String(i).padStart(5, '0')}.svg`), W, H);
  return dir;
}
// an SVG frame sized in plain pixels (the capture's size), whatever unit its writer used (pt, px)
function pxSize(file, W, H) {
  const svg = fs.readFileSync(file, 'utf8').replace(/<svg\b([^>]*)>/, (m, a) => '<svg' + a.replace(/\bwidth="[^"]*"/, `width="${W}"`).replace(/\bheight="[^"]*"/, `height="${H}"`) + '>');
  fs.writeFileSync(file, svg);
}

// ---------------------------------------------------------------- ffmpeg filtergraph
// A filtergraph file (.ffgraph, or a text file holding drawtext= / drawbox=) that draws the graphic from a color
// source: evaluated frame by frame (ffgraph.mjs, no ffmpeg run) into SVG. The background is the graph's color source,
// else the first `color=c=` in the project's own text files (the source on the command line), else black.
export function ffgraphOf(dir, files = ownFiles(dir)) {
  for (const f of files) {
    if (!/\.(ffgraph|txt|graph|filter|fg)$/i.test(f) || fs.statSync(f).size > 8 << 20) continue;
    const src = fs.readFileSync(f, 'utf8');
    if (!/\b(drawtext|drawbox)(@[\w-]+)?=/.test(src) || /^\s*(Render|Usage)/m.test(src.slice(0, 200))) continue;
    try { ffSceneOf(dir, f, files, { W: 1920, H: 1080 }); return f; } catch (e) { /* not a graph this route reads */ }
  }
  return null;
}
function ffSceneOf(dir, file, files, size) {
  const scene = FF.sceneOf(dir, file, size);
  if (!scene.bg) {
    for (const f of files) {
      if (!/\.(txt|sh|cmd|md|json)$/i.test(f) || fs.statSync(f).size > 1 << 20) continue;
      const m = /color=(?:c=|color=)?([#\w]+(?:@[\d.]+)?)/.exec(fs.readFileSync(f, 'utf8'));
      if (m) { try { scene.bg = FF.color(m[1]); break; } catch (e) { /* */ } }
    }
  }
  return scene;
}
async function ffgraphFrames(d, dir, { fps, t0, t1, W, H }) {
  fs.mkdirSync(dir, { recursive: true });
  const scene = ffSceneOf(d.root, path.join(d.root, d.module), ownFiles(d.root), { W, H });
  const n = Math.round((t1 - t0) * fps);
  const faces = new Map();
  const fontOf = (ff) => { const p = ff ? path.resolve(d.root, ff) : ''; if (!faces.has(p)) faces.set(p, p ? FF.fontFace(p) : { family: 'sans-serif', weight: 400, style: 'normal' }); return faces.get(p); };
  // text metrics from the browser, with each font file loaded under its own family (a collection's first face is the
  // installed family of that name)
  const measure = async (list) => {
    const { chromium } = await import('playwright');
    const browser = await chromium.launch();
    try {
      const page = await browser.newPage();
      const fonts = [...new Set(list.map((x) => x.font))].filter((f) => f.file && !f.collection && /\.(ttf|otf)$/i.test(f.file))
        .map((f) => ({ family: f.family, weight: f.weight, style: f.style, data: fs.readFileSync(f.file).toString('base64') }));
      return await page.evaluate(async ({ fonts, list }) => {
        for (const f of fonts) { const ff = new FontFace(f.family, `url(data:font/ttf;base64,${f.data})`, { weight: String(f.weight), style: f.style }); document.fonts.add(await ff.load()); }
        const ctx = document.createElement('canvas').getContext('2d');
        return list.map(({ text, font, size }) => {
          ctx.font = `${font.style} ${font.weight} ${size}px "${font.family}"`;
          const m = ctx.measureText(text);
          return { w: m.width, asc: m.actualBoundingBoxAscent, desc: m.actualBoundingBoxDescent, fasc: m.fontBoundingBoxAscent, fdesc: m.fontBoundingBoxDescent, lh: m.fontBoundingBoxAscent + m.fontBoundingBoxDescent };
        });
      }, { fonts, list });
    } finally { await browser.close(); }
  };
  const times = Array.from({ length: n }, (_, i) => +(t0 + i / fps).toFixed(6));
  const svgs = await FF.svgFrames(d.root, scene, times, measure, fontOf);
  svgs.forEach((s, i) => fs.writeFileSync(path.join(dir, `f${String(i).padStart(5, '0')}.svg`), s));
  return dir;
}

// ---------------------------------------------------------------- svg-frames
// Every frame's SVG string into <outDir>/svg/f<n>.svg, plus a page there showing frame i at renderAt(t).
export async function prepareSvgFrames(d, outDir, { fps, t0, t1, W, H }) {
  if (d.entry === 'ffgraph') return writeSvgPage(await ffgraphFrames(d, path.join(outDir, 'svg'), { fps, t0, t1, W, H }), { fps, t0 });
  if (d.entry === 'pillow') return writeSvgPage(await pyFrames('pillow_svg.py', d, path.join(outDir, 'svg'), { fps, t0, t1, W, H }), { fps, t0 });
  if (d.entry === 'manim') return writeSvgPage(await manimFrames(d, path.join(outDir, 'svg'), { fps, t0, t1, W, H }), { fps, t0 });
  if (d.entry === 'postscript') return writeSvgPage(await postscriptFrames(d, path.join(outDir, 'svg'), { fps, t0, t1, W, H }), { fps, t0 });
  const file = path.join(d.root, d.module);
  let api;
  // compiled Elm attaches itself to `this` (scope['Elm']): run as a plain script with an object for `this`
  if (d.entry === 'elm') { api = {}; new Function(fs.readFileSync(file, 'utf8')).call(api); }
  else try { api = createRequire(import.meta.url)(file); } catch (e) { api = await import(pathToFileURL(file).href); }
  const frame = d.entry === 'elm' ? elmFrame(api, d.module) : api[d.entry] || (api.default && api.default[d.entry]);
  if (typeof frame !== 'function') throw new Error(`${d.module} does not export ${d.entry}(t)`);
  const dir = path.join(outDir, 'svg');
  fs.mkdirSync(dir, { recursive: true });
  const n = Math.round((t1 - t0) * fps);
  for (let i = 0; i < n; i++) {
    let svg = frame(+(t0 + i / fps).toFixed(6));
    if (svg && svg.then) svg = await svg;
    fs.writeFileSync(path.join(dir, `f${String(i).padStart(5, '0')}.svg`), String(svg));
  }
  return writeSvgPage(dir, { fps, t0, n });
}
// The page over a folder of SVG frames f00000.svg ...: renderAt(t) shows the frame for time t.
function writeSvgPage(dir, { fps, t0, n = fs.readdirSync(dir).filter((f) => /^f\d{5}\.svg$/.test(f)).length }) {
  const page = path.join(dir, 'index.html');
  fs.writeFileSync(page, `<!doctype html><html><head><meta charset="utf-8"><style>html,body{margin:0;background:#000;overflow:hidden}svg{display:block}</style></head>
<body><div id="stage"></div><script>
window.renderAt = async (t) => {
  const i = Math.min(${n - 1}, Math.max(0, Math.round((t - ${t0}) * ${fps})));
  const r = await fetch('f' + String(i).padStart(5, '0') + '.svg');
  const svg = await r.text();
  // pictures the frame places (<image href>, e.g. a Pillow glow) are loaded before the frame counts as drawn
  await Promise.all([...svg.matchAll(/<image[^>]*href="([^"]+)"/g)].map((m) => (window.__img = window.__img || {})[m[1]] || (window.__img[m[1]] = new Promise((ok) => { const im = new Image(); im.onload = im.onerror = () => ok(); im.src = m[1]; }))));
  document.getElementById('stage').innerHTML = svg;
};
</script></body></html>`);
  return page;
}

// ---------------------------------------------------------------- engine fonts
// The engine's bundled font library (the fonts native text draws with; $APPA_FONT_LIBRARY, else the repo's
// assets/fonts/library): one @font-face per file (family, weight and style read from the font's own name / OS/2
// tables), so a page that names such a family without loading it lays its text out in the font the engine draws.
export function fontLibrary(dir = process.env.APPA_FONT_LIBRARY || path.join(HERE, '../../assets/fonts/library')) {
  let files;
  try { files = fs.readdirSync(dir).filter((f) => /\.(ttf|otf)$/i.test(f)).sort(); } catch (e) { return []; }
  const out = [];
  for (const file of files) {
    const b = fs.readFileSync(path.join(dir, file));
    const tables = {};
    for (let i = 0, n = b.readUInt16BE(4); i < n; i++) { const o = 12 + i * 16; tables[b.toString('latin1', o, o + 4)] = b.readUInt32BE(o + 8); }
    const names = {};
    const nt = tables.name;
    if (nt === undefined) continue;
    const strings = nt + b.readUInt16BE(nt + 4);
    for (let i = 0, n = b.readUInt16BE(nt + 2); i < n; i++) {
      const r = nt + 6 + i * 12;
      const [platform, , , id, len, off] = [0, 2, 4, 6, 8, 10].map((k) => b.readUInt16BE(r + k));
      if (names[id] || ![1, 2, 16, 17].includes(id)) continue;
      const raw = b.subarray(strings + off, strings + off + len);
      names[id] = platform === 1 ? raw.toString('latin1') : Buffer.from(raw).swap16().toString('utf16le');
    }
    const os2 = tables['OS/2'];
    const weight = os2 !== undefined ? b.readUInt16BE(os2 + 4) : 400;
    const italic = os2 !== undefined ? !!(b.readUInt16BE(os2 + 62) & 1) : /italic/i.test(names[2] || '');
    out.push({ file: path.join(dir, file), family: names[16] || names[1], weight, style: italic ? 'italic' : 'normal' });
  }
  return out;
}

// ---------------------------------------------------------------- hyperframes
// A HyperFrames project (HTML + GSAP; the page registers paused timelines in window.__timelines and its clips load
// from data-composition-src) only runs inside the HyperFrames runtime: the page gets that runtime (its own
// hyperframe.runtime.iife.js, from node_modules up the folder tree, else the npm CDN at the project's version) and
// is seeked with the runtime's own renderSeek(t). The root element's data-width / data-height / data-duration are
// the graphic's size and length.
export function hyperframesOf(pageFile) {
  const html = fs.readFileSync(pageFile, 'utf8');
  if (!/data-composition-id\s*=/.test(html) || !/__timelines/.test(html)) return null;
  const root = path.dirname(pageFile);
  let file = null;
  for (let d = root; ; d = path.dirname(d)) {
    const f = path.join(d, 'node_modules/hyperframes/dist/hyperframe.runtime.iife.js');
    if (fs.existsSync(f)) { file = f; break; }
    if (path.dirname(d) === d) break;
  }
  let pj = '';
  try { pj = fs.readFileSync(path.join(root, 'package.json'), 'utf8'); } catch (e) { /* none */ }
  const ver = (/hyperframes@(\d[\w.-]*)/.exec(pj) || /"hyperframes"\s*:\s*"[\^~]?(\d[\w.-]*)"/.exec(pj) || [])[1];
  const tag = /<[^>]*data-composition-id\s*=[^>]*>/.exec(html)[0];
  const num = (k) => { const m = new RegExp(`data-${k}\\s*=\\s*["']?([\\d.]+)`).exec(tag); return m ? Number(m[1]) : undefined; };
  return { file, url: `https://cdn.jsdelivr.net/npm/hyperframes${ver ? '@' + ver : ''}/dist/hyperframe.runtime.iife.js`, width: num('width'), height: num('height'), duration: num('duration') };
}

// ---------------------------------------------------------------- remotion
// A Remotion project -> <out>/index.html: @remotion/player's Thumbnail draws any frame in the page DOM (no Remotion
// CLI or webpack). The page lists every <Composition> (window.__compositions: id, size, fps, frames) and draws the
// one window.__selectComposition(id) picks with window.renderAt(t). Needs remotion, @remotion/player and react in
// the project's node_modules (or one up the folder tree, as Node resolves them).
export async function bundleRemotion(project, out) {
  const esbuild = await import('esbuild');
  fs.mkdirSync(out, { recursive: true });
  const files = ownFiles(fs.existsSync(path.join(project, 'src')) ? path.join(project, 'src') : project).filter((f) => /\.(tsx|jsx|ts|js)$/.test(f));
  const root = files.sort().find((f) => /<Composition\b/.test(fs.readFileSync(f, 'utf8')));
  if (!root) throw new Error(`${project}: no <Composition> found`);
  const entry = path.join(out, 'entry.tsx');
  fs.writeFileSync(entry, `import React from "react";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { Thumbnail } from "@remotion/player";
import { Internals } from "remotion";
import * as R from ${JSON.stringify(root)};
// The composition list: call the root component and walk the elements it returns.
const rootFn = (Object.entries(R).find(([k, v]) => typeof v === "function" && /root/i.test(k)) || Object.entries(R).find(([, v]) => typeof v === "function"))[1];
const comps: any[] = [];
(function walk(el: any) {
  if (!el || typeof el !== "object") return;
  if (Array.isArray(el)) return el.forEach(walk);
  const p = el.props || {};
  if (p.component && p.durationInFrames) comps.push(p);
  else if (p.component && p.id && p.width && p.height) comps.push({ ...p, durationInFrames: 1, fps: p.fps || 30 }); // <Still>: one frame
  else if (typeof el.type === "function" && el.type !== rootFn && !p.component) { try { walk(el.type(p)); } catch (e) {} }
  walk(p.children);
})(rootFn({}));
(window as any).__compositions = comps.map((x) => ({ id: x.id, width: x.width, height: x.height, fps: x.fps, durationInFrames: x.durationInFrames }));
let c = comps[0];
// a Thumbnail mutes all its media; unmuted here, so the capture hears the composition's own muted / volume
const MV = (Internals as any)?.MediaVolumeContext;
const unmute = (Comp: any) => MV ? (p: any) => <MV.Provider value={{ playerMuted: false, mediaMuted: false, mediaVolume: 1 }}><Comp {...p} /></MV.Provider> : Comp;
let Unmuted = unmute(c.component);
const el = document.getElementById("root")!;
const root = createRoot(el);
(window as any).__selectComposition = (id: string) => {
  c = comps.find((x) => x.id === id) || c;
  Unmuted = unmute(c.component);
  el.style.width = c.width + "px"; el.style.height = c.height + "px";
  (window as any).__composition = { id: c.id, width: c.width, height: c.height, fps: c.fps, durationInFrames: c.durationInFrames };
};
(window as any).renderAt = (t: number) => new Promise<void>((res) => {
  const f = Math.max(0, Math.min(c.durationInFrames - 1, Math.round(t * c.fps)));
  flushSync(() => root.render(<Thumbnail component={Unmuted} compositionWidth={c.width} compositionHeight={c.height} frameToDisplay={f}
    durationInFrames={c.durationInFrames} fps={c.fps} inputProps={c.defaultProps || {}} style={{ width: c.width, height: c.height }} />));
  // the capture owns the page clock (timers / rAF are virtual): render synchronously, resolve at once
  res();
});
`);
  // packages resolve from the project's node_modules, then each one up the folder tree (Node's lookup)
  const nodePaths = [];
  for (let d = path.resolve(project); ; d = path.dirname(d)) { nodePaths.push(path.join(d, 'node_modules')); if (path.dirname(d) === d) break; }
  await esbuild.build({ entryPoints: [entry], bundle: true, outfile: path.join(out, 'bundle.js'), format: 'iife', jsx: 'automatic',
    nodePaths, absWorkingDir: project, logLevel: 'error', define: { 'process.env.NODE_ENV': '"production"' },
    loader: { '.png': 'dataurl', '.jpg': 'dataurl', '.svg': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl' } });
  const page = path.join(out, 'index.html');
  // Remotion's own page sets `* { box-sizing: border-box }` (makeDefaultPreviewCSS), so padding sits inside the box
  fs.writeFileSync(page, '<!doctype html><html><head><meta charset="utf-8"/><style>*{box-sizing:border-box}html,body{margin:0;background:#000;overflow:hidden}</style></head><body><div id="root"></div><script src="bundle.js"></script></body></html>');
  return page;
}

// ---------------------------------------------------------------- lottie
// A Lottie animation: a Bodymovin JSON file (v, fr, ip, op, w, h, layers) among the folder's own files; the one with
// the most layers when there are several.
export function lottieOf(dir, files = ownFiles(dir)) {
  let best = null;
  for (const f of files) {
    if (!/\.json$/i.test(f) || /(^|\/)(package(-lock)?|tsconfig|capture|source)\.json$/i.test(f) || fs.statSync(f).size > 64 << 20) continue;
    let j;
    try { j = readJson(f); } catch (e) { continue; }
    if (!j || !Array.isArray(j.layers) || !(j.fr > 0) || !(j.w > 0) || !(j.h > 0) || typeof j.op !== 'number' || j.v === undefined) continue;
    if (!best || j.layers.length > best.n) best = { f, n: j.layers.length };
  }
  return best && best.f;
}
// The Lottie animation -> <out>/index.html: drawn by lottie-web's own SVG renderer (the project's installed
// lottie-web, else the npm CDN), the same player and settings an agent's render script uses. renderAt(t) shows
// frame t * fr (clamped to the last frame: op is exclusive). window.__lottieInfo = { width, height, fps, frames }.
export function prepareLottie(d, out) {
  fs.mkdirSync(out, { recursive: true });
  const data = fs.readFileSync(d.file, 'utf8');
  let player = 'https://cdn.jsdelivr.net/npm/lottie-web@' + (String(deps(d.root)['lottie-web'] || '5.12.2').replace(/^[\^~>=\s]+/, '')) + '/build/player/lottie_svg.min.js';
  try {
    fs.copyFileSync(createRequire(path.join(d.root, 'package.json')).resolve('lottie-web/build/player/lottie_svg.min.js'), path.join(out, 'lottie_svg.min.js'));
    player = 'lottie_svg.min.js';
  } catch (e) { /* not installed next to the project: the CDN */ }
  fs.writeFileSync(path.join(out, 'animation.json'), data);
  const j = JSON.parse(data);
  const page = path.join(out, 'index.html');
  fs.writeFileSync(page, `<!doctype html><html><head><meta charset="utf-8"/><style>html,body{margin:0;padding:0;background:#000;overflow:hidden}#stage{width:${j.w}px;height:${j.h}px}</style></head><body><div id="stage"></div>
<script src="${player}"></script>
<script>
(function () {
  var data = ${data.trim()};
  var a = lottie.loadAnimation({ container: document.getElementById('stage'), renderer: 'svg', loop: false, autoplay: false, animationData: data, rendererSettings: { preserveAspectRatio: 'xMidYMid meet' } });
  var last = data.op - data.ip - 0.001;
  window.__lottieInfo = { width: data.w, height: data.h, fps: data.fr, frames: data.op - data.ip };
  // lottie-web measures fonts with off-screen probe text ('giItT1WQy@!-/#') it removes on a timer: not part of the picture
  var hideProbes = function () { for (var n of document.body.children) if (n.id !== 'stage' && n.tagName !== 'SCRIPT') n.style.display = 'none'; };
  window.renderAt = function (t) { hideProbes(); a.goToAndStop(Math.max(0, Math.min(t * data.fr, last)), true); };
  window.renderAt(0);
})();
</script></body></html>`);
  return page;
}

// ---------------------------------------------------------------- motion canvas / revideo
// A Motion Canvas project (or Revideo, its fork: same layout under @revideo/*) -> <out>/index.html: the project file
// (src/project.ts, `makeProject({scenes})`) bundled the way its Vite plugin would (`./x?scene` imports, `.meta`
// files read, never written), bootstrapped, and drawn by the framework's own Renderer.renderFrame(settings, t) onto
// its canvas, shown full size. window.__mcInfo = { width, height, fps, frames } from the project's own settings.
export function motionCanvasOf(dir) {
  const d = deps(dir);
  return d['@motion-canvas/core'] ? '@motion-canvas' : d['@revideo/core'] ? '@revideo' : null;
}
export async function bundleMotionCanvas(project, out, scope) {
  const esbuild = await import('esbuild');
  fs.mkdirSync(out, { recursive: true });
  const files = ownFiles(fs.existsSync(path.join(project, 'src')) ? path.join(project, 'src') : project).filter((f) => /\.(tsx|ts|jsx|js)$/.test(f));
  const entryFile = files.find((f) => /(^|\/)project\.(tsx?|jsx?)$/.test(f) && /makeProject\s*\(/.test(fs.readFileSync(f, 'utf8')))
    || files.find((f) => /makeProject\s*\(/.test(fs.readFileSync(f, 'utf8')));
  if (!entryFile) throw new Error(`${project}: no makeProject() found`);
  const name = path.parse(entryFile).name;
  const metaOf = (file) => { try { return fs.readFileSync(file, 'utf8'); } catch (e) { return '{"version":0}'; } };
  const metaModule = (file) => `import {MetaFile} from '${scope}/core'; const meta = new MetaFile(${JSON.stringify(path.parse(file).name)}, false); meta.loadData(${metaOf(file)}); export default meta;`;
  const plugin = { name: 'motion-canvas', setup(b) {
    b.onResolve({ filter: /[?&]scene\b/ }, (a) => ({ path: path.resolve(a.resolveDir, a.path.split('?')[0]), namespace: 'mc-scene' }));
    b.onLoad({ filter: /.*/, namespace: 'mc-scene' }, (a) => {
      const base = ['.tsx', '.ts', '.jsx', '.js', ''].map((e) => a.path + e).find((f) => fs.existsSync(f) && fs.statSync(f).isFile());
      const n = path.parse(a.path).name.replace(/\.(tsx?|jsx?)$/, '');
      return { resolveDir: path.dirname(a.path), loader: 'ts', contents: `import {ValueDispatcher} from '${scope}/core';
import metaFile from ${JSON.stringify(path.join(path.dirname(a.path), n + '.meta'))};
import description from ${JSON.stringify(base)};
description.name = ${JSON.stringify(n)};
metaFile.attach(description.meta);
description.onReplaced ??= new ValueDispatcher(description.config);
export default description;` };
    });
    b.onResolve({ filter: /\.meta$/ }, (a) => ({ path: path.resolve(a.resolveDir, a.path), namespace: 'mc-meta' }));
    b.onLoad({ filter: /.*/, namespace: 'mc-meta' }, (a) => ({ resolveDir: path.dirname(a.path), loader: 'js', contents: metaModule(a.path) }));
    b.onResolve({ filter: /^virtual:settings\.meta$/ }, () => ({ path: 'settings', namespace: 'mc-settings' }));
    b.onLoad({ filter: /.*/, namespace: 'mc-settings' }, () => ({ resolveDir: project, loader: 'js', contents: metaModule('/settings') }));
  } };
  const entry = path.join(out, 'entry.ts');
  // Motion Canvas: the Vite plugin's bootstrap (settings from project.meta); Revideo: makeProject() is the project
  const head = scope === '@motion-canvas' ? `import {bootstrap, Renderer, Vector2} from '${scope}/core';
import config from ${JSON.stringify(entryFile)};
import metaFile from ${JSON.stringify(path.join(path.dirname(entryFile), name + '.meta'))};
import settings from 'virtual:settings.meta';
const project: any = bootstrap(${JSON.stringify(name)}, {core: '', two: null, ui: null, vitePlugin: null} as any, [], config as any, metaFile, settings);
const s: any = { ...project.meta.getFullRenderingSettings() };
` : `import {Renderer, Vector2} from '${scope}/core';
import config from ${JSON.stringify(entryFile)};
const project: any = config;
const s: any = { ...project.settings.shared, ...project.settings.rendering };
`;
  fs.writeFileSync(entry, `${head}const renderer: any = new Renderer(project);
s.size = new Vector2(s.size); s.resolutionScale = 1;
const W = Math.round(s.size.x), H = Math.round(s.size.y);
const canvas = renderer.stage.finalBuffer;
canvas.style.width = W + 'px'; canvas.style.height = H + 'px'; canvas.style.display = 'block';
document.body.appendChild(canvas);
(window as any).__mcReady = (async () => {
  // measuring the scenes yields to a zero-delay setTimeout: the browser's own here (a capture's clock is virtual)
  const w: any = window, virtualTimeout = w.setTimeout;
  if (w.__capRealTimeout) w.setTimeout = w.__capRealTimeout;
  try {
    renderer.stage.configure(s);
    renderer.playback.fps = s.fps;
    await renderer.reloadScenes(s);
    await renderer.playback.recalculate();
  } finally { w.setTimeout = virtualTimeout; }
  w.__mcInfo = { width: W, height: H, fps: s.fps, frames: renderer.playback.duration };
  await renderer.renderFrame(s, 0);
})();
(window as any).renderAt = async (t: number) => { await renderer.renderFrame(s, t); };
// the editor's converter re-runs this page drawing straight onto the visible canvas (its draw calls = the shapes)
(window as any).__mcRenderer = renderer;
`);
  const nodePaths = [];
  for (let d = path.resolve(project); ; d = path.dirname(d)) { nodePaths.push(path.join(d, 'node_modules')); if (path.dirname(d) === d) break; }
  await esbuild.build({ entryPoints: [entry], bundle: true, outfile: path.join(out, 'bundle.js'), format: 'esm', target: 'es2022', jsx: 'automatic',
    jsxImportSource: scope + '/2d/lib', nodePaths, absWorkingDir: project, logLevel: 'error', plugins: [plugin],
    define: { 'import.meta.hot': 'undefined', 'process.env.NODE_ENV': '"production"' },
    loader: { '.png': 'dataurl', '.jpg': 'dataurl', '.svg': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.glsl': 'text', '.wav': 'dataurl', '.mp3': 'dataurl' } });
  const page = path.join(out, 'index.html');
  fs.writeFileSync(page, '<!doctype html><html><head><meta charset="utf-8"/><style>html,body{margin:0;background:#000;overflow:hidden}</style></head><body><script type="module" src="bundle.js"></script></body></html>');
  return page;
}

// Which composition to capture: the id asked for (--composition), else the one named like the capture (--name),
// else the only one. Several and none named: an error that lists them.
export function pickComposition(list, want, name) {
  if (!list.length) throw new Error('the Remotion project registers no <Composition>');
  const ids = list.map((c) => c.id).join(', ');
  if (want) { const c = list.find((x) => x.id === want); if (!c) throw new Error(`no composition "${want}" (compositions: ${ids})`); return c; }
  const named = list.find((x) => x.id === name);
  if (named) return named;
  if (list.length === 1) return list[0];
  throw new Error(`the project has ${list.length} compositions (${ids}): pass --composition <id>`);
}

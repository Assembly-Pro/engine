// Capture: run an agent's HTML page once with a virtual clock and record every frame's draw state (each painted
// element as a flat record keyed by a stable element id: its DOM path), plus one still of each raster element.
// The output (capture.json) is the one capture format: native replay (replay.mjs) reads it, and so does a full
// editable converter. source.json keeps the link to the agent's code (path + sha256).
// Code graphics that are not pages go through sources.mjs into the same format (capture.json `route`):
// a Node canvas module (draw calls + pixels per frame), a Node module returning SVG per frame (captured as a
// page of those SVGs), a Remotion project (drawn by Remotion's player in a page), a Motion Canvas / Revideo project
// (drawn by its own renderer in a page), a Lottie animation (lottie-web's SVG renderer in a page), an Elm worker /
// PostScript program / Manim render script / ffmpeg drawbox-drawtext graph (their SVG per frame), a folder of PNG frames (pixels only). `route` is 'page' otherwise (a HyperFrames page runs inside its runtime).
// usage: node capture.mjs <page.html | url | module.js | folder> <outDir> --seconds D [--start S] [--fps 30]
//          [--size 1920x1080] [--name N] [--control auto|clock|gsap|hyperframes|fn:<name>|expr:<js>] [--unit s|frame|ms]
//          [--refs N] [--composition ID]
// A Remotion project: the composition --composition names (else the one called --name, else the only one); its own
// size, fps and length are used (--fps / --seconds still override the fps and length). A Motion Canvas / Revideo
// project likewise uses its own settings; a HyperFrames root its data-width / data-height / data-duration.
// Time control (auto): a page function renderAt/seek/__seek/setTime/renderFrame/render(t) that takes the time, else
// the HyperFrames runtime (renderSeek), else GSAP's global timeline, else the virtual clock (rAF, timers, Date,
// performance.now, CSS and Web Animations).
// --refs N also saves N reference stills of the page itself (ref_<i>.png, times in capture.json `ctimes`).
// Page sound (<audio> / <video>, Remotion's <Audio>) becomes capture.json `audio`: clips at their page time with
// their media in-point, length, volume and rate, each source file saved once as audio_<n>.<ext> (audio.mjs).
import fs from 'fs';
import path from 'path';
import crypto from 'crypto';
import os from 'os';
import { pathToFileURL } from 'url';
import { detectSource, sourceOf, captureCanvasNode, captureFrames, prepareSvgFrames, prepareLottie, bundleRemotion, pickComposition, hyperframesOf, bundleMotionCanvas, fontLibrary } from './sources.mjs';
import { audioClips } from './audio.mjs';
import { finishNoBrowser } from './nbpost.mjs';

const here = path.dirname(new URL(import.meta.url).pathname);
const argv = process.argv.slice(2);
const pos = [], opt = {};
for (let i = 0; i < argv.length; i++) {
  if (argv[i].startsWith('--')) opt[argv[i].slice(2)] = argv[++i];
  else pos.push(argv[i]);
}
const [input, outArg] = pos;
let seconds = Number(opt.seconds);
const isUrl = /^[a-z]+:\/\//i.test(input || '');
const kind = !input || isUrl ? { route: 'page' } : detectSource(input);
const hf = kind.route === 'page' && kind.page ? hyperframesOf(kind.page) : null;
// PNG frames: the files are the length (one per frame at --fps)
if (kind.route === 'frames' && !(seconds > 0)) seconds = kind.files.length / Number(opt.fps || 30);
if (hf && !(seconds > 0) && hf.duration > 0) seconds = hf.duration;
if (hf && !opt.size && hf.width > 0 && hf.height > 0) opt.size = `${hf.width}x${hf.height}`;
// a Remotion composition knows its own length (a HyperFrames root its data-duration)
if (!input || !outArg || !(seconds > 0 || kind.route === 'remotion' || kind.route === 'motion-canvas' || kind.route === 'lottie')) { console.error('usage: node capture.mjs <page.html|url> <outDir> --seconds D [--start S] [--fps 30] [--size WxH] [--name N] [--control c] [--unit s|frame|ms] [--refs N] [--composition ID]'); process.exit(2); }
let [W, H] = (opt.size || opt['default-size'] || '1920x1080').split('x').map(Number); // --default-size: the target sequence's (from `replay`)
let fps = Number(opt.fps || 30), sampleFps = fps;
const t0 = Number(opt.start || 0);
let t1 = t0 + seconds;
const id = opt.name || path.basename(isUrl ? new URL(input).pathname : input).replace(/\.[^.]*$/, '') || 'Captured graphic';
const outDir = path.resolve(outArg);
fs.mkdirSync(outDir, { recursive: true });
const sc = { control: opt.control, timeUnit: opt.unit };

const started = Date.now();
// reference still times (--refs N), on the frame grid like the engine renders
const nC = Number(opt.refs || 0);
const refTimes = () => Array.from({ length: nC }, (_, i) => Math.round(+(t0 + (t1 - t0) * (i + 0.5) / nC).toFixed(3) * fps) / fps);
let ctimes = refTimes();
let src = isUrl ? input : kind.page;
if (kind.route === 'canvas-node') {
  // no browser: the module runs here, against a recording canvas
  const r = captureCanvasNode(kind, outDir, { W, H, fps, t0, t1, id, ctimes });
  const source = { ...sourceOf(kind), ...(t0 ? { start: t0 } : {}) };
  fs.writeFileSync(path.join(outDir, 'source.json'), JSON.stringify(source));
  const cap = { format: 'appa-capture-1', route: kind.route, id, source, webFonts: [], W, H, fps, sampleFps: fps, t0, t1, control: 'fn:' + kind.entry, unit: 's', ctimes,
    bg: r.bg, flags: [], rasters: r.rasters, logs: [], scene: r.scene, draw: r.draw, frames: r.frames, ms: { total: Date.now() - started } };
  fs.writeFileSync(path.join(outDir, 'capture.json'), JSON.stringify(cap));
  console.log(JSON.stringify({ id, route: kind.route, control: cap.control, frames: r.frames.length, ops: r.ops, ms: cap.ms }));
  process.exit(0);
}
if (kind.route === 'frames') {
  // no browser, nothing to record but pixels: an image sequence (the editor labels it "Not editable yet")
  const r = captureFrames(kind, outDir, { W, H, fps, t0, t1, ctimes });
  fs.writeFileSync(path.join(outDir, 'source.json'), JSON.stringify(r.source));
  const cap = { format: 'appa-capture-1', route: kind.route, id, source: r.source, webFonts: [], W, H, fps, sampleFps: fps, t0, t1, control: 'frames', unit: 's', ctimes,
    bg: r.bg, flags: ['PNG frames (pixels only)'], rasters: r.rasters, logs: [], frames: r.frames, ms: { total: Date.now() - started } };
  fs.writeFileSync(path.join(outDir, 'capture.json'), JSON.stringify(cap));
  console.log(JSON.stringify({ id, route: kind.route, control: cap.control, frames: r.frames.length, ms: cap.ms }));
  process.exit(0);
}
// No browser: a local HTML or SVG page is recorded by the engine's own HTML renderer (appa-nobrowser: Blitz + Boa,
// the same virtual clock and capture-page.js), into the same capture.json. It says when a page uses something it
// does not support (canvas, video, CSS 3D...) and the browser below records it instead. APPA_NOBROWSER=0 turns it
// off; APPA_NOBROWSER_BIN names the renderer (default: bin/appa-nobrowser next to these tools).
// Facts about the picture under the page from the engine (`--face x0,y0,x1,y1`, `--front ...`, page pixels): CSS
// variables `--face-left|top|right|bottom|width|height` on :root and `window.assembly.face` (the same as appa-nobrowser)
const facts = ['face', 'front'].map((k) => [k, String(opt[k] || '').split(',').map(Number)]).filter(([, b]) => b.length === 4 && b.every(Number.isFinite) && b[0] < b[2] && b[1] < b[3]);
// `window.assembly.seconds` (how long the page plays) and `.times` (`--page-times` from the engine's `page times=`)
let pageTimes = null;
try { pageTimes = opt['page-times'] ? JSON.parse(opt['page-times']) : null; } catch (e) { pageTimes = null; }
const nbBin = process.env.APPA_NOBROWSER_BIN || path.join(here, 'bin', 'appa-nobrowser');
// why the no-browser renderer did not record this page (kept in capture.json flags); APPA_NOBROWSER_WHY: the engine
// already tried its built-in renderer and sends the page here with the reason
let nbFallback = process.env.APPA_NOBROWSER_WHY ? `no-browser renderer: ${process.env.APPA_NOBROWSER_WHY} (recorded with the browser)` : null;
if (kind.route === 'page' && !isUrl && process.env.APPA_NOBROWSER !== '0' && fs.existsSync(nbBin) && (!opt.unit || opt.unit === 's')) {
  const { spawnSync } = await import('child_process');
  const args = [path.resolve(src), outDir, '--capture', '--seconds', String(seconds), '--start', String(t0), '--fps', String(fps), '--size', `${W}x${H}`,
    '--capture-page', path.join(here, 'capture-page.js'), '--refs', String(nC),
    '--cache', process.env.APPA_NOBROWSER_CACHE || path.join(os.homedir(), '.cache', 'assembly-pro', 'web'), ...(sc.control ? ['--control', sc.control] : []),
    ...facts.flatMap(([k, b]) => [`--${k}`, b.join(',')]), ...(pageTimes ? ['--page-times', JSON.stringify(pageTimes)] : [])];
  const r = spawnSync(nbBin, args, { encoding: 'utf8', maxBuffer: 64 << 20 });
  if (r.status === 0 && fs.existsSync(path.join(outDir, 'capture.json'))) {
    console.log(JSON.stringify(finishNoBrowser(outDir, src, id, t0)));
    process.exit(0);
  }
  const why = ((r.stderr || '').match(/unsupported: (.*)/) || [])[1] || (r.error ? String(r.error.message) : `exit ${r.status}`);
  console.error(`no-browser renderer: ${why}; recording with the browser instead`);
  nbFallback = `no-browser renderer: ${why} (recorded with the browser)`;
  for (const f of ['capture.json', 'media.json', 'nobrowser-stats.json']) fs.rmSync(path.join(outDir, f), { force: true });
  for (const f of fs.readdirSync(outDir)) if (/^(flat_\d+_\d+|frames_\d+_\d+|raster_\d+|ref_\d+)\.png$/.test(f)) fs.rmSync(path.join(outDir, f), { force: true });
}
if (kind.route === 'svg-frames') { src = await prepareSvgFrames(kind, outDir, { fps, t0, t1, W, H }); sc.control = sc.control || 'fn:renderAt'; }
if (kind.route === 'remotion') { src = await bundleRemotion(kind.root, path.join(outDir, 'page')); sc.control = sc.control || 'fn:renderAt'; }
if (kind.route === 'lottie') { src = prepareLottie(kind, path.join(outDir, 'page')); sc.control = sc.control || 'fn:renderAt'; }
if (kind.route === 'motion-canvas') { src = await bundleMotionCanvas(kind.root, path.join(outDir, 'page'), kind.scope); sc.control = sc.control || 'fn:renderAt'; }
let composition = null, compositions;
// WebGL on the software rasterizer: the same pixels on every machine, with or without a GPU
const { chromium } = await import('playwright'); // only when the browser records (the no-browser renderer above did not)
const browser = await chromium.launch({ args: ['--use-angle=swiftshader', '--enable-unsafe-swiftshader', '--ignore-gpu-blocklist'] });
const page = await browser.newPage({ viewport: { width: W, height: H }, deviceScaleFactor: 1 });
await page.addInitScript({ path: path.join(here, 'capture-page.js') });
await page.addInitScript(([s, t]) => { window.assembly = Object.assign(window.assembly || {}, t ? { seconds: s, times: t } : { seconds: s }); }, [seconds, pageTimes]);
if (facts.length) {
  await page.addInitScript((facts) => {
    window.assembly = Object.assign(window.assembly || {}, Object.fromEntries(facts));
    const put = () => { for (const [k, [x0, y0, x1, y1]] of facts) for (const [n, v] of [['left', x0], ['top', y0], ['right', x1], ['bottom', y1], ['width', x1 - x0], ['height', y1 - y0]]) document.documentElement.style.setProperty(`--${k}-${n}`, `${v}px`); };
    if (document.documentElement) put();
    document.addEventListener('DOMContentLoaded', put);
  }, facts);
}
const logs = [];
page.on('console', (m) => { if (m.type() === 'error') logs.push(m.text()); });
page.on('pageerror', (e) => logs.push(String(e)));
// A local page is served from its own folder over http (http://page.local/...), the way it runs on a dev server:
// browsers refuse module scripts, fetch() and loaders on file:// pages. Other URLs (CDNs) load as usual.
let url = isUrl ? src : pathToFileURL(path.resolve(src)).href;
let localFile = () => null; // a served path -> the file on disk
const svgDoc = !isUrl && /\.svg$/i.test(src || '');
if (!isUrl) {
  const root = path.dirname(path.resolve(src));
  // a Remotion project's staticFile() paths are served from its public/ folder
  const roots = [root, ...(kind.route === 'remotion' ? [path.join(kind.root, 'public')] : [])];
  const types = { '.html': 'text/html', '.htm': 'text/html', '.js': 'text/javascript', '.mjs': 'text/javascript', '.json': 'application/json', '.css': 'text/css', '.svg': 'image/svg+xml', '.png': 'image/png', '.jpg': 'image/jpeg', '.jpeg': 'image/jpeg', '.webp': 'image/webp', '.gif': 'image/gif', '.wasm': 'application/wasm', '.woff2': 'font/woff2', '.woff': 'font/woff', '.ttf': 'font/ttf', '.otf': 'font/otf', '.mp4': 'video/mp4', '.webm': 'video/webm', '.mp3': 'audio/mpeg', '.wav': 'audio/wav' };
  const isFile = (f) => fs.existsSync(f) && fs.statSync(f).isFile();
  localFile = (rel) => { for (const r of roots) { const f = path.join(r, rel); if (f.startsWith(r + path.sep) && isFile(f)) return f; } return null; };
  const serve = (route, file) => route.fulfill({ body: fs.readFileSync(file), contentType: types[path.extname(file).toLowerCase()] || 'application/octet-stream' });
  let deps = {};
  try { const pj = JSON.parse(fs.readFileSync(path.join(root, 'package.json'), 'utf8')); deps = { ...pj.devDependencies, ...pj.dependencies }; } catch (e) { /* no package.json */ }
  await page.route('http://page.local/**', async (route) => {
    const rel = decodeURIComponent(new URL(route.request().url()).pathname);
    const file = path.join(root, rel);
    if (hf && rel === '/__appa/hyperframes-runtime.js') {
      if (hf.file) return serve(route, hf.file);
      try { const response = await route.fetch({ url: hf.url }); if (response.ok()) return route.fulfill({ response }); } catch (e) { /* offline */ }
      console.error(`HyperFrames runtime not found (install hyperframes next to the project, or go online for ${hf.url})`);
      return route.fulfill({ status: 404, body: '' });
    }
    if (svgDoc && file === path.resolve(src)) {
      // an SVG file runs as an SVG document, where the capture's page script never runs: it is shown inline in a
      // page served from the SVG's own folder (relative references still resolve), its SMIL clock seeked as usual
      const svg = fs.readFileSync(file, 'utf8').replace(/<\?xml[^>]*\?>/, '').replace(/<!DOCTYPE[^>]*>/i, '');
      return route.fulfill({ body: `<!doctype html><html><head><meta charset="utf-8"><style>html,body{margin:0}svg{display:block}</style></head><body>${svg}</body></html>`, contentType: 'text/html' });
    }
    if (hf && file === path.resolve(src)) {
      // the HyperFrames runtime runs before the page's own scripts (they register into window.__timelines)
      const html = fs.readFileSync(file, 'utf8');
      const tag = '<script src="/__appa/hyperframes-runtime.js"></script>';
      return route.fulfill({ body: /<head[^>]*>/i.test(html) ? html.replace(/<head[^>]*>/i, (m) => m + tag) : tag + html, contentType: 'text/html' });
    }
    const lf = localFile(rel);
    if (lf) return serve(route, lf);
    // a package the page imports from ./node_modules that is not installed next to it: the nearest
    // node_modules up the folder tree (as Node resolves it), else the package from the npm CDN
    const nm = /\/node_modules\/((?:@[^/]+\/)?[^/]+)\/(.*)$/.exec(rel);
    if (nm) {
      for (let d = root; ; d = path.dirname(d)) {
        const f = path.join(d, 'node_modules', nm[1], nm[2]);
        if (isFile(f)) return serve(route, f);
        if (path.dirname(d) === d) break;
      }
      const ver = String(deps[nm[1]] || '').replace(/^[\^~>=\s]+/, '');
      try {
        const response = await route.fetch({ url: `https://cdn.jsdelivr.net/npm/${nm[1]}${ver ? '@' + ver : ''}/${nm[2]}` });
        if (response.ok()) return route.fulfill({ response });
      } catch (e) { /* offline */ }
    }
    return route.fulfill({ status: 404, body: '' });
  });
  url = 'http://page.local/' + encodeURIComponent(path.basename(src));
  // the engine's own fonts, loaded only if the page uses them: a family the page names without loading it
  // (common in agent pages) lays out in the font the engine will draw, not the browser's fallback
  const lib = fontLibrary();
  await page.route('http://page.local/__appa/fonts/*', (route) => {
    const f = lib[Number(new URL(route.request().url()).pathname.split('/').pop())];
    return f ? serve(route, f.file) : route.fulfill({ status: 404, body: '' });
  });
  await page.addInitScript((faces) => {
    const ours = window.__capLibFaces = new WeakSet();
    for (const [i, f] of faces.entries()) { try { const ff = new FontFace(f.family, `url(http://page.local/__appa/fonts/${i})`, { weight: String(f.weight), style: f.style }); ours.add(ff); document.fonts.add(ff); } catch (e) { /* */ } }
  }, lib.map(({ family, weight, style }) => ({ family, weight, style })));
}
await page.goto(url, { waitUntil: 'load' });
if (kind.route === 'remotion') {
  // the composition's own size, fps and length
  compositions = await page.evaluate(() => window.__compositions || []);
  try { composition = pickComposition(compositions, opt.composition, opt.name); } catch (e) { console.error(e.message); await browser.close(); process.exit(2); }
  await page.evaluate((id) => { window.__selectComposition(id); return window.renderAt(0); }, composition.id);
  [W, H] = [composition.width, composition.height];
  await page.setViewportSize({ width: W, height: H });
  if (!opt.fps) fps = sampleFps = composition.fps;
  if (!(seconds > 0)) seconds = composition.durationInFrames / composition.fps;
  t1 = t0 + seconds;
  ctimes = refTimes();
}
if (kind.route === 'motion-canvas') {
  // the project's own size, fps and length (its settings / project.meta)
  await page.waitForFunction(() => window.__mcReady, null, { timeout: 30000 });
  await page.evaluate(() => window.__mcReady);
  const mc = await page.evaluate(() => window.__mcInfo);
  [W, H] = [mc.width, mc.height];
  await page.setViewportSize({ width: W, height: H });
  if (!opt.fps) fps = sampleFps = mc.fps;
  if (!(seconds > 0)) seconds = mc.frames / mc.fps;
  t1 = t0 + seconds;
  ctimes = refTimes();
}
if (kind.route === 'lottie') {
  // the animation's own size, fps and length
  const lt = await page.evaluate(() => window.__lottieInfo);
  [W, H] = [lt.width, lt.height];
  await page.setViewportSize({ width: W, height: H });
  if (!opt.fps) fps = sampleFps = lt.fps;
  if (!(seconds > 0)) seconds = lt.frames / lt.fps;
  t1 = t0 + seconds;
  ctimes = refTimes();
}
// loaders (models, textures, fonts by URL) finish before frame 0
await page.waitForLoadState('networkidle', { timeout: 15000 }).catch(() => {});
await page.evaluate(() => document.fonts.ready);
await page.evaluate(() => new Promise((r) => window.__capRealTimeout(r, 300)));
// the page's own web fonts (not the engine's, which the engine has)
const webFonts = await page.evaluate(() => [...new Set([...document.fonts].filter((f) => !window.__capLibFaces?.has(f)).map((f) => f.family.replace(/["']/g, '')))]);

// time control
const control = await page.evaluate((want) => {
  const fnNames = ['renderAt', 'seek', '__seek', 'setTime', 'renderFrame', 'render'];
  if (want && want !== 'auto') return want;
  // the page's own animation loop (a function it hands to requestAnimationFrame, or a no-argument `render()`)
  // is driven by the clock, not called as a time function
  const loop = (f) => window.__capIsLoop(f);
  for (const n of fnNames) if (typeof window[n] === 'function' && !loop(window[n]) && (n !== 'render' || window[n].length >= 1)) return 'fn:' + n;
  if (window.__player && typeof window.__player.renderSeek === 'function') return 'hyperframes'; // the HyperFrames runtime
  if (window.gsap) return 'gsap';
  return 'clock';
}, sc.control);
const unit = sc.timeUnit || 's'; // 's' or 'frame' or 'ms'

async function seek(t) {
  await page.evaluate(async ({ t, control, unit, fps }) => {
    const arg = unit === 'frame' ? Math.round(t * fps) : unit === 'ms' ? t * 1000 : t;
    if (control.startsWith('fn:')) { window.__capSetClock(t); const r = window[control.slice(3)](arg); if (r && r.then) await r; }
    else if (control === 'hyperframes') { window.__capSetClock(t); const r = window.__player.renderSeek(t); if (r && r.then) await r; }
    else if (control === 'gsap') { await window.__capAdvance(t); window.gsap.globalTimeline.pause(); window.gsap.globalTimeline.seek(t, false); }
    else if (control.startsWith('expr:')) { const f = new Function('t', control.slice(5)); const r = f(arg); if (r && r.then) await r; }
    else await window.__capAdvance(t);
    for (const a of document.getAnimations()) { try { a.pause(); a.currentTime = t * 1000; } catch (e) { /* */ } }
    for (const svg of document.querySelectorAll('svg')) { try { svg.pauseAnimations(); svg.setCurrentTime(t); } catch (e) { /* */ } } // SMIL
  }, { t, control, unit, fps });
}

const n = Math.round((t1 - t0) * sampleFps);
const frames = [];
// CSS 3D (perspective, preserve-3d, 3D matrices: CSS3DRenderer cards, flip cards) has no flat layer form:
// such a page is kept whole, one screenshot per frame, replayed as one full-frame image sequence
const whole = await page.evaluate(() => [...document.querySelectorAll('*')].some((el) => {
  const cs = getComputedStyle(el);
  return cs.perspective !== 'none' || cs.transformStyle === 'preserve-3d' || (cs.transform !== 'none' && !new DOMMatrixReadOnly(cs.transform).is2D);
}));
// canvases / videos: this frame's pixels each frame, one file per frame (an unchanged frame is a hard link to the
// one before: no extra disk; the engine wants a distinct file for every frame of a sequence)
const live = new Map(); // key -> { files: [file per frame index], last, lastFile, changed }
const flat = new Map(); // flat elements, same shape as `live`
const flags = new Set();
let bg = null;
const bgRuns = [];
const media = []; // per frame: the page's sound sources (capture-page.js __capMedia)
const tSnap = Date.now();
// reference stills of the page itself (for checking a replay against the original), shot as the frame loop passes
// their time: a page on the clock cannot be sent back in time afterwards
const refShot = async (j) => {
  await page.evaluate(() => new Promise((r) => window.__capRealTimeout(r, 30)));
  await page.screenshot({ path: path.join(outDir, `ref_${j}.png`), clip: { x: 0, y: 0, width: W, height: H } });
};
const refDone = new Set();
for (let i = 0; i < n; i++) {
  const t = +(t0 + i / sampleFps).toFixed(6);
  await seek(t);
  media.push(await page.evaluate(() => window.__capMedia()));
  for (let j = 0; j < ctimes.length; j++) if (!refDone.has(j) && Math.abs(ctimes[j] - t) < 0.5 / sampleFps) { await refShot(j); refDone.add(j); }
  if (whole) {
    const file = path.join(outDir, `frames_page_${String(i).padStart(5, '0')}.png`);
    await page.screenshot({ path: file, clip: { x: 0, y: 0, width: W, height: H } });
    frames.push({ t, items: [{ key: 'page|frames', k: 'raster', tag: 'page', w: W, h: H, m: [1, 0, 0, 1, 0, 0], op: 1, z: 1 }] });
    continue;
  }
  const s = await page.evaluate(() => window.__capSnap({}));
  s.flags.forEach((f) => flags.add(f));
  if (!bg) bg = { body: s.bodyBg, html: s.htmlBg, ...(s.bodyCovers ? { covers: true } : {}), ...(s.transparent ? { transparent: true } : {}) };
  // the page background over time (replay.mjs keys it): [frame, html, body, body covers the frame] where it changes
  const lastBg = bgRuns[bgRuns.length - 1];
  if (!lastBg || lastBg[1] !== s.htmlBg || lastBg[2] !== s.bodyBg || lastBg[3] !== s.bodyCovers) bgRuns.push([i, s.htmlBg, s.bodyBg, s.bodyCovers]);
  frames.push({ t, items: s.items });
  const grabs = await page.evaluate(() => window.__capGrab());
  for (const [key, data] of Object.entries(grabs)) {
    let L = live.get(key);
    if (!L) { L = { files: new Array(n).fill(null), last: null, lastFile: null, slot: live.size, changed: 0 }; live.set(key, L); }
    const file = path.join(outDir, `frames_${L.slot}_${String(i).padStart(5, '0')}.png`);
    if (data !== L.last) {
      fs.writeFileSync(file, Buffer.from(data.slice(data.indexOf(',') + 1), 'base64'));
      if (L.last !== null) L.changed++;
      L.last = data;
    } else {
      try { fs.linkSync(L.lastFile, file); } catch (e) { fs.copyFileSync(L.lastFile, file); }
    }
    L.lastFile = file;
    L.files[i] = file;
  }
  // flat elements (an effect replay cannot rebuild natively): this frame's look of each, in place, full frame
  for (const it of s.items) {
    if (it.tag !== 'flat') continue;
    let F = flat.get(it.key);
    if (!F) { F = { files: new Array(n).fill(null), last: null, lastFile: null, slot: flat.size, changed: 0 }; flat.set(it.key, F); }
    if (!(await page.evaluate((k) => window.__capIsolateFlat(k), it.key))) continue;
    const buf = await page.screenshot({ clip: { x: 0, y: 0, width: W, height: H }, omitBackground: true });
    await page.evaluate(() => window.__capUnisolateFlat());
    const file = path.join(outDir, `flat_${F.slot}_${String(i).padStart(5, '0')}.png`);
    if (!F.last || !buf.equals(F.last)) { fs.writeFileSync(file, buf); if (F.last) F.changed++; F.last = buf; }
    else { try { fs.linkSync(F.lastFile, file); } catch (e) { fs.copyFileSync(F.lastFile, file); } }
    F.lastFile = file; F.files[i] = file;
  }
}
const snapMs = Date.now() - tSnap;

for (let j = 0; j < ctimes.length; j++) if (!refDone.has(j)) { await seek(ctimes[j]); await refShot(j); } // outside the captured range

// raster fallbacks: isolate each raster element once (first frame it shows) and save its pixels
const rasterKeys = new Map(), rasterOp = new Map();
const rasterM = new Map();
frames.forEach((f) => f.items.forEach((it) => {
  if (!(it.k === 'raster' || it.k === 'img' || it.rasterBox || it.heavy) || it.tag === 'flat') return;
  if (it.heavy) {
    // heavy moving vector art: shoot it at its widest view (smallest scale) among clearly visible frames;
    // the converter then moves the still with the shape's matrix relative to that frame
    const det = Math.abs(it.m[0] * it.m[3] - it.m[1] * it.m[2]);
    const cur = rasterM.get(it.key);
    const score = (it.op > 0.5 ? 0 : 1e9) + det;
    if (!cur || score < cur.score - 1e-9) { rasterM.set(it.key, { score, m: it.m }); rasterKeys.set(it.key, f.t); }
    return;
  }
  if (!rasterKeys.has(it.key) || it.op > rasterOp.get(it.key) + 1e-6) { rasterKeys.set(it.key, f.t); rasterOp.set(it.key, it.op); } // most visible frame
}));
const rasters = {};
if (whole) {
  flags.add('css 3d (whole page as frames)');
  bg = await page.evaluate(() => ({ body: getComputedStyle(document.body).backgroundColor, html: getComputedStyle(document.documentElement).backgroundColor }));
  rasters['page|frames'] = { file: frames.length ? path.join(outDir, 'frames_page_00000.png') : null, box: [0, 0, W, H], clip: [0, 0, W, H], t: t0, frames: frames.map((_, i) => path.join(outDir, `frames_page_${String(i).padStart(5, '0')}.png`)) };
}
for (const [key, t] of rasterKeys) {
  await seek(t);
  const sel = key.split('|')[0];
  const file = path.join(outDir, 'raster_' + Object.keys(rasters).length + '.png');
  const boxMode = key.endsWith('|box');
  if (key.endsWith('|page-bg')) {
    // the page background on its own: every element hidden, html/body backgrounds kept
    await page.evaluate(() => { const st = document.createElement('style'); st.id = '__caprast'; st.textContent = 'body *{visibility:hidden!important}'; document.head.appendChild(st); });
    await page.screenshot({ path: file, clip: { x: 0, y: 0, width: W, height: H } });
    rasters[key] = { file, box: [0, 0, W, H], clip: [0, 0, W, H], t };
    await page.evaluate(() => document.getElementById('__caprast')?.remove());
    continue;
  }
  if (key.endsWith('|svg')) {
    // heavy svg shape: screenshot it in place (stage space, transforms kept), everything else hidden
    const ok = await page.evaluate((sel) => {
      const el = document.querySelector('[data-cap-heavy]') || null; void el;
      const all = document.body.getElementsByTagName('*');
      let target = null;
      for (const e of all) if (e instanceof SVGGraphicsElement && e.__capSig === sel) target = e;
      return !!target;
    }, sel);
    void ok;
    const file2 = path.join(outDir, 'raster_' + Object.keys(rasters).length + '.png');
    const got = await page.evaluate((key) => window.__capIsolateSvg(key), key);
    if (got) {
      await page.screenshot({ path: file2, clip: { x: 0, y: 0, width: W, height: H }, omitBackground: true });
      rasters[key] = { file: file2, box: [0, 0, W, H], clip: [0, 0, W, H], t, stage: true, m: rasterM.get(key) && rasterM.get(key).m };
    }
    await page.evaluate(() => window.__capUnisolate());
    continue;
  }
  const box = await page.evaluate(({ sel, boxMode }) => {
    // find element by signature path
    const find = (s) => { if (s.startsWith('#')) { const i = s.indexOf('>'); const base = document.getElementById((i < 0 ? s : s.slice(0, i)).slice(1)); return i < 0 ? base : walk(base, s.slice(i + 1)); } const i = s.indexOf('>'); return walk(document.body, s.slice(i + 1)); };
    function walk(node, rest) {
      if (!rest) return node;
      const parts = rest.split('>'); let cur = node;
      for (const p of parts) {
        const m = /^([a-z0-9-]+)(?:\.([^:]+))?(?::(\d+))?$/.exec(p); if (!m || !cur) return null;
        const [, tag, cls, idx] = m; let k = +(idx || 0); let found = null;
        for (const c of cur.children) { const c0 = ((c.getAttribute('class') || '').trim().split(/\s+/)[0] || ''); if (c.tagName.toLowerCase() === tag && c0 === (cls || '')) { if (k === 0) { found = c; break; } k--; } }
        cur = found;
      }
      return cur;
    }
    const el = find(sel);
    if (!el) return null;
    const st = document.createElement('style'); st.id = '__caprast';
    st.textContent = 'html,body{background:transparent!important}*{visibility:hidden!important}[data-cap-r],[data-cap-r] *{visibility:visible!important}[data-cap-r]{transform:none!important;opacity:1!important;filter:none!important;mix-blend-mode:normal!important}';
    if (boxMode) st.textContent += '[data-cap-r] *{visibility:hidden!important}';
    el.setAttribute('data-cap-r', '1');
    // ancestors: neutral opacity/transform so we get raw pixels in layout position
    for (let e = el.parentElement; e && e !== document.documentElement; e = e.parentElement) e.setAttribute('data-cap-ra', '1');
    st.textContent += '[data-cap-ra]{transform:none!important;opacity:1!important;filter:none!important;background:transparent!important;border-color:transparent!important;box-shadow:none!important}';
    document.head.appendChild(st);
    const b = el.getBoundingClientRect();
    return [b.left, b.top, b.width, b.height];
  }, { sel, boxMode });
  if (box && box[2] >= 1 && box[3] >= 1) {
    const clip = { x: Math.max(0, box[0]), y: Math.max(0, box[1]), width: Math.min(W, box[0] + box[2]) - Math.max(0, box[0]), height: Math.min(H, box[1] + box[3]) - Math.max(0, box[1]) };
    if (clip.width >= 1 && clip.height >= 1) {
      await page.screenshot({ path: file, clip, omitBackground: true });
      rasters[key] = { file, box, clip: [clip.x, clip.y, clip.width, clip.height], t };
    }
  }
  await page.evaluate(() => { document.getElementById('__caprast')?.remove(); document.querySelectorAll('[data-cap-r],[data-cap-ra]').forEach((e) => { e.removeAttribute('data-cap-r'); e.removeAttribute('data-cap-ra'); }); });
}
// page sound: <audio> / <video> runs as audio clips, each source file saved once as audio_<n>.<ext>
const audio = audioClips(media, frames.map((f) => f.t), sampleFps);
if (media.some((m) => m.webAudio)) flags.add('web audio (not captured)');
const saved = new Map();
for (const c of audio) {
  if (!saved.has(c.src)) saved.set(c.src, await saveMedia(c.src, path.join(outDir, 'audio_' + saved.size)));
  c.file = saved.get(c.src);
  if (!c.file) flags.add('audio source unreadable: ' + c.src.slice(0, 200));
}
async function saveMedia(src, base) {
  let ext = '';
  try { ext = path.extname(new URL(src).pathname).toLowerCase(); } catch (e) { /* */ }
  if (!/^\.[a-z0-9]{1,5}$/.test(ext)) ext = '';
  const local = src.startsWith('http://page.local/') && localFile(decodeURIComponent(new URL(src).pathname));
  if (local) {
    const file = base + ext;
    try { fs.linkSync(local, file); } catch (e) { fs.copyFileSync(local, file); }
    return file;
  }
  // anything else (data:, blob:, CDN): read through the page
  const got = await page.evaluate(async (src) => {
    try {
      const b = await (await fetch(src)).blob();
      return await new Promise((r) => { const fr = new FileReader(); fr.onload = () => r({ type: b.type, data: fr.result }); fr.readAsDataURL(b); });
    } catch (e) { return null; }
  }, src);
  if (!got || !got.data.includes(',')) return null;
  const types = { 'audio/mpeg': '.mp3', 'audio/wav': '.wav', 'audio/x-wav': '.wav', 'audio/wave': '.wav', 'audio/ogg': '.ogg', 'audio/webm': '.webm', 'audio/mp4': '.m4a', 'audio/aac': '.aac', 'audio/flac': '.flac', 'video/mp4': '.mp4', 'video/webm': '.webm', 'video/quicktime': '.mov' };
  const file = base + (ext || types[got.type.split(';')[0]] || '.bin');
  fs.writeFileSync(file, Buffer.from(got.data.slice(got.data.indexOf(',') + 1), 'base64'));
  return file;
}
await browser.close();
// a canvas or video whose pixels changed plays back as an image sequence (one file per frame, unchanged frames
// repeat the previous file); one that never changed keeps its single still
for (const [key, L] of live) {
  if (!L.changed) { L.files.filter(Boolean).forEach((f) => fs.rmSync(f, { force: true })); continue; }
  const first = L.files.find(Boolean);
  // frames where the element was not painted (hidden there anyway) link to the nearest file
  let near = first;
  const files = L.files.map((f, i) => {
    if (f) return (near = f);
    const file = path.join(outDir, `frames_${L.slot}_${String(i).padStart(5, '0')}.png`);
    try { fs.linkSync(near, file); } catch (e) { fs.copyFileSync(near, file); }
    return file;
  });
  const it = frames.flatMap((f) => f.items).find((x) => x.key === key);
  rasters[key] = { file: first, box: [0, 0, it.w, it.h], clip: [0, 0, it.w, it.h], t: t0, frames: files };
}
// flat elements: an image sequence in stage space (one still when it never changed)
for (const [key, F] of flat) {
  const first = F.files.find(Boolean);
  if (!first) continue;
  if (!F.changed) { F.files.forEach((f) => f && f !== first && fs.rmSync(f, { force: true })); rasters[key] = { file: first, box: [0, 0, W, H], clip: [0, 0, W, H], t: t0, stage: true }; continue; }
  let near = first;
  const files = F.files.map((f, i) => {
    if (f) return (near = f);
    const file = path.join(outDir, `flat_${F.slot}_${String(i).padStart(5, '0')}.png`);
    try { fs.linkSync(near, file); } catch (e) { fs.copyFileSync(near, file); }
    return file;
  });
  rasters[key] = { file: first, box: [0, 0, W, H], clip: [0, 0, W, H], t: t0, stage: true, frames: files };
}
const source = isUrl ? { url: src } : kind.route !== 'page' ? sourceOf(kind) : { path: path.resolve(src), sha256: crypto.createHash('sha256').update(fs.readFileSync(src)).digest('hex') };
// which graphic of that code this is (the engine replaces an earlier replay of the same one): the composition, the start
if (composition) source.composition = composition.id;
if (t0) source.start = t0;
fs.writeFileSync(path.join(outDir, 'source.json'), JSON.stringify(source));
if (nbFallback) flags.add(nbFallback);
if (bg && !whole && bgRuns.length > 1) bg.frames = bgRuns;
const cap = { format: 'appa-capture-1', route: kind.route, id, source, webFonts, W, H, fps, sampleFps, t0, t1, control, unit, ctimes, bg, flags: [...flags], rasters, logs: logs.slice(0, 20), ...(kind.route === 'svg-frames' ? { svg: 'svg' } : {}), ...(audio.length ? { audio: audio.filter((c) => c.file) } : {}), ...(composition ? { composition: composition.id, compositions } : {}), frames, ms: { total: Date.now() - started, snap: snapMs } };
fs.writeFileSync(path.join(outDir, 'capture.json'), JSON.stringify(cap));
console.log(JSON.stringify({ id, control, frames: frames.length, items0: frames[0]?.items.length, itemsMax: Math.max(...frames.map((f) => f.items.length)), flags: cap.flags, rasters: Object.keys(rasters).length, audio: audio.length, logs: logs.slice(0, 3), ms: cap.ms }));

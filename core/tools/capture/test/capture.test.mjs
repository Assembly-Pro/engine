// npm test   (needs `npm install` and Playwright's Chromium)
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'fs';
import os from 'os';
import path from 'path';
import { execFileSync } from 'child_process';
import { fitTrack } from '../densekeys.mjs';
import { framesOf, postscriptOf } from '../sources.mjs';

const here = path.dirname(new URL(import.meta.url).pathname);
const tools = path.join(here, '..');

test('dense keys: still values stay static, moving ones key every frame except inside held runs', () => {
  assert.deepEqual(fitTrack([0, 1, 2], [5, 5.1, 4.9], 1), { static: 5 });
  const r = fitTrack([0, 1, 2, 3, 4, 5], [0, 1, 1, 1, 1, 2], 0.5);
  assert.deepEqual(r.keys.map((k) => k[0]), [0, 1, 4, 5]);
  const v = fitTrack([0, 1, 2], [[0, 0], [3, 4], [6, 8]], [0.5, 0.5]);
  assert.deepEqual(v.keys, [[0, [0, 0]], [1, [3, 4]], [2, [6, 8]]]);
});

test('dense keys, linear: a steady move keeps its ends; every frame stays within a tenth of the tolerance', () => {
  const ts = [0, 1, 2, 3, 4, 5, 6];
  // a straight move, a hold, then a move back: the corners stay keys
  const r = fitTrack(ts, [[0, 0], [3, 4], [6, 8], [6, 8], [6, 8], [3, 4], [0, 0]], [0.5, 0.5], { linear: true });
  assert.deepEqual(r.keys, [[0, [0, 0]], [2, [6, 8]], [4, [6, 8]], [6, [0, 0]]]);
  // a jitter far smaller than the tolerance's tenth is on the line; a bigger one keeps its frame
  assert.deepEqual(fitTrack(ts, [0, 10, 20.04, 30, 40, 50, 60], 1, { linear: true }).keys.map((k) => k[0]), [0, 6]);
  assert.deepEqual(fitTrack(ts, [0, 10, 20.2, 30, 40, 50, 60], 1, { linear: true }).keys.map((k) => k[0]), [0, 2, 3, 6]);
  // values interpolated between the kept keys match every sampled frame within the bound
  const vals = ts.map((t) => Math.round(100 * Math.sin(t / 3)) / 10);
  const k = fitTrack(ts, vals, 0.75, { linear: true }).keys;
  ts.forEach((t, i) => {
    const b = k.findIndex((q) => q[0] >= t), a = Math.max(0, b - 1);
    const v = b === 0 || k[b][0] === t ? k[b][1] : k[a][1] + (k[b][1] - k[a][1]) * (t - k[a][0]) / (k[b][0] - k[a][0]);
    assert.ok(Math.abs(v - vals[i]) <= 0.075 + 1e-9, `frame ${i}: ${v} vs ${vals[i]}`);
  });
});

test('capture + replay: stable element ids, a key on every frame, the source link', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  const page = path.join(here, 'fixtures/slide.html');
  execFileSync('node', [path.join(tools, 'capture.mjs'), page, out, '--seconds', '1', '--fps', '10', '--size', '320x180', '--name', 'Slide'], { stdio: 'pipe' });
  const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
  assert.equal(cap.format, 'appa-capture-1');
  assert.equal(cap.frames.length, 10);
  const keys = (f) => f.items.map((i) => i.key).sort();
  assert.deepEqual(keys(cap.frames[0]), keys(cap.frames[9]), 'the same elements carry the same ids in every frame');
  const src = JSON.parse(fs.readFileSync(path.join(out, 'source.json'), 'utf8'));
  assert.equal(src.path, page);
  assert.match(src.sha256, /^[0-9a-f]{64}$/);

  execFileSync('node', [path.join(tools, 'replay.mjs'), out], { stdio: 'pipe' });
  const spec = JSON.parse(fs.readFileSync(path.join(out, 'spec.json'), 'utf8'));
  assert.equal(spec.root, 'Slide');
  const comp = spec.comps.Slide;
  assert.deepEqual([comp.size, comp.fps, comp.duration], [[320, 180], 10, 1]);
  const moving = comp.layers.find((l) => Array.isArray(l.position?.keys));
  assert.ok(moving, 'the moving box is a native layer with position keys');
  assert.equal(moving.position.keys.length, 10, 'one key per frame, nothing fitted');
  const xs = moving.position.keys.map((k) => k[1][0]);
  assert.deepEqual(xs.map((x) => x - xs[0]), [0, 10, 20, 30, 40, 50, 60, 70, 80, 90]);
  assert.ok(comp.layers.some((l) => l.text), 'text stays a text layer');
  const stats = JSON.parse(fs.readFileSync(path.join(out, 'replay-stats.json'), 'utf8'));
  assert.ok(stats.layers.some((s) => s.name === moving.name && s.key.startsWith('#box')), 'each layer links back to its element id');
  fs.rmSync(out, { recursive: true, force: true });
});

test('a page that declares a transparent html/body replays as an overlay: no page background layer; others keep it', () => {
  const run = (page) => {
    const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-overlay-'));
    execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(here, 'fixtures', page), out, '--seconds', '0.2', '--fps', '10', '--size', '320x180'], { stdio: 'pipe' });
    execFileSync('node', [path.join(tools, 'replay.mjs'), out], { stdio: 'pipe' });
    const spec = JSON.parse(fs.readFileSync(path.join(out, 'spec.json'), 'utf8'));
    fs.rmSync(out, { recursive: true, force: true });
    return spec.comps[spec.root].layers;
  };
  const overlay = run('overlay.html');
  assert.ok(!overlay.some((l) => l.name === 'Page background'), `an overlay has no page background: ${overlay.map((l) => l.name)}`);
  assert.ok(overlay.some((l) => l.text), 'its text is a text layer');
  assert.ok(run('slide.html').some((l) => l.name === 'Page background'), 'a page that sets no transparent background keeps it');
});

test('a page without a time function: module script served, one step per frame, canvas frames, CSS + SMIL seeked, screen-reader text skipped', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  const page = path.join(here, 'fixtures/page/index.html');
  execFileSync('node', [path.join(tools, 'capture.mjs'), page, out, '--seconds', '1', '--fps', '10', '--size', '320x180', '--name', 'Page'], { stdio: 'pipe' });
  const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
  assert.deepEqual(cap.logs, [], 'the external module script loads (file:// pages refuse it)');
  assert.equal(cap.control, 'clock');
  assert.ok(!cap.frames.some((f) => f.items.some((i) => i.k === 'text' && /Year|2024/.test(i.text))), 'the screen-reader-only table is not painted');
  const count = cap.frames.map((f) => f.items.find((i) => i.key.startsWith('#n|t')).text.trim());
  assert.deepEqual([count[0], count[5]], ['0', '30'], 'requestAnimationFrame runs at 60 Hz between frames (6 batches per frame at 10 fps)');
  const ras = cap.rasters['#c|canvas'];
  assert.equal(ras.frames.length, 10, 'the canvas is an image sequence, one file per frame');
  assert.equal(new Set(ras.frames).size, 10, 'a distinct file for every frame');
  const bar = cap.frames.map((f) => f.items.find((i) => i.key.startsWith('#bar')).w);
  assert.deepEqual([bar[0], bar[5]], [40, 90], 'CSS animation at the frame time');
  const dot = cap.frames.map((f) => f.items.find((i) => i.key.startsWith('#dot')).ellipse[0]);
  assert.deepEqual([dot[0], dot[5]], [200, 250], 'SMIL animation at the frame time');

  execFileSync('node', [path.join(tools, 'replay.mjs'), out], { stdio: 'pipe' });
  const spec = JSON.parse(fs.readFileSync(path.join(out, 'spec.json'), 'utf8'));
  const seq = Object.values(spec.footage).find((f) => f.kind === 'Sequence');
  assert.ok(seq, 'the canvas replays as image-sequence footage');
  assert.deepEqual([seq.sequence.length, seq.frame_rate], [10, { num: 10, den: 1 }]);
  fs.rmSync(out, { recursive: true, force: true });
});

test('a WebGL page (the shape of a three.js page): frame-accurate clock, 60 Hz steps, kept alpha, frames at the page size', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(here, 'fixtures/webgl.html'), out, '--seconds', '1', '--fps', '24', '--size', '320x180'], { stdio: 'pipe' });
  const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
  assert.deepEqual(cap.logs, []);
  const ras = cap.rasters['#gl|canvas'];
  assert.equal(ras.frames.length, 24);
  // read the grabbed PNGs back in a page: size, alpha, where each square is
  const probe = execFileSync('node', ['--input-type=module', '-e', `
    import { chromium } from 'playwright';
    import fs from 'fs';
    const files = JSON.parse(process.argv[1]);
    const b = await chromium.launch(); const p = await b.newPage();
    const r = await p.evaluate(async (urls) => Promise.all(urls.map(async (u) => {
      const im = await createImageBitmap(await (await fetch(u)).blob());
      const c = new OffscreenCanvas(im.width, im.height), g = c.getContext('2d'); g.drawImage(im, 0, 0);
      const d = g.getImageData(0, 0, im.width, im.height).data;
      const xs = (row, ch) => { const a = []; for (let x = 0; x < im.width; x++) if (d[(row * im.width + x) * 4 + ch] > 128 && d[(row * im.width + x) * 4 + 3] > 128) a.push(x); return a.length ? a[0] : -1; };
      return { w: im.width, h: im.height, a0: d[3 + 4 * (90 * im.width + 300)], red: xs(im.height - 2, 0), blue: xs(1, 2) };
    })), files.map((f) => 'data:image/png;base64,' + fs.readFileSync(f).toString('base64')));
    console.log(JSON.stringify(r)); await b.close();`, JSON.stringify([ras.frames[0], ras.frames[12], ras.frames[23]])], { encoding: 'utf8' });
  const [f0, f12, f23] = JSON.parse(probe);
  assert.deepEqual([f0.w, f0.h], [320, 180], 'frames at the page size');
  assert.equal(f0.a0, 0, 'the transparent clear stays transparent');
  // the clock square: 200 backing px/s = 100 page px/s, at exactly the frame time (12/24 s, 23/24 s)
  assert.deepEqual([f0.red, f12.red, f23.red], [0, 50, 96], 'the clock square sits at the frame time');
  // the step square: 4 backing px per rAF at 60 Hz = 120 page px/s (the page's own first call at load + 31 batches by 0.5 s)
  assert.deepEqual([f0.blue, f12.blue], [2, 62], 'a step per rAF keeps its 60 Hz speed at 24 fps');
  fs.rmSync(out, { recursive: true, force: true });
});

test('a three.js page clears to transparent and has no page background, unless its html/body paint a colour', () => {
  const run = (page) => {
    const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-three-'));
    execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(here, 'fixtures', page), out, '--seconds', '0.2', '--fps', '10', '--size', '320x180'], { stdio: 'pipe' });
    execFileSync('node', [path.join(tools, 'replay.mjs'), out], { stdio: 'pipe' });
    const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
    const spec = JSON.parse(fs.readFileSync(path.join(out, 'spec.json'), 'utf8'));
    // the canvas pixels: a corner (the renderer's clear) and the square
    const probe = execFileSync('node', ['--input-type=module', '-e', `
      import { chromium } from 'playwright';
      import fs from 'fs';
      const b = await chromium.launch(); const p = await b.newPage();
      const r = await p.evaluate(async (u) => {
        const im = await createImageBitmap(await (await fetch(u)).blob());
        const c = new OffscreenCanvas(im.width, im.height), g = c.getContext('2d'); g.drawImage(im, 0, 0);
        const px = (x, y) => [...g.getImageData(x, y, 1, 1).data];
        return { corner: px(5, 5), square: px(120, 100) };
      }, 'data:image/png;base64,' + fs.readFileSync(process.argv[1]).toString('base64'));
      console.log(JSON.stringify(r)); await b.close();`, cap.rasters['#gl|canvas'].file], { encoding: 'utf8' });
    fs.rmSync(out, { recursive: true, force: true });
    return { layers: spec.comps[spec.root].layers, ...JSON.parse(probe) };
  };
  const clear = run('three-like.html');
  assert.ok(!clear.layers.some((l) => l.name === 'Page background'), `no white page behind it: ${clear.layers.map((l) => l.name)}`);
  assert.equal(clear.corner[3], 0, 'the renderer clears to transparent (three\'s default clear is opaque black)');
  assert.deepEqual(clear.square, [255, 0, 0, 255], 'what it draws stays opaque');
  const own = run('three-like-bg.html');
  const bg = own.layers.find((l) => l.name === 'Page background');
  assert.ok(bg, 'a page colour of its own keeps its page background');
  assert.equal(bg.solid.color.toLowerCase(), '#102030');
});

test('a page with CSS 3D is kept whole: one screenshot per frame, replayed as one image sequence', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(here, 'fixtures/flip.html'), out, '--seconds', '0.5', '--fps', '10', '--size', '320x180'], { stdio: 'pipe' });
  const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
  assert.ok(cap.flags.includes('css 3d (whole page as frames)'));
  assert.equal(cap.rasters['page|frames'].frames.length, 5);
  assert.notDeepEqual(fs.readFileSync(cap.rasters['page|frames'].frames[0]), fs.readFileSync(cap.rasters['page|frames'].frames[4]), 'the card turns');
  execFileSync('node', [path.join(tools, 'replay.mjs'), out], { stdio: 'pipe' });
  const spec = JSON.parse(fs.readFileSync(path.join(out, 'spec.json'), 'utf8'));
  assert.equal(Object.values(spec.footage)[0].kind, 'Sequence');
  fs.rmSync(out, { recursive: true, force: true });
});

test('a Node canvas module: draw calls per frame with stable ids, pixels as an image sequence, replayed', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  const mod = path.join(here, 'fixtures/canvas-module/scene.js');
  execFileSync('node', [path.join(tools, 'capture.mjs'), mod, out, '--seconds', '1', '--fps', '10', '--size', '320x180', '--name', 'Canvas', '--refs', '2'], { stdio: 'pipe' });
  const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
  assert.equal(cap.format, 'appa-capture-1');
  assert.equal(cap.route, 'canvas-node');
  assert.equal(cap.control, 'fn:drawFrame');
  assert.equal(cap.scene.module, 'scene.js');
  const calls = JSON.parse(fs.readFileSync(path.join(out, cap.draw), 'utf8'));
  assert.equal(calls.frames.length, 10);
  const ids = (f) => calls.frames[f].map(([key, i]) => key + '#' + i);
  assert.deepEqual(ids(0), ids(9), 'the same draw calls carry the same ids in every frame');
  const moving = calls.frames.map((f) => f.find(([key, i]) => key.startsWith('fillRect') && i === 1)[2].r[0]);
  assert.deepEqual(moving.map((x) => Math.round(x - moving[0])), [0, 10, 20, 30, 40, 50, 60, 70, 80, 90]);
  const ras = cap.rasters['canvas|frames'];
  assert.equal(ras.frames.length, 10, 'the canvas pixels play back frame by frame');
  assert.ok(fs.existsSync(path.join(out, 'ref_1.png')));
  const src = JSON.parse(fs.readFileSync(path.join(out, 'source.json'), 'utf8'));
  assert.equal(src.path, mod);
  execFileSync('node', [path.join(tools, 'replay.mjs'), out], { stdio: 'pipe' });
  const spec = JSON.parse(fs.readFileSync(path.join(out, 'spec.json'), 'utf8'));
  const seq = Object.values(spec.footage).find((f) => f.kind === 'Sequence');
  assert.equal(seq.sequence.length, 10);
  fs.rmSync(out, { recursive: true, force: true });
});

test('a Node module returning SVG per frame: every frame kept, SVG elements captured with stable ids, replayed', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  const dir = path.join(here, 'fixtures/svg-module');
  execFileSync('node', [path.join(tools, 'capture.mjs'), dir, out, '--seconds', '1', '--fps', '10', '--size', '320x180', '--name', 'Chart'], { stdio: 'pipe' });
  const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
  assert.equal(cap.route, 'svg-frames');
  assert.equal(cap.control, 'fn:renderAt');
  assert.equal(fs.readdirSync(path.join(out, cap.svg)).filter((f) => f.endsWith('.svg')).length, 10);
  const keys = (f) => f.items.map((i) => i.key).sort();
  assert.deepEqual(keys(cap.frames[0]), keys(cap.frames[9]));
  assert.ok(cap.frames[0].items.some((i) => i.k === 'text' || /label/.test(i.key)), 'the SVG text is captured');
  const src = JSON.parse(fs.readFileSync(path.join(out, 'source.json'), 'utf8'));
  assert.equal(src.path, path.join(dir, 'chart.js'));
  execFileSync('node', [path.join(tools, 'replay.mjs'), out], { stdio: 'pipe' });
  const spec = JSON.parse(fs.readFileSync(path.join(out, 'spec.json'), 'utf8'));
  const comp = spec.comps.Chart;
  assert.ok(comp.layers.some((l) => JSON.stringify(l).includes('"keys"')), 'the growing bar is animated');
  fs.rmSync(out, { recursive: true, force: true });
});

test('a folder of per-frame SVGs (Python, svgframes.py): natural frame order, sized, captured as SVG elements', (t) => {
  try { execFileSync('python3', ['--version'], { stdio: 'pipe' }); } catch (e) { t.skip('no python3'); return; }
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  const input = path.join(out, 'input');
  execFileSync('python3', [path.join(tools, 'svgframes.py'), path.join(here, 'fixtures/svg-folder'), '--fps', '3', '--size', '320x180', '--out', input], { stdio: 'pipe' });
  const f2 = fs.readFileSync(path.join(input, 'f00002.svg'), 'utf8');
  assert.match(f2, /Frame 10/, 'frame10.svg comes after frame2.svg');
  assert.match(f2, /^<svg width="320" height="180" viewBox="0 0 240 135"/, 'sized to --size, no prolog');
  const cap = path.join(out, 'cap');
  execFileSync('node', [path.join(tools, 'capture.mjs'), input, cap, '--seconds', '1', '--fps', '3', '--size', '320x180', '--name', 'Py'], { stdio: 'pipe' });
  const c = JSON.parse(fs.readFileSync(path.join(cap, 'capture.json'), 'utf8'));
  assert.equal(c.route, 'svg-frames');
  assert.equal(c.frames.length, 3);
  const keys = (f) => f.items.map((i) => i.key).sort();
  assert.deepEqual(keys(c.frames[0]), keys(c.frames[2]));
  assert.ok(c.frames[0].items.some((i) => i.k === 'text' || /label/.test(i.key)), 'the SVG text is captured');
  execFileSync('node', [path.join(tools, 'replay.mjs'), cap], { stdio: 'pipe' });
  const spec = JSON.parse(fs.readFileSync(path.join(cap, 'spec.json'), 'utf8'));
  assert.ok(spec.comps.Py.layers.some((l) => JSON.stringify(l).includes('"keys"')), 'the growing bar is animated');
  fs.rmSync(out, { recursive: true, force: true });
});

test('a folder of PNG frames (a program the engine cannot run): number order, length from the files, one image sequence', async () => {
  const { createCanvas } = await import('@napi-rs/canvas');
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  const input = path.join(out, 'frames');
  fs.mkdirSync(input);
  const names = ['f1.png', 'f2.png', 'f3.png', 'f10.png'];
  names.forEach((n, i) => { const c = createCanvas(32, 18); const g = c.getContext('2d'); g.fillStyle = `rgb(${i * 60}, 0, 0)`; g.fillRect(0, 0, 32, 18); fs.writeFileSync(path.join(input, n), c.toBuffer('image/png')); });
  fs.writeFileSync(path.join(input, 'ref_0.5.png'), fs.readFileSync(path.join(input, 'f1.png'))); // not a frame: another prefix
  fs.writeFileSync(path.join(input, 'render.py'), 'print(1)\n');
  const cap = path.join(out, 'cap');
  execFileSync('node', [path.join(tools, 'capture.mjs'), input, cap, '--fps', '2', '--size', '32x18', '--name', 'Py'], { stdio: 'pipe' });
  const c = JSON.parse(fs.readFileSync(path.join(cap, 'capture.json'), 'utf8'));
  assert.equal(c.route, 'frames');
  assert.equal(c.t1, 2, 'four frames at 2 fps');
  const seq = c.rasters['frames|frames'].frames;
  assert.equal(seq.length, 4);
  assert.deepEqual(seq.map((f) => fs.readFileSync(f)), ['f1.png', 'f2.png', 'f3.png', 'f10.png'].map((n) => fs.readFileSync(path.join(input, n))), 'f10 comes last');
  assert.equal(JSON.parse(fs.readFileSync(path.join(cap, 'source.json'), 'utf8')).path, input);
  execFileSync('node', [path.join(tools, 'replay.mjs'), cap], { stdio: 'pipe' });
  const spec = JSON.parse(fs.readFileSync(path.join(cap, 'spec.json'), 'utf8'));
  assert.equal(Object.values(spec.footage)[0].kind, 'Sequence');
  fs.rmSync(out, { recursive: true, force: true });
});

test('an animated SVG file (or a folder holding one) is captured as a page: SMIL seeked, elements recorded', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  const input = path.join(out, 'logo');
  fs.mkdirSync(input);
  fs.writeFileSync(path.join(input, 'logo.svg'), '<?xml version="1.0"?>\n<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180"><rect width="320" height="180" fill="#102030"/>' +
    '<rect id="bar" x="10" y="80" width="10" height="20" fill="#ffaa00"><animate attributeName="width" from="10" to="300" dur="1s" fill="freeze"/></rect><text x="10" y="40" fill="#fff">Logo</text></svg>');
  fs.writeFileSync(path.join(input, 'render.py'), 'print(1)\n');
  const cap = path.join(out, 'cap');
  execFileSync('node', [path.join(tools, 'capture.mjs'), input, cap, '--seconds', '1', '--fps', '4', '--size', '320x180'], { stdio: 'pipe' });
  const c = JSON.parse(fs.readFileSync(path.join(cap, 'capture.json'), 'utf8'));
  assert.equal(c.frames.length, 4);
  const bar = (f) => f.items.find((i) => /bar/.test(i.key));
  assert.ok(bar(c.frames[0]) && bar(c.frames[3]), 'the bar is an element in every frame');
  assert.notDeepEqual(JSON.stringify(bar(c.frames[0])), JSON.stringify(bar(c.frames[3])), 'and it grows');
  assert.ok(c.frames[0].items.some((i) => /text/.test(i.key)), 'the SVG text is recorded');
  fs.rmSync(out, { recursive: true, force: true });
});

test('sources: a Remotion project and plain pages are told apart', async () => {
  const { detectSource } = await import('../sources.mjs');
  assert.equal(detectSource(path.join(here, 'fixtures/remotion-project')).route, 'remotion');
  assert.deepEqual(detectSource(path.join(here, 'fixtures/page')), { route: 'page', page: path.join(here, 'fixtures/page/index.html') });
  assert.equal(detectSource(path.join(here, 'fixtures/canvas-module/scene.js')).route, 'canvas-node');
});

// a mono 16-bit WAV of `sec` seconds of a sine at `hz`
function tone(file, sec, hz, rate = 8000) {
  const n = Math.round(sec * rate), b = Buffer.alloc(44 + n * 2);
  b.write('RIFF', 0); b.writeUInt32LE(36 + n * 2, 4); b.write('WAVEfmt ', 8); b.writeUInt32LE(16, 16); b.writeUInt16LE(1, 20); b.writeUInt16LE(1, 22);
  b.writeUInt32LE(rate, 24); b.writeUInt32LE(rate * 2, 28); b.writeUInt16LE(2, 32); b.writeUInt16LE(16, 34); b.write('data', 36); b.writeUInt32LE(n * 2, 40);
  for (let i = 0; i < n; i++) b.writeInt16LE(Math.round(8000 * Math.sin(2 * Math.PI * hz * i / rate)), 44 + i * 2);
  fs.writeFileSync(file, b);
}

test('page sound: <audio> and new Audio() become audio clips at their page time, in-point, length and volume', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  const pageDir = path.join(out, 'page');
  fs.mkdirSync(pageDir);
  fs.copyFileSync(path.join(here, 'fixtures/audio/index.html'), path.join(pageDir, 'index.html'));
  tone(path.join(pageDir, 'tone.wav'), 2, 440);
  tone(path.join(pageDir, 'beep.wav'), 0.3, 880);
  const cap0 = path.join(out, 'cap');
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(pageDir, 'index.html'), cap0, '--seconds', '2', '--fps', '10', '--size', '320x180'], { stdio: 'pipe' });
  const cap = JSON.parse(fs.readFileSync(path.join(cap0, 'capture.json'), 'utf8'));
  assert.equal(cap.format, 'appa-capture-1');
  const clip = ({ key, t, in: i, dur, volume }) => ({ key, t, in: i, dur, volume });
  assert.deepEqual(cap.audio.map(clip), [
    { key: '#music', t: 0.5, in: 0.2, dur: 0.7, volume: 0.8 }, // plays at 0.5 s from 0.2 s in, paused at 1.2 s
    { key: 'audio:4', t: 1.5, in: 0, dur: 0.3, volume: 1 }, // a script sound, to its file's end
  ], 'the muted element and the sound at volume 0 make no clip');
  assert.ok(cap.audio.every((c) => fs.readFileSync(c.file).subarray(0, 4).toString() === 'RIFF'), 'each source file is saved in the capture');
  execFileSync('node', [path.join(tools, 'replay.mjs'), cap0], { stdio: 'pipe' });
  const a = JSON.parse(fs.readFileSync(path.join(cap0, 'audio.json'), 'utf8'));
  assert.deepEqual(a.clips.map((c) => [c.file, c.at, c.in, c.dur]), [['audio_0.wav', 0.5, 0.2, 0.7], ['audio_1.wav', 1.5, 0, 0.3]]);
  fs.rmSync(out, { recursive: true, force: true });
});

// needs `npm install` in fixtures/remotion-audio (remotion, @remotion/player, react); skipped otherwise
const remotionAudio = path.join(here, 'fixtures/remotion-audio');
test('page sound: Remotion <Audio> / <Html5Audio> with a volume ramp, a Sequence and startFrom', { skip: !fs.existsSync(path.join(remotionAudio, 'node_modules/remotion')) && 'remotion not installed in fixtures/remotion-audio' }, () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  fs.mkdirSync(path.join(remotionAudio, 'public'), { recursive: true });
  tone(path.join(remotionAudio, 'public/tone.wav'), 3, 440);
  tone(path.join(remotionAudio, 'public/beep.wav'), 1, 880);
  execFileSync('node', [path.join(tools, 'capture.mjs'), remotionAudio, out, '--seconds', '2', '--fps', '30', '--size', '320x180'], { stdio: 'pipe' });
  const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
  assert.equal(cap.audio.length, 2, 'the muted <Audio> and the one at volume 0 make no clip');
  const [music, fx] = cap.audio;
  assert.deepEqual([music.t, music.in, music.dur, music.volume], [0, 0, 2, 0], 'the soundtrack: whole composition, fading in from 0');
  assert.deepEqual(music.volumeKeys.slice(0, 2), [[0, 0], [0.033333, 0.1]]);
  assert.deepEqual(music.volumeKeys.at(-2), [0.333333, 1], 'full volume from frame 10');
  assert.deepEqual([fx.t, fx.in, fx.dur, fx.volume, fx.volumeKeys], [1, 0.5, 0.5, 0.5, undefined], 'the effect: frame 30, 15 frames into its file, 15 frames long');
  fs.rmSync(out, { recursive: true, force: true });
});

test('CSS filters, clip-paths, masks, backdrop: native where CSS has an exact form, else that element as a flat image', async () => {
  const C = await import('../css.mjs');
  assert.equal(C.filterMatrix(C.parseFilter('brightness(1) saturate(100%) hue-rotate(0deg)')), null, 'identity chains add nothing');
  assert.deepEqual(C.filterMatrix(C.parseFilter('contrast(2)'))[0], [2, 0, 0, -0.5]);
  const g = C.filterMatrix(C.parseFilter('grayscale(1)'));
  assert.ok(g.every((row) => Math.abs(row[0] - 0.2126) < 1e-9), 'grayscale = luma weights in every row');
  assert.equal(C.filterOpacity(C.parseFilter('opacity(50%) blur(2px) opacity(0.5)')), 0.25);

  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(here, 'fixtures/cssfx/index.html'), out, '--seconds', '1', '--fps', '10', '--size', '640x360', '--name', 'FX'], { stdio: 'pipe' });
  execFileSync('node', [path.join(tools, 'replay.mjs'), out], { stdio: 'pipe' });
  const L = Object.fromEntries(JSON.parse(fs.readFileSync(path.join(out, 'spec.json'), 'utf8')).comps.FX.layers.map((l) => [l.name, l]));
  const mixer = (l) => l.effects?.find((e) => e['Channel Mixer'])?.['Channel Mixer'];
  assert.ok(mixer(L.f1) && L.f1.shape, 'own colour filter -> Channel Mixer on the native box');
  assert.ok(mixer(L['f2 b']) && mixer(L['"Hue"']), "a container's filter reaches each layer inside it");
  assert.equal(L.c1.masks[0].mask.path.keys.length, 10, 'animated inset() clip-path -> a keyed mask');
  assert.match(L.c2.masks[0].mask.path, /^M.*C.*Z$/, 'circle() -> a curved mask');
  assert.equal(L.c3.masks[0].mask.path.points.length, 3, 'polygon() -> a point mask');
  assert.deepEqual(L.m1.track_matte, { layer: 'Mask m1', kind: 'Alpha' }, 'gradient mask-image -> alpha track matte');
  assert.equal(L['Mask m1'].shape[1].gfill.colors.opacities[1][1], 0);
  assert.equal(L['b1 backdrop'].switches.adjustment, true, 'backdrop-filter -> adjustment layer under the box');
  assert.equal(L['b1 backdrop'].effects[0]['Gaussian Blur'].blurEncoded, true, 'blurred like a browser (encoded values)');
  for (const n of ['u2', 'u3', 'glowing']) assert.match(L[n].footage, /^raster flat_/, `${n}: no native form -> flat image`);
  assert.ok(!Object.keys(L).some((n) => /^glowing (circle|rect)|^circle|^rect$/.test(n)), 'the flat group does not also draw its shapes natively');
  assert.ok(L['plain rect']?.shape, 'its unfiltered sibling stays native');
  const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
  assert.ok(cap.rasters['#glowing|flat'].frames, 'a moving flat element is one image per frame');
  assert.ok(!cap.rasters['#u2|flat'].frames, 'a still one is one image');
  fs.rmSync(out, { recursive: true, force: true });
});

test('Remotion: which composition (asked for, named like the capture, or the only one; several and none named = an error listing them)', async () => {
  const { pickComposition } = await import('../sources.mjs');
  const list = [{ id: 'Wide' }, { id: 'Tall' }];
  assert.equal(pickComposition(list, 'Tall').id, 'Tall');
  assert.equal(pickComposition(list, undefined, 'Wide').id, 'Wide');
  assert.equal(pickComposition([{ id: 'Only' }], undefined, 'other').id, 'Only');
  assert.throws(() => pickComposition(list), /2 compositions \(Wide, Tall\): pass --composition/);
  assert.throws(() => pickComposition(list, 'Nope'), /no composition "Nope"/);
});

// A copy of a fixture in a temp folder; `modules` (a node_modules folder) linked in when given.
function fixtureCopy(name, modules) {
  const dir = path.join(fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-fx-')), name);
  fs.cpSync(path.join(here, 'fixtures', name), dir, { recursive: true });
  if (modules) fs.symlinkSync(modules, path.join(dir, 'node_modules'));
  return dir;
}

test('a HyperFrames project: its runtime loads first (clips from data-composition-src), seeked by renderSeek, size and length from the root', () => {
  const dir = fixtureCopy('hyperframes');
  const rt = path.join(dir, 'node_modules/hyperframes/dist');
  fs.mkdirSync(rt, { recursive: true });
  fs.renameSync(path.join(dir, 'runtime-stub.js'), path.join(rt, 'hyperframe.runtime.iife.js'));
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), dir, out, '--fps', '10', '--default-size', '1080x1920'], { stdio: 'pipe' });
  const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
  assert.deepEqual(cap.logs, []);
  assert.equal(cap.control, 'hyperframes');
  assert.deepEqual([cap.W, cap.H, cap.t1, cap.frames.length], [320, 180, 1, 10], 'data-width / data-height / data-duration');
  const xs = cap.frames.map((f) => f.items.find((i) => i.key.startsWith('#box')).m[4]);
  assert.deepEqual([xs[0], xs[5]], [0, 50], 'the clip loaded and follows the seek');
  fs.rmSync(out, { recursive: true, force: true });
  fs.rmSync(path.dirname(dir), { recursive: true, force: true });
});

// Remotion / Motion Canvas / Revideo need their packages: CAPTURE_TEST_PACKAGES=<a node_modules folder holding
// remotion, @remotion/player, react, react-dom, @motion-canvas/core, @motion-canvas/2d> (not installed with the
// capture tools: they would weigh on every install).
const pkgs = process.env.CAPTURE_TEST_PACKAGES;
test('a Remotion project: the chosen composition with its own size, fps and length', { skip: !pkgs && 'set CAPTURE_TEST_PACKAGES' }, () => {
  const dir = fixtureCopy('remotion-project', pkgs);
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  const run = (...a) => execFileSync('node', [path.join(tools, 'capture.mjs'), dir, out, ...a], { stdio: 'pipe' });
  assert.throws(() => run(), (e) => /2 compositions \(Wide, Tall\)/.test(String(e.stderr)));
  run('--composition', 'Tall');
  const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
  assert.equal(cap.composition, 'Tall');
  assert.deepEqual([cap.W, cap.H, cap.fps, cap.t1, cap.frames.length], [180, 320, 25, 0.4, 10]);
  assert.deepEqual(cap.compositions.map((c) => c.id), ['Wide', 'Tall']);
  const box = cap.frames.map((f) => f.items.find((i) => i.key.startsWith('#box')));
  assert.equal(box[5].m[4] - box[0].m[4], 20, 'frame 5 of the composition');
  fs.rmSync(out, { recursive: true, force: true });
  fs.rmSync(path.dirname(dir), { recursive: true, force: true });
});

test('a Motion Canvas project: drawn by its own renderer at its own size, fps and length', { skip: !pkgs && 'set CAPTURE_TEST_PACKAGES' }, async () => {
  const { detectSource } = await import('../sources.mjs');
  const dir = fixtureCopy('motion-canvas', pkgs);
  assert.equal(detectSource(dir).route, 'motion-canvas');
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), dir, out, '--refs', '2'], { stdio: 'pipe' });
  const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
  assert.deepEqual(cap.logs, []);
  assert.deepEqual([cap.route, cap.W, cap.H, cap.fps, cap.frames.length], ['motion-canvas', 320, 180, 25, 20], 'project.meta: 320x180, rendering fps 25, 0.8 s');
  const ras = Object.values(cap.rasters)[0];
  assert.equal(ras.frames.length, 20, 'the canvas as an image sequence');
  assert.notDeepEqual(fs.readFileSync(ras.frames[0]), fs.readFileSync(ras.frames[19]), 'the box moves');
  assert.ok(!fs.existsSync(path.join(dir, 'src/scenes/example.meta')), 'the project folder is left as it was');
  fs.rmSync(out, { recursive: true, force: true });
  fs.rmSync(path.dirname(dir), { recursive: true, force: true });
});

test('a family the engine ships but the page never loads lays out in the engine font (not the browser fallback), and is not listed as a page web font', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(here, 'fixtures/fonts/index.html'), out, '--seconds', '0.1', '--fps', '10', '--size', '640x180'], { stdio: 'pipe' });
  const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
  const w = (id) => cap.frames[0].items.find((i) => i.key.startsWith(id)).tw;
  assert.ok(w('#a') < w('#b') * 0.85, `Oswald (condensed) is narrower than the fallback: ${w('#a')} vs ${w('#b')}`);
  assert.deepEqual(cap.webFonts, []);
  fs.rmSync(out, { recursive: true, force: true });
});

test('an SVG clip-path that is one plain rect (chart axes, matplotlib) maps to a mask; other SVG clips stay flat', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  fs.writeFileSync(path.join(dir, 'index.html'), `<!doctype html><body style="margin:0"><svg width="200" height="100" viewBox="0 0 100 50">
<defs><clipPath id="axes"><rect x="10" y="5" width="80" height="40"/></clipPath><clipPath id="round"><circle cx="50" cy="25" r="20"/></clipPath></defs>
<g transform="translate(5 0)"><rect id="bar" x="0" y="0" width="60" height="50" fill="red" clip-path="url(#axes)"/></g>
<rect id="dot" x="0" y="0" width="100" height="50" fill="blue" clip-path="url(#round)"/></svg></body>`);
  const out = path.join(dir, 'cap');
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(dir, 'index.html'), out, '--seconds', '0.1', '--fps', '10', '--size', '200x100'], { stdio: 'pipe' });
  const items = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8')).frames[0].items;
  const bar = items.find((i) => i.key.startsWith('#bar'));
  assert.deepEqual(bar.cps, [{ pts: [30, 10, 190, 10, 190, 90, 30, 90] }], 'the rect, in the user space of the clipped element, in stage pixels');
  assert.ok(!items.some((i) => i.key.startsWith('#bar') && i.tag === 'flat'));
  assert.ok(items.some((i) => i.tag === 'flat' && i.key.startsWith('#dot')), 'a circle clipPath has no simple form: flat');
  fs.rmSync(dir, { recursive: true, force: true });
});

test('a step-per-frame loop runs at 60 steps a second at 30 fps, also when it awaits before asking for the next frame (p5 2.x)', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  fs.writeFileSync(path.join(dir, 'index.html'), `<!doctype html><body><div id="n">0</div><script>
let n = 0; async function loop() { await Promise.resolve(); await null; document.getElementById('n').textContent = String(++n); requestAnimationFrame(loop); }
requestAnimationFrame(loop);</script></body>`);
  const out = path.join(dir, 'cap');
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(dir, 'index.html'), out, '--seconds', '1', '--fps', '30', '--size', '200x100'], { stdio: 'pipe' });
  const frames = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8')).frames;
  const steps = (i) => +frames[i].items.find((x) => x.key.startsWith('#n')).text;
  assert.equal(steps(29) - steps(0), 58, '2 steps per 30 fps frame (frame times rounded to 6 digits still land on the 60 Hz grid)');
  fs.rmSync(dir, { recursive: true, force: true });
});

test('PNG frames named by number alone (0001.png, as ffmpeg and Blender write them) are found', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  for (const f of ['0002.png', '0001.png', '0010.png', '.hidden1.png', 'notes.txt']) fs.writeFileSync(path.join(dir, f), '');
  assert.deepEqual(framesOf(dir).map((f) => path.basename(f)), ['0001.png', '0002.png', '0010.png']);
  fs.rmSync(dir, { recursive: true, force: true });
});

// ---------------------------------------------------------------- programs that draw vectors without a page
const has = (cmd) => { try { execFileSync('/bin/sh', ['-c', `command -v ${cmd}`], { stdio: 'pipe' }); return true; } catch (e) { return false; } };
test('sources: an Elm worker, a Lottie JSON, a PostScript program and a Manim render script are found', async () => {
  const { detectSource } = await import('../sources.mjs');
  const elm = detectSource(path.join(here, 'fixtures/elm-worker'));
  assert.deepEqual([elm.route, elm.entry, elm.module], ['svg-frames', 'elm', 'build/elm.js']);
  assert.deepEqual(detectSource(path.join(here, 'fixtures/lottie')), { route: 'lottie', root: path.join(here, 'fixtures/lottie'), file: path.join(here, 'fixtures/lottie/box.json') });
  const mn = detectSource(path.join(here, 'fixtures/manim'));
  assert.deepEqual([mn.route, mn.entry, mn.module], ['svg-frames', 'manim', 'render_frame.py']);
  if (has('gs') && has('pdftocairo')) {
    const ps = detectSource(path.join(here, 'fixtures/postscript'));
    assert.deepEqual([ps.route, ps.entry, ps.module, ps.timeParams], ['svg-frames', 'postscript', 'box.ps', ['T']]);
  }
});

test('an Elm worker: init with the time as flags, the SVG its port sends is every frame, captured as SVG elements', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(here, 'fixtures/elm-worker'), out, '--seconds', '1', '--fps', '10', '--size', '320x180', '--name', 'Elm'], { stdio: 'pipe' });
  const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
  assert.deepEqual([cap.route, cap.control, cap.frames.length], ['svg-frames', 'fn:renderAt', 10]);
  assert.equal(fs.readdirSync(path.join(out, cap.svg)).filter((f) => f.endsWith('.svg')).length, 10);
  assert.ok(cap.frames[5].items.some((it) => it.key.startsWith('#box')), 'the box is an element of its own');
  assert.match(fs.readFileSync(path.join(out, cap.svg, 'f00005.svg'), 'utf8'), /id="box" x="120"/, 'frame 5 is t = 0.5 s');
  fs.rmSync(out, { recursive: true, force: true });
});

test('a PostScript program never runs a gs found inside the project folder (only the one on the PATH)', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-ps-gs-'));
  fs.copyFileSync(path.join(here, 'fixtures/postscript/box.ps'), path.join(dir, 'box.ps'));
  fs.mkdirSync(path.join(dir, '.tools/env/bin'), { recursive: true });
  fs.writeFileSync(path.join(dir, '.tools/env/bin/gs'), '#!/bin/sh\n', { mode: 0o755 });
  const bin = path.join(dir, 'pathbin'); // a PATH with pdftocairo and no gs
  fs.mkdirSync(bin);
  fs.writeFileSync(path.join(bin, 'pdftocairo'), '#!/bin/sh\n', { mode: 0o755 });
  const saved = process.env.PATH;
  process.env.PATH = bin;
  try { assert.equal(postscriptOf(dir), null); } finally { process.env.PATH = saved; }
  fs.rmSync(dir, { recursive: true, force: true });
});

test('a PostScript program: the time as its -d parameter, each page as SVG (Ghostscript -> PDF -> pdftocairo)', { skip: !(has('gs') && has('pdftocairo')) && 'needs gs and pdftocairo' }, () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(here, 'fixtures/postscript'), out, '--seconds', '1', '--fps', '10', '--size', '320x180', '--name', 'PS'], { stdio: 'pipe' });
  const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
  assert.deepEqual([cap.route, cap.frames.length], ['svg-frames', 10]);
  const svg = fs.readFileSync(path.join(out, cap.svg, 'f00005.svg'), 'utf8');
  assert.match(svg, /<svg[^>]*width="320"[^>]*height="180"/, 'sized in pixels');
  assert.notEqual(svg, fs.readFileSync(path.join(out, cap.svg, 'f00000.svg'), 'utf8'), 'the box moves');
  fs.rmSync(out, { recursive: true, force: true });
});

// lottie-web and manim are the project's own packages: LOTTIE_WEB=<a node_modules folder holding lottie-web>,
// MANIM_PYTHON=<a python with manim installed>
test('a Lottie animation: drawn by lottie-web (SVG renderer) at its own size, fps and length', { skip: !process.env.LOTTIE_WEB && 'set LOTTIE_WEB' }, () => {
  const dir = fixtureCopy('lottie', process.env.LOTTIE_WEB);
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), dir, out, '--name', 'Box'], { stdio: 'pipe' });
  const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
  assert.deepEqual([cap.route, cap.W, cap.H, cap.fps, cap.frames.length, cap.rasters && Object.keys(cap.rasters).length], ['lottie', 320, 180, 10, 10, 0]);
  const path0 = (i) => cap.frames[i].items.find((it) => it.k === 'path' || /path/.test(it.key));
  assert.notDeepEqual(path0(0).m, path0(9).m, 'the box moves');
  fs.rmSync(out, { recursive: true, force: true });
  fs.rmSync(path.dirname(dir), { recursive: true, force: true });
});

test('a Manim scene: its render script once per frame, the Cairo drawing as SVG', { skip: !process.env.MANIM_PYTHON && 'set MANIM_PYTHON' }, () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync(process.env.MANIM_PYTHON, [path.join(tools, 'manim_svg.py'), path.join(here, 'fixtures/manim/render_frame.py'), out, '10', '0', '3'], { stdio: 'pipe' });
  const svgs = fs.readdirSync(out).filter((f) => f.endsWith('.svg')).sort();
  assert.deepEqual(svgs, ['f00000.svg', 'f00001.svg', 'f00002.svg']);
  assert.match(fs.readFileSync(path.join(out, svgs[0]), 'utf8'), /<path/, 'the square is a vector path');
  assert.notEqual(fs.readFileSync(path.join(out, svgs[0]), 'utf8'), fs.readFileSync(path.join(out, svgs[2]), 'utf8'), 'the square moves');
  fs.rmSync(out, { recursive: true, force: true });
});

test('ffmpeg expressions and filtergraphs are read the way ffmpeg reads them', async () => {
  const F = await import('../ffgraph.mjs');
  assert.equal(F.evaluate('2+3*4^2', {}), 50);
  assert.equal(F.evaluate('-2^2', {}), -4);
  assert.equal(F.evaluate('clip((t-0.3)/1.0,0,1)', { t: 0.8 }), 0.5);
  assert.equal(F.evaluate('mod(-7,3)', {}), -1, 'C fmod: the sign of the dividend');
  assert.equal(F.evaluate('between(t,1,2)*if(gte(t,1.5),10,20)', { t: 1.5 }), 10);
  assert.deepEqual(F.color('black@0.35'), { hex: '#000000', alpha: 0.35 });
  assert.deepEqual(F.color('0xFF6A3D80'), { hex: '#ff6a3d', alpha: 128 / 255 });
  const g = F.parseGraph("[in]drawtext=text='a\\, b':x=(w-tw)/2:y='1+2*sin(t\\,)',drawbox@bar=10:20:30:40:red@0.5:fill[out]");
  assert.deepEqual(g.map((f) => [f.name, f.inst || null]), [['drawtext', null], ['drawbox', 'bar']]);
  assert.equal(g[0].opts.text, 'a, b');
  assert.deepEqual([g[1].opts.x, g[1].opts.h, g[1].opts.color, g[1].opts.t], ['10', '40', 'red@0.5', 'fill']);
  const c = F.parseCommands('# x\n0.9-1.75 [expr] drawbox@uline w \'2+398*TI\';\n2.0 drawbox@bar x 5;');
  assert.deepEqual(c.map((x) => [x.a, x.b, x.flags.join('+'), x.target, x.cmd, x.arg]), [[0.9, 1.75, 'expr', 'drawbox@uline', 'w', '2+398*TI'], [2, Infinity, 'enter', 'drawbox@bar', 'x', '5']]);
  assert.throws(() => F.parseGraph('x') && F.sceneOf('/', '/dev/null', { W: 1, H: 1 }));
});

test('an ffmpeg filtergraph of drawbox / drawtext: evaluated per frame into SVG (sendcmd [expr] included), no ffmpeg run', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(here, 'fixtures/ffgraph'), out, '--seconds', '1', '--fps', '10', '--size', '320x180', '--name', 'FF'], { stdio: 'pipe' });
  const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
  assert.deepEqual([cap.route, cap.frames.length], ['svg-frames', 10]);
  const svg = (i) => fs.readFileSync(path.join(out, cap.svg, `f0000${i}.svg`), 'utf8');
  assert.match(svg(0), /<rect id="bg"[^>]*fill="#101820"/, 'the color source is the background');
  assert.match(svg(0), /id="box0-grow"[^>]*width="2"/);
  assert.match(svg(4), /id="box0-grow"[^>]*width="81.2"/, 'sendcmd [expr]: TI = 0.4 at 0.4 s');
  assert.match(svg(9), /id="box0-grow"[^>]*width="160.4"/, 'the last value sent (0.6 s, TI = 0.8) stays after the interval');
  assert.doesNotMatch(svg(4), /id="box1"/, 'enable');
  assert.match(svg(6), /id="box1"[^>]*stroke-width="4"/, 'a border box (t = 4)');
  assert.match(svg(9), /<text id="text2"[^>]*>Hello<\/text>/);
  assert.doesNotMatch(svg(9), /text2"[^>]*fill-opacity/, 'alpha 1 at the end');
  fs.rmSync(out, { recursive: true, force: true });
});

const pilPython = (() => { for (const p of [process.env.PILLOW_PYTHON, 'python3'].filter(Boolean)) { try { execFileSync(p, ['-c', 'import PIL'], { stdio: 'pipe' }); return p; } catch (e) { /* */ } } return null; })();
test('a Pillow render script: drawn shapes and text as SVG, a blurred image as its pixels, opacity from a scaled alpha', { skip: !pilPython && 'needs python3 with Pillow' }, () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync(pilPython, [path.join(tools, 'pillow_svg.py'), path.join(here, 'fixtures/pillow/render.py'), out, '10', '0', '10'], { stdio: 'pipe' });
  const svg = (i) => fs.readFileSync(path.join(out, `f0000${i}.svg`), 'utf8');
  assert.match(svg(5), /<rect x="120" y="120" width="61" height="31" fill="#ff6a3d"\/>/, 'the box at t = 0.5 s');
  assert.match(svg(5), /<image href="img_[0-9a-f]+_320x180\.png"/, 'the blurred glow is pixels');
  assert.match(svg(2), /<g opacity|fill-opacity="0\.4"[^>]*>Hello<\/text>|<text[^>]*fill-opacity="0\.4"[^>]*>Hello/, 'the title at 40 %');
  assert.match(svg(9), /<text[^>]*fill="#ffffff" xml:space="preserve">Hello<\/text>/, 'fully shown at the end');
  assert.equal(fs.readdirSync(out).filter((f) => f.endsWith('.png')).length, 1, 'pixels saved once per distinct picture (the glow; the background is a drawn rect)');
  fs.rmSync(out, { recursive: true, force: true });
});

test('--default-size (the target sequence, from `replay`): a plain page is recorded at it; --size still wins', () => {
  const page = path.join(here, 'fixtures/slide.html');
  const size = (...extra) => {
    const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
    execFileSync('node', [path.join(tools, 'capture.mjs'), page, out, '--seconds', '0.2', '--fps', '10', ...extra], { stdio: 'pipe' });
    const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
    fs.rmSync(out, { recursive: true, force: true });
    return [cap.W, cap.H];
  };
  assert.deepEqual(size('--default-size', '360x640'), [360, 640]);
  assert.deepEqual(size('--default-size', '360x640', '--size', '320x180'), [320, 180]);
  assert.deepEqual(size(), [1920, 1080]);
});

test('blend modes with two words (soft-light, color-dodge) replay with the engine\'s names', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(here, 'fixtures/blend.html'), out, '--seconds', '0.2', '--fps', '10', '--size', '640x360', '--name', 'Blend'], { stdio: 'pipe' });
  execFileSync('node', [path.join(tools, 'replay.mjs'), out], { stdio: 'pipe' });
  const modes = JSON.parse(fs.readFileSync(path.join(out, 'spec.json'), 'utf8')).comps.Blend.layers.map((l) => l.blendMode).filter(Boolean).sort();
  assert.deepEqual(modes, ['ColorDodge', 'SoftLight']);
  fs.rmSync(out, { recursive: true, force: true });
});

test('a flat element that fades in after frame 0: its image sequence footage starts at frame 0', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(here, 'fixtures/flat-fadein.html'), out, '--seconds', '1', '--fps', '10', '--size', '640x360', '--name', 'Fade'], { stdio: 'pipe' });
  execFileSync('node', [path.join(tools, 'replay.mjs'), out], { stdio: 'pipe' });
  const seqs = Object.values(JSON.parse(fs.readFileSync(path.join(out, 'spec.json'), 'utf8')).footage).filter((f) => f.kind === 'Sequence');
  assert.ok(seqs.length, 'the filtered group comes in as an image sequence');
  for (const f of seqs) assert.equal(f.path, f.sequence[0], 'the footage path is its first frame (the engine opens the sequence there)');
  fs.rmSync(out, { recursive: true, force: true });
});

test('stroke dashes: pathLength units become real lengths and the offset keeps its SVG direction', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(here, 'fixtures/pathlength.html'), out, '--seconds', '0.2', '--fps', '10', '--size', '640x360', '--name', 'Dash'], { stdio: 'pipe' });
  execFileSync('node', [path.join(tools, 'replay.mjs'), out], { stdio: 'pipe' });
  const dashes = [];
  JSON.stringify(JSON.parse(fs.readFileSync(path.join(out, 'spec.json'), 'utf8')), (k, v) => { if (k === 'dashes') dashes.push(v); return v; });
  assert.equal(dashes.length, 2, JSON.stringify(dashes));
  for (const d of dashes) {
    assert.ok(Math.abs(d.dash - 560) < 1 && Math.abs(d.gap - 560) < 1, `pathLength="1" dash 1 = the 560 px line: ${JSON.stringify(d)}`);
    assert.ok(Math.abs(d.offset - 280) < 1, `offset +280 (the left half shows, as in the browser): ${JSON.stringify(d)}`);
  }
  fs.rmSync(out, { recursive: true, force: true });
});

test('SVG paints replay cannot draw (a pattern fill, a radial gradient on an oblong shape) come in as flat images', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(here, 'fixtures/svg-vignette.html'), out, '--seconds', '0.2', '--fps', '10', '--size', '640x360', '--name', 'V'], { stdio: 'pipe' });
  execFileSync('node', [path.join(tools, 'replay.mjs'), out], { stdio: 'pipe' });
  const layers = JSON.parse(fs.readFileSync(path.join(out, 'spec.json'), 'utf8')).comps.V.layers;
  assert.equal(layers.filter((l) => /^raster flat_/.test(l.footage || '')).length, 2, layers.map((l) => l.name + ' ' + (l.footage || '')).join(', '));
  assert.ok(layers.some((l) => l.shape && JSON.stringify(l.shape).includes('ellipse')), 'the plain circle stays a native shape');
  fs.rmSync(out, { recursive: true, force: true });
});

test('an SVG gradient on a shape that grows follows the shape (objectBoundingBox keyed per frame)', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(here, 'fixtures/gradient-grow.html'), out, '--seconds', '1.2', '--fps', '10', '--size', '640x360', '--name', 'Grow'], { stdio: 'pipe' });
  execFileSync('node', [path.join(tools, 'replay.mjs'), out], { stdio: 'pipe' });
  const fills = [];
  JSON.stringify(JSON.parse(fs.readFileSync(path.join(out, 'spec.json'), 'utf8')), (k, v) => { if (k === 'gfill') fills.push(v); return v; });
  assert.equal(fills.length, 2, JSON.stringify(fills));
  for (const g of fills) {
    assert.ok(Array.isArray(g.start?.keys), `the gradient's moving end is keyed: ${JSON.stringify(g).slice(0, 300)}`);
    const first = g.start.keys[0][1], last = g.start.keys.at(-1)[1];
    assert.ok(Math.abs(first[1] - 280) < 1 && Math.abs(last[1] - 20) < 1, `the top of the gradient rises with the bar (y 280 -> 20): ${JSON.stringify(g.start.keys.map((k) => k[1]))}`);
    const end = Array.isArray(g.end?.keys) ? g.end.keys.at(-1)[1] : g.end; // an end that does not move stays a plain value
    assert.ok(Math.abs(end[1] - 320) < 1, 'the bottom stays on the axis');
  }
  fs.rmSync(out, { recursive: true, force: true });
});

test('SVG glow particles (radial gradient haze on an oval + a moving gradient dot) come in looking right', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(here, 'fixtures/svg-glow.html'), out, '--seconds', '1', '--fps', '10', '--size', '640x360', '--control', 'fn:renderAt', '--name', 'G'], { stdio: 'pipe' });
  execFileSync('node', [path.join(tools, 'replay.mjs'), out], { stdio: 'pipe' });
  const layers = JSON.parse(fs.readFileSync(path.join(out, 'spec.json'), 'utf8')).comps.G.layers;
  assert.ok(layers.some((l) => /^raster flat_/.test(l.footage || '')), 'the oval haze is a flat image');
  const fills = [];
  JSON.stringify(layers, (k, v) => { if (k === 'gfill') fills.push(v); return v; });
  assert.ok(fills.some((g) => Array.isArray(g.start?.keys)), 'the moving dot\'s gradient follows it');
  fs.rmSync(out, { recursive: true, force: true });
});

test('a Remotion composition lays out with Remotion\'s border-box sizing (padding does not widen the content)', { skip: !pkgs && 'set CAPTURE_TEST_PACKAGES' }, () => {
  const dir = fixtureCopy('remotion-padding', pkgs);
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), dir, out, '--composition', 'Pad', '--seconds', '0.2'], { stdio: 'pipe' });
  const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
  const bar = cap.frames[0].items.find((i) => i.h === 100);
  assert.ok(bar, JSON.stringify(cap.frames[0].items.map((i) => [i.key, i.w, i.h])));
  assert.equal(bar.w, 400, 'the 640 px frame minus 2 x 120 px padding, as Remotion draws it');
  fs.rmSync(out, { recursive: true, force: true });
  fs.rmSync(path.dirname(dir), { recursive: true, force: true });
});

test('a page background replay cannot draw (repeating conic checkerboard) comes in as a still image, not white', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(here, 'fixtures/conic-bg.html'), out, '--seconds', '0.2', '--fps', '10', '--size', '640x360', '--name', 'Bg'], { stdio: 'pipe' });
  execFileSync('node', [path.join(tools, 'replay.mjs'), out], { stdio: 'pipe' });
  const spec = JSON.parse(fs.readFileSync(path.join(out, 'spec.json'), 'utf8'));
  const bg = spec.comps.Bg.layers.find((l) => /^raster /.test(l.footage || ''));
  assert.ok(bg, spec.comps.Bg.layers.map((l) => l.name).join(', '));
  const file = spec.footage[bg.footage].path;
  assert.ok(fs.statSync(file).size > 0, 'the background still was shot');
  fs.rmSync(out, { recursive: true, force: true });
});

test('gradient text whose words change (a counter) keeps its gradient box as wide as its widest frame', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(here, 'fixtures/gradient-counter.html'), out, '--seconds', '1', '--fps', '10', '--size', '640x360', '--name', 'N'], { stdio: 'pipe' });
  execFileSync('node', [path.join(tools, 'replay.mjs'), out], { stdio: 'pipe' });
  const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
  const widest = Math.max(...cap.frames.flatMap((f) => f.items.filter((i) => i.ebox).map((i) => i.ebox[0])));
  const G = JSON.parse(fs.readFileSync(path.join(out, 'spec.json'), 'utf8')).comps.N.layers.find((l) => / gradient$/.test(l.name));
  assert.ok(G, 'the gradient box layer');
  assert.ok(widest > 300 && Math.abs(G.shape[0].rect.size[0] - widest) < 1, `box ${G.shape[0].rect.size[0]} vs widest frame ${widest}`);
  fs.rmSync(out, { recursive: true, force: true });
});

test('a Remotion <Still> (a thumbnail next to the videos) can be chosen as a one-frame composition', { skip: !pkgs && 'set CAPTURE_TEST_PACKAGES' }, () => {
  const dir = fixtureCopy('remotion-still', pkgs);
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), dir, out, '--composition', 'Thumbnail'], { stdio: 'pipe' });
  const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
  assert.equal(cap.composition, 'Thumbnail');
  assert.deepEqual([cap.W, cap.H, cap.frames.length], [640, 360, 1]);
  assert.deepEqual(cap.compositions.map((c) => c.id), ['Teaser', 'Thumbnail']);
  fs.rmSync(out, { recursive: true, force: true });
  fs.rmSync(path.dirname(dir), { recursive: true, force: true });
});

test('clip-path: inset with only a top inset (show the bottom half) is a mask, not a hidden element', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(here, 'fixtures/clip-inset-half.html'), out, '--seconds', '0.2', '--fps', '10', '--size', '640x360', '--name', 'Split'], { stdio: 'pipe' });
  execFileSync('node', [path.join(tools, 'replay.mjs'), out], { stdio: 'pipe' });
  const layers = JSON.parse(fs.readFileSync(path.join(out, 'spec.json'), 'utf8')).comps.Split.layers;
  const masked = layers.filter((l) => l.masks?.length);
  assert.equal(masked.length, 3, `all three clipped elements come in with a mask: ${layers.map((l) => l.name).join(', ')}`);
  fs.rmSync(out, { recursive: true, force: true });
});

test('a picture inside an SVG (<image>, as matplotlib writes heatmaps) comes in as a flat image, not dropped', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(here, 'fixtures/svg-image.html'), out, '--seconds', '0.2', '--fps', '10', '--size', '640x360', '--name', 'I'], { stdio: 'pipe' });
  execFileSync('node', [path.join(tools, 'replay.mjs'), out], { stdio: 'pipe' });
  const layers = JSON.parse(fs.readFileSync(path.join(out, 'spec.json'), 'utf8')).comps.I.layers;
  assert.ok(layers.some((l) => /^raster flat_/.test(l.footage || '')), layers.map((l) => l.name).join(', '));
  fs.rmSync(out, { recursive: true, force: true });
});

test('SVG <use> (matplotlib markers) keeps its native path: never shot as a flat picture (W-24)', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(here, 'fixtures/svg-use.html'), out, '--seconds', '0.2', '--fps', '10', '--size', '640x360', '--name', 'U'], { stdio: 'pipe' });
  execFileSync('node', [path.join(tools, 'replay.mjs'), out], { stdio: 'pipe' });
  const layers = JSON.parse(fs.readFileSync(path.join(out, 'spec.json'), 'utf8')).comps.U.layers;
  assert.ok(!layers.some((l) => /^raster flat_/.test(l.footage || '')), layers.map((l) => `${l.name} ${l.footage || ''}`).join(', '));
  assert.ok(layers.length >= 3, layers.map((l) => l.name).join(', '));
  fs.rmSync(out, { recursive: true, force: true });
});

test('CSS ::before / ::after: a positioned one is its own box / text layer; one not mapped is flagged, not dropped', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'appa-capture-test-'));
  execFileSync('node', [path.join(tools, 'capture.mjs'), path.join(here, 'fixtures/pseudo/index.html'), out, '--seconds', '0.2', '--fps', '10', '--size', '640x360'], { stdio: 'pipe' });
  const cap = JSON.parse(fs.readFileSync(path.join(out, 'capture.json'), 'utf8'));
  const it = Object.fromEntries(cap.frames[0].items.map((i) => [i.key, i]));
  const dot = it['body>div.a|before|box'];
  assert.ok(dot, 'the ::before dot is a box');
  assert.deepEqual([dot.w, dot.h, dot.rad[0], dot.bg, dot.m[4], dot.m[5]], [20, 20, 10, 'rgb(255, 51, 51)', 30, 80], 'its size, round corners, colour and place');
  const txt = it['body>div.a|after|t1l1'];
  assert.deepEqual([txt?.text, txt?.color, txt?.font.size, txt?.m[4], txt?.m[5]], ['after', 'rgb(68, 255, 68)', 30, 60, 140], 'content: "after" is a text layer');
  const line = it['body>div.b|after|box'];
  assert.ok(line && line.bg === 'rgb(255, 170, 0)' && line.h === 6 && Math.abs(line.w - it['body>div.b|t1l1'].tw) < 0.5, 'the underline spans the text');
  assert.ok(line.z > it['body>div.b|t1l1'].z && dot.z < it['body>div.a|box'].z + 1, 'paint order: ::before under the content, ::after over it');
  assert.ok(cap.flags.some((f) => /^unsupported: ::before/.test(f)), 'the inline ::before is flagged');
  assert.ok(!cap.flags.some((f) => /::after/.test(f)), 'a clearfix ::after (draws nothing) is not');
  execFileSync('node', [path.join(tools, 'replay.mjs'), out], { stdio: 'pipe' });
  fs.rmSync(out, { recursive: true, force: true });
});

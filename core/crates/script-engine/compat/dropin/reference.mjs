// Browser reference renders for the drop-in corpus: `node reference.mjs [scene ...]`.
//
// Opens each scenes/<name>/index.html unmodified in headless Chromium (WebGL via SwiftShader/ANGLE)
// and saves ref/<name>.png. Time is virtual and runs on the same clock as the APPA engine
// (CLIP-CONTRACT.md "Time and randomness"): performance.now() = frame / fps * 1000, Date.now() =
// 2026-01-01 + clip time, requestAnimationFrame callbacks run in 60 Hz batches (as the capture runs them), CSS / Web Animations
// and SVG SMIL are seeked to the frame time, Math.random is seeded. Frames 0..=LAST run in order and
// frame LAST is captured. There is no network: three.js URLs (CDN or ./node_modules) are served from
// a local three.js copy, files next to the page from the scene folder, everything else is aborted.
//
// Needs the playwright and three npm packages (installed next to this file, or PLAYWRIGHT / THREE_DIR)
// and a Chromium (playwright's cached headless shell, or CHROME_PATH). The PNGs are committed, so the scoreboard itself needs no browser.
import { readFile, writeFile, readdir } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { join, extname, dirname } from 'node:path';
import { homedir } from 'node:os';

// CORPUS=<dir> renders another folder of the same shape (manifest.json, scenes/, ref/), e.g. tests/fidelity.
const here = process.env.CORPUS || dirname(new URL(import.meta.url).pathname);
const home = homedir();
const kit = join(here, 'node_modules');
const { chromium } = await import(process.env.PLAYWRIGHT || join(kit, 'playwright/index.mjs'));
const chrome = process.env.CHROME_PATH || join(home, 'Library/Caches/ms-playwright/chromium_headless_shell-1223/chrome-headless-shell-mac-arm64/chrome-headless-shell');
const threeDir = process.env.THREE_DIR || join(kit, 'three');
const manifest = JSON.parse(await readFile(join(here, 'manifest.json'), 'utf8'));
const FPS = manifest.fps, LAST = manifest.last;
const types = { '.html': 'text/html', '.js': 'text/javascript', '.mjs': 'text/javascript', '.json': 'application/json', '.png': 'image/png', '.jpg': 'image/jpeg', '.svg': 'image/svg+xml', '.css': 'text/css', '.glb': 'model/gltf-binary', '.hdr': 'application/octet-stream', '.wav': 'audio/wav' };

const clock = `(() => {
  let now = 0; const T0 = Date.UTC(2026, 0, 1);
  performance.now = () => now;
  const RealDate = Date;
  globalThis.Date = class extends RealDate { constructor(...a) { a.length ? super(...a) : super(T0 + now); } static now() { return T0 + now; } };
  let s = 1234; Math.random = () => { s |= 0; s = s + 0x6D2B79F5 | 0; let t = Math.imul(s ^ s >>> 15, 1 | s); t = t + Math.imul(t ^ t >>> 7, 61 | t) ^ t; return ((t ^ t >>> 14) >>> 0) / 4294967296; };
  let queue = [], id = 0;
  window.requestAnimationFrame = (cb) => { queue.push([++id, cb]); return id; };
  window.cancelAnimationFrame = (n) => { queue = queue.filter(([i]) => i !== n); };
  // requestAnimationFrame batches on a 60 Hz grid, the same rule as the capture (tools/capture/capture-page.js):
  // the batches due by the frame time (at least one), the last one exactly at it
  let ticks = 0;
  const batch = () => { const run = queue; queue = []; for (const [, cb] of run) cb(now); };
  window.__appaFrame = (n) => {
    const t = n / ${FPS}, from = now / 1000, k = Math.max(1, Math.floor(t * 60 + 1e-3) + 1 - ticks);
    ticks += k;
    for (let j = 1; j < k; j++) { now = (t <= from ? t : from + (t - from) * j / k) * 1000; batch(); }
    now = t * 1000;
    for (const a of document.getAnimations()) { a.pause(); a.currentTime = now; }
    for (const svg of document.querySelectorAll('svg')) { svg.pauseAnimations(); svg.setCurrentTime(now / 1000); }
    batch();
  };
})();`;

const wanted = process.argv.slice(2);
const names = (await readdir(join(here, 'scenes'))).filter((n) => !n.startsWith('.')).sort().filter((n) => !wanted.length || wanted.includes(n));
const browser = await chromium.launch({ executablePath: chrome, args: ['--use-angle=swiftshader', '--enable-unsafe-swiftshader', '--ignore-gpu-blocklist'] });
let bad = 0;
for (const name of names) {
  const dir = join(here, 'scenes', name);
  const size = { width: 640, height: 360, ...(manifest.scenes[name]?.size || {}) };
  const page = await browser.newPage({ viewport: size, deviceScaleFactor: 1 });
  const errors = [];
  page.on('pageerror', (e) => errors.push(`pageerror: ${e.message}`));
  page.on('console', (m) => m.type() === 'error' && errors.push(`console.error: ${m.text()}`));
  await page.addInitScript(clock);
  await page.route('**/*', async (route) => {
    const url = new URL(route.request().url());
    const three = url.pathname.match(/\/three(?:@[^/]+)?\/((?:build|examples|src)\/.*)$/);
    const file = three ? join(threeDir, three[1]) : url.host === 'scene.local' ? join(dir, decodeURIComponent(url.pathname)) : null;
    if (!file || !existsSync(file)) return route.abort();
    return route.fulfill({ body: await readFile(file), contentType: types[extname(file)] || 'application/octet-stream' });
  });
  await page.goto('http://scene.local/index.html', { waitUntil: 'networkidle' });
  await page.waitForTimeout(300); // async loader callbacks (GLTFLoader.load, image decode) settle
  for (let n = 0; n <= LAST; n++) await page.evaluate((n) => window.__appaFrame(n), n);
  await page.screenshot({ path: join(here, 'ref', `${name}.png`) });
  await page.close();
  // A broken reference is not a reference: the snippet itself must work in a real browser.
  const real = errors.filter((e) => !/ERR_FAILED|Failed to load resource/.test(e));
  if (real.length) bad++;
  console.log(`${name}: ${real.length ? 'BROKEN IN BROWSER ' + real.join(' / ') : 'ok'}`);
}
await browser.close();
await writeFile(join(here, 'ref', 'chromium.txt'), `${chrome.replace(home, "~")}\nthree ${JSON.parse(await readFile(join(threeDir, 'package.json'), 'utf8')).version}\n`);
if (bad) process.exit(1);

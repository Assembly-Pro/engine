// In-page sampler: installed with page.addInitScript before any page script runs.
// 1) virtual clock (performance.now / Date / requestAnimationFrame / timers driven by __capAdvance)
// 2) __capSnap(): every visible painted thing as a flat record with a stage-space matrix.
(() => {
  // ---------------------------------------------------------------- virtual clock
  let vt = 0; // seconds
  const realDateNow = Date.now.bind(Date);
  const base = 1767225600000; // fixed epoch: 2026-01-01
  const RealDate = Date;
  performance.now = () => vt * 1000;
  Date.now = () => base + vt * 1000;
  // eslint-disable-next-line no-global-assign
  Date = class extends RealDate { constructor(...a) { if (a.length) super(...a); else super(base + vt * 1000); } static now() { return base + vt * 1000; } };
  let rafQ = [], rafId = 1;
  const rafFns = new WeakSet(); // functions the page runs as its animation loop
  window.requestAnimationFrame = (cb) => { const id = rafId++; rafQ.push([id, cb]); if (typeof cb === 'function') rafFns.add(cb); return id; };
  window.__capIsLoop = (f) => rafFns.has(f);
  window.cancelAnimationFrame = (id) => { rafQ = rafQ.filter((r) => r[0] !== id); };
  const timers = []; let tid = 1;
  const realST = window.setTimeout;
  window.setTimeout = (cb, ms, ...a) => { if (typeof cb !== 'function') return 0; const id = tid++; timers.push({ id, at: vt + (ms || 0) / 1000, cb, a }); return id; };
  window.clearTimeout = (id) => { const i = timers.findIndex((x) => x.id === id); if (i >= 0) timers.splice(i, 1); };
  window.setInterval = (cb, ms, ...a) => { const id = tid++; const iv = Math.max(1, ms || 0) / 1000; const t = { id, at: vt + iv, cb, a, iv }; timers.push(t); return id; };
  window.clearInterval = window.clearTimeout;
  window.__capRealTimeout = realST;
  // seeded Math.random (same generator and seed as the engine's clip clock), so a capture is repeatable
  let seed = 1234;
  Math.random = () => { seed |= 0; seed = seed + 0x6D2B79F5 | 0; let x = Math.imul(seed ^ seed >>> 15, 1 | seed); x = x + Math.imul(x ^ x >>> 7, 61 | x) ^ x; return ((x ^ x >>> 14) >>> 0) / 4294967296; };
  // WebGL canvases keep their pixels after compositing, so a canvas can be read back after its frame drew
  const realGetContext = HTMLCanvasElement.prototype.getContext;
  HTMLCanvasElement.prototype.getContext = function (type, attrs) {
    if (/^(webgl2?|experimental-webgl)$/.test(type)) attrs = { ...(attrs || {}), preserveDrawingBuffer: true };
    return realGetContext.call(this, type, attrs);
  };
  // three.js tells its devtools hook about each renderer it makes: that renderer starts clearing to transparent (as
  // `alpha: true` does), and the page gets no white page behind it (__capSnap `transparent`), so a 3D graphic sits
  // over the footage like any other. A page that then sets a clear colour or a scene background paints its own.
  window.__capThree = false;
  try { // (the no-browser renderer has no constructible EventTarget; it records no WebGL anyway)
    const hook = new EventTarget();
    hook.addEventListener('observe', (e) => {
      const r = e.detail;
      if (r && (r.isWebGLRenderer || r.isWebGPURenderer) && typeof r.setClearAlpha === 'function') { r.setClearAlpha(0); window.__capThree = true; }
    });
    if (!window.__THREE_DEVTOOLS__) window.__THREE_DEVTOOLS__ = hook;
  } catch (e) { /* */ }
  let mediaTick = () => {}; // media sound below: ends the sounds that ran out by now
  // requestAnimationFrame runs at a 60 Hz display rate, as in the browser the page was written in: a loop that
  // adds a step per call (`rotation.y += 0.01`, three.js examples) keeps its on-screen speed at any capture fps.
  // The last batch before a frame runs at the frame's time, so time-based loops draw exactly that time.
  const HZ = 60;
  let ticks = 0; // batches run so far
  const tick = (t) => {
    // timers due up to t (in order), then one rAF batch at t
    for (let guard = 0; guard < 10000; guard++) {
      timers.sort((x, y) => x.at - y.at || x.id - y.id);
      const n = timers[0];
      if (!n || n.at > t + 1e-9) break;
      vt = n.at;
      if (n.iv) n.at += n.iv; else timers.shift();
      try { n.cb(...n.a); } catch (e) { console.error(e); }
    }
    vt = t;
    const q = rafQ; rafQ = [];
    for (const [, cb] of q) { try { cb(t * 1000); } catch (e) { console.error(e); } }
    mediaTick();
  };
  // a real task between batches, so a loop that asks for its next frame only after an await (p5 2.x draw,
  // async render loops) is in the next batch, as in a browser
  const yieldTask = () => new Promise((r) => { const c = new MessageChannel(); c.port1.onmessage = () => r(); c.port2.postMessage(0); });
  window.__capAdvance = async (t) => {
    // the batches due by t on the 60 Hz grid (one at 0), at least one per frame; seeking back runs one at t
    const from = vt, k = Math.max(1, Math.floor(t * HZ + 1e-3) + 1 - ticks); // 1e-3: frame times come rounded to 6 digits
    ticks += k;
    for (let j = 1; j <= k; j++) {
      if (j > 1) await yieldTask();
      tick(j === k || t <= from ? t : from + (t - from) * j / k);
    }
  };
  window.__capVT = () => vt;
  window.__capSetClock = (t) => { vt = t; }; // the clock reads t (a page time function may read it too)

  // ---------------------------------------------------------------- media sound
  // <audio> / <video> sound on the virtual clock: play(), pause(), currentTime, paused and ended follow page time, so
  // a sound the page starts at 2 s sits at 2 s of the capture however slowly frames are drawn. Audio elements do not
  // really play (nothing to hear headless); videos still do, for their pictures. A page that only seeks its media
  // (a player drawing frame by frame, like Remotion's) is followed by its currentTime. __capMedia() samples every
  // element that played or was seeked, in the page or not (new Audio(src).play()).
  const MP = HTMLMediaElement.prototype;
  const realPlay = MP.play, realPause = MP.pause;
  const desc = (k) => Object.getOwnPropertyDescriptor(MP, k);
  const ctD = desc('currentTime'), pausedD = desc('paused'), endedD = desc('ended');
  const mediaEls = new Set();
  let mediaN = 0, webAudio = false;
  const later = (el, type) => Promise.resolve().then(() => el.dispatchEvent(new Event(type)));
  const mst = (el) => { if (!el.__cap) { el.__cap = { playing: false, at: vt, from: ctD.get.call(el), ended: false }; mediaEls.add(el); } return el.__cap; };
  const mtime = (el, s) => {
    let m = s.from + (s.playing ? (vt - s.at) * el.playbackRate : 0);
    const d = el.duration;
    if (s.playing && el.loop && isFinite(d) && d > 0 && m >= d) m %= d;
    return m;
  };
  mediaTick = () => {
    for (const el of mediaEls) {
      const s = el.__cap, d = el.duration;
      if (!s.playing || el.loop || !(isFinite(d) && d > 0) || mtime(el, s) < d) continue;
      Object.assign(s, { from: d, at: vt, playing: false, ended: true });
      later(el, 'pause'); later(el, 'ended');
    }
  };
  MP.play = function () {
    const s = mst(this);
    if (!s.playing) {
      Object.assign(s, { from: s.ended ? 0 : mtime(this, s), at: vt, playing: true, ended: false });
      later(this, 'play'); later(this, 'playing');
    }
    if (this instanceof HTMLVideoElement) realPlay.call(this).catch(() => {});
    return Promise.resolve();
  };
  MP.pause = function () {
    const s = mst(this);
    if (s.playing) { Object.assign(s, { from: mtime(this, s), at: vt, playing: false }); later(this, 'pause'); }
    return realPause.call(this);
  };
  Object.defineProperty(MP, 'currentTime', { configurable: true, enumerable: true,
    get() { return this.__cap ? mtime(this, this.__cap) : ctD.get.call(this); },
    set(v) { Object.assign(mst(this), { from: +v, at: vt, ended: false }); ctD.set.call(this, v); } });
  Object.defineProperty(MP, 'paused', { configurable: true, enumerable: true, get() { return this.__cap ? !this.__cap.playing : pausedD.get.call(this); } });
  Object.defineProperty(MP, 'ended', { configurable: true, enumerable: true, get() { return this.__cap ? this.__cap.ended : endedD.get.call(this); } });
  // Web Audio (oscillators, decoded buffers) is not captured: only noted
  if (window.AudioScheduledSourceNode) {
    const realStart = AudioScheduledSourceNode.prototype.start;
    AudioScheduledSourceNode.prototype.start = function (...a) { webAudio = true; return realStart.apply(this, a); };
  }
  // this frame's sound sources: media time, playing, volume (0 when muted), rate; `key` is the element id (its DOM
  // path), or `audio:<n>` for one not in the page
  window.__capMedia = function () {
    mediaTick();
    // media in the page join on sight (a player may only seek it from its second frame); autoplay plays from here
    for (const el of document.querySelectorAll('audio,video')) {
      if (el.__cap) continue;
      const s = mst(el);
      if (!el.autoplay) continue;
      Object.assign(s, { from: 0, at: vt, playing: true });
      if (el instanceof HTMLAudioElement) realPause.call(el);
    }
    const els = [];
    for (const el of mediaEls) {
      const s = el.__cap;
      if (!el.isConnected && !s.playing) continue;
      const src = el.currentSrc || el.src || el.querySelector('source')?.src || '';
      if (!src) continue;
      if (!el.__capId) el.__capId = ++mediaN;
      const d = el.duration;
      els.push({ id: el.__capId, key: el.isConnected ? sig(el) : 'audio:' + el.__capId, tag: el.tagName.toLowerCase(), src,
        mt: Math.round(mtime(el, s) * 1e6) / 1e6, playing: s.playing, vol: el.muted ? 0 : el.volume,
        rate: el.playbackRate, loop: el.loop, dur: isFinite(d) ? d : null });
    }
    return { els, webAudio };
  };

  // ---------------------------------------------------------------- helpers
  const I = [1, 0, 0, 1, 0, 0];
  const mul = (m, n) => [m[0] * n[0] + m[2] * n[1], m[1] * n[0] + m[3] * n[1], m[0] * n[2] + m[2] * n[3], m[1] * n[2] + m[3] * n[3], m[0] * n[4] + m[2] * n[5] + m[4], m[1] * n[4] + m[3] * n[5] + m[5]];
  const tr = (x, y) => [1, 0, 0, 1, x, y];
  const isId = (m) => Math.abs(m[0] - 1) < 1e-9 && Math.abs(m[1]) < 1e-9 && Math.abs(m[2]) < 1e-9 && Math.abs(m[3] - 1) < 1e-9 && Math.abs(m[4]) < 1e-9 && Math.abs(m[5]) < 1e-9;
  const apply = (m, x, y) => [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]];
  const r4 = (v) => Math.round(v * 1e4) / 1e4;
  const rm = (m) => m.map(r4);
  const flags = new Set();

  function localTransform(st) {
    // CSS individual transforms apply translate, rotate, scale, then transform
    let m = I;
    if (st.translate && st.translate !== 'none') {
      const p = st.translate.split(/\s+/).map(parseFloat);
      m = mul(m, tr(p[0] || 0, p[1] || 0));
      if (p.length > 2 && p[2]) flags.add('3d-translate');
    }
    if (st.rotate && st.rotate !== 'none') {
      const mm = /(-?[\d.e+-]+)deg/.exec(st.rotate); const a = mm ? parseFloat(mm[1]) * Math.PI / 180 : 0;
      if (/\s/.test(st.rotate.trim()) && !/^z\s/.test(st.rotate)) flags.add('3d-rotate');
      m = mul(m, [Math.cos(a), Math.sin(a), -Math.sin(a), Math.cos(a), 0, 0]);
    }
    if (st.scale && st.scale !== 'none') {
      const p = st.scale.split(/\s+/).map(parseFloat);
      m = mul(m, [p[0], 0, 0, p.length > 1 ? p[1] : p[0], 0, 0]);
    }
    if (st.transform && st.transform !== 'none') {
      const d = new DOMMatrixReadOnly(st.transform);
      if (!d.is2D) flags.add('3d-transform(flattened)');
      m = mul(m, [d.a, d.b, d.c, d.d, d.e, d.f]);
    }
    return m;
  }

  function colorOf(s) { return s; }

  const SVGNS = 'http://www.w3.org/2000/svg';
  const sigCache = new WeakMap();
  function sig(el) {
    if (sigCache.has(el)) return sigCache.get(el);
    let s;
    if (el === document.body || !el.parentElement) s = el.tagName.toLowerCase();
    else if (el.id && !/^\d/.test(el.id)) s = '#' + el.id;
    else {
      const p = el.parentElement;
      const cls = (el.getAttribute('class') || '').trim().split(/\s+/)[0] || '';
      let i = 0;
      for (const c of p.children) { if (c === el) break; if (c.tagName === el.tagName && ((c.getAttribute('class') || '').trim().split(/\s+/)[0] || '') === cls) i++; }
      s = sig(p) + '>' + el.tagName.toLowerCase() + (cls ? '.' + cls : '') + (i ? ':' + i : '');
    }
    sigCache.set(el, s);
    return s;
  }

  const canvas2d = document.createElement('canvas').getContext('2d');
  const metricCache = new Map();
  function fontMetrics(font) {
    if (metricCache.has(font)) return metricCache.get(font);
    canvas2d.font = font;
    const m = canvas2d.measureText('Hgjy');
    const r = { a: m.fontBoundingBoxAscent, d: m.fontBoundingBoxDescent };
    metricCache.set(font, r);
    return r;
  }

  function textTransform(s, tt) {
    if (tt === 'uppercase') return s.toUpperCase();
    if (tt === 'lowercase') return s.toLowerCase();
    if (tt === 'capitalize') return s.replace(/\b\p{L}/gu, (c) => c.toUpperCase());
    return s;
  }

  const heavyPrev = new Map(); // key -> last heavy json (sent only when it changes)

  // `inset(50%)` (the visually-hidden pattern) and any inset whose sides meet: nothing of the box shows. A one-sided
  // inset such as `inset(50% 0 0 0)` (show the bottom half) is a real clip, not hidden.
  function clippedToNothing(cp) {
    const m = /^inset\(([^)]*)\)$/.exec(cp || '');
    if (!m) return false;
    const v = m[1].split(/\s+round\s+/)[0].trim().split(/\s+/);
    if (!v.every((x) => /^-?[\d.]+%$/.test(x))) return false;
    const [t, r = t, b = t, l = r] = v.map(parseFloat);
    return t + b >= 100 || l + r >= 100;
  }

  // the usual visually-hidden patterns: clipped to nothing, or a 1x1 px box that hides its overflow
  function srOnly(el, cs) {
    if (cs.position !== 'absolute' && cs.position !== 'fixed') return false;
    if (/^rect\(0(px)?,? 0(px)?,? 0(px)?,? 0(px)?\)$/.test(cs.clip)) return true;
    if (clippedToNothing(cs.clipPath)) return true;
    const b = el.getBoundingClientRect();
    return b.width <= 1 && b.height <= 1 && cs.overflow !== 'visible';
  }

  // canvases and videos change every frame: __capGrab() returns this frame's pixels of each one the last
  // snapshot saw, drawn at its CSS box size (PNG data URLs, keyed like the snapshot items)
  const rasterEls = new Map();
  window.__capGrab = function () {
    const out = {};
    for (const [key, el] of rasterEls) {
      if (!el.isConnected) continue;
      const w = Math.max(1, Math.round(el.offsetWidth)), h = Math.max(1, Math.round(el.offsetHeight)); // layout box, transforms apart
      const c = document.createElement('canvas'); c.width = w; c.height = h;
      try { c.getContext('2d').drawImage(el, 0, 0, w, h); out[key] = c.toDataURL('image/png'); } catch (e) { /* tainted or not ready */ }
    }
    return out;
  };

  // ---------------------------------------------------------------- snapshot
  // CSS filters of the ancestors (inner first): a filtered container dims / tints everything inside it
  let filtCache = new Map(); // per snapshot
  function upFilter(el) {
    const p = el && el.parentElement;
    if (!p || p === document.documentElement) return '';
    if (filtCache.has(p)) return filtCache.get(p);
    const f = getComputedStyle(p).filter;
    const v = [f !== 'none' ? f : '', upFilter(p)].filter(Boolean).join(' ');
    filtCache.set(p, v); return v;
  }
  const FILTER_FNS = /^(blur|drop-shadow|brightness|contrast|saturate|grayscale|sepia|hue-rotate|invert|opacity)$/;
  // whitespace / comma split at paren depth 0
  function splitTop(s, re) { const out = []; let d = 0, cur = ''; for (const ch of s) { if (ch === '(') d++; else if (ch === ')') d--; if (d === 0 && re.test(ch)) { if (cur.trim()) out.push(cur.trim()); cur = ''; } else cur += ch; } if (cur.trim()) out.push(cur.trim()); return out; }
  function len(v, ref) { // computed length: px, %, calc(% +- px)
    if (/^calc\(/.test(v)) {
      const e = v.slice(5, -1).replace(/(-?[\d.]+(?:e-?\d+)?)(%|px)?/g, (m, n, u) => (u === '%' ? `(${n}*${ref}/100)` : `(${n})`));
      if (!/^[\d.e()+\-*/\s]*$/.test(e)) return NaN;
      try { return Function('return ' + e)(); } catch (x) { return NaN; }
    }
    if (!/^-?[\d.]+(e-?\d+)?(px|%)?$/.test(v)) return NaN;
    return v.endsWith('%') ? parseFloat(v) * ref / 100 : parseFloat(v);
  }
  const KW = { left: '0%', top: '0%', center: '50%', right: '100%', bottom: '100%' };
  const K = 0.5522847498;
  function ellipseOutline(cx, cy, rx, ry) { // 4 cubic segments, clockwise from the top
    return { bez: 1, pts: [cx, cy - ry, cx + K * rx, cy - ry, cx + rx, cy - K * ry, cx + rx, cy, cx + rx, cy + K * ry, cx + K * rx, cy + ry, cx, cy + ry,
      cx - K * rx, cy + ry, cx - rx, cy + K * ry, cx - rx, cy, cx - rx, cy - K * ry, cx - K * rx, cy - ry, cx, cy - ry] };
  }
  // a CSS basic shape (computed clip-path) on a w x h border box -> {pts} polygon or {bez: 1, pts} cubic outline
  // [x0 y0 (c1 c2 p)...], local box space; null = not mappable (url(), path(), other reference boxes...)
  function basicShape(s, w, h) {
    const m = /^([a-z]+)\((.*)\)\s*(border-box)?$/.exec(s.trim());
    if (!m) return null;
    const [, fn, body] = m;
    const at = (str) => { // "at X Y" -> [x, y]
      const t = str ? splitTop(str, /\s/).map((x) => KW[x] || x) : ['50%', '50%'];
      if (t.length !== 2) return null;
      const p = [len(t[0], w), len(t[1], h)];
      return p.every(Number.isFinite) ? p : null;
    };
    if (fn === 'inset') {
      const [a, rr] = body.split(/\s+round\s+/);
      const t = splitTop(a, /\s/); const T = [t[0], t[1] ?? t[0], t[2] ?? t[0], t[3] ?? t[1] ?? t[0]];
      const [it, ir, ib, il] = [len(T[0], h), len(T[1], w), len(T[2], h), len(T[3], w)];
      if (![it, ir, ib, il].every(Number.isFinite)) return null;
      const x0 = il, y0 = it, x1 = Math.max(x0, w - ir), y1 = Math.max(y0, h - ib);
      if (!rr) return { pts: [x0, y0, x1, y0, x1, y1, x0, y1] };
      if (rr.includes('/')) return null;
      const q = splitTop(rr, /\s/); const Q = [q[0], q[1] ?? q[0], q[2] ?? q[0], q[3] ?? q[1] ?? q[0]];
      const lim = Math.min(x1 - x0, y1 - y0) / 2;
      const [a1, a2, a3, a4] = Q.map((v) => Math.min(lim, Math.max(0, len(v, Math.min(w, h)))));
      if (![a1, a2, a3, a4].every(Number.isFinite)) return null;
      const L = (ax, ay, bx, by) => [ax, ay, bx, by, bx, by]; // straight edge as a cubic
      const C = (ax, ay, bx, by, cx, cy) => [ax, ay, bx, by, cx, cy];
      return { bez: 1, pts: [x0 + a1, y0,
        ...L(x0 + a1, y0, x1 - a2, y0), ...C(x1 - a2 + K * a2, y0, x1, y0 + a2 - K * a2, x1, y0 + a2),
        ...L(x1, y0 + a2, x1, y1 - a3), ...C(x1, y1 - a3 + K * a3, x1 - a3 + K * a3, y1, x1 - a3, y1),
        ...L(x1 - a3, y1, x0 + a4, y1), ...C(x0 + a4 - K * a4, y1, x0, y1 - a4 + K * a4, x0, y1 - a4),
        ...L(x0, y1 - a4, x0, y0 + a1), ...C(x0, y0 + a1 - K * a1, x0 + a1 - K * a1, y0, x0 + a1, y0)] };
    }
    if (fn === 'circle' || fn === 'ellipse') {
      const [rs, ps] = (' ' + body).split(/\s+at\s+/);
      const c = at(ps); if (!c) return null;
      const side = (k, ref, lo, hi) => (k === 'farthest-side' ? Math.max(lo, hi) : k === 'closest-side' || k === undefined ? Math.min(lo, hi) : len(k, ref));
      const r = splitTop(rs.trim(), /\s/);
      if (fn === 'circle') {
        const k = r[0];
        const v = k === 'farthest-side' ? Math.max(c[0], c[1], w - c[0], h - c[1]) : k === 'closest-side' || k === undefined ? Math.min(c[0], c[1], w - c[0], h - c[1]) : len(k, Math.hypot(w, h) / Math.SQRT2);
        return Number.isFinite(v) ? ellipseOutline(c[0], c[1], v, v) : null;
      }
      const rx = side(r[0], w, c[0], w - c[0]), ry = side(r[1], h, c[1], h - c[1]);
      return Number.isFinite(rx) && Number.isFinite(ry) ? ellipseOutline(c[0], c[1], rx, ry) : null;
    }
    if (fn === 'polygon') {
      const ptsS = splitTop(body, /,/).filter((x) => !/^(nonzero|evenodd)$/.test(x));
      const pts = [];
      for (const p of ptsS) { const t = splitTop(p, /\s/); if (t.length !== 2) return null; pts.push(len(t[0], w), len(t[1], h)); }
      return pts.length >= 6 && pts.every(Number.isFinite) ? { pts } : null;
    }
    return null;
  }
  // flat elements: shot one frame at a time in place (transforms, filters, clips, ancestors' effects all
  // kept) with everything else on the page hidden and the ancestors' own paint made transparent
  const flatEls = new Map();
  let flatAnims = null;
  const dropNewTransitions = () => { for (const a of document.getAnimations()) if (!flatAnims.has(a) && a instanceof CSSTransition) a.cancel(); };
  window.__capIsolateFlat = function (key) {
    const el = flatEls.get(key);
    if (!el || !el.isConnected) return false;
    flatAnims = new Set(document.getAnimations());
    const cs = getComputedStyle(el);
    el.setAttribute('data-cap-fl', '1');
    for (let e = el; e.parentElement; e = e.parentElement) {
      e.parentElement.setAttribute('data-cap-fa', '1');
      for (const c of e.parentElement.children) if (c !== e && c.tagName.toLowerCase() !== 'head') c.setAttribute('data-cap-fh', '1');
    }
    const st = document.createElement('style'); st.id = '__capflat';
    st.textContent = '[data-cap-fh]{opacity:0!important}[data-cap-fa]::before,[data-cap-fa]::after{opacity:0!important}' +
      '[data-cap-fa]{background:transparent!important;border-color:transparent!important;box-shadow:none!important;outline-color:transparent!important;color:transparent!important;-webkit-text-fill-color:transparent!important;-webkit-text-stroke-color:transparent!important;text-shadow:none!important}' +
      `[data-cap-fl]{color:${cs.color}!important;-webkit-text-fill-color:${cs.webkitTextFillColor}!important;-webkit-text-stroke-color:${cs.webkitTextStrokeColor}!important;text-shadow:${cs.textShadow}!important}`;
    document.head.appendChild(st);
    dropNewTransitions(); // the hiding must not animate
    return true;
  };
  window.__capUnisolateFlat = function () {
    document.getElementById('__capflat')?.remove();
    document.querySelectorAll('[data-cap-fl],[data-cap-fa],[data-cap-fh]').forEach((e) => { e.removeAttribute('data-cap-fl'); e.removeAttribute('data-cap-fa'); e.removeAttribute('data-cap-fh'); });
    if (flatAnims) dropNewTransitions();
  };
  window.__capSnap = function (opts = {}) {
    flags.clear();
    const items = [];
    const W = innerWidth, H = innerHeight;
    const all = Array.from(document.body.getElementsByTagName('*'));
    // pass 1 (live transforms): local transforms + SVG geometry
    const tf = new Map();
    const svgRecs = [];
    const svgEl = new Map();
    for (const el of all) {
      const cs = getComputedStyle(el);
      const isSvgChild = el instanceof SVGElement && el.tagName.toLowerCase() !== 'svg';
      if (!isSvgChild) {
        const st = { transform: cs.transform, translate: cs.translate, rotate: cs.rotate, scale: cs.scale, origin: cs.transformOrigin, position: cs.position };
        const lm = localTransform(st);
        if (!isId(lm)) tf.set(el, { lm, origin: st.origin.split(/\s+/).map(parseFloat), position: st.position });
      }
    }
    // SVG graphics (geometry in user space, CTM to viewport)
    for (let idx = 0; idx < all.length; idx++) {
      const el = all[idx];
      if (!(el instanceof SVGGraphicsElement)) continue;
      const tag = el.tagName.toLowerCase();
      if (!['rect', 'circle', 'ellipse', 'line', 'polyline', 'polygon', 'path', 'text', 'image', 'use'].includes(tag)) continue;
      if (el.closest('defs,clipPath,mask,pattern,marker,symbol')) continue;
      { const rr = svgRecord(el, tag, idx + 1); if (rr) { svgRecs.push(rr); svgEl.set(rr, el); } }
    }
    // pass 2: layout with transforms off
    const marked = [];
    for (const [el, t] of tf) {
      if (el instanceof SVGElement) continue;
      el.setAttribute('data-cap-tf', t.position === 'static' ? 's' : '1');
      marked.push(el);
    }
    let sheet = document.getElementById('__capsheet');
    if (!sheet) { sheet = document.createElement('style'); sheet.id = '__capsheet'; }
    sheet.textContent = '[data-cap-tf]{transform:none!important;translate:none!important;rotate:none!important;scale:none!important;transition:none!important}[data-cap-tf="s"]{position:relative!important}';
    document.head.appendChild(sheet);
    const rectOf = new Map();
    const R = (el) => { let r = rectOf.get(el); if (!r) { const b = el.getBoundingClientRect(); r = [b.left, b.top, b.width, b.height]; rectOf.set(el, r); } return r; };
    const worldCache = new Map();
    function world(el) {
      if (!el || el === document.documentElement) return I;
      if (worldCache.has(el)) return worldCache.get(el);
      let m = el.parentElement && !(el.parentElement instanceof SVGElement && el.parentElement.tagName.toLowerCase() !== 'svg') ? world(el.parentElement) : I;
      const t = tf.get(el);
      if (t) { const r = R(el); const px = r[0] + t.origin[0], py = r[1] + t.origin[1]; m = mul(m, mul(tr(px, py), mul(t.lm, tr(-px, -py)))); }
      worldCache.set(el, m); return m;
    }
    const opCache = new Map();
    function effOpacity(el) {
      if (!el || el === document.documentElement) return 1;
      if (opCache.has(el)) return opCache.get(el);
      const o = parseFloat(getComputedStyle(el).opacity) * effOpacity(el.parentElement);
      opCache.set(el, o); return o;
    }
    filtCache = new Map();
    const clipCache = new Map(), clipByCache = new Map();
    function clipOf(el) { // stage-space AABB clip from overflow ancestors (null = none)
      const p = el.parentElement;
      if (!p || p === document.documentElement || p === document.body) return null;
      if (clipCache.has(p)) return clipCache.get(p);
      let c = clipOf(p);
      const cs = getComputedStyle(p);
      clipByCache.set(p, clipByCache.get(p.parentElement) || null);
      if (cs.overflowX !== 'visible' || cs.overflowY !== 'visible') {
        clipByCache.set(p, sig(p));
        const r = R(p), m = world(p);
        const pts = [[0, 0], [r[2], 0], [r[2], r[3]], [0, r[3]]].map(([x, y]) => apply(m, r[0] + x, r[1] + y));
        const xs = pts.map((q) => q[0]), ys = pts.map((q) => q[1]);
        if (Math.abs(m[1]) > 1e-6 || Math.abs(m[2]) > 1e-6) flags.add('clip-under-rotation(aabb)');
        const b = [Math.min(...xs), Math.min(...ys), Math.max(...xs), Math.max(...ys)];
        c = c ? [Math.max(c[0], b[0]), Math.max(c[1], b[1]), Math.min(c[2], b[2]), Math.min(c[3], b[3])] : b;
      }
      clipCache.set(p, c); return c;
    }
    // CSS clip-path / mask-image / filter. Replay maps natively: filter functions (FILTER_FNS), basic-shape
    // clip-paths (as masks, `cps`: stage-space outlines of the element's and its ancestors' clip-paths), one
    // full-size gradient mask-image (as a track matte, `mk`). Anything else (an SVG filter / clip / mask url(),
    // an image mask, a sized or moving mask...) makes that element, with everything inside it, one flat image
    // per frame (`flat` items, shot by capture.mjs) so the look is right instead of silently lost.
    const box = (e) => { const r = R(e); return { w: r[2], h: r[3], m: mul(world(e), tr(r[0], r[1])) }; };
    const allIdx = new Map(all.map((e, i) => [e, i]));
    const svgChild = (e) => e instanceof SVGElement && e.tagName.toLowerCase() !== 'svg';
    const maskOfCs = (cs) => { const v = cs.maskImage || cs.webkitMaskImage; return v && v !== 'none' ? v : ''; };
    const clipCacheFx = new Map();
    function clipLocal(e, cs) { // own clip-path as a local outline {bez, pts} (box space), null = not a basic shape
      if (clipCacheFx.has(e)) return clipCacheFx.get(e);
      const { w, h } = box(e);
      const v = basicShape(cs.clipPath, w, h);
      clipCacheFx.set(e, v); return v;
    }
    function clipChain(e) { // the element's and its ancestors' clip-paths, stage space, inner first
      const out = [];
      for (let p = e; p && p !== document.documentElement; p = p.parentElement) {
        if (svgChild(p)) continue;
        const cs = getComputedStyle(p);
        if (cs.clipPath === 'none') continue;
        const l = clipLocal(p, cs); if (!l) continue;
        const m = box(p).m, pts = [];
        for (let i = 0; i < l.pts.length; i += 2) pts.push(...apply(m, l.pts[i], l.pts[i + 1]).map(r4));
        out.push(l.bez ? { bez: 1, pts } : { pts });
      }
      return out;
    }
    function maskOf(e) { // nearest gradient mask-image (self or ancestor) with its box
      for (let p = e; p && p !== document.documentElement; p = p.parentElement) {
        if (svgChild(p)) continue;
        const g = maskOfCs(getComputedStyle(p));
        if (g) { const b = box(p); return { src: sig(p), g, w: r4(b.w), h: r4(b.h), m: rm(b.m) }; }
      }
      return undefined;
    }
    // SVG clip-path url(#id) whose <clipPath> is one plain <rect> in user space (matplotlib's axes clip, most chart
    // libraries): that rectangle in stage space, so it maps to a mask like a basic shape. null = not that simple.
    const svgRectCache = new Map();
    function svgRectClip(e, cs) {
      if (svgRectCache.has(e)) return svgRectCache.get(e);
      let v = null;
      const id = /^url\("?#([^")]+)"?\)$/.exec(cs.clipPath.trim());
      const cp = id && document.getElementById(id[1]);
      const kids = cp ? [...cp.children] : [];
      if (cp && cp.tagName === 'clipPath' && (cp.getAttribute('clipPathUnits') || 'userSpaceOnUse') === 'userSpaceOnUse' && !cp.getAttribute('transform') && !cp.getAttribute('clip-path')
        && kids.length === 1 && kids[0].tagName === 'rect' && !kids[0].getAttribute('transform') && e.getScreenCTM()) {
        const r = kids[0], c = e.getScreenCTM(), M = [c.a, c.b, c.c, c.d, c.e, c.f];
        const [x, y, w, h] = ['x', 'y', 'width', 'height'].map((n) => r[n].animVal.value);
        v = { pts: [x, y, x + w, y, x + w, y + h, x, y + h].flatMap((q, i, a) => (i % 2 ? [] : apply(M, q, a[i + 1]).map(r4))) };
      }
      svgRectCache.set(e, v); return v;
    }
    function svgClipChain(e) { // an SVG element's and its SVG ancestors' simple rect clips, stage space, inner first
      const out = [];
      for (let p = e; p && svgChild(p); p = p.parentElement) { const cs = getComputedStyle(p); if (cs.clipPath !== 'none') { const v = svgRectClip(p, cs); if (v) out.push(v); } }
      return out;
    }
    function paintFlat(e, v) { // an SVG paint replay cannot draw natively: a pattern, or a radial gradient stretched to an oval
      const m = /url\("?#([^")]+)"?\)/.exec(v || '');
      const g = m && document.getElementById(m[1]);
      if (!g) return '';
      const tag = g.tagName.toLowerCase();
      if (tag === 'pattern') return 'svg pattern fill';
      if (tag !== 'radialgradient' || (g.getAttribute('gradientUnits') || 'objectBoundingBox') !== 'objectBoundingBox' || !e.getBBox) return '';
      try { const b = e.getBBox(); return Math.abs(b.width - b.height) > 1 ? 'svg radial gradient on an oblong shape' : ''; } catch (err) { return ''; }
    }
    function flatReason(e, cs) {
      if (svgChild(e) && e instanceof SVGGeometryElement) { const why = paintFlat(e, cs.fill) || paintFlat(e, cs.stroke); if (why) return why; }
      // an SVG <image> (matplotlib's heatmaps and colour bars) has no native form in replay: shoot it flat
      // (<use> has a native path: shooting it flat made matplotlib's markers flat and slow, W-24)
      if (e instanceof SVGImageElement) return 'svg image';
      if (cs.filter !== 'none') for (const f of cs.filter.match(/[a-z-]+(?=\()/g) || []) if (!FILTER_FNS.test(f)) return f === 'url' ? 'svg filter' : 'css filter ' + f + '()';
      if (cs.clipPath !== 'none' && (svgChild(e) ? !svgRectClip(e, cs) : !clipLocal(e, cs))) return svgChild(e) ? 'svg clip-path' : 'clip-path ' + cs.clipPath.slice(0, 30);
      const mk = maskOfCs(cs);
      if (mk) {
        if (svgChild(e) || /url\(/.test(mk)) return svgChild(e) ? 'svg mask' : 'image mask-image';
        const one = splitTop(mk, /,/).length === 1 && /^(linear|radial)-gradient\(/.test(mk);
        const full = ['auto', 'auto auto', '100% 100%'].includes(cs.webkitMaskSize || cs.maskSize || 'auto') && /^(0%|0px|left)\s+(0%|0px|top)$/.test(cs.webkitMaskPosition || cs.maskPosition || '0% 0%');
        if (!one || !full) return 'mask-image ' + mk.slice(0, 30);
        for (let p = e.parentElement; p && p !== document.documentElement; p = p.parentElement) if (!svgChild(p) && maskOfCs(getComputedStyle(p))) return 'nested mask-image';
      }
      return '';
    }
    const frCache = new Map(), flatWhy = new Map(), flatDone = new Set();
    function flatRoot(e) { // the outermost element (self or ancestor) that has to be a flat image
      if (!e || e === document.documentElement) return null;
      if (frCache.has(e)) return frCache.get(e);
      let fr = flatRoot(e.parentElement);
      if (!fr) { const why = flatReason(e, getComputedStyle(e)); if (why) { fr = e; flatWhy.set(e, why); } }
      frCache.set(e, fr); return fr;
    }
    flatEls.clear();
    function emitFlat(fr) {
      if (flatDone.has(fr)) return;
      flatDone.add(fr);
      if (effOpacity(fr) <= 0.001 || getComputedStyle(fr).display === 'none') return;
      const key = sig(fr) + '|flat';
      flatEls.set(key, fr);
      items.push({ key, k: 'raster', tag: 'flat', flat: flatWhy.get(fr), w: W, h: H, m: [1, 0, 0, 1, 0, 0], op: 1, z: allIdx.has(fr) ? allIdx.get(fr) + 1 : 0 });
    }
    // CSS ::before / ::after (a badge dot, an underline, a label from `content:`). One absolutely positioned in a
    // positioned element becomes its own box (+ a text layer for a quoted `content` string) in the element's padding
    // box; anything not mapped that way is a capture flag, never silently dropped.
    function pseudoItems(el, cs, pe, r, common, order, out) {
      const ps = getComputedStyle(el, pe);
      if (ps.content === 'none' || ps.content === 'normal' || ps.display === 'none' || ps.visibility !== 'visible') return;
      const pop = common.op * parseFloat(ps.opacity);
      if (pop <= 0.001) return;
      const why = 'unsupported: ' + pe + ' ';
      const clear = (c) => !c || c === 'transparent' || /rgba\(.*,\s*0\)$/.test(c);
      const paints = !/^\s*""\s*$/.test(ps.content) || !clear(ps.backgroundColor) || ps.backgroundImage !== 'none' || ps.boxShadow !== 'none'
        || ['Top', 'Right', 'Bottom', 'Left'].some((s) => parseFloat(ps['border' + s + 'Width']) > 0 && ps['border' + s + 'Style'] !== 'none' && !clear(ps['border' + s + 'Color']));
      if (!paints) return; // a clearfix / spacer: nothing to draw
      if (ps.position !== 'absolute' || cs.position === 'static') { flags.add(why + '(not position:absolute in a positioned parent)'); return; }
      if (ps.transform !== 'none' || ps.translate !== 'none' || ps.rotate !== 'none' || ps.scale !== 'none') { flags.add(why + 'transform'); return; }
      const px = (v) => parseFloat(v) || 0;
      const pb = (a, b) => px(ps['padding' + a]) + px(ps['padding' + b]) + px(ps['border' + a + 'Width']) + px(ps['border' + b + 'Width']);
      const bs = ps.boxSizing === 'border-box';
      const w = px(ps.width) + (bs ? 0 : pb('Left', 'Right')), h = px(ps.height) + (bs ? 0 : pb('Top', 'Bottom'));
      const x = px(cs.borderLeftWidth) + px(ps.left) + px(ps.marginLeft), y = px(cs.borderTopWidth) + px(ps.top) + px(ps.marginTop);
      // the element's own overflow clips its pseudo-elements
      let clip = common.clip, clipBy = common.clipBy;
      if (cs.overflowX !== 'visible' || cs.overflowY !== 'visible') {
        const q = [[0, 0], [r[2], 0], [r[2], r[3]], [0, r[3]]].map(([a, b]) => apply(common.m, a, b));
        const b = [Math.min(...q.map((p) => p[0])), Math.min(...q.map((p) => p[1])), Math.max(...q.map((p) => p[0])), Math.max(...q.map((p) => p[1]))];
        clip = clip ? [Math.max(clip[0], b[0]), Math.max(clip[1], b[1]), Math.min(clip[2], b[2]), Math.min(clip[3], b[3])] : b;
        clipBy = sig(el);
      }
      const { filter, blend, clipPath, maskImage, backdrop, ...base } = common; // the element's own effects reach its pseudo-elements as a container's
      const fu = [filter, common.filterUp].filter(Boolean).join(' ');
      if (blend || backdrop) flags.add(why + 'under ' + (blend ? 'mix-blend-mode' : 'backdrop-filter'));
      const pc = { ...base, m: rm(mul(common.m, tr(x, y))), op: r4(pop), clip: clip && clip.map(r4), clipBy: clip ? clipBy : undefined, filterUp: fu || undefined,
        z: pe === '::before' ? order - 0.4 : order + el.getElementsByTagName('*').length + 0.4 }; // before: under the element's content; after: over it
      const key = sig(el) + '|' + pe.slice(2);
      // box paint
      const bgc = ps.backgroundColor; let bgi = ps.backgroundImage;
      if (bgi !== 'none' && (splitTop(bgi, /,/).length > 1 || /url\(|repeating-|conic-/.test(bgi) || !['auto', 'auto auto', '100% 100%', 'cover'].includes(ps.backgroundSize))) { flags.add(why + 'background ' + bgi.slice(0, 30)); bgi = 'none'; }
      const bw = [ps.borderTopWidth, ps.borderRightWidth, ps.borderBottomWidth, ps.borderLeftWidth].map(parseFloat);
      const bstyle = [ps.borderTopStyle, ps.borderRightStyle, ps.borderBottomStyle, ps.borderLeftStyle];
      const bcol = [ps.borderTopColor, ps.borderRightColor, ps.borderBottomColor, ps.borderLeftColor];
      const hasBorder = bw.some((v, i) => v > 0 && bstyle[i] !== 'none' && !/rgba\(.*,\s*0\)$/.test(bcol[i]) && bcol[i] !== 'transparent');
      const hasBg = (bgc && !/rgba\(.*,\s*0\)$/.test(bgc) && bgc !== 'transparent') || bgi !== 'none';
      const shadow = ps.boxShadow !== 'none' ? ps.boxShadow : undefined;
      if ((hasBg || hasBorder || shadow) && w > 0 && h > 0) {
        const rad = [ps.borderTopLeftRadius, ps.borderTopRightRadius, ps.borderBottomRightRadius, ps.borderBottomLeftRadius].map((v) => {
          const p = v.split(/\s+/)[0]; return p.endsWith('%') ? parseFloat(p) / 100 * Math.min(w, h) : parseFloat(p);
        });
        out.push({ key: key + '|box', k: 'box', w: r4(w), h: r4(h), rad: rad.map(r4), bg: hasBg ? bgc : undefined, bgi: bgi !== 'none' ? bgi : undefined,
          bgSize: bgi !== 'none' ? ps.backgroundSize : undefined, bgRepeat: bgi !== 'none' ? ps.backgroundRepeat : undefined, bgPos: bgi !== 'none' ? ps.backgroundPosition : undefined,
          border: hasBorder ? { w: bw, c: bcol, s: bstyle } : undefined, shadow, ...pc });
      }
      // text from content: "..." (one line)
      const str = /^(\s*"(?:[^"\\]|\\.)*"\s*)+$/.test(ps.content) ? [...ps.content.matchAll(/"((?:[^"\\]|\\.)*)"/g)].map((q) => q[1].replace(/\\(.)/g, '$1')).join('') : null;
      if (str === null) { flags.add(why + 'content ' + ps.content.slice(0, 30)); return; }
      if (!str.trim()) return;
      const font = `${ps.fontStyle} ${ps.fontWeight} ${ps.fontSize} ${ps.fontFamily}`;
      const fm = fontMetrics(font);
      canvas2d.font = font;
      const s = textTransform(/^pre/.test(ps.whiteSpace) ? str : str.replace(/\s+/g, ' '), ps.textTransform);
      const ls = ps.letterSpacing === 'normal' ? 0 : parseFloat(ps.letterSpacing);
      const tw = canvas2d.measureText(s).width + ls * s.length;
      const lh = ps.lineHeight === 'normal' ? fm.a + fm.d : parseFloat(ps.lineHeight);
      const cl = px(ps.borderLeftWidth) + px(ps.paddingLeft), ct = px(ps.borderTopWidth) + px(ps.paddingTop);
      const cw = w - pb('Left', 'Right');
      if (h - pb('Top', 'Bottom') > lh * 1.5) flags.add(why + 'text on several lines (first line only)');
      const ax = ps.textAlign === 'center' ? (cw - tw) / 2 : ps.textAlign === 'right' || ps.textAlign === 'end' ? cw - tw : 0;
      out.push({ key: key + '|t1l1', k: 'text', text: s, x: r4(cl + Math.max(0, ax)), y: r4(ct + (lh - (fm.a + fm.d)) / 2 + fm.a), tw: r4(tw), lh: r4(lh),
        font: { family: ps.fontFamily, weight: ps.fontWeight, style: ps.fontStyle, size: parseFloat(ps.fontSize), ls, variant: ps.fontVariantNumeric !== 'normal' ? ps.fontVariantNumeric : undefined },
        color: ps.color, tstroke: parseFloat(ps.webkitTextStrokeWidth) > 0 ? { w: parseFloat(ps.webkitTextStrokeWidth), c: ps.webkitTextStrokeColor, fill: ps.webkitTextFillColor } : undefined,
        tshadow: ps.textShadow !== 'none' ? ps.textShadow : undefined, fillColor: ps.webkitTextFillColor, ...pc, z: pc.z + 0.05 });
    }
    let order = 0;
    const hidden = new WeakSet();
    rasterEls.clear();
    for (const el of all) {
      order++;
      if (el instanceof SVGElement || el.id === '__capsheet') continue;
      const tag = el.tagName.toLowerCase();
      if (['script', 'style', 'link', 'meta', 'title', 'head', 'audio', 'source', 'br', 'template', 'noscript'].includes(tag)) continue;
      const cs = getComputedStyle(el);
      if (cs.display === 'none') continue;
      // screen-reader-only content (a data table for assistive tech, "skip to" links) is not painted
      if (hidden.has(el.parentElement) || srOnly(el, cs)) { hidden.add(el); continue; }
      if (opts.skip && el.matches(opts.skip)) continue;
      if (opts.skip && el.closest(opts.skip)) continue;
      { const fr = flatRoot(el); if (fr) { emitFlat(fr); continue; } }
      const r = R(el);
      if (!el.getClientRects().length) continue;
      const op = effOpacity(el);
      const vis = cs.visibility === 'visible';
      const m = mul(world(el), tr(r[0], r[1])); // local box (0,0)-(w,h) -> stage
      const clip = clipOf(el);
      const common = { m: rm(m), op: r4(op), z: order, clip: clip && clip.map(r4), clipBy: clip ? clipByCache.get(el.parentElement) : undefined };
      if (cs.mixBlendMode !== 'normal') common.blend = cs.mixBlendMode;
      if (cs.filter !== 'none') common.filter = cs.filter;
      const fu = upFilter(el); if (fu) common.filterUp = fu;
      if (cs.clipPath !== 'none') common.clipPath = cs.clipPath;
      if (cs.webkitMaskImage && cs.webkitMaskImage !== 'none') common.maskImage = cs.webkitMaskImage;
      if (cs.backdropFilter && cs.backdropFilter !== 'none') common.backdrop = cs.backdropFilter;
      { const cps = clipChain(el); if (cps.length) common.cps = cps; const mk = maskOf(el); if (mk) common.mk = mk; }
      // replaced / raster elements
      if (tag === 'img' || tag === 'canvas' || tag === 'video' || tag === 'iframe') {
        if (!vis || op <= 0.001) continue;
        if (tag === 'canvas' || tag === 'video') rasterEls.set(sig(el) + '|' + tag, el);
        items.push({ key: sig(el) + '|' + tag, k: tag === 'img' ? 'img' : 'raster', tag, w: r4(r[2]), h: r4(r[3]), src: tag === 'img' ? el.currentSrc : undefined, ...common });
        continue;
      }
      if (tag === 'svg') {
        // the svg box itself may have a background
      }
      // box paint
      if (vis && op > 0.001) {
        const bgc = cs.backgroundColor; let bgi = cs.backgroundImage;
        if (bgi !== 'none' && /,\s*none/.test(bgi)) { const parts = []; let dd = 0, cur = ''; for (const ch of bgi) { if (ch === '(') dd++; else if (ch === ')') dd--; if (ch === ',' && dd === 0) { parts.push(cur.trim()); cur = ''; } else cur += ch; } parts.push(cur.trim()); bgi = parts.filter((x) => x !== 'none').join(', ') || 'none'; }
        const bw = [cs.borderTopWidth, cs.borderRightWidth, cs.borderBottomWidth, cs.borderLeftWidth].map(parseFloat);
        const bstyle = [cs.borderTopStyle, cs.borderRightStyle, cs.borderBottomStyle, cs.borderLeftStyle];
        const bcol = [cs.borderTopColor, cs.borderRightColor, cs.borderBottomColor, cs.borderLeftColor];
        const hasBorder = bw.some((w, i) => w > 0 && bstyle[i] !== 'none' && !/rgba\(.*,\s*0\)$/.test(bcol[i]) && bcol[i] !== 'transparent');
        const clipText = cs.webkitBackgroundClip === 'text' || cs.backgroundClip === 'text';
        const hasBg = !clipText && ((bgc && !/rgba\(.*,\s*0\)$/.test(bgc) && bgc !== 'transparent') || bgi !== 'none');
        const shadow = cs.boxShadow !== 'none' ? cs.boxShadow : undefined;
        if ((hasBg || hasBorder || shadow) && r[2] > 0 && r[3] > 0) {
          const rad = [cs.borderTopLeftRadius, cs.borderTopRightRadius, cs.borderBottomRightRadius, cs.borderBottomLeftRadius].map((v) => {
            const p = v.split(/\s+/)[0]; return p.endsWith('%') ? parseFloat(p) / 100 * Math.min(r[2], r[3]) : parseFloat(p);
          });
          let rasterBox;
          if (hasBg && bgi !== 'none') {
            let depth = 0, commas = 0; for (const ch of bgi) { if (ch === '(') depth++; else if (ch === ')') depth--; else if (ch === ',' && depth === 0) commas++; }
            const sz = cs.backgroundSize;
            if (commas > 0 || /url\(|repeating-|conic-/.test(bgi) || !sz.split(/,\s*/).every((z) => ['auto', 'auto auto', '100% 100%', 'cover'].includes(z))) rasterBox = (commas > 0 ? 'multiple layers ' : '') + bgi.slice(0, 30);
          }
          items.push({ key: sig(el) + '|box', k: 'box', rasterBox, w: r4(r[2]), h: r4(r[3]), rad: rad.map(r4), bg: hasBg ? bgc : undefined, bgi: hasBg && bgi !== 'none' ? bgi : undefined,
            bgSize: bgi !== 'none' ? cs.backgroundSize : undefined, bgRepeat: bgi !== 'none' ? cs.backgroundRepeat : undefined, bgPos: bgi !== 'none' ? cs.backgroundPosition : undefined,
            border: hasBorder ? { w: bw, c: bcol, s: bstyle } : undefined, shadow, ...common, z: order - 0.5 });
        }
      }
      if (vis && op > 0.001) for (const pe of ['::before', '::after']) pseudoItems(el, cs, pe, r, common, order, items);
      // text runs (direct text children)
      if (!vis || op <= 0.001) continue;
      let ti = 0;
      for (const node of el.childNodes) {
        if (node.nodeType !== 3) continue;
        const raw = node.data;
        if (!raw.trim()) continue;
        ti++;
        const range = document.createRange();
        range.selectNodeContents(node);
        const rects = Array.from(range.getClientRects()).filter((q) => q.width > 0);
        if (!rects.length) continue;
        const font = `${cs.fontStyle} ${cs.fontWeight} ${cs.fontSize} ${cs.fontFamily}`;
        const fm = fontMetrics(font);
        const pre = /^pre/.test(cs.whiteSpace) || cs.whiteSpace === 'break-spaces';
        let lines;
        if (rects.length === 1) lines = [{ s: raw, r: rects[0] }];
        else {
          lines = []; let cur = null;
          for (let i = 0; i < raw.length; i++) {
            range.setStart(node, i); range.setEnd(node, i + 1);
            const cr = range.getClientRects()[0];
            if (!cr) { if (cur) cur.s += raw[i]; continue; }
            if (!cur || Math.abs(cr.top - cur.r.top) > 2) { cur = { s: raw[i], r: { left: cr.left, top: cr.top, width: cr.width, height: cr.height, right: cr.right } }; lines.push(cur); }
            else { cur.s += raw[i]; cur.r.right = cr.right; cur.r.width = cur.r.right - cur.r.left; }
          }
        }
        let li = 0;
        for (const ln of lines) {
          let s = pre ? ln.s : ln.s.replace(/\s+/g, ' ').trimEnd(); // keep a leading space: the run's rect starts at it
          if (!s.trim()) continue;
          if (!s) continue;
          s = textTransform(s, cs.textTransform);
          li++;
          const lr = ln.r;
          const baseY = lr.top + (lr.height - (fm.a + fm.d)) / 2 + fm.a;
          // local point relative to the element box
          const lx = lr.left - r[0], ly = baseY - r[1];
          const clipText = cs.webkitBackgroundClip === 'text' || cs.backgroundClip === 'text';
          items.push({ key: sig(el) + '|t' + ti + 'l' + li, k: 'text', text: s, x: r4(lx), y: r4(ly), tw: r4(lr.width), lh: r4(lr.height), align: cs.textAlign !== 'start' && cs.textAlign !== 'left' ? cs.textAlign : undefined,
            font: { family: cs.fontFamily, weight: cs.fontWeight, style: cs.fontStyle, size: parseFloat(cs.fontSize), ls: cs.letterSpacing === 'normal' ? 0 : parseFloat(cs.letterSpacing), variant: cs.fontVariantNumeric !== 'normal' ? cs.fontVariantNumeric : undefined },
            color: cs.color, tstroke: parseFloat(cs.webkitTextStrokeWidth) > 0 ? { w: parseFloat(cs.webkitTextStrokeWidth), c: cs.webkitTextStrokeColor, fill: cs.webkitTextFillColor, ...(/^(markers )?stroke/.test(cs.paintOrder || '') ? { under: true } : {}) } : undefined,
            tshadow: cs.textShadow !== 'none' ? cs.textShadow : undefined,
            gradText: clipText && cs.backgroundImage !== 'none' ? cs.backgroundImage : undefined, ebox: clipText ? [r4(r[2]), r4(r[3])] : undefined,
            fillColor: cs.webkitTextFillColor, ...common });
        }
      }
    }
    // stage-space for svg records were computed from getScreenCTM in pass 1 (live transforms)
    for (const s of svgRecs) {
      const el = svgEl.get(s);
      { const fr = flatRoot(el); if (fr) { emitFlat(fr); continue; } }
      let root = el.ownerSVGElement; while (root && root.ownerSVGElement) root = root.ownerSVGElement;
      if (root) {
        { const cps = [...svgClipChain(el), ...clipChain(root)], mk = maskOf(root); for (const x of s.multi || [s]) { if (cps.length) x.cps = cps; if (mk) x.mk = mk; } }
        let c = clipOf(root);
        const rcs = getComputedStyle(root);
        if (rcs.overflow !== 'visible') { const r = R(root), m = world(root); const a = apply(m, r[0], r[1]), b = apply(m, r[0] + r[2], r[1] + r[3]); const bb = [Math.min(a[0], b[0]), Math.min(a[1], b[1]), Math.max(a[0], b[0]), Math.max(a[1], b[1])]; c = c ? [Math.max(c[0], bb[0]), Math.max(c[1], bb[1]), Math.min(c[2], bb[2]), Math.min(c[3], bb[3])] : bb; }
        if (c) { const cl = c.map(r4); if (s.multi) s.multi.forEach((x) => { x.clip = cl; }); else s.clip = cl; }
        if (getComputedStyle(root).display === 'none') continue;
      }
      items.push(s);
    }
    // cleanup
    sheet.remove();
    for (const el of marked) el.removeAttribute('data-cap-tf');
    // heavy fields only when they change
    for (const it of items) {
      for (const f of ['d', 'grad']) {
        if (it[f] === undefined) continue;
        const k = it.key + '|' + f, j = typeof it[f] === 'string' ? it[f] : JSON.stringify(it[f]);
        if (heavyPrev.get(k) === j) it[f] = '=';
        else heavyPrev.set(k, j);
      }
    }
    const bodyBg = getComputedStyle(document.body).backgroundColor;
    const htmlBg = getComputedStyle(document.documentElement).backgroundColor;
    // a page that declares html or body `background: transparent` (inline or in its own style sheets) is an overlay:
    // replay leaves out the page background (an unset background is the browser's white page, as before); so is a
    // three.js page whose html and body paint no colour (its renderer clears to transparent, above)
    const clearBg = (c) => !c || c === 'transparent' || /rgba\(.*,\s*0\)$/.test(c);
    const saysClear = (el) => {
      const said = (st) => /transparent|rgba\(.*,\s*0\)/.test(`${st.background || ''} ${st.backgroundColor || ''}`);
      if (said(el.style)) return true;
      for (const sh of document.styleSheets) {
        let rules = [];
        try { rules = sh.cssRules; } catch (e) { continue; }
        for (const r of rules) if (r.selectorText && el.matches(r.selectorText) && said(r.style)) return true;
      }
      return false;
    };
    const transparent = clearBg(bodyBg) && clearBg(htmlBg) && (window.__capThree || saysClear(document.documentElement) || saysClear(document.body));
    // a background image (gradient) on html or body paints the whole page, as CSS propagates it to the viewport
    {
      const h = getComputedStyle(document.documentElement), b = getComputedStyle(document.body);
      const own = (cs) => cs.backgroundImage !== 'none' || !/rgba\(.*,\s*0\)$|transparent/.test(cs.backgroundColor);
      const cs = own(h) ? h : b;
      if (cs.backgroundImage !== 'none') {
        // a background replay cannot draw natively (repeating / conic / several layers / a picture / tiled) is shot
        // as one still image of the bare page background (capture.mjs, `|page-bg`)
        let rasterBox;
        { let depth = 0, commas = 0; for (const ch of cs.backgroundImage) { if (ch === '(') depth++; else if (ch === ')') depth--; else if (ch === ',' && depth === 0) commas++; }
          if (commas > 0 || /url\(|repeating-|conic-/.test(cs.backgroundImage) || !cs.backgroundSize.split(/,\s*/).every((z) => ['auto', 'auto auto', '100% 100%', 'cover'].includes(z))) rasterBox = 'page ' + cs.backgroundImage.slice(0, 30); }
        items.unshift({ key: (cs === h ? 'html' : 'body') + '|page-bg', k: 'box', rasterBox, w: W, h: H, rad: [0, 0, 0, 0], bg: cs.backgroundColor, bgi: cs.backgroundImage,
          bgSize: cs.backgroundSize, bgRepeat: cs.backgroundRepeat, bgPos: cs.backgroundPosition, m: [1, 0, 0, 1, 0, 0], op: 1, z: 0 });
      }
    }
    // body's box covers the frame: with a colour on html too, body's paints over it (capture.mjs records it per frame)
    const br = document.body.getBoundingClientRect();
    const bodyCovers = br.left <= 0.5 && br.top <= 0.5 && br.right >= W - 0.5 && br.bottom >= H - 0.5;
    return { items, flags: Array.from(flags), bodyBg, htmlBg, bodyCovers, transparent, W, H };
  };

  // ---------------------------------------------------------------- SVG
  function gradRec(id, el) {
    const g = document.getElementById(id);
    if (!g) return null;
    const tag = g.tagName.toLowerCase();
    if (tag !== 'lineargradient' && tag !== 'radialgradient') return { kind: tag };
    // follow href for stops
    let sg = g, guard = 0;
    while (sg && !sg.querySelector('stop') && guard++ < 5) { const h = sg.getAttribute('href') || sg.getAttribute('xlink:href'); sg = h ? document.getElementById(h.slice(1)) : null; }
    const stops = sg ? Array.from(sg.querySelectorAll('stop')).map((s) => { const cs = getComputedStyle(s); return [s.offset.animVal, cs.stopColor, parseFloat(cs.stopOpacity)]; }) : [];
    const units = g.getAttribute('gradientUnits') || 'objectBoundingBox';
    const a = (n, d) => { const v = g.getAttribute(n); if (v == null) return d; return v.endsWith('%') ? parseFloat(v) / 100 : parseFloat(v); };
    const rec = { kind: tag === 'lineargradient' ? 'linear' : 'radial', units, stops, gt: g.getAttribute('gradientTransform') || undefined, spread: g.getAttribute('spreadMethod') || undefined };
    if (rec.kind === 'linear') Object.assign(rec, { x1: a('x1', 0), y1: a('y1', 0), x2: a('x2', 1), y2: a('y2', 0) });
    else Object.assign(rec, { cx: a('cx', 0.5), cy: a('cy', 0.5), r: a('r', 0.5), fx: a('fx', undefined), fy: a('fy', undefined) });
    if (units === 'objectBoundingBox') { try { const b = el.getBBox(); rec.bbox = [b.x, b.y, b.width, b.height].map(r4); } catch (e) { /* */ } }
    return rec;
  }
  function paint(v, el) {
    if (!v || v === 'none') return null;
    const m = /url\("?#([^")]+)"?\)/.exec(v);
    if (m) return { grad: gradRec(m[1], el) };
    return v;
  }
  function svgRecord(el, tag, zIndex) { // eslint-disable-line
    const cs = getComputedStyle(el);
    if (cs.display === 'none' || cs.visibility !== 'visible') return null;
    // effective opacity: own and every ancestor (svg + html)
    let op = 1;
    for (let e = el; e && e !== document.documentElement; e = e.parentElement) op *= parseFloat(getComputedStyle(e).opacity);
    if (op <= 0.001) return null;
    // hidden ancestors (display none on g)
    for (let e = el.parentElement; e && e !== document.body; e = e.parentElement) { if (getComputedStyle(e).display === 'none') return null; }
    const ctm = el.getScreenCTM();
    if (!ctm) return null;
    let m = [ctm.a, ctm.b, ctm.c, ctm.d, ctm.e, ctm.f];
    const gel = el; // geometry source
    if (tag === 'use') {
      // <use href="#shape">: geometry from the referenced shape, paint from the <use> (simple, common case)
      const ref = document.getElementById((el.href.animVal || '').slice(1));
      const rt = ref && ref.tagName.toLowerCase();
      if (!ref || !['rect', 'circle', 'ellipse', 'line', 'polyline', 'polygon', 'path'].includes(rt)) return null;
      m = mul(m, tr(el.x.animVal.value, el.y.animVal.value));
      const rtf = ref.transform && ref.transform.baseVal.consolidate();
      if (rtf) { const q = rtf.matrix; m = mul(m, [q.a, q.b, q.c, q.d, q.e, q.f]); }
      el = ref; tag = rt;
    }
    const A = (n) => { const x = el[n]; return x && x.animVal !== undefined ? x.animVal.value : 0; };
    let geo;
    if (tag === 'rect') geo = { rect: [A('x'), A('y'), A('width'), A('height')].map(r4), rx: r4(A('rx') || A('ry')) };
    else if (tag === 'circle') geo = { ellipse: [A('cx'), A('cy'), A('r'), A('r')].map(r4) };
    else if (tag === 'ellipse') geo = { ellipse: [A('cx'), A('cy'), A('rx'), A('ry')].map(r4) };
    else if (tag === 'line') geo = { d: `M${r4(A('x1'))} ${r4(A('y1'))}L${r4(A('x2'))} ${r4(A('y2'))}` };
    else if (tag === 'polyline' || tag === 'polygon') { const pts = Array.from(el.animatedPoints || el.points).map((p) => r4(p.x) + ' ' + r4(p.y)); geo = { d: 'M' + pts.join('L') + (tag === 'polygon' ? 'Z' : '') }; }
    else if (tag === 'path') { const cd = cs.d && cs.d !== 'none' ? /path\("(.*)"\)/.exec(cs.d) : null; geo = { d: cd ? cd[1] : el.getAttribute('d') || '' }; }
    // dashes written in pathLength units (pathLength="1" or "100") -> real lengths along the path
    const plen = el.pathLength && el.pathLength.animVal > 0 && el.getTotalLength ? el.getTotalLength() / el.pathLength.animVal : 1;
    const dashOf = (v) => (v === 'none' ? undefined : plen === 1 ? v : v.split(/[\s,]+/).filter(Boolean).map((x) => r4(parseFloat(x) * plen)).join(', '));
    el = gel;
    let sw = parseFloat(cs.strokeWidth) || 0;
    if (cs.vectorEffect === 'non-scaling-stroke') { const sc = Math.sqrt(Math.abs(m[0] * m[3] - m[1] * m[2])) || 1; sw = sw / sc; }
    const rec = { key: sig(el) + '|svg', k: 'svg', tag, m: rm(m), op: r4(op), z: 0, ...geo,
      fill: paint(cs.fill, el), fillOp: r4(parseFloat(cs.fillOpacity)), fillRule: cs.fillRule !== 'nonzero' ? cs.fillRule : undefined,
      stroke: paint(cs.stroke, el), strokeOp: r4(parseFloat(cs.strokeOpacity)), sw: r4(sw), cap: cs.strokeLinecap, join: cs.strokeLinejoin,
      dash: dashOf(cs.strokeDasharray), dashOff: (parseFloat(cs.strokeDashoffset) || 0) * plen };
    // paint order: document order (svg z from position in body list)
    rec.z = zIndex;
    if (geo && geo.d && geo.d.length > 150000) rec.heavy = true; // too big for the engine's per-graphic limit -> raster
    if (rec.fill && rec.fill.grad) { rec.grad = rec.fill.grad; rec.fill = 'grad'; }
    if (rec.stroke && rec.stroke.grad) { rec.sgrad = rec.stroke.grad; rec.stroke = 'grad'; }
    if (cs.filter !== 'none') rec.filter = cs.filter;
    { const fu = upFilter(el); if (fu) rec.filterUp = fu; }
    if (cs.clipPath !== 'none') rec.clipPath = cs.clipPath;
    if (cs.mask !== 'none' && cs.mask) rec.maskImage = cs.mask;
    if (cs.mixBlendMode !== 'normal') rec.blend = cs.mixBlendMode;
    if (cs.markerStart !== 'none' || cs.markerEnd !== 'none' || cs.markerMid !== 'none') rec.markers = true;
    // HTML overflow clip of the outer svg's ancestors + the svg viewport itself when overflow hidden
    if (tag === 'text') {
      const txt = el.textContent.replace(/\s+/g, ' ').trim();
      if (!txt) return null;
      let p0; try { p0 = el.getStartPositionOfChar(0); } catch (e) { p0 = { x: A('x'), y: A('y') }; }
      const hasTspanPos = Array.from(el.querySelectorAll('tspan')).some((t) => t.hasAttribute('x') || t.hasAttribute('dy') || t.hasAttribute('y'));
      if (hasTspanPos) rec.multiTspan = true;
      // tspans with own colors -> flag
      if (Array.from(el.querySelectorAll('tspan')).some((t) => getComputedStyle(t).fill !== cs.fill)) rec.mixedFill = true;
      Object.assign(rec, { text: textTransform(txt, cs.textTransform), x: r4(p0.x), y: r4(p0.y),
        font: { family: cs.fontFamily, weight: cs.fontWeight, style: cs.fontStyle, size: parseFloat(cs.fontSize), ls: cs.letterSpacing === 'normal' ? 0 : parseFloat(cs.letterSpacing) } });
      if (hasTspanPos) {
        // one record per positioned tspan line
        const out = [];
        let i = 0;
        for (const t of el.querySelectorAll('tspan')) {
          const s = t.textContent.replace(/\s+/g, ' ').trim(); if (!s) continue;
          let p; try { p = t.getStartPositionOfChar(0); } catch (e) { continue; }
          const tcs = getComputedStyle(t);
          out.push({ ...rec, key: rec.key + 's' + (i++), text: textTransform(s, tcs.textTransform), x: r4(p.x), y: r4(p.y), fill: paint(tcs.fill, t),
            font: { ...rec.font, weight: tcs.fontWeight, size: parseFloat(tcs.fontSize) } });
        }
        return { multi: out };
      }
    }
    if (tag === 'image') { rec.src = el.href.animVal; rec.rect = [A('x'), A('y'), A('width'), A('height')]; }
    return rec;
  }
  window.__capIsolateSvg = function (key) {
    const sel = key.split('|')[0];
    let target = null;
    for (const e of document.body.getElementsByTagName('*')) if (e instanceof SVGGraphicsElement && sig(e) === sel) { target = e; break; }
    if (!target) return false;
    const st = document.createElement('style'); st.id = '__caprast';
    st.textContent = 'html,body{background:transparent!important}*{visibility:hidden!important}[data-cap-r]{visibility:visible!important;opacity:1!important}[data-cap-ra]{opacity:1!important;background:transparent!important;border-color:transparent!important;box-shadow:none!important}';
    target.setAttribute('data-cap-r', '1');
    if (target.tagName.toLowerCase() === 'use') { const ref = document.getElementById((target.href.animVal || '').slice(1)); if (ref) ref.setAttribute('data-cap-r', '1'); }
    for (let e = target.parentElement; e && e !== document.documentElement; e = e.parentElement) e.setAttribute('data-cap-ra', '1');
    document.head.appendChild(st);
    return true;
  };
  window.__capUnisolate = function () { document.getElementById('__caprast')?.remove(); document.querySelectorAll('[data-cap-r],[data-cap-ra]').forEach((e) => { e.removeAttribute('data-cap-r'); e.removeAttribute('data-cap-ra'); }); };
  // flatten multi records
  const orig = window.__capSnap;
  window.__capSnap = function (o) {
    const r = orig(o);
    const out = [];
    for (const it of r.items) { if (it.multi) out.push(...it.multi); else out.push(it); }
    r.items = out;
    return r;
  };
})();

// Native replay: capture.json (per-frame draw state, see capture.mjs) -> one comp spec (docs/comp-spec.md) of
// native layers with a key on every frame (steady straight-line runs keep their ends: densekeys.mjs). Deterministic: no curve fitting, no naming, no sliders. The layer
// mapping is the same one a full converter uses; only the key step differs (densekeys.mjs instead of fitting).
// usage: node replay.mjs <captureDir> [outSpecPath]   -> <captureDir>/spec.json + replay-stats.json (+ audio.json: page sound)
// replay-stats.json links every layer back to its captured element (`key` = stable element id, `name` = layer).
import fs from 'fs';
import path from 'path';
import os from 'os';
import crypto from 'crypto';
import { fitTrack } from './densekeys.mjs';
import * as C from './css.mjs';

const dir = path.resolve(process.argv[2] || '.');
const started = Date.now();
const cap = JSON.parse(fs.readFileSync(path.join(dir, 'capture.json'), 'utf8'));
const id = cap.id;
const { fps, t0, W, H } = cap;
const frames = cap.frames;
const NF = frames.length;
const dur = +((cap.t1 - t0)).toFixed(6);

const TOL = { pos: 0.75, scale: 0.3, rot: 0.25, op: 0.75, size: 0.75, color: 2, blur: 0.5, path: 0.6, width: 0.3, dash: 0.75 };
const sceneFlags = new Map(); // flag -> count
const flagSeen = new Set();
const flag = (f) => { const k = f + '\u0000' + (STAT ? STAT.key : ''); if (flagSeen.has(k)) return; flagSeen.add(k); sceneFlags.set(f, (sceneFlags.get(f) || 0) + 1); }; // counts elements, not frames

// --------------------------------------------------------------- tracks
const tracks = new Map();
const lastHeavy = new Map();
frames.forEach((f, fi) => {
  for (const it of f.items) {
    if (it.k === 'slot') continue; // a layout page's footage slot / caption region: the engine places those (page_layout.rs)
    for (const h of ['d', 'grad']) {
      const k = it.key + '|' + h;
      if (it[h] === '=') it[h] = lastHeavy.get(k); else if (it[h] !== undefined) lastHeavy.set(k, it[h]);
    }
    let tr = tracks.get(it.key);
    if (!tr) { tr = { key: it.key, k: it.k, fr: new Array(NF).fill(null) }; tracks.set(it.key, tr); }
    tr.fr[fi] = it;
  }
});

// CSS 3D scenes (the built-in renderer's `p3` / `c3`, snap.rs): each becomes a composition of 3D layers seen by a camera
// at the perspective origin, `d` in front (none: far away, so straight on). A scene where nothing leaves the page plane
// stays 2D. The composition is as big as the page seen from the origin; `sh` = page pixels -> composition pixels.
const SCENES = new Map();
for (const tr of tracks.values()) {
  tr.fr.forEach((r, i) => {
    if (!r || !r.c3) return;
    let sc = SCENES.get(r.c3.k);
    if (!sc) { sc = { real: false, cams: new Array(NF).fill(null), layers: [], zs: new Set(), planes: new Map() }; SCENES.set(r.c3.k, sc); }
    sc.cams[i] = sc.cams[i] || r.c3;
    sc.zs.add(r.z);
    let pl = sc.planes.get(r.pl);
    if (!pl) sc.planes.set(r.pl, (pl = { p3: new Array(NF).fill(null), g: new Array(NF).fill(null), c: new Array(NF).fill(null) }));
    pl.p3[i] = pl.p3[i] || r.p3;
    pl.g[i] = pl.g[i] || r.c3.g;
    // the plane's own box centre: its nulls turn about it
    if (tr.key === r.pl + '|box') { const m = r.m; pl.c[i] = [m[0] * r.w / 2 + m[2] * r.h / 2 + m[4], m[1] * r.w / 2 + m[3] * r.h / 2 + m[5]]; }
    const p = r.p3;
    if (p && (Math.abs(p[8]) > 1e-6 || Math.abs(p[9]) > 1e-6 || Math.abs(p[11]) > 1e-6)) sc.real = true;
  });
}
for (const sc of SCENES.values()) {
  const cs = sc.cams.filter(Boolean);
  sc.pw = Math.ceil(2 * Math.max(...cs.map((c) => Math.max(c.o[0], W - c.o[0], 1))));
  sc.ph = Math.ceil(2 * Math.max(...cs.map((c) => Math.max(c.o[1], H - c.o[1], 1))));
  sc.sh = [sc.pw / 2 - cs[0].o[0], sc.ph / 2 - cs[0].o[1]];
  // paint order between planes that touch: each later item a hair nearer the viewer (the motion engine sorts by depth
  // first; on one plane its ties keep the stack order)
  sc.rank = new Map([...sc.zs].sort((a, b) => a - b).map((z, i) => [z, i * 0.05]));
}
const sceneOf = (tr) => { const r = tr.fr.find((x) => x && x.c3); const sc = r && SCENES.get(r.c3.k); return sc && sc.real ? sc : null; };
let CUR3 = null; // the scene of the track being built

const tstr = (fi) => { // frame index -> exact layer time
  const k = Math.round((frames[fi].t - t0) * fps);
  if (Number.isInteger(fps) && k % fps !== 0) return `${k}/${fps}`;
  return +(k / fps).toFixed(6);
};

// --------------------------------------------------------------- transform helpers
const apply = (m, x, y) => [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]];
function decomp(m) {
  const [a, b, c, d] = m;
  let sx = Math.hypot(a, b), rot, sy;
  const det = a * d - b * c;
  if (sx < 1e-9) { sy = Math.hypot(c, d); rot = sy > 1e-9 ? Math.atan2(-c, d) * 180 / Math.PI : null; sx = 0; }
  else { rot = Math.atan2(b, a) * 180 / Math.PI; sy = det / sx; const skew = (a * c + b * d) / (sx * sx); if (Math.abs(skew) > 0.01) flag('skew transform (dropped)'); }
  return { sx: sx * 100, sy: sy * 100, rot };
}
function unwrap(rs) {
  let prev = null; const out = [];
  for (let r of rs) { if (r === null) r = prev ?? 0; if (prev !== null) { while (r - prev > 180) r -= 360; while (r - prev < -180) r += 360; } out.push(r); prev = r; }
  return out;
}

// --------------------------------------------------------------- property emitters
let STAT; // per-layer stats being filled
// properties whose keys interpolate in a straight line in the native engine (linear keys), so a steady fade or blur
// between two keys needs no key per frame in between (densekeys.mjs `linear`); transforms pass their own bound
const LINEAR = new Set(['opacity', 'blur']);
// how far (px) a dropped transform key may move any point of its layer at a grid frame
const LINE_PX = 0.05;
function prop(name, vals, tol, { force = false, linear = LINEAR.has(name) } = {}) {
  // vals: values for window frames (numbers or vectors)
  const ts = WIN.map((fi) => frames[fi].t);
  const r = fitTrack(ts, vals, tol, { linear });
  if (r.static !== undefined && !force) return round(r.static);
  if (r.static !== undefined) return round(r.static);
  STAT.props.push({ name, perFrame: vals.length, keys: r.keys.length });
  return { keys: r.keys.map(([t, v, e]) => { const fi = WIN[ts.indexOf(t)]; const k = [tstr(fi), round(v)]; if (e) k.push(e); return k; }) };
}
function discrete(name, vals, toVal = (x) => x) {
  // hold keys where the (JSON) value changes
  const js = vals.map((v) => JSON.stringify(v));
  const keys = [];
  js.forEach((j, i) => { if (i === 0 || j !== js[i - 1]) keys.push(i); });
  if (keys.length === 1) return toVal(vals[0]);
  STAT.props.push({ name, perFrame: vals.length, keys: keys.length, baked: keys.length > 8 });
  if (keys.length > 8) STAT.baked.push(name);
  return { keys: keys.map((i) => [tstr(WIN[i]), toVal(vals[i]), 'hold']) };
}
const round = (v) => (Array.isArray(v) ? v.map(round) : typeof v === 'number' ? +v.toFixed(3) : v);
let WIN = [];

// --------------------------------------------------------------- naming
const usedNames = new Map();
const allNames = new Set();
function uniq(n) { n = n.slice(0, 60); let c = usedNames.get(n) || 0, out = n; while (allNames.has(out)) out = `${n} ${++c + 1}`; usedNames.set(n, c); allNames.add(out); return out; }
function baseName(key) {
  const sel = key.split('|')[0];
  const segs = sel.split('>');
  const last = segs[segs.length - 1];
  const idm = segs.map((s) => /^#(.+)/.exec(s)).filter(Boolean).pop();
  let n = last.startsWith('#') ? last.slice(1) : last.replace(/^[a-z0-9]+\./, '').replace(/^([a-z0-9]+)$/, '$1');
  if (!last.startsWith('#') && idm) n = idm[1] + ' ' + n;
  return n.replace(/:(\d+)$/, (m, i) => ' ' + (+i + 1));
}

// --------------------------------------------------------------- font mapping
const webFonts = new Set((cap.webFonts || []).map((f) => f.toLowerCase()));
// macOS and Windows font folders (HOME is unset on Windows: os.homedir() works on both)
const fontDirs = ['/Library/Fonts', path.join(os.homedir(), 'Library/Fonts'), '/System/Library/Fonts', '/System/Library/Fonts/Supplemental'];
if (process.platform === 'win32') fontDirs.push(path.join(process.env.WINDIR || 'C:\\Windows', 'Fonts'), path.join(os.homedir(), 'AppData/Local/Microsoft/Windows/Fonts'));
const fontFiles = fontDirs.flatMap((d) => { try { return fs.readdirSync(d).map((f) => f.toLowerCase().replace(/[\s_-]/g, '')); } catch (e) { return []; } });
const installed = (f) => fontFiles.some((x) => x.startsWith(f.toLowerCase().replace(/[\s_-]/g, '')));
function pickFont(list) {
  const fams = list.split(',').map((s) => s.trim().replace(/^["']|["']$/g, ''));
  // the system font is SF Pro on a Mac (the page was laid out in it: a stand-in with other widths spreads or overlaps
  // the pieces of a line that has inline elements)
  const sys = fontFiles.includes('sfns.ttf') ? 'SF Pro' : 'Helvetica Neue';
  const generic = { 'sans-serif': 'Helvetica Neue', serif: 'Times New Roman', monospace: 'Menlo', 'system-ui': sys, '-apple-system': sys, BlinkMacSystemFont: sys, 'ui-monospace': 'Menlo', 'ui-sans-serif': sys };
  const f = fams[0];
  if (webFonts.has(f.toLowerCase()) && !installed(f)) flag(`web font "${f}" not installed (engine substitutes)`);
  return generic[f] || f;
}
const styleOf = (font) => String(font.weight) + (font.style === 'italic' ? ' Italic' : '');

const BLEND = { multiply: 'Multiply', screen: 'Screen', overlay: 'Overlay', darken: 'Darken', lighten: 'Lighten', 'color-dodge': 'ColorDodge', 'color-burn': 'ColorBurn', 'hard-light': 'HardLight', 'soft-light': 'SoftLight', difference: 'Difference', exclusion: 'Exclusion', hue: 'Hue', saturation: 'Saturation', color: 'Color', luminosity: 'Luminosity', 'plus-lighter': 'Add' };

// --------------------------------------------------------------- layer builders
const footage = {};
const layers = [];
const mattes = new Map(); let tracksCur = null;

function windowOf(tr) {
  let a = -1, b = -1;
  tr.fr.forEach((r, i) => { if (r) { if (a < 0) a = i; b = i; } });
  return [a, b];
}
// for frames in window where the item is absent: copy nearest present record, opacity 0
function filled(tr, a, b) {
  const out = []; let last = null;
  for (let i = a; i <= b; i++) { if (tr.fr[i]) last = tr.fr[i]; out.push(tr.fr[i] ? { r: tr.fr[i], on: 1 } : { r: last, on: 0 }); }
  return out;
}

function transformProps(L, recs, anchorFn) {
  // anchorFn(rec) -> local point that becomes the layer origin
  const ps = [], ss = [], rs = [];
  for (const { r } of recs) { const m = r.m; const [ax, ay] = anchorFn(r); ps.push(apply(m, ax, ay)); const d = decomp(m); ss.push([d.sx, d.sy]); rs.push(d.rot); }
  const rot = unwrap(rs);
  // straight-line key bounds: LINE_PX at the layer's farthest point (its box diagonal; 4000 px when unknown)
  const reach = Math.max(1, ...recs.map(({ r }) => (r.w > 0 && r.h > 0 ? Math.hypot(r.w, r.h) : 4000)));
  L.position = prop('position', ps, TOL.pos, { linear: LINE_PX });
  const sc = prop('scale', ss, TOL.scale, { linear: (100 * LINE_PX) / reach });
  if (!(Array.isArray(sc) && Math.abs(sc[0] - 100) < 0.01 && Math.abs(sc[1] - 100) < 0.01)) L.scale = sc;
  const ro = prop('rotation', rot, TOL.rot, { linear: ((LINE_PX / reach) * 180) / Math.PI });
  if (!(typeof ro === 'number' && Math.abs(ro) < 0.01)) L.rotation = ro;
  if (CUR3) {
    // a 3D layer on its plane: the 2D transform above, in the flat page space of the plane's null (planeNulls)
    const pl = recs.find((x) => x.r.pl).r.pl;
    L.parent = planeNull(CUR3, pl);
    L.position = prop('position', ps.map((p, i) => [p[0], p[1], -(CUR3.rank.get(recs[i].r.z) || 0)]), TOL.pos);
    if (L.scale) L.scale = prop('scale', ss.map((x) => [x[0], x[1], 100]), TOL.scale);
    L.switches = { ...L.switches, three_d: true };
  }
  return { ps, ss, rot };
}
const planeNull = (sc, pl) => { let n = sc.nulls.get(pl); if (!n) sc.nulls.set(pl, (n = uniq(baseName(pl) + ' plane'))); return n; };
for (const sc of SCENES.values()) sc.nulls = new Map();
// a plane's nulls: the scene matrix (flat page space -> 3D, about the plane's centre `o`) exactly, split as
// tilt (Position, Scale, X/Y/Z Rotation: the motion engine's Rx Ry Rz) x turn (a Z Rotation in the page plane): any
// flat-to-3D map is a turn, a stretch and a 3D rotation (a 2D scale on a 3D-rotated element shears its plane, which
// one layer can't show). CSS z (towards the viewer) is the engine's -z. The layers on the plane keep their 2D
// transforms (and masks) in flat page space, parented to the turn.
function planeNulls(name, recs, sc) {
  const ps = [], ss = [], rx = [], ry = [], rz = [], turn = [], an = [];
  const len = (v) => Math.hypot(...v), dot = (u, v) => u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
  const cross = (u, v) => [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
  let P = null, prev = [0, 0, 0], pu2 = [0, 1, 0], pt = 0;
  for (const { r } of recs) {
    P = r.p3 || P;
    if (!P) { const [a, b, c, d, e, f] = r.c3.g, det = a * d - b * c || 1; P = [d / det, -c / det, 0, (c * f - d * e) / det, -b / det, a / det, 0, (b * e - a * f) / det, 0, 0, 1, 0, 0, 0, 0, 1]; }
    const col = (x, y, w) => [0, 1, 2].map((i) => P[i * 4] * x + P[i * 4 + 1] * y + P[i * 4 + 3] * w);
    const flip = (v) => [v[0], v[1], -v[2]];
    const q = flip(col(r.o[0], r.o[1], 1));
    ps.push([q[0] + sc.sh[0], q[1] + sc.sh[1], q[2]]);
    an.push(r.o);
    const c0 = flip(col(1, 0, 0)), c1 = flip(col(0, 1, 0));
    const ga = dot(c0, c0), gb = dot(c0, c1), gd = dot(c1, c1);
    const th = ga - gd || gb ? 0.5 * Math.atan2(2 * gb, ga - gd) : pt;
    pt = th;
    const v1 = [Math.cos(th), Math.sin(th)], v2 = [-Math.sin(th), Math.cos(th)];
    const w1 = [0, 1, 2].map((i) => c0[i] * v1[0] + c1[i] * v1[1]), w2 = [0, 1, 2].map((i) => c0[i] * v2[0] + c1[i] * v2[1]);
    const s1 = len(w1), s2 = len(w2);
    if (s1 < 1e-9) { ps.pop(); ps.push(ps[ps.length - 1] || [0, 0, 0]); ss.push([0, 0, 100]); rx.push(prev[0]); ry.push(prev[1]); rz.push(prev[2]); turn.push(-th * 180 / Math.PI); continue; }
    const u1 = w1.map((v) => v / s1);
    let u2 = s2 > 1e-9 * s1 ? w2.map((v) => v / s2) : pu2; // edge-on: any direction across
    u2 = (() => { const k = dot(u1, u2), o = u2.map((v, i) => v - k * u1[i]), n = len(o); return n > 1e-9 ? o.map((v) => v / n) : [0, 0, 1]; })();
    pu2 = u2;
    const u3 = cross(u1, u2);
    const R = (i, j) => [u1, u2, u3][j][i];
    const yb = Math.asin(Math.max(-1, Math.min(1, R(0, 2))));
    const g = 180 / Math.PI;
    prev = Math.abs(Math.cos(yb)) > 1e-6 ? [Math.atan2(-R(1, 2), R(2, 2)) * g, yb * g, Math.atan2(-R(0, 1), R(0, 0)) * g] : [Math.atan2(R(2, 1), R(1, 1)) * g, yb * g, 0];
    ss.push([s1 * 100, s2 * 100, 100]); rx.push(prev[0]); ry.push(prev[1]); rz.push(prev[2]); turn.push(-th * g);
  }
  // tight: planes that touch must stay touching (a key fitted 0.25 deg off tilts a face through its neighbour)
  const T = { name: uniq(name + ' tilt'), null: true, switches: { three_d: true }, position: prop('position', ps, 0.02) };
  const sc3 = prop('scale', ss, 0.005);
  if (!(Array.isArray(sc3) && Math.abs(sc3[0] - 100) < 0.01 && Math.abs(sc3[1] - 100) < 0.01)) T.scale = sc3;
  for (const [id, v] of [['rotationX', rx], ['rotationY', ry], ['rotation', rz]]) {
    const o = prop(id, unwrap(v), 0.005);
    if (!(typeof o === 'number' && Math.abs(o) < 0.001)) T[id] = o;
  }
  const N = { name, null: true, switches: { three_d: true }, parent: T.name, position: [0, 0, 0] };
  const tu = prop('rotation', unwrap(turn), 0.005);
  if (!(typeof tu === 'number' && Math.abs(tu) < 0.001)) N.rotation = tu;
  const a3 = prop('anchor', an, 0.02);
  N.anchor = Array.isArray(a3) ? [...a3, 0] : { keys: a3.keys.map((k) => [k[0], [...k[1], 0], ...k.slice(2)]) };
  return [T, N];
}
function opacityProp(L, recs, extra = () => 1) {
  const ops = recs.map(({ r, on }) => (on ? r.op * extra(r) * fop(r) * 100 : 0));
  const o = prop('opacity', ops, TOL.op);
  if (!(typeof o === 'number' && o > 99.99)) L.opacity = o;
}
function effectsFor(L, recs, isText) {
  const r0 = recs.find((x) => x.on).r;
  const fx = [];
  // filters: the element's own, then its ancestors' (a filtered container: each layer inside gets it)
  fx.push(...filterFx(recs.map(({ r }) => filterChain(r)), 'css filter'));
  const sh = isText ? r0.tshadow : r0.shadow;
  if (sh) {
    const s = C.parseShadow(sh);
    if (s.inset) { flag('inset box-shadow (dropped)'); STAT.approx.push('inset shadow'); }
    else { fx.push(shadowFx(s)); if (s.count > 1 && !isText) { flag('multiple shadows (first kept)'); STAT.approx.push('extra shadows'); } if (s.spread) { flag('shadow spread (dropped)'); } }
    if (recs.some(({ r }) => (isText ? r.tshadow : r.shadow) !== sh)) { flag('animated shadow (frozen)'); STAT.approx.push('animated shadow'); }
  }
  if (fx.length) L.effects = fx;
  const bl = r0.blend;
  if (bl) { if (BLEND[bl]) L.blendMode = BLEND[bl]; else flag('blend ' + bl); }
  maskImageMatte(L, recs);
  if (r0.backdrop && r0.k !== 'box' && r0.k !== 'text') { flag('backdrop-filter (dropped)'); STAT.approx.push('backdrop-filter'); } // boxes: backdropLayer
}
// a filter chain per frame -> native effects: Gaussian Blur (nested blurs combine), Channel Mixer (every
// colour function, exact: CSS defines them as colour matrices), Drop Shadow; opacity() goes to Opacity (fop)
const chainCache = new Map();
function filterChain(r) {
  const k = (r.filter || '') + '|' + (r.filterUp || '');
  let c = chainCache.get(k);
  if (!c) { c = [...C.parseFilter(r.filter || ''), ...C.parseFilter(r.filterUp || '')]; chainCache.set(k, c); }
  return c;
}
const fop = (r) => (r.filter || r.filterUp ? C.filterOpacity(filterChain(r)) : 1);
const COLOR_FNS = new Set(['brightness', 'contrast', 'saturate', 'grayscale', 'sepia', 'hue-rotate', 'invert']);
const MIXER = ['rr', 'rg', 'rb', 'rc', 'gr', 'gg', 'gb', 'gc', 'br', 'bg', 'bb', 'bc'];
function filterFx(chains, what) {
  const fx = [];
  if (!chains.some((c) => c.length)) return fx;
  const fns = new Set(chains.flat().map((p) => p.fn));
  if (fns.has('blur')) {
    const bl = chains.map((c) => Math.sqrt(c.filter((q) => q.fn === 'blur').reduce((a, q) => a + (parseFloat(q.arg) || 0) ** 2, 0)) * 3.6);
    fx.push({ 'Gaussian Blur': { blurriness: prop('blur', bl, TOL.blur * 3.6), blurEncoded: true } }); // browsers blur encoded values
  }
  if ([...fns].some((f) => COLOR_FNS.has(f))) {
    const ms = chains.map((c) => (C.filterMatrix(c) || [[1, 0, 0, 0], [0, 1, 0, 0], [0, 0, 1, 0]]).flat().map((v) => v * 100));
    if (ms.some((m) => m.some((v) => Math.abs(v) > 200))) { flag(`${what} beyond the Channel Mixer range (clamped to 200%)`); STAT.approx.push('filter range'); }
    const cm = {};
    MIXER.forEach((id, j) => {
      const v = prop('channel mixer ' + id, ms.map((m) => Math.max(-200, Math.min(200, m[j]))), 0.3);
      if (!(typeof v === 'number' && Math.abs(v - (j % 5 === 0 ? 100 : 0)) < 0.01)) cm[id] = v;
    });
    if (Object.keys(cm).length) fx.push({ 'Channel Mixer': cm });
  }
  if (fns.has('drop-shadow')) { const p = chains.find((c) => c.some((q) => q.fn === 'drop-shadow')).find((q) => q.fn === 'drop-shadow'); fx.push(shadowFx(C.parseShadow(p.arg))); }
  for (const f of fns) if (f !== 'blur' && f !== 'drop-shadow' && f !== 'opacity' && !COLOR_FNS.has(f)) { flag(`${what} ${f}() (dropped)`); STAT.approx.push('filter ' + f); }
  return fx;
}
// mask-image (one full-size gradient, see capture-page.js): a hidden gradient layer as the layer's alpha
// track matte, one per masking element, following that element's box
const maskMattes = new Map();
function maskImageMatte(L, recs) {
  if (CUR3 && recs.some(({ r }) => r.mk || r.maskImage)) { flag('CSS 3D: mask-image in a 3D scene (dropped)'); return; }
  if (!recs.some(({ r }) => r.mk)) {
    if (recs.some(({ r }) => r.maskImage)) { flag('css mask-image (dropped)'); STAT.approx.push('mask-image'); } // capture without `mk`
    return;
  }
  if (L.track_matte) { flag('mask-image on a layer that already has a matte (dropped)'); STAT.approx.push('mask-image'); return; }
  const src = recs.find(({ r }) => r.mk).r.mk.src;
  let mt = maskMattes.get(src);
  if (!mt) { mt = { name: uniq('Mask ' + baseName(src + '|')), fr: new Array(NF).fill(null) }; maskMattes.set(src, mt); }
  recs.forEach(({ r }, i) => { if (r.mk && r.mk.src === src) mt.fr[WIN[i]] = r.mk; });
  L.track_matte = { layer: mt.name, kind: 'Alpha' };
  STAT.notes.push('mask-image -> track matte');
}
// stage point -> layer space (layer origin = anchor [0,0]) for window frame i, from transformProps' output
function invXf(xf, i) {
  const P = xf.ps[i], s = xf.ss[i], th = xf.rot[i] * Math.PI / 180;
  return ([X, Y]) => { const dx = X - P[0], dy = Y - P[1]; const x = Math.cos(th) * dx + Math.sin(th) * dy, y = -Math.sin(th) * dx + Math.cos(th) * dy; return [s[0] ? x / (s[0] / 100) : 0, s[1] ? y / (s[1] / 100) : 0]; };
}
// clip-path basic shapes (capture `cps`, stage-space outlines, the element's own and its ancestors') -> masks
function clipMasks(L, recs, xf) {
  const n = Math.max(0, ...recs.map(({ r }) => (r.cps ? r.cps.length : 0)));
  if (!n) {
    if (recs.some(({ r }) => r.clipPath)) { flag('css/svg clip-path (dropped)'); STAT.approx.push('clip-path'); } // capture without `cps`
    return;
  }
  const pathOf = (bez, v) => {
    v = round(v);
    if (!bez) { const pts = []; for (let j = 0; j < v.length; j += 2) pts.push([v[j], v[j + 1]]); return { points: pts, closed: true }; }
    let d = `M${v[0]} ${v[1]}`; for (let j = 2; j + 5 < v.length; j += 6) d += `C${v.slice(j, j + 6).join(' ')}`; return d + 'Z';
  };
  for (let k = 0; k < n; k++) {
    let last = null;
    const sh = recs.map(({ r }, i) => {
      const c = r.cps && r.cps[k];
      if (!c) return last;
      const f = invXf(xf, i), pts = [];
      for (let j = 0; j < c.pts.length; j += 2) pts.push(...f([c.pts[j], c.pts[j + 1]]));
      return (last = { bez: !!c.bez, pts });
    });
    const first = sh.find(Boolean);
    const filledSh = sh.map((x) => x || first);
    let path;
    if (filledSh.every((x) => x.bez === first.bez && x.pts.length === first.pts.length)) {
      const v = prop('clip-path', filledSh.map((x) => x.pts), TOL.pos);
      path = Array.isArray(v) ? pathOf(first.bez, v) : { keys: v.keys.map((q) => [q[0], pathOf(first.bez, q[1]), ...q.slice(2)]) };
    } else {
      flag('clip-path that changes shape kind (hold keys)');
      path = discrete('clip-path', filledSh.map((x) => pathOf(x.bez, x.pts)));
    }
    const m = { path };
    if (L.masks && L.masks.length) m._kind = { mode: 'Intersect' };
    (L.masks ||= []).push({ mask: m });
  }
  STAT.notes.push('clip-path -> mask');
}
// backdrop-filter on a box: an adjustment layer of the box's shape right under it, with the filter as effects
function backdropLayer(L, recs, rect) {
  const chains = recs.map(({ r }) => C.parseFilter(r.backdrop || ''));
  const bad = [...new Set(chains.flat().map((p) => p.fn))].filter((f) => f !== 'blur' && !COLOR_FNS.has(f));
  if (bad.length) { flag(`backdrop-filter ${bad.join(', ')} (dropped)`); STAT.approx.push('backdrop-filter'); return null; }
  const A = { name: uniq(L.name + ' backdrop'), shape: [{ rect }, { fill: { color: '#ffffff' } }], switches: { adjustment: true } };
  for (const k of ['position', 'scale', 'rotation', 'opacity', 'masks', 'track_matte']) if (L[k] !== undefined) A[k] = L[k];
  A.effects = filterFx(chains, 'backdrop-filter');
  STAT.notes.push('backdrop-filter -> adjustment layer');
  return A;
}
function shadowFx(s) {
  const dist = Math.hypot(s.dx, s.dy);
  const dir = (Math.atan2(s.dx, -s.dy) * 180 / Math.PI + 360) % 360;
  return { 'Drop Shadow': { color: C.hex(s.color), opacity: round(s.color[3] * 100), direction: round(dir), distance: round(dist), softness: round(C.softnessForSigma(s.blur / 2)) } };
}

// mask from overflow clips: stage-space rect -> layer space, keyed when needed
function maskFor(L, recs, bboxFn, xf) {
  const need = recs.some(({ r, on }, i) => {
    if (!on || !r.clip) return false;
    const c = r.clip;
    if (c[0] <= 0.5 && c[1] <= 0.5 && c[2] >= W - 0.5 && c[3] >= H - 0.5) return false;
    const b = bboxFn(r);
    return b[0] < c[0] - 0.5 || b[1] < c[1] - 0.5 || b[2] > c[2] + 0.5 || b[3] > c[3] + 0.5;
  });
  if (!need) return;
  // shared container clip -> one hidden matte layer per container (track matte), not a mask per layer
  const by = new Set(recs.filter((x) => x.on).map(({ r }) => r.clipBy || ''));
  if (by.size === 1 && [...by][0] && !L.track_matte && !L.switches) {
    const k = [...by][0];
    let mt = mattes.get(k);
    if (!mt) { mt = { name: uniq('Clip ' + baseName(k + '|')), fr: new Array(NF).fill(null) }; mattes.set(k, mt); }
    for (const fi of WIN) { const r = tracksCur.fr[fi]; if (r && r.clip) mt.fr[fi] = r.clip; }
    L.track_matte = { layer: mt.name, kind: 'Alpha' };
    STAT.notes.push('overflow clip -> shared track matte');
    return;
  }
  const pts = recs.map(({ r }, i) => {
    const c = r.clip || [-1e4, -1e4, 1e4, 1e4];
    const P = xf.ps[i], s = xf.ss[i], th = xf.rot[i] * Math.PI / 180;
    const inv = ([X, Y]) => { const dx = X - P[0], dy = Y - P[1]; const x = Math.cos(th) * dx + Math.sin(th) * dy, y = -Math.sin(th) * dx + Math.cos(th) * dy; return [s[0] ? x / (s[0] / 100) : 0, s[1] ? y / (s[1] / 100) : 0]; };
    return [inv([c[0], c[1]]), inv([c[2], c[1]]), inv([c[2], c[3]]), inv([c[0], c[3]])].flat();
  });
  const v = prop('mask path', pts, TOL.pos);
  const toPath = (a) => ({ points: [[a[0], a[1]], [a[2], a[3]], [a[4], a[5]], [a[6], a[7]]].map(round), closed: true });
  const path = Array.isArray(v) ? toPath(v) : { keys: v.keys.map((k) => [k[0], toPath(k[1]), ...k.slice(2)]) };
  L.masks = [{ mask: { path } }];
  STAT.notes.push('overflow clip -> mask');
}

function colorProps(recs, getColor, name) {
  // returns {color, alphaVals}
  const cols = recs.map(({ r }) => C.parseColor(getColor(r)) || [0, 0, 0, 0]);
  const rgb = cols.map((c) => c.slice(0, 3));
  const v = prop(name, rgb, TOL.color);
  const color = Array.isArray(v) ? C.hex(v) : { keys: v.keys.map((k) => [k[0], C.hex(k[1]), ...k.slice(2)]) };
  return { color, alpha: cols.map((c) => c[3]) };
}

function gfillFrom(g, w, h, flags) {
  // gradient in layer space where the box centre is (0,0)
  const stops = C.engineStops(g.stops);
  if (g.kind === 'linear') {
    const L = C.gradLen(g.angle, w, h), a = g.angle * Math.PI / 180;
    const dx = Math.sin(a) * L / 2, dy = -Math.cos(a) * L / 2;
    return { gfill: { type: 'Linear', start: round([-dx, -dy]), end: round([dx, dy]), colors: stops } };
  }
  const c = [g.center[0] - w / 2, g.center[1] - h / 2];
  if (Math.abs(g.r[0] - g.r[1]) > 1) flags.ellipse = g.r[1] / g.r[0];
  return { gfill: { type: 'Radial', start: round(c), end: round([c[0] + g.r[0], c[1]]), colors: stops } };
}

function buildBox(tr) {
  const [a, b] = windowOf(tr); WIN = []; for (let i = a; i <= b; i++) WIN.push(i);
  const recs = filled(tr, a, b);
  const r0 = recs[0].r;
  const L = { name: uniq(baseName(tr.key)) };
  if (r0.rasterBox) { r0.rasterWhy = r0.rasterBox; return buildRaster(tr, recs, L); }
  const ws = recs.map(({ r }) => [r.w, r.h]);
  const xf = transformProps(L, recs, (r) => [r.w / 2, r.h / 2]);
  const size = prop('size', ws, TOL.size);
  const rad = Math.min(r0.rad[0], r0.w / 2, r0.h / 2);
  if (new Set(r0.rad.map((x) => Math.round(x))).size > 1) { flag('per-corner border-radius (first corner used)'); STAT.approx.push('per-corner radius'); }
  const shape = [];
  const geom = { rect: { size } };
  if (rad > 0) geom.rect.roundness = round(rad);
  // border
  let stroke = null; const sides = [];
  if (r0.border) {
    const bw = r0.border.w, bc = r0.border.c;
    const uniform = bw.every((x) => x === bw[0]) && bc.every((x) => x === bc[0]);
    if (uniform && bw[0] > 0) {
      const { color, alpha } = colorProps(recs, (r) => r.border.c[0], 'border color');
      stroke = { stroke: { color, width: bw[0] } };
      const so = alpha.map((x) => x * 100); const sop = prop('border opacity', so, TOL.op); if (!(typeof sop === 'number' && sop > 99.99)) stroke.stroke.opacity = sop;
      // css border sits inside the box: inset the path by half the width
      geom.rect.size = Array.isArray(size) ? round([size[0] - bw[0], size[1] - bw[0]]) : { keys: size.keys.map((k) => [k[0], round([k[1][0] - bw[0], k[1][1] - bw[0]]), ...k.slice(2)]) };
      if (geom.rect.roundness) geom.rect.roundness = round(Math.max(0, rad - bw[0] / 2));
    } else {
      // per-side borders: one thin rect group per side (static geometry from first frame)
      const w = r0.w, h = r0.h;
      const S = [[0, -h / 2 + bw[0] / 2, w, bw[0]], [w / 2 - bw[1] / 2, 0, bw[1], h], [0, h / 2 - bw[2] / 2, w, bw[2]], [-w / 2 + bw[3] / 2, 0, bw[3], h]];
      void w; void h;
      const sideGeo = (i, r) => { const w = r.w, h = r.h; return [[0, -h / 2 + bw[0] / 2, w, bw[0]], [w / 2 - bw[1] / 2, 0, bw[1], h], [0, h / 2 - bw[2] / 2, w, bw[2]], [-w / 2 + bw[3] / 2, 0, bw[3], h]][i]; };
      S.forEach((s, i) => {
        if (!(bw[i] > 0 && r0.border.s[i] !== 'none')) return;
        const c = C.parseColor(bc[i]) || [0, 0, 0, 1];
        const sz = prop('border side size', recs.map(({ r }) => sideGeo(i, r).slice(2)), TOL.size);
        const ps = prop('border side position', recs.map(({ r }) => sideGeo(i, r).slice(0, 2)), TOL.pos);
        sides.push({ group: { contents: [{ rect: { size: sz, position: ps } }, { fill: { color: C.hex(c), ...(c[3] < 1 ? { opacity: round(c[3] * 100) } : {}) } }] } });
      });
    }
    if (r0.border.s.some((s) => s !== 'solid' && s !== 'none')) { flag('dashed/dotted css border (solid)'); STAT.approx.push('border style'); }
  }
  // fill
  const fillItems = [];
  const bgC = C.parseColor(r0.bg || 'transparent');
  const anyBg = recs.some(({ r }) => { const c = C.parseColor(r.bg || 'transparent'); return c && c[3] > 0; });
  let ell = null;
  if (r0.bgi) {
    // per-frame gradient (animated centre, angle, colours, box size) -> keyed Gradient Fill
    const gs = recs.map(({ r }) => (r.bgi ? C.parseGradient(C.stripNone(r.bgi), r.w, r.h) : null));
    const g0 = gs[0];
    if (!g0 || g0.unsupported) { flag('unsupported background: ' + (g0 ? g0.unsupported : 'none')); STAT.approx.push('background'); }
    else {
      const sameShape = gs.every((g) => g && !g.unsupported && g.kind === g0.kind && g.stops.length === g0.stops.length);
      if (!sameShape) { flag('gradient changes shape over time (first frame used)'); STAT.approx.push('animated gradient'); }
      const ks = gs.map((g) => (g && g.r ? g.r[1] / g.r[0] : 1));
      const k = ks[0];
      const sizeStatic = recs.every(({ r }) => r.w === r0.w && r.h === r0.h);
      const useEll = g0.kind === 'radial' && ks.some((x) => Math.abs(x - 1) > 0.01) && sizeStatic && sameShape;
      if (g0.kind === 'radial' && ks.some((x) => Math.abs(x - 1) > 0.01) && !useEll) { flag('elliptical radial gradient (circle used)'); STAT.approx.push('elliptical gradient'); }
      if (useEll) ell = ks;
      const flat = (gi, r, i) => {
        const q = gfillFrom(sameShape ? gi : g0, r.w, r.h, {}).gfill;
        const ky = useEll ? ks[i] : 1;
        return [q.start[0], q.start[1] / ky, q.end[0], q.end[1] / ky, ...q.colors.colors.flatMap(([p, c]) => [p, c[0], c[1], c[2]]), ...q.colors.opacities.flatMap(([p, a]) => [p, a])];
      };
      const vals = recs.map(({ r }, i) => flat(gs[i] || g0, r, i));
      const nS = g0.stops.length;
      const tol = [TOL.pos, TOL.pos, TOL.pos, TOL.pos, ...Array(nS).fill([0.004, 0.008, 0.008, 0.008]).flat(), ...Array(nS).fill([0.004, 0.008]).flat()];
      const v = prop('gradient', vals, tol);
      const unflat = (a) => ({ start: round([a[0], a[1]]), end: round([a[2], a[3]]), colors: { colors: Array.from({ length: nS }, (_, j) => [round(a[4 + 4 * j]), round([a[5 + 4 * j], a[6 + 4 * j], a[7 + 4 * j], 1])]), opacities: Array.from({ length: nS }, (_, j) => [round(a[4 + 4 * nS + 2 * j]), round(a[5 + 4 * nS + 2 * j])]) } });
      const gf = { type: g0.kind === 'linear' ? 'Linear' : 'Radial' };
      if (Array.isArray(v)) Object.assign(gf, unflat(v));
      else for (const f of ['start', 'end', 'colors']) gf[f] = { keys: v.keys.map((kk) => [kk[0], unflat(kk[1])[f], ...kk.slice(2)]) };
      fillItems.push({ gfill: gf });
      if (recs.some(({ r }) => !r.bgi)) { flag('gradient missing in some frames'); }
    }
  }
  if (anyBg) {
    const { color, alpha } = colorProps(recs, (r) => r.bg || 'transparent', 'fill color');
    const f = { fill: { color } };
    const fo = prop('fill opacity', alpha.map((x) => x * 100), TOL.op);
    if (!(typeof fo === 'number' && fo > 99.99)) f.fill.opacity = fo;
    fillItems.push(f); // under the gradient (css: background-color paints below images)
  }
  if (ell && Array.isArray(size)) {
    // elliptical radial gradient: draw rect+gfill in a group squashed vertically
    const g = fillItems.find((x) => x.gfill).gfill;
    const rsz = prop('ellipse squash rect', ell.map((k) => [size[0], size[1] / k]), TOL.size);
    const gsc = prop('ellipse squash', ell.map((k) => [100, 100 * k]), TOL.scale);
    const grp = { group: { contents: [{ rect: { ...geom.rect, size: rsz } }, { gfill: g }], transform: { scale: gsc } } };
    shape.push(...sides, ...(stroke ? [{ group: { contents: [geom, stroke] } }] : []), grp, ...fillItems.filter((x) => !x.gfill).map((f) => ({ group: { contents: [geom, f] } })));
  } else {
    shape.push(...sides, geom);
    if (stroke) shape.push(stroke);
    shape.push(...fillItems);
  }
  if (!fillItems.length && !stroke && !sides.length && !r0.shadow) return null;
  L.shape = shape;
  opacityProp(L, recs);
  effectsFor(L, recs, false);
  maskFor(L, recs, (r) => bboxOf(r.m, 0, 0, r.w, r.h), xf);
  clipMasks(L, recs, xf);
  if (recs.some(({ r }) => r.backdrop)) { const A = backdropLayer(L, recs, { size, ...(rad > 0 ? { roundness: round(rad) } : {}) }); if (A) return [L, A]; }
  return L;
}
function bboxOf(m, x0, y0, x1, y1) {
  const p = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]].map(([x, y]) => apply(m, x, y));
  return [Math.min(...p.map((q) => q[0])), Math.min(...p.map((q) => q[1])), Math.max(...p.map((q) => q[0])), Math.max(...p.map((q) => q[1]))];
}

function textDoc(r, fillHex) {
  const f = r.font;
  const doc = { text: r.text, font: pickFont(f.family), style: styleOf(f), size: round(f.size), fill: fillHex };
  if (f.ls && [...r.text].length > 1) doc.tracking = round(f.ls / f.size * 1000); // one glyph: spacing only moves later glyphs
  if (r.tstroke) {
    const sc = C.parseColor(r.tstroke.c) || [0, 0, 0, 1];
    doc.stroke = C.hex(sc); doc.stroke_width = round(r.tstroke.w); doc.apply_stroke = true;
    const fc = C.parseColor(r.tstroke.fill);
    if (fc && fc[3] === 0) doc.apply_fill = false;
    if (r.tstroke.under) doc.stroke_over_fill = false; // paint-order: stroke
  }
  return doc;
}
function buildText(tr) {
  const [a, b] = windowOf(tr); WIN = []; for (let i = a; i <= b; i++) WIN.push(i);
  const recs = filled(tr, a, b);
  const r0 = recs[0].r;
  const L = { name: uniq('"' + r0.text.slice(0, 28) + '"' + (tr.k === 'svg' ? '' : '')) };
  const xf = transformProps(L, recs, (r) => [r.x, r.y]);
  // colour: html text colour or svg fill; gradient text -> middle stop colour
  const colOf = (r) => {
    if (r.k === 'svg') return typeof r.fill === 'string' && r.fill !== 'grad' ? r.fill : 'rgb(255,255,255)';
    if (r.gradText) { const g = C.parseGradient(r.gradText, 100, 100); if (!g.unsupported) { const s = g.stops[Math.floor(g.stops.length / 2)]; return `rgba(${s[1].join(',')})`; } }
    return r.fillColor && r.fillColor !== r.color ? r.fillColor : r.color;
  };
  const gradT = r0.gradText && r0.ebox && !C.parseGradient(r0.gradText, r0.ebox[0], r0.ebox[1]).unsupported;
  if (r0.gradText && !gradT) { flag('gradient text via background-clip (flat colour)'); STAT.approx.push('gradient text'); }
  if (r0.k === 'svg' && r0.fill === 'grad') { flag('svg gradient text fill (white)'); STAT.approx.push('gradient text'); }
  if (r0.mixedFill) { flag('svg text with mixed tspan colours (first colour)'); STAT.approx.push('mixed tspan colours'); }
  const cols = recs.map(({ r }) => C.parseColor(colOf(r)) || [255, 255, 255, 1]);
  const alpha = cols.map((c) => (c[3] < 0.01 && r0.tstroke ? 1 : c[3]));
  if (gradT) cols.forEach((c) => { c[0] = c[1] = c[2] = 255; c[3] = 1; });
  const docs = recs.map(({ r }, i) => textDoc(r, C.hex(cols[i])));
  const d = discrete('source text', docs);
  L.text = d.keys ? { keys: d.keys, value: docs[0] } : d;
  if (d.keys) STAT.notes.push('text keys');
  const extra = (r) => { const i = recs.findIndex((x) => x.r === r); return i >= 0 ? alpha[i] : 1; };
  const ops = recs.map(({ r, on }, i) => (on ? r.op * alpha[i] * (r.k === 'svg' ? r.fillOp : 1) * fop(r) * 100 : 0));
  const o = prop('opacity', ops, TOL.op);
  if (!(typeof o === 'number' && o > 99.99)) L.opacity = o;
  void extra;
  effectsFor(L, recs, true);
  maskFor(L, recs, (r) => bboxOf(r.m, r.x, r.y - r.font.size, r.x + (r.tw || r.font.size * r.text.length * 0.6), r.y + r.font.size * 0.3), xf);
  clipMasks(L, recs, xf);
  // every further text-shadow: CSS paints each one of the text alone, the first on top, so each is a copy of the
  // layer under it that draws only that shadow
  const more = r0.tshadow ? C.splitTop(r0.tshadow).slice(1).map(C.parseShadow).filter((s) => !s.inset) : [];
  const unders = more.map((s) => ({ ...JSON.parse(JSON.stringify(L)), name: uniq(L.name + ' shadow'),
    effects: [...(L.effects || []).slice(0, -1), { 'Drop Shadow': { ...shadowFx(s)['Drop Shadow'], shadowOnly: true } }] }));
  if (!gradT) return unders.length ? [L, ...unders] : L;
  // background-clip:text gradient = a gradient box under the text, text as its alpha matte (the reference motion graphics app way)
  // the box of the widest / tallest frame: text that changes (a counter "0" -> "25,000") must not be cut to frame 0's box
  const bw = Math.max(...recs.map(({ r }) => (r.ebox ? r.ebox[0] : 0))), bh = Math.max(...recs.map(({ r }) => (r.ebox ? r.ebox[1] : 0)));
  const g = C.parseGradient(r0.gradText, bw, bh);
  const G = { name: uniq(L.name + ' gradient') };
  transformProps(G, recs, () => [bw / 2, bh / 2]);
  G.shape = [{ rect: { size: [bw, bh] } }, gfillFrom(g, bw, bh, {})];
  G.track_matte = { layer: L.name, kind: 'Alpha' };
  L.switches = { ...L.switches, video: false }; // the matte itself does not render
  STAT.notes.push('gradient text as track matte');
  return [L, G];
}

function buildSvg(tr) {
  const [a, b] = windowOf(tr); WIN = []; for (let i = a; i <= b; i++) WIN.push(i);
  const recs = filled(tr, a, b);
  const r0 = recs[0].r;
  if (r0.tag === 'text') return buildText(tr);
  const L = { name: uniq(baseName(tr.key) + (/^(path|rect|circle|ellipse|line|polyline|polygon)$/.test(baseName(tr.key).split(' ').pop()) ? '' : ' ' + r0.tag)) };
  if (r0.tag === 'image') return buildSvgImage(L, recs);
  if (r0.tag === 'use') { flag('svg <' + r0.tag + '> (dropped)'); STAT.approx.push('svg ' + r0.tag); return null; }
  if (r0.heavy) {
    // too many vertices for one engine graphic: still image of the shape in place (stage space)
    const ras = cap.rasters[tr.key];
    if (!ras) { flag('heavy svg path without pixels (dropped)'); return null; }
    const fname = 'raster ' + path.basename(ras.file, '.png');
    footage[fname] = { path: ras.file, kind: 'Still', has_video: true, duration: 254016000000 * 3600, frame_rate: { num: 30, den: 1 }, width: W, height: H };
    const R = { name: L.name, footage: fname, anchor: [0, 0], position: [0, 0] };
    opacityProp(R, recs);
    if (recs.some(({ r }) => r.m.join() !== r0.m.join())) {
      if (ras.m) {
        // the still follows the shape: stage matrix now x inverse(stage matrix when shot)
        const [a, b, c, d, e, f] = ras.m, det = a * d - b * c;
        const inv = [d / det, -b / det, -c / det, a / det, (c * f - d * e) / det, (b * e - a * f) / det];
        const mul = (m, n) => [m[0] * n[0] + m[2] * n[1], m[1] * n[0] + m[3] * n[1], m[0] * n[2] + m[2] * n[3], m[1] * n[2] + m[3] * n[3], m[0] * n[4] + m[2] * n[5] + m[4], m[1] * n[4] + m[3] * n[5] + m[5]];
        delete R.position;
        transformProps(R, recs.map((x) => ({ ...x, r: { ...x.r, m: mul(x.r.m, inv) } })), () => [0, 0]);
        flag('heavy svg path that moves (still image moved/scaled with the shape)'); STAT.approx.push('heavy path as moving still');
      } else { flag('heavy svg path that moves (frozen in place)'); STAT.approx.push('heavy path frozen'); }
    }
    flag('svg path over 150k chars of path data (still image; engine caps a graphic at 16 MB)');
    STAT.raster = true;
    return R;
  }
  if (r0.filter && /url\(/.test(r0.filter)) { flag('svg filter url() element (dropped: would draw unfiltered)'); return null; }
  const xf = transformProps(L, recs, () => [0, 0]);
  const shape = [];
  let bb = null;
  if (r0.rect) {
    const rs = recs.map(({ r }) => r.rect || [0, 0, 0, 0]);
    const g = { rect: { size: prop('rect size', rs.map((q) => [q[2], q[3]]), TOL.size) } };
    const pos = prop('rect position', rs.map((q) => [q[0] + q[2] / 2, q[1] + q[3] / 2]), TOL.pos);
    if (!(Array.isArray(pos) && !pos[0] && !pos[1])) g.rect.position = pos;
    const rx = prop('roundness', recs.map(({ r }) => Math.min(r.rx || 0, (r.rect?.[2] || 0) / 2, (r.rect?.[3] || 0) / 2)), TOL.size);
    if (rx) g.rect.roundness = rx;
    shape.push(g);
    bb = (r) => bboxOf(r.m, r.rect[0], r.rect[1], r.rect[0] + r.rect[2], r.rect[1] + r.rect[3]);
  } else if (r0.ellipse) {
    const es = recs.map(({ r }) => r.ellipse);
    const g = { ellipse: { size: prop('ellipse size', es.map((q) => [2 * q[2], 2 * q[3]]), TOL.size) } };
    const pos = prop('ellipse position', es.map((q) => [q[0], q[1]]), TOL.pos);
    if (!(Array.isArray(pos) && !pos[0] && !pos[1])) g.ellipse.position = pos;
    shape.push(g);
    bb = (r) => bboxOf(r.m, r.ellipse[0] - r.ellipse[2], r.ellipse[1] - r.ellipse[3], r.ellipse[0] + r.ellipse[2], r.ellipse[1] + r.ellipse[3]);
  } else {
    const subsPer = recs.map(({ r }) => C.normalizePath(r.d || ''));
    const sigs = subsPer.map((ss) => ss.map(C.subSig).join('|'));
    const nSub = Math.max(...subsPer.map((s) => s.length));
    if (!nSub) return null;
    const trim = nSub === 1 && !sigs.every((q) => q === sigs[0] && false) ? trimFit(subsPer) : null;
    if (trim) {
      const v = prop('path 1', trim.vecs, TOL.path);
      shape.push({ path: { path: Array.isArray(v) ? C.subFromVec(trim.sig, v) : { keys: v.keys.map((q) => [q[0], C.subFromVec(trim.sig, q[1]), ...q.slice(2)]) } } });
      shape.push({ trim: { end: prop('trim end', trim.ends, TOL.op) } });
      STAT.notes.push('growing path -> Trim Paths');
    } else if (sigs.every((s) => s === sigs[0])) {
      for (let k = 0; k < nSub; k++) {
        const vecs = subsPer.map((ss) => C.subVec(ss[k]));
        const sig = C.subSig(subsPer[0][k]);
        if (vecs.every((v) => v.join() === vecs[0].join())) shape.push({ path: { path: C.subFromVec(sig, vecs[0]) } });
        else {
          const v = prop('path ' + (k + 1), vecs, TOL.path);
          shape.push({ path: { path: Array.isArray(v) ? C.subFromVec(sig, v) : { keys: v.keys.map((q) => [q[0], C.subFromVec(sig, q[1]), ...q.slice(2)]) } } });
        }
      }
    } else {
      // structure changes over time: hold keys per change (baked)
      flag('svg path whose structure changes per frame (baked hold keys)');
      for (let k = 0; k < nSub; k++) {
        const ds = subsPer.map((ss) => (ss[k] ? C.subFromVec(C.subSig(ss[k]), C.subVec(ss[k])) : 'M0 0L0 0'));
        shape.push({ path: { path: discrete('path ' + (k + 1), ds) } });
      }
      if (!STAT.baked.length) STAT.baked.push('path structure');
    }
    if (nSub > 1 && r0.fillRule === 'evenodd') shape.forEach(() => {});
    bb = null; // paths: no overflow mask check (rare)
  }
  // stroke then fill (stroke paints on top)
  const hasStroke = recs.some(({ r }) => r.stroke && r.stroke !== 'none' && r.sw > 0);
  if (hasStroke) {
    const st = {};
    if (r0.stroke === 'grad') { st.gstroke = gradItem(r0.sgrad, r0, recs.map(({ r }) => r.sgrad)); }
    else {
      const { color, alpha } = colorProps(recs, (r) => (r.stroke && r.stroke !== 'grad' ? r.stroke : 'rgba(0,0,0,0)'), 'stroke color');
      st.stroke = { color };
      const so = prop('stroke opacity', alpha.map((x, i) => x * recs[i].r.strokeOp * 100), TOL.op);
      if (!(typeof so === 'number' && so > 99.99)) st.stroke.opacity = so;
    }
    const s = st.stroke || st.gstroke;
    s.width = prop('stroke width', recs.map(({ r }) => r.sw), TOL.width);
    if (r0.cap && r0.cap !== 'butt') s.cap = r0.cap === 'square' ? 'square' : 'round';
    if (r0.join && r0.join !== 'miter') s.join = r0.join === 'round' ? 'round' : 'bevel';
    if (recs.some(({ r }) => r.dash)) {
      const da = (r0.dash || recs.find(({ r }) => r.dash).r.dash).split(/[\s,]+/).map(parseFloat);
      if (da.length > 2 && !(da.length === 2 || (da.length === 4 && da[0] === da[2] && da[1] === da[3]))) { flag('complex stroke-dasharray (first pair)'); STAT.approx.push('dasharray'); }
      const off = prop('dash offset', recs.map(({ r }) => r.dashOff || 0), TOL.dash); // the engine's offset runs the SVG way
      s.dashes = { dash: da[0], gap: da.length > 1 ? da[1] : da[0], ...(off ? { offset: off } : {}) };
      if (recs.some(({ r }) => r.dash !== r0.dash)) { flag('animated dasharray (frozen)'); STAT.approx.push('animated dasharray'); }
    }
    shape.push(st);
  }
  const hasFill = recs.some(({ r }) => r.fill && r.fill !== 'none');
  if (hasFill) {
    if (r0.fill === 'grad') shape.push({ gfill: gradItem(r0.grad, r0, recs.map(({ r }) => r.grad)) });
    else {
      const { color, alpha } = colorProps(recs, (r) => (r.fill && r.fill !== 'grad' ? r.fill : 'rgba(0,0,0,0)'), 'fill color');
      const f = { fill: { color } };
      const fo = prop('fill opacity', alpha.map((x, i) => x * recs[i].r.fillOp * 100), TOL.op);
      if (!(typeof fo === 'number' && fo > 99.99)) f.fill.opacity = fo;
      if (r0.fillRule === 'evenodd') f.fill.rule = 'Even-Odd';
      shape.push(f);
    }
  }
  if (!hasFill && !hasStroke) return null;
  if (r0.markers) { flag('svg markers (dropped)'); STAT.approx.push('markers'); }
  L.shape = shape;
  opacityProp(L, recs);
  effectsFor(L, recs, false);
  if (bb) maskFor(L, recs, bb, xf);
  clipMasks(L, recs, xf);
  return L;
}
// A path that only grows along a fixed final path (line draw-on) -> final path + Trim Paths end keys.
function polyOf(sub) {
  const pts = [sub.start]; let [x, y] = sub.start;
  for (const g of sub.segs) {
    if (g[0] === 'L') { pts.push([g[1], g[2]]); [x, y] = [g[1], g[2]]; }
    else { for (let k = 1; k <= 12; k++) { const t = k / 12, u = 1 - t; pts.push([u * u * u * x + 3 * u * u * t * g[1] + 3 * u * t * t * g[3] + t * t * t * g[5], u * u * u * y + 3 * u * u * t * g[2] + 3 * u * t * t * g[4] + t * t * t * g[6]]); } [x, y] = [g[5], g[6]]; }
  }
  if (sub.closed) pts.push(sub.start);
  return pts;
}
const plen = (p) => { let L = 0; for (let i = 1; i < p.length; i++) L += Math.hypot(p[i][0] - p[i - 1][0], p[i][1] - p[i - 1][1]); return L; };
function trimFit(subsPer) {
  const polys = subsPer.map((ss) => (ss[0] ? polyOf(ss[0]) : null));
  const lens = polys.map((p) => (p ? plen(p) : 0));
  const LM = Math.max(...lens);
  const fi = lens.findIndex((L) => L >= LM * 0.995); // first frame drawn in full
  const F = polys[fi]; const LF = lens[fi];
  if (!F || LF < 1 || lens.every((L) => Math.abs(L - LF) < 0.5)) return null;
  const tol = 1.5;
  const distTo = (q) => { let m = 1e9; for (let i = 1; i < F.length; i++) { const [ax, ay] = F[i - 1], [bx, by] = F[i]; const dx = bx - ax, dy = by - ay; const l2 = dx * dx + dy * dy; const t = l2 ? Math.max(0, Math.min(1, ((q[0] - ax) * dx + (q[1] - ay) * dy) / l2)) : 0; m = Math.min(m, Math.hypot(q[0] - ax - t * dx, q[1] - ay - t * dy)); } return m; };
  for (let i = 0; i < fi; i++) {
    const p = polys[i]; if (!p) continue;
    if (Math.hypot(p[0][0] - F[0][0], p[0][1] - F[0][1]) > tol) return null;
    const step = Math.max(1, Math.floor(p.length / 40));
    for (let k = 0; k < p.length; k += step) if (distTo(p[k]) > tol) return null;
    if (distTo(p[p.length - 1]) > tol) return null;
  }
  // after the draw-on the full path may still move: key it (same structure only)
  const sub = subsPer[fi][0], sig = C.subSig(sub);
  for (let i = fi; i < subsPer.length; i++) if (!subsPer[i][0] || C.subSig(subsPer[i][0]) !== sig) return null;
  const vecs = subsPer.map((ss, i) => (i < fi ? C.subVec(sub) : C.subVec(ss[0])));
  return { sig, vecs, ends: lens.map((L, i) => (i < fi ? (L / LF) * 100 : 100)) };
}
// The gradient's start / end points in the shape's own space; keyed when they move (`all`: the gradient of every
// frame of the window, e.g. a Lottie glow that drifts), the first frame's colours.
// An SVG <image> of a file next to the page (SVG frames that place pictures: a Pillow glow, a matplotlib image):
// that file as a still, placed and scaled by its x / y / width / height and the element's matrix, keyed per frame.
const pngSize = (f) => { try { const b = fs.readFileSync(f); return b.toString('latin1', 1, 4) === 'PNG' ? [b.readUInt32BE(16), b.readUInt32BE(20)] : null; } catch (e) { return null; } };
function buildSvgImage(L, recs) {
  const r0 = recs[0].r;
  const local = (src) => {
    const m = /^http:\/\/page\.local\/(.*)$/.exec(src || '') || (/^[^:]+$/.test(src || '') && !path.isAbsolute(src) ? [null, src] : null);
    if (!m) return null;
    const f = path.join(cap.svg ? path.join(dir, cap.svg) : dir, decodeURIComponent(m[1]));
    return fs.existsSync(f) ? f : null;
  };
  const file = local(r0.src), size = file && pngSize(file);
  if (!file || !size || !r0.rect) { flag('svg <image> not a local PNG (dropped)'); STAT.approx.push('svg image'); return null; }
  if (recs.some(({ r }) => r.src !== r0.src)) { flag('svg <image> whose picture changes (first picture kept)'); STAT.approx.push('svg image changes'); }
  const fname = 'image ' + path.basename(file, '.png');
  footage[fname] = { path: file, kind: 'Still', has_video: true, duration: 254016000000 * 3600, frame_rate: { num: 30, den: 1 }, width: size[0], height: size[1] };
  L.footage = fname;
  L.anchor = [0, 0];
  // the element's matrix x (translate to its x / y, scale its box over the picture's own size)
  const placed = recs.map((x) => { const [ix, iy, iw, ih] = x.r.rect || r0.rect; const m = x.r.m; const sx = iw / size[0], sy = ih / size[1]; return { ...x, r: { ...x.r, m: [m[0] * sx, m[1] * sx, m[2] * sy, m[3] * sy, m[0] * ix + m[2] * iy + m[4], m[1] * ix + m[3] * iy + m[5]] } }; });
  transformProps(L, placed, () => [0, 0]);
  opacityProp(L, recs);
  return L;
}
function gradItem(g, r, all) {
  if (!g || !g.stops) { flag('svg paint server ' + (g && g.kind)); return { type: 'Linear' }; }
  if (g.gt) { flag('svg gradientTransform (ignored)'); STAT.approx.push('gradientTransform'); }
  const ends = (q) => {
    const bb = q.units === 'objectBoundingBox' ? q.bbox || [0, 0, 1, 1] : null;
    const P = (x, y) => (bb ? [bb[0] + x * bb[2], bb[1] + y * bb[3]] : [x, y]);
    return q.kind === 'linear' ? [P(q.x1, q.y1), P(q.x2, q.y2)] : [P(q.cx, q.cy), P(q.cx + q.r, q.cy)];
  };
  const stops = C.engineStops(g.stops.map(([o, c, op]) => { const cc = C.parseColor(c) || [0, 0, 0, 1]; cc[3] *= op; return [o, cc]; }));
  const same = (q) => q && q.kind === g.kind && q.stops && q.units === g.units;
  const pts = all && all.length > 1 && all.every(same) ? all.map(ends) : null;
  const moves = pts && pts.some((p) => JSON.stringify(round(p)) !== JSON.stringify(round(pts[0])));
  const [s0, e0] = ends(g);
  const start = moves ? prop('gradient start', pts.map((p) => p[0]), TOL.pos) : round(s0);
  const end = moves ? prop('gradient end', pts.map((p) => p[1]), TOL.pos) : round(e0);
  if (g.kind === 'linear') return { type: 'Linear', start, end, colors: stops };
  if (g.units === 'objectBoundingBox' && g.bbox && Math.abs(g.bbox[2] - g.bbox[3]) > 1) { flag('svg radial gradient on non-square bbox (circle)'); STAT.approx.push('elliptical gradient'); }
  return { type: 'Radial', start, end, colors: stops };
}

function buildRaster(tr, recs, L) {
  const r0 = recs[0].r;
  const ras = cap.rasters[tr.key];
  if (!ras) { flag(`${r0.tag || 'raster'} element without pixels (dropped)`); return null; }
  const fname = 'raster ' + path.basename(ras.file, '.png');
  footage[fname] = { path: ras.file, kind: 'Still', has_video: true, duration: 254016000000 * 3600, frame_rate: { num: 30, den: 1 }, width: Math.round(ras.clip[2]), height: Math.round(ras.clip[3]) };
  if (ras.frames) {
    // a canvas / video that changed: its frames as an image sequence, frame i = capture frame i (layer time i / fps);
    // the path is frame 0 (the engine opens a sequence from its path), not the first non-empty frame
    const rate = Number.isInteger(fps) ? { num: fps, den: 1 } : { num: Math.round(fps * 1000), den: 1000 };
    Object.assign(footage[fname], { kind: 'Sequence', path: ras.frames[0], sequence: ras.frames, frame_rate: rate, duration: Math.round(ras.frames.length / fps * 254016000000) });
  }
  const ox = ras.clip[0] - ras.box[0], oy = ras.clip[1] - ras.box[1];
  L.footage = fname;
  L.anchor = [0, 0];
  const xf = transformProps(L, recs, () => [ox, oy]);
  opacityProp(L, recs);
  effectsFor(L, recs, false);
  maskFor(L, recs, (r) => bboxOf(r.m, ox, oy, ox + ras.clip[2], oy + ras.clip[3]), xf);
  clipMasks(L, recs, xf);
  STAT.raster = true;
  if (r0.tag === 'flat') { flag(`element with ${r0.flat} as a flat image${ras.frames ? ' per frame' : ''}`); STAT.notes.push('flat: ' + r0.flat); }
  else if (r0.k === 'raster') flag(ras.frames ? `<${r0.tag}> as an image sequence` : `<${r0.tag}> as a still image (content frozen)`);
  else if (r0.k === 'box') flag('background ' + (r0.rasterWhy || '') + ' as a still image');
  return L;
}

// --------------------------------------------------------------- build all
const order = [...tracks.values()].map((tr) => {
  const zs = tr.fr.filter(Boolean).map((r) => r.z); zs.sort((a, b) => a - b);
  return { tr, z: zs[Math.floor(zs.length / 2)] };
}).sort((a, b) => b.z - a.z || (a.tr.key < b.tr.key ? -1 : 1));

const stats = [];
for (const { tr } of order) {
  STAT = { key: tr.key, kind: tr.k, props: [], baked: [], approx: [], notes: [] }; tracksCur = tr;
  CUR3 = sceneOf(tr);
  let L = null;
  try {
    if (tr.k === 'box') L = buildBox(tr);
    else if (tr.k === 'text') L = buildText(tr);
    else if (tr.k === 'svg') L = buildSvg(tr);
    else if (tr.k === 'img' || tr.k === 'raster') {
      const [a, b] = windowOf(tr); WIN = []; for (let i = a; i <= b; i++) WIN.push(i);
      L = buildRaster(tr, filled(tr, a, b), { name: uniq(baseName(tr.key)) });
    }
  } catch (e) { flag('converter error: ' + e.message.slice(0, 80)); STAT.error = e.message; L = null; }
  if (!L) { STAT.dropped = true; stats.push(STAT); continue; }
  const Ls = Array.isArray(L) ? L : [L];
  const [a, b] = windowOf(tr);
  for (const l of Ls) {
    if (a > 0) l.in = tstr(a);
    if (b < NF - 1) { const k = Math.round((frames[b].t - t0) * fps) + 1; l.out = Number.isInteger(fps) && k % fps ? `${k}/${fps}` : k / fps; }
    if (CUR3) { if (!CUR3.layer) layers.push(CUR3.layer = { name: uniq(baseName(tr.fr.find((x) => x && x.c3).c3.k.replace(/\|3d$/, '')) + ' 3D') }); CUR3.layers.push(l); }
    else layers.push(l);
  }
  STAT.name = Ls[0].name;
  STAT.mapping = STAT.raster ? 'raster' : STAT.baked.length ? 'baked' : STAT.approx.length ? 'native-approx' : 'native';
  stats.push(STAT);
}
CUR3 = null;
// each 3D scene: its composition (a camera + its layers) and the layer showing it, placed by the scene element's
// flat matrix with the perspective origin at the composition's centre
const sceneComps = {};
for (const sc of SCENES.values()) {
  if (!sc.layer) continue;
  STAT = { key: 'scene ' + sc.layer.name, kind: 'scene', props: [], baked: [], approx: [], notes: [] };
  WIN = frames.map((_, i) => i);
  let last = sc.cams.find(Boolean); const cams = WIN.map((i) => (last = sc.cams[i] || last));
  const D = cams.map((c) => (c.d > 0 ? c.d : 1e5));
  const at = cams.map((c) => [c.o[0] + sc.sh[0], c.o[1] + sc.sh[1]]);
  const cam = { name: 'Camera', camera: true, position: prop('camera position', at.map((p, i) => [p[0], p[1], -D[i]]), TOL.pos),
    poi: prop('camera target', at.map((p) => [p[0], p[1], 0]), TOL.pos), props: { cameraOptions: { zoom: prop('camera zoom', D, TOL.pos) } } };
  const nulls = [...sc.nulls].flatMap(([pl, name]) => {
    const P = sc.planes.get(pl);
    let lp = P.p3.find(Boolean), lg = P.g.find(Boolean), lc = P.c.find(Boolean) || [0, 0];
    return planeNulls(name, WIN.map((i) => ({ r: { p3: (lp = P.p3[i] || lp), c3: { g: (lg = P.g[i] || lg) }, o: (lc = P.c[i] || lc) } })), sc);
  });
  sceneComps[sc.layer.name] = { size: [sc.pw, sc.ph], fps, duration: dur, layers: [cam, ...nulls, ...sc.layers] };
  const L = sc.layer;
  L.comp = L.name;
  transformProps(L, cams.map((c) => ({ r: { m: c.g, o: c.o }, on: 1 })), (r) => r.o);
  L.anchor = [sc.pw / 2, sc.ph / 2];
  STAT.mapping = 'native'; STAT.name = L.name; STAT.notes.push('CSS 3D scene: 3D layers + camera'); stats.push(STAT);
}
// container clip mattes (hidden rect layers on top)
for (const [, mt] of mattes) {
  STAT = { key: 'matte ' + mt.name, kind: 'matte', props: [], baked: [], approx: [], notes: [] };
  let a = mt.fr.findIndex(Boolean), b = NF - 1; while (!mt.fr[b]) b--;
  WIN = []; for (let i = a; i <= b; i++) WIN.push(i);
  let last = mt.fr[a]; const cl = WIN.map((i) => (last = mt.fr[i] || last));
  const M = { name: mt.name, shape: [{ rect: { size: prop('size', cl.map((c) => [Math.max(0, c[2] - c[0]), Math.max(0, c[3] - c[1])]), TOL.size) } }, { fill: { color: '#ffffff' } }],
    position: prop('position', cl.map((c) => [(c[0] + c[2]) / 2, (c[1] + c[3]) / 2]), TOL.pos), switches: { video: false } };
  if (a > 0) M.in = tstr(a);
  layers.unshift(M);
  STAT.mapping = 'native'; STAT.name = M.name; stats.push(STAT);
}
// mask-image mattes (hidden gradient layers on top)
for (const [, mt] of maskMattes) {
  STAT = { key: 'matte ' + mt.name, kind: 'matte', props: [], baked: [], approx: [], notes: [] };
  const a = mt.fr.findIndex(Boolean);
  WIN = []; for (let i = a; i < NF; i++) WIN.push(i);
  let last = mt.fr[a]; const ms = WIN.map((i) => (last = mt.fr[i] || last));
  const M = { name: mt.name, switches: { video: false } };
  transformProps(M, ms.map((r) => ({ r, on: 1 })), (r) => [r.w / 2, r.h / 2]);
  M.shape = [{ rect: { size: prop('size', ms.map((r) => [r.w, r.h]), TOL.size) } }, maskGradient(ms)];
  if (a > 0) M.in = tstr(a);
  layers.unshift(M);
  STAT.mapping = 'native'; STAT.name = M.name; stats.push(STAT);
}
function maskGradient(ms) {
  const gs = ms.map((r) => C.parseGradient(r.g, r.w, r.h));
  const g0 = gs[0];
  if (!g0 || g0.unsupported) { flag('unsupported mask-image gradient (unmasked)'); return { fill: { color: '#ffffff' } }; }
  const same = gs.every((g) => g && !g.unsupported && g.kind === g0.kind && g.stops.length === g0.stops.length);
  if (!same) flag('mask-image gradient that changes shape (first frame used)');
  const fl = {};
  const flat = (g, r) => { const q = gfillFrom(g, r.w, r.h, fl).gfill; return [...q.start, ...q.end, ...q.colors.colors.flatMap(([p, c]) => [p, ...c]), ...q.colors.opacities.flatMap((x) => x)]; };
  if (fl.ellipse) flag('elliptical radial mask-image (circle used)');
  const vals = ms.map((r, i) => flat(same ? gs[i] : g0, r));
  const nS = g0.stops.length;
  const v = prop('mask gradient', vals, 0.01);
  const unflat = (x) => ({ start: round(x.slice(0, 2)), end: round(x.slice(2, 4)), colors: { colors: Array.from({ length: nS }, (_, j) => [round(x[4 + 5 * j]), round(x.slice(5 + 5 * j, 9 + 5 * j))]), opacities: Array.from({ length: nS }, (_, j) => [round(x[4 + 5 * nS + 2 * j]), round(x[5 + 5 * nS + 2 * j])]) } });
  const gf = { type: g0.kind === 'linear' ? 'Linear' : 'Radial' };
  if (Array.isArray(v)) Object.assign(gf, unflat(v));
  else for (const f of ['start', 'end', 'colors']) gf[f] = { keys: v.keys.map((k) => [k[0], unflat(k[1])[f], ...k.slice(2)]) };
  return { gfill: gf };
}
// background
// a page that declares a transparent html/body (an overlay: titles, lower thirds over the footage) has none.
// The page colour is html's, else body's (CSS propagates body's to the page); with both, a body box that covers the
// frame paints its colour over html's. `bg.frames` ([frame, html, body, covers] where it changes): it animates.
const pageBg = (html, body, covers) => {
  const h = C.parseColor(html), b = C.parseColor(body);
  const base = [h, b].find((c) => c && c[3] > 0) || [255, 255, 255, 1];
  if (!(covers && base === h && b && b[3] > 0)) return base.slice(0, 3);
  return [0, 1, 2].map((i) => b[i] * b[3] + base[i] * (1 - b[3]));
};
if (!cap.bg.transparent) {
  const runs = Array.isArray(cap.bg.frames) && cap.bg.frames.length > 1 ? cap.bg.frames : null;
  if (!runs) layers.push({ name: 'Page background', solid: { color: C.hex(pageBg(cap.bg.html, cap.bg.body, cap.bg.covers)), size: [W, H] } });
  else {
    STAT = { key: 'page background', kind: 'box', props: [], baked: [], approx: [], notes: [] };
    WIN = frames.map((_, i) => i);
    let ri = 0;
    const cols = WIN.map((i) => { while (ri + 1 < runs.length && runs[ri + 1][0] <= i) ri++; const r = runs[ri]; return pageBg(r[1], r[2], r[3]); });
    const v = prop('page background colour', cols, TOL.color);
    const color = Array.isArray(v) ? C.hex(v) : { keys: v.keys.map((k) => [k[0], C.hex(k[1]), ...k.slice(2)]) };
    layers.push({ name: 'Page background', shape: [{ rect: { size: [W, H] } }, { fill: { color } }], position: [W / 2, H / 2] });
    STAT.mapping = 'native'; STAT.name = 'Page background'; stats.push(STAT);
  }
}

const spec = { format: 'appa-comp-spec-1', root: id, comps: { [id]: { size: [W, H], fps, duration: dur, layers }, ...sceneComps } };
// Big scenes are cut into time windows when they are placed (podcast.graphic.replay), not here.
if (Object.keys(footage).length) spec.footage = footage;
const json = JSON.stringify(spec);
const outSpec = process.argv[3] || path.join(dir, 'spec.json');
fs.writeFileSync(outSpec, json);
const hash = crypto.createHash('sha256').update(json).digest('hex').slice(0, 16);
// page sound: audio.json lists the audio clips (podcast.graphic.replay places them on audio tracks under the graphic);
// `file` relative to the capture folder, `at` seconds from the capture start, `in` / `dur` / `volume` / `volumeKeys` / `rate` as capture.json `audio`
const sounds = (cap.audio || []).filter((c) => c.file).map((c) => ({ file: path.relative(dir, path.resolve(dir, c.file)), at: +(c.t - t0).toFixed(6), in: c.in, dur: c.dur,
  volume: c.volume, ...(c.volumeKeys ? { volumeKeys: c.volumeKeys } : {}), ...(c.rate ? { rate: c.rate } : {}), key: c.key }));
if (sounds.length) fs.writeFileSync(path.join(dir, 'audio.json'), JSON.stringify({ clips: sounds }));
else fs.rmSync(path.join(dir, 'audio.json'), { force: true });

// --------------------------------------------------------------- metrics
const kept = stats.filter((s) => !s.dropped);
const byMap = {}; kept.forEach((s) => { byMap[s.mapping] = (byMap[s.mapping] || 0) + 1; });
const animProps = kept.flatMap((s) => s.props);
const perFrame = animProps.reduce((a, p) => a + p.perFrame, 0), keys = animProps.reduce((a, p) => a + p.keys, 0);
const bakedProps = animProps.filter((p) => p.baked).length;
const result = {
  id, hash, ms: Date.now() - started, specBytes: json.length,
  elements: stats.length, layers: layers.length, dropped: stats.filter((s) => s.dropped).length,
  mapping: byMap,
  animatedProps: animProps.length, bakedProps, keysPerFrameTotal: perFrame, keysFitted: keys,
  keysPerAnimatedProp: animProps.length ? +(keys / animProps.length).toFixed(2) : 0,
  flags: Object.fromEntries([...sceneFlags.entries()].sort()), audioClips: sounds.length,
};
fs.writeFileSync(path.join(dir, 'replay-stats.json'), JSON.stringify({ result, layers: stats }, null, 1));
console.log(JSON.stringify(result));

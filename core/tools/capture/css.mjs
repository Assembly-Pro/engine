// CSS / SVG value parsing helpers (colors, gradients, shadows, filters, path data).

const NAMED = { black: [0, 0, 0], white: [255, 255, 255], red: [255, 0, 0], green: [0, 128, 0], blue: [0, 0, 255], transparent: [0, 0, 0, 0], none: null };

export function parseColor(s) {
  if (!s) return null;
  s = s.trim();
  if (s in NAMED) { const n = NAMED[s]; return n ? (n.length === 4 ? [0, 0, 0, 0] : [...n, 1]) : null; }
  let m = /^rgba?\(([^)]+)\)$/.exec(s);
  if (m) {
    const p = m[1].split(/[\s,/]+/).filter(Boolean).map((x) => (x.endsWith('%') ? parseFloat(x) * 2.55 : parseFloat(x)));
    return [p[0], p[1], p[2], p.length > 3 ? (m[1].includes('%') && /\/\s*[\d.]+%/.test(m[1]) ? p[3] / 2.55 / 100 : p[3]) : 1];
  }
  m = /^color\(srgb ([^)]+)\)$/.exec(s);
  if (m) { const p = m[1].split(/[\s/]+/).filter(Boolean).map(parseFloat); return [p[0] * 255, p[1] * 255, p[2] * 255, p.length > 3 ? p[3] : 1]; }
  m = /^#([0-9a-f]{3,8})$/i.exec(s);
  if (m) {
    let h = m[1]; if (h.length <= 4) h = h.split('').map((c) => c + c).join('');
    return [parseInt(h.slice(0, 2), 16), parseInt(h.slice(2, 4), 16), parseInt(h.slice(4, 6), 16), h.length > 6 ? parseInt(h.slice(6, 8), 16) / 255 : 1];
  }
  return null;
}
export const hex = (c) => '#' + c.slice(0, 3).map((v) => Math.max(0, Math.min(255, Math.round(v))).toString(16).padStart(2, '0')).join('');

// split on top-level commas
export function splitTop(s, sep = ',') {
  const out = []; let depth = 0, cur = '';
  for (const ch of s) {
    if (ch === '(') depth++; else if (ch === ')') depth--;
    if (ch === sep && depth === 0) { out.push(cur.trim()); cur = ''; } else cur += ch;
  }
  if (cur.trim()) out.push(cur.trim());
  return out;
}
function splitSpace(s) { return splitTop(s, ' ').filter(Boolean); }

// Parse a single linear/radial gradient into {kind, angle|shape, stops:[[pos0..1|null, rgba]]}
export function parseGradient(s, w, h) {
  const m = /^(repeating-)?(linear|radial|conic)-gradient\((.*)\)$/s.exec(s.trim());
  if (!m) return { unsupported: 'background ' + s.slice(0, 40) };
  if (m[1]) return { unsupported: 'repeating gradient' };
  if (m[2] === 'conic') return { unsupported: 'conic gradient' };
  const parts = splitTop(m[3]);
  const g = { kind: m[2], stops: [] };
  let first = parts[0];
  const isColor = (x) => parseColor(splitSpace(x)[0]) !== null;
  if (!isColor(first)) {
    parts.shift();
    if (g.kind === 'linear') {
      if (/deg$/.test(first)) g.angle = parseFloat(first);
      else if (/turn$/.test(first)) g.angle = parseFloat(first) * 360;
      else if (/rad$/.test(first)) g.angle = parseFloat(first) * 180 / Math.PI;
      else if (first.startsWith('to ')) {
        const d = first.slice(3).split(/\s+/).sort().join(' ');
        const T = { top: 0, right: 90, bottom: 180, left: 270, 'right top': 45, 'bottom right': 135, 'bottom left': 225, 'left top': 315 };
        g.angle = T[d]; if (g.angle === undefined) return { unsupported: 'gradient direction ' + first };
        if (d.includes(' ')) { // corner-to-corner depends on box aspect
          const a = Math.atan2(w, h) * 180 / Math.PI; // angle to the corner
          g.angle = { 'right top': a, 'bottom right': 180 - a, 'bottom left': 180 + a, 'left top': 360 - a }[d];
        }
      }
    } else {
      // radial: [shape] [size] [at pos]
      const [shapeSize, at] = first.split(/\s+at\s+|^at\s+/);
      const ss = (shapeSize || '').trim().split(/\s+/).filter(Boolean);
      const pos = (at || '50% 50%').trim().split(/\s+/);
      const px = (v, L) => (v.endsWith('%') ? parseFloat(v) / 100 * L : v === 'center' ? L / 2 : v === 'left' || v === 'top' ? 0 : v === 'right' || v === 'bottom' ? L : parseFloat(v));
      const cx = px(pos[0], w), cy = px(pos[1] ?? '50%', h);
      g.center = [cx, cy];
      const lens = ss.filter((x) => /[\d]/.test(x));
      const circle = ss.includes('circle');
      const far = [Math.max(cx, w - cx), Math.max(cy, h - cy)];
      const near = [Math.min(cx, w - cx), Math.min(cy, h - cy)];
      if (lens.length === 2) g.r = [px(lens[0], w), px(lens[1], h)];
      else if (lens.length === 1) g.r = [px(lens[0], w), px(lens[0], w)];
      else if (ss.includes('closest-side')) g.r = circle ? [Math.min(...near), Math.min(...near)] : near;
      else if (ss.includes('farthest-side')) g.r = circle ? [Math.max(...far), Math.max(...far)] : far;
      else if (ss.includes('closest-corner')) { const r = Math.hypot(...near); g.r = circle ? [r, r] : [near[0] * Math.SQRT2, near[1] * Math.SQRT2]; }
      else { const r = Math.hypot(...far); g.r = circle ? [r, r] : [far[0] * Math.SQRT2, far[1] * Math.SQRT2]; } // farthest-corner
    }
  } else if (g.kind === 'linear') g.angle = 180;
  else { const r = Math.hypot(w / 2, h / 2); g.center = [w / 2, h / 2]; g.r = [w / 2 * Math.SQRT2, h / 2 * Math.SQRT2]; void r; }
  // stops
  const L = g.kind === 'linear' ? gradLen(g.angle, w, h) : g.r[0];
  for (const p of parts) {
    const t = splitSpace(p);
    const c = parseColor(t[0]);
    if (!c) return { unsupported: 'gradient stop ' + p };
    const pos = t.slice(1).map((v) => (v.endsWith('%') ? parseFloat(v) / 100 : parseFloat(v) / L));
    if (!pos.length) g.stops.push([null, c]);
    else for (const q of pos) g.stops.push([q, c]);
  }
  // distribute missing positions
  const st = g.stops;
  if (st[0][0] === null) st[0][0] = 0;
  if (st[st.length - 1][0] === null) st[st.length - 1][0] = 1;
  for (let i = 1; i < st.length; i++) {
    if (st[i][0] === null) { let j = i; while (st[j][0] === null) j++; for (let k = i; k < j; k++) st[k][0] = st[i - 1][0] + (st[j][0] - st[i - 1][0]) * (k - i + 1) / (j - i + 1); }
    if (st[i][0] < st[i - 1][0]) st[i][0] = st[i - 1][0];
  }
  return g;
}
export function gradLen(angle, w, h) { const a = angle * Math.PI / 180; return Math.abs(w * Math.sin(a)) + Math.abs(h * Math.cos(a)); }

// stops -> engine Gradient {colors, opacities}; transparent stops borrow neighbour colour (premultiplied look)
export function engineStops(stops) {
  const cl = stops.map(([p, c]) => [Math.min(1, Math.max(0, p)), c.slice()]);
  for (let i = 0; i < cl.length; i++) {
    if (cl[i][1][3] < 0.01) {
      let a = null, b = null;
      for (let j = i - 1; j >= 0; j--) if (cl[j][1][3] >= 0.01) { a = cl[j][1]; break; }
      for (let j = i + 1; j < cl.length; j++) if (cl[j][1][3] >= 0.01) { b = cl[j][1]; break; }
      const src = a && b ? a.map((v, k) => (v + b[k]) / 2) : a || b;
      if (src) { cl[i][1][0] = src[0]; cl[i][1][1] = src[1]; cl[i][1][2] = src[2]; }
    }
  }
  const r = (v) => +v.toFixed(4);
  return { colors: cl.map(([p, c]) => [r(p), [r(c[0] / 255), r(c[1] / 255), r(c[2] / 255), 1]]), opacities: cl.map(([p, c]) => [r(p), r(c[3])]) };
}

export function parseShadow(s) {
  // first shadow only; returns {dx, dy, blur, spread, color, inset, count}
  const list = splitTop(s);
  const t = splitSpace(list[0]);
  let color = [0, 0, 0, 1]; const nums = []; let inset = false;
  for (const x of t) { if (x === 'inset') inset = true; else if (parseColor(x)) color = parseColor(x); else nums.push(parseFloat(x)); }
  return { dx: nums[0] || 0, dy: nums[1] || 0, blur: nums[2] || 0, spread: nums[3] || 0, color, inset, count: list.length };
}

export function parseFilter(s) {
  const out = [];
  const re = /([a-z-]+)\(((?:[^()]|\([^()]*\))*)\)/g; let m;
  while ((m = re.exec(s))) out.push({ fn: m[1], arg: m[2] });
  return out;
}

// Drop Shadow softness for a gaussian sigma (inverse of the engine's drop_shadow_sigma)
export function softnessForSigma(sig) {
  if (sig <= 0) return 0;
  if (sig <= 2.389) return Math.pow(sig / 0.6, 1 / 0.6);
  return 10 + (sig - 2.389) * 3.6;
}

// ---------------------------------------------------------------- SVG path data -> absolute M/L/C/Z subpaths
export function normalizePath(d) {
  const toks = d.match(/[a-zA-Z]|-?(?:\d+\.?\d*|\.\d+)(?:e[-+]?\d+)?/g) || [];
  const subs = []; let cur = null;
  let x = 0, y = 0, sx = 0, sy = 0, lc = null, lq = null, cmd = null, i = 0;
  const num = () => parseFloat(toks[i++]);
  while (i < toks.length) {
    if (/[a-zA-Z]/.test(toks[i])) cmd = toks[i++];
    else if (cmd === null) break;
    const rel = cmd === cmd.toLowerCase(), C = cmd.toUpperCase();
    if (C === 'Z') { if (cur) { cur.closed = true; } x = sx; y = sy; lc = lq = null; cmd = null; continue; }
    if (C === 'M') { let nx = num(), ny = num(); if (rel) { nx += x; ny += y; } x = sx = nx; y = sy = ny; cur = { start: [x, y], segs: [], closed: false }; subs.push(cur); cmd = rel ? 'l' : 'L'; lc = lq = null; continue; }
    if (!cur) { cur = { start: [x, y], segs: [], closed: false }; subs.push(cur); }
    if (C === 'L' || C === 'H' || C === 'V') {
      let nx = x, ny = y;
      if (C === 'L') { nx = num(); ny = num(); if (rel) { nx += x; ny += y; } }
      else if (C === 'H') { nx = num(); if (rel) nx += x; }
      else { ny = num(); if (rel) ny += y; }
      cur.segs.push(['L', nx, ny]); x = nx; y = ny; lc = lq = null;
    } else if (C === 'C' || C === 'S') {
      let x1, y1;
      if (C === 'C') { x1 = num(); y1 = num(); if (rel) { x1 += x; y1 += y; } }
      else { x1 = lc ? 2 * x - lc[0] : x; y1 = lc ? 2 * y - lc[1] : y; }
      let x2 = num(), y2 = num(), nx = num(), ny = num();
      if (rel) { x2 += x; y2 += y; nx += x; ny += y; }
      cur.segs.push(['C', x1, y1, x2, y2, nx, ny]); lc = [x2, y2]; lq = null; x = nx; y = ny;
    } else if (C === 'Q' || C === 'T') {
      let qx, qy;
      if (C === 'Q') { qx = num(); qy = num(); if (rel) { qx += x; qy += y; } }
      else { qx = lq ? 2 * x - lq[0] : x; qy = lq ? 2 * y - lq[1] : y; }
      let nx = num(), ny = num(); if (rel) { nx += x; ny += y; }
      cur.segs.push(['C', x + 2 / 3 * (qx - x), y + 2 / 3 * (qy - y), nx + 2 / 3 * (qx - nx), ny + 2 / 3 * (qy - ny), nx, ny]);
      lq = [qx, qy]; lc = null; x = nx; y = ny;
    } else if (C === 'A') {
      const rx = num(), ry = num(), rot = num(), la = num(), sw = num(); let nx = num(), ny = num();
      if (rel) { nx += x; ny += y; }
      for (const c of arcToCubics(x, y, rx, ry, rot, la, sw, nx, ny)) cur.segs.push(['C', ...c]);
      x = nx; y = ny; lc = lq = null;
    } else { i++; }
  }
  return subs.filter((s) => s.segs.length);
}
function arcToCubics(x1, y1, rx, ry, phi, fa, fs, x2, y2) {
  if (rx === 0 || ry === 0) return [[x1, y1, x2, y2, x2, y2]];
  const rad = (phi * Math.PI) / 180, cos = Math.cos(rad), sin = Math.sin(rad);
  const dx = (x1 - x2) / 2, dy = (y1 - y2) / 2;
  const x1p = cos * dx + sin * dy, y1p = -sin * dx + cos * dy;
  rx = Math.abs(rx); ry = Math.abs(ry);
  const lam = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
  if (lam > 1) { rx *= Math.sqrt(lam); ry *= Math.sqrt(lam); }
  const sign = fa === fs ? -1 : 1;
  const num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
  const co = sign * Math.sqrt(Math.max(0, num / (rx * rx * y1p * y1p + ry * ry * x1p * x1p)));
  const cxp = (co * rx * y1p) / ry, cyp = (-co * ry * x1p) / rx;
  const cx = cos * cxp - sin * cyp + (x1 + x2) / 2, cy = sin * cxp + cos * cyp + (y1 + y2) / 2;
  const ang = (ux, uy, vx, vy) => { const a = Math.atan2(ux * vy - uy * vx, ux * vx + uy * vy); return a; };
  const t1 = ang(1, 0, (x1p - cxp) / rx, (y1p - cyp) / ry);
  let dt = ang((x1p - cxp) / rx, (y1p - cyp) / ry, (-x1p - cxp) / rx, (-y1p - cyp) / ry);
  if (!fs && dt > 0) dt -= 2 * Math.PI; else if (fs && dt < 0) dt += 2 * Math.PI;
  const n = Math.ceil(Math.abs(dt) / (Math.PI / 2) - 1e-9);
  const out = []; const step = dt / n; const k = (4 / 3) * Math.tan(step / 4);
  let a = t1;
  const pt = (t) => [cx + rx * Math.cos(t) * cos - ry * Math.sin(t) * sin, cy + rx * Math.cos(t) * sin + ry * Math.sin(t) * cos];
  const dpt = (t) => [-rx * Math.sin(t) * cos - ry * Math.cos(t) * sin, -rx * Math.sin(t) * sin + ry * Math.cos(t) * cos];
  for (let s = 0; s < n; s++) {
    const p0 = pt(a), p3 = pt(a + step), d0 = dpt(a), d3 = dpt(a + step);
    out.push([p0[0] + k * d0[0], p0[1] + k * d0[1], p3[0] - k * d3[0], p3[1] - k * d3[1], p3[0], p3[1]]);
    a += step;
  }
  return out;
}
// subpath -> numbers vector + structure signature
export function subVec(s) { const v = [...s.start]; for (const g of s.segs) v.push(...g.slice(1)); return v; }
export function subSig(s) { return s.segs.map((g) => g[0]).join('') + (s.closed ? 'Z' : ''); }
export function subFromVec(sig, v) {
  const r = (n) => +n.toFixed(2);
  let i = 2; let d = `M${r(v[0])} ${r(v[1])}`;
  for (const c of sig) {
    if (c === 'L') { d += `L${r(v[i])} ${r(v[i + 1])}`; i += 2; }
    else if (c === 'C') { d += `C${r(v[i])} ${r(v[i + 1])} ${r(v[i + 2])} ${r(v[i + 3])} ${r(v[i + 4])} ${r(v[i + 5])}`; i += 6; }
    else if (c === 'Z') d += 'Z';
  }
  return d;
}

export const stripNone = (bgi) => splitTop(bgi).filter((x) => x !== 'none').join(', ') || 'none';

// CSS filter colour functions (Filter Effects 1, applied in order on sRGB values) as one affine colour
// matrix: rows r, g, b of [r, g, b, const] (0..1 units). null when the chain leaves colours unchanged.
export function filterMatrix(chain) {
  const amt = (a) => { a = (a || '').trim(); if (!a) return 1; return a.endsWith('%') ? parseFloat(a) / 100 : parseFloat(a); };
  const ang = (a) => { const v = parseFloat(a) || 0; return /grad$/.test(a) ? v * Math.PI / 200 : /rad$/.test(a) ? v : /turn$/.test(a) ? v * 2 * Math.PI : v * Math.PI / 180; };
  const diag = (d, c = 0) => [[d, 0, 0, c], [0, d, 0, c], [0, 0, d, c]];
  const m3 = (q) => q.map((row) => [...row, 0]);
  let M = diag(1);
  for (const { fn, arg } of chain) {
    let N;
    if (fn === 'brightness') N = diag(amt(arg));
    else if (fn === 'contrast') { const c = amt(arg); N = diag(c, 0.5 - 0.5 * c); }
    else if (fn === 'invert') { const a = Math.min(1, amt(arg)); N = diag(1 - 2 * a, a); }
    else if (fn === 'saturate') { const s = amt(arg); N = m3([[0.213 + 0.787 * s, 0.715 - 0.715 * s, 0.072 - 0.072 * s], [0.213 - 0.213 * s, 0.715 + 0.285 * s, 0.072 - 0.072 * s], [0.213 - 0.213 * s, 0.715 - 0.715 * s, 0.072 + 0.928 * s]]); }
    else if (fn === 'grayscale') { const g = 1 - Math.min(1, amt(arg)); N = m3([[0.2126 + 0.7874 * g, 0.7152 - 0.7152 * g, 0.0722 - 0.0722 * g], [0.2126 - 0.2126 * g, 0.7152 + 0.2848 * g, 0.0722 - 0.0722 * g], [0.2126 - 0.2126 * g, 0.7152 - 0.7152 * g, 0.0722 + 0.9278 * g]]); }
    else if (fn === 'sepia') { const g = 1 - Math.min(1, amt(arg)); N = m3([[0.393 + 0.607 * g, 0.769 - 0.769 * g, 0.189 - 0.189 * g], [0.349 - 0.349 * g, 0.686 + 0.314 * g, 0.168 - 0.168 * g], [0.272 - 0.272 * g, 0.534 - 0.534 * g, 0.131 + 0.869 * g]]); }
    else if (fn === 'hue-rotate') {
      const a = ang(arg), c = Math.cos(a), s = Math.sin(a);
      N = m3([[0.213 + c * 0.787 - s * 0.213, 0.715 - c * 0.715 - s * 0.715, 0.072 - c * 0.072 + s * 0.928],
        [0.213 - c * 0.213 + s * 0.143, 0.715 + c * 0.285 + s * 0.140, 0.072 - c * 0.072 - s * 0.283],
        [0.213 - c * 0.213 - s * 0.787, 0.715 - c * 0.715 + s * 0.715, 0.072 + c * 0.928 + s * 0.072]]);
    } else continue;
    M = N.map((row) => [0, 1, 2, 3].map((j) => row[0] * M[0][j] + row[1] * M[1][j] + row[2] * M[2][j] + (j === 3 ? row[3] : 0)));
  }
  const id = diag(1);
  return M.every((row, i) => row.every((v, j) => Math.abs(v - id[i][j]) < 1e-4)) ? null : M;
}
// product of a filter chain's opacity() amounts
export function filterOpacity(chain) {
  let o = 1;
  for (const { fn, arg } of chain) if (fn === 'opacity') { const a = (arg || '1').trim(); o *= Math.max(0, Math.min(1, a.endsWith('%') ? parseFloat(a) / 100 : parseFloat(a))); }
  return o;
}

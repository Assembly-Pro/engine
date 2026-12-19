// An ffmpeg filtergraph that draws a motion graphic (a color source + drawbox / drawtext, animated with expressions
// of t and sendcmd [expr] commands) -> one SVG per frame, by evaluating the graph the way ffmpeg does: no ffmpeg run.
// What is read: color sources (c, s), drawbox (x, y, w, h, color@alpha, t = fill or a border width, enable),
// drawtext (text, fontfile, fontsize, fontcolor@alpha, x, y, alpha, enable; tw / th / ascent from the font, measured
// once per text and size in the browser), sendcmd (f= file or c= text: [enter] / [leave] / [expr] commands with TI,
// T, TS, TE). Anything else in the graph (format, scale, fades, overlays of other inputs ...) makes the folder not
// recognised (it stays PNG frames).
import fs from 'fs';
import path from 'path';

// ---------------------------------------------------------------- parsing
// split `s` at any of `seps` outside '...' quotes and not escaped with a backslash
function splitTop(s, seps) {
  const out = []; let cur = '', q = false;
  for (let i = 0; i < s.length; i++) {
    const c = s[i];
    if (c === '\\' && i + 1 < s.length) { cur += c + s[++i]; continue; }
    if (c === "'") { q = !q; cur += c; continue; }
    if (!q && seps.includes(c)) { out.push(cur); cur = ''; continue; }
    cur += c;
  }
  out.push(cur);
  return out;
}
// an option value: quotes removed, backslash escapes resolved
function unquote(v) {
  let out = '', q = false;
  for (let i = 0; i < v.length; i++) {
    const c = v[i];
    if (c === "'") { q = !q; continue; }
    if (c === '\\' && i + 1 < v.length) { out += v[++i]; continue; }
    out += c;
  }
  return out.trim();
}
const POSITIONAL = { color: ['c', 's', 'r', 'd'], drawbox: ['x', 'y', 'w', 'h', 'color', 't'], drawtext: [], sendcmd: [], format: ['pix_fmts'], null: [] };
const ALIAS = { drawbox: { width: 'w', height: 'h', c: 'color', thickness: 't' }, color: { color: 'c', size: 's', rate: 'r', duration: 'd' }, drawtext: { text_w: 'tw' }, sendcmd: { filename: 'f', commands: 'c' } };
export function parseGraph(text) {
  const body = text.split('\n').filter((l) => !/^\s*#/.test(l)).join('').trim();
  const filters = [];
  for (const raw of splitTop(body, [',', ';'])) {
    let f = raw.trim().replace(/^(\[[^\]]*\]\s*)+/, '').replace(/(\s*\[[^\]]*\])+$/, '');
    if (!f) continue;
    const eq = f.indexOf('=');
    const head = eq < 0 ? f : f.slice(0, eq), args = eq < 0 ? '' : f.slice(eq + 1);
    const [name, inst] = head.trim().split('@');
    const opts = {};
    const pos = POSITIONAL[name] || [];
    splitTop(args, [':']).forEach((a, i) => {
      if (!a.trim()) return;
      const k = splitTop(a, ['='])[0];
      if (k !== a && /^[a-z_0-9]+$/i.test(k.trim())) { const key = k.trim(); opts[(ALIAS[name] || {})[key] || key] = unquote(a.slice(a.indexOf('=') + 1)); }
      else if (pos[i]) opts[pos[i]] = unquote(a);
    });
    filters.push({ name: name.trim(), inst, opts });
  }
  return filters;
}
// sendcmd commands: [{ a, b, flags, target, cmd, arg }]
export function parseCommands(text) {
  const out = [];
  const body = text.split('\n').map((l) => l.replace(/#.*$/, '')).join('\n');
  for (const entry of splitTop(body, [';'])) {
    const m = /^\s*([\d.]+)(?:-([\d.]+))?\s+([\s\S]*)$/.exec(entry);
    if (!m) continue;
    for (const c of splitTop(m[3], [','])) {
      const cm = /^\s*(?:\[([^\]]*)\]\s*)?(\S+)\s+(\S+)\s*([\s\S]*)$/.exec(c);
      if (!cm) continue;
      out.push({ a: +m[1], b: m[2] !== undefined ? +m[2] : Infinity, flags: (cm[1] || 'enter').split('+').map((s) => s.trim()), target: cm[2], cmd: cm[3], arg: unquote(cm[4]) });
    }
  }
  return out;
}

// ---------------------------------------------------------------- expressions (libavutil/eval)
const FN = {
  sin: Math.sin, cos: Math.cos, tan: Math.tan, asin: Math.asin, acos: Math.acos, atan: Math.atan, atan2: Math.atan2, sinh: Math.sinh, cosh: Math.cosh, tanh: Math.tanh,
  exp: Math.exp, log: Math.log, abs: Math.abs, sqrt: Math.sqrt, pow: Math.pow, hypot: Math.hypot, floor: Math.floor, ceil: Math.ceil, trunc: Math.trunc, round: Math.round,
  min: Math.min, max: Math.max, mod: (a, b) => a - b * Math.trunc(a / b), clip: (x, a, b) => Math.min(Math.max(x, a), b),
  between: (x, a, b) => +(x >= a && x <= b), gte: (a, b) => +(a >= b), gt: (a, b) => +(a > b), lte: (a, b) => +(a <= b), lt: (a, b) => +(a < b), eq: (a, b) => +(a === b),
  not: (a) => +!a, if: (c, a, b = 0) => (c ? a : b), ifnot: (c, a, b = 0) => (c ? b : a), squish: (x) => 1 / (1 + Math.exp(4 * x)), gauss: (x) => Math.exp(-x * x / 2) / Math.sqrt(2 * Math.PI),
  isnan: (x) => +Number.isNaN(x), isinf: (x) => +(Math.abs(x) === Infinity), sgn: Math.sign, lerp: (a, b, x) => a + (b - a) * x,
};
const CONST = { PI: Math.PI, E: Math.E, PHI: (1 + Math.sqrt(5)) / 2 };
const cache = new Map();
export function compile(src) {
  if (cache.has(src)) return cache.get(src);
  const s = String(src); let i = 0;
  const ws = () => { while (i < s.length && /\s/.test(s[i])) i++; };
  const peek = () => { ws(); return s[i]; };
  function expr() { let v = term(); for (;;) { const c = peek(); if (c === '+' || c === '-') { i++; const r = term(); const l = v; v = c === '+' ? (e) => l(e) + r(e) : (e) => l(e) - r(e); } else return v; } }
  function term() { let v = factor(); for (;;) { const c = peek(); if (c === '*' || c === '/') { i++; const r = factor(); const l = v; v = c === '*' ? (e) => l(e) * r(e) : (e) => l(e) / r(e); } else return v; } }
  // a sign applies to the whole power (-2^2 = -4), exponents chain left to right, each with its own sign
  function factor() {
    const c = peek(); let neg = false;
    if (c === '-' || c === '+') { i++; neg = c === '-'; }
    let v = primary();
    while (peek() === '^') { i++; const x = factor(); const b = v; v = (e) => Math.pow(b(e), x(e)); }
    if (!neg) return v;
    const u = v; return (e) => -u(e);
  }
  function primary() {
    const c = peek();
    if (c === '(') { i++; const v = expr(); if (peek() === ')') i++; return v; }
    const num = /^(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?/i.exec(s.slice(i));
    if (num) { i += num[0].length; const n = +num[0]; return () => n; }
    const id = /^[A-Za-z_][A-Za-z_0-9]*/.exec(s.slice(i));
    if (!id) throw new Error(`ffmpeg expression: cannot read "${s}"`);
    i += id[0].length;
    const name = id[0];
    if (peek() === '(') {
      i++; const args = [];
      if (peek() !== ')') { args.push(expr()); while (peek() === ',') { i++; args.push(expr()); } }
      if (peek() === ')') i++;
      const f = FN[name];
      if (!f) throw new Error(`ffmpeg expression: function ${name}() not supported`);
      return (e) => f(...args.map((a) => a(e)));
    }
    if (name in CONST) { const k = CONST[name]; return () => k; }
    return (e) => { if (!(name in e)) throw new Error(`ffmpeg expression: unknown variable ${name}`); return e[name]; };
  }
  const f = expr();
  if (i < s.length && s.slice(i).trim()) throw new Error(`ffmpeg expression: cannot read "${s}"`);
  cache.set(src, f);
  return f;
}
export const evaluate = (src, env) => compile(src)(env);

// ---------------------------------------------------------------- colors
const NAMED = { white: 'ffffff', black: '000000', red: 'ff0000', green: '008000', lime: '00ff00', blue: '0000ff', yellow: 'ffff00', cyan: '00ffff', magenta: 'ff00ff', gray: '808080', grey: '808080', orange: 'ffa500', purple: '800080', pink: 'ffc0cb', navy: '000080', silver: 'c0c0c0', transparent: '00000000' };
export function color(v) {
  let [c, a] = String(v || 'black').split('@');
  c = c.trim().toLowerCase();
  let hex = NAMED[c] || c.replace(/^0x|^#/, '');
  if (!/^[0-9a-f]{6}([0-9a-f]{2})?$/.test(hex)) throw new Error(`ffmpeg color "${v}" not supported`);
  let alpha = hex.length === 8 ? parseInt(hex.slice(6), 16) / 255 : 1;
  if (a !== undefined) alpha *= /^0x/i.test(a) ? parseInt(a, 16) / 255 : Number(a);
  return { hex: '#' + hex.slice(0, 6), alpha };
}

// ---------------------------------------------------------------- the graph as a scene
// { W, H, bg, items: [{ kind: 'box' | 'text', inst, opts }], commands, texts: [{ text, fontfile, size }] (to measure) }
export function sceneOf(root, graphFile, { W, H }) {
  const filters = parseGraph(fs.readFileSync(graphFile, 'utf8'));
  let bg = null, commands = [];
  const items = [];
  for (const f of filters) {
    if (f.name === 'color') { if (!bg) bg = color(f.opts.c || 'black'); }
    else if (f.name === 'drawbox' || f.name === 'drawtext') items.push({ kind: f.name === 'drawbox' ? 'box' : 'text', inst: f.inst, opts: { ...f.opts } });
    else if (f.name === 'sendcmd') {
      const src = f.opts.f ? fs.readFileSync(path.resolve(root, f.opts.f), 'utf8') : f.opts.c || '';
      commands = commands.concat(parseCommands(src));
    } else if (!['format', 'null', 'setsar', 'fps', 'settb', 'setpts'].includes(f.name)) throw new Error(`ffmpeg filter ${f.name} not supported`);
  }
  if (!items.length) throw new Error('no drawbox / drawtext in the graph');
  return { W, H, bg, items, commands };
}

// The scene at each frame time: SVG strings. `measure(list)` -> metrics for [{ text, font, size }] (async, the
// browser), each { w, asc, desc } in px.
export async function svgFrames(root, scene, times, measure, fontOf) {
  const { W, H } = scene;
  const state = scene.items.map((it) => ({ ...it.opts }));
  const byInst = new Map(); scene.items.forEach((it, k) => { if (it.inst) byInst.set(`${it.kind === 'box' ? 'drawbox' : 'drawtext'}@${it.inst}`, k); });
  const fired = new Set();
  // every text at every size it takes, measured once
  const want = new Map();
  const sizeAt = (o, env) => Number(evaluate(o.fontsize || '16', env));
  const frames = [];
  const plan = [];
  for (const [n, t] of times.entries()) {
    // sendcmd: commands whose interval holds t ([expr] every frame inside, [enter] once on entering, [leave] once after)
    scene.commands.forEach((c, ci) => {
      const k = byInst.get(c.target);
      if (k === undefined) return;
      const inside = t >= c.a - 1e-9 && t < c.b - 1e-9;
      let val = null;
      if (c.flags.includes('expr') && inside) val = String(evaluate(c.arg, { TI: Number.isFinite(c.b) ? (t - c.a) / (c.b - c.a) : 0, T: t, TS: c.a, TE: c.b, N: n, W, H, w: W, h: H }));
      else if (c.flags.includes('leave') && t >= c.b - 1e-9 && !fired.has(ci)) { fired.add(ci); val = c.arg; }
      else if (!c.flags.includes('expr') && c.flags.includes('enter') && inside && !fired.has(ci)) { fired.add(ci); val = c.arg; }
      if (val !== null) state[k][c.cmd] = val;
    });
    const snap = state.map((o) => ({ ...o }));
    plan.push(snap);
    scene.items.forEach((it, k) => {
      if (it.kind !== 'text') return;
      const o = snap[k];
      const env = { t, n, w: W, h: H, W, H, main_w: W, main_h: H, tw: 0, th: 0, text_w: 0, text_h: 0, lh: 0, line_h: 0, ascent: 0, descent: 0, max_glyph_a: 0, max_glyph_d: 0, x: 0, y: 0 };
      const size = sizeAt(o, env);
      const key = JSON.stringify([o.text || '', o.fontfile || '', size]);
      if (!want.has(key)) want.set(key, { text: o.text || '', font: fontOf(o.fontfile), size });
    });
  }
  const keys = [...want.keys()];
  const metrics = new Map((await measure([...want.values()])).map((m, i) => [keys[i], m]));
  for (const [n, t] of times.entries()) {
    const snap = plan[n];
    const parts = [`<svg xmlns="http://www.w3.org/2000/svg" width="${W}" height="${H}" viewBox="0 0 ${W} ${H}">`];
    if (scene.bg) parts.push(`<rect id="bg" x="0" y="0" width="${W}" height="${H}" fill="${scene.bg.hex}"${scene.bg.alpha < 1 ? ` fill-opacity="${scene.bg.alpha}"` : ''}/>`);
    scene.items.forEach((it, k) => {
      const o = snap[k];
      const base = { t, n, w: W, h: H, W, H, main_w: W, main_h: H, in_w: W, in_h: H, iw: W, ih: H };
      if (o.enable !== undefined && !evaluate(o.enable, base)) return;
      const id = `${it.kind}${k}${it.inst ? '-' + it.inst.replace(/[^\w-]/g, '') : ''}`;
      if (it.kind === 'box') {
        const env = { ...base, t: 0, x: 0, y: 0 };
        const r3 = (v) => +v.toFixed(3);
        const x = r3(evaluate(o.x || '0', env)), y = r3(evaluate(o.y || '0', env));
        const w = r3(evaluate(o.w || '0', env)) || W, h = r3(evaluate(o.h || '0', env)) || H;
        const c = color(o.color || 'black'), th = o.t === 'fill' ? 'fill' : Number(o.t || 3);
        if (w <= 0 || h <= 0 || c.alpha <= 0) return;
        if (th === 'fill' || th >= Math.min(w, h) / 2) parts.push(`<rect id="${id}" x="${x}" y="${y}" width="${w}" height="${h}" fill="${c.hex}"${c.alpha < 1 ? ` fill-opacity="${+c.alpha.toFixed(4)}"` : ''}/>`);
        else parts.push(`<rect id="${id}" x="${x + th / 2}" y="${y + th / 2}" width="${w - th}" height="${h - th}" fill="none" stroke="${c.hex}" stroke-width="${th}"${c.alpha < 1 ? ` stroke-opacity="${+c.alpha.toFixed(4)}"` : ''}/>`);
      } else {
        const size = sizeAt(o, base);
        const m = metrics.get(JSON.stringify([o.text || '', o.fontfile || '', size]));
        const env = { ...base, tw: m.w, th: m.asc + m.desc, text_w: m.w, text_h: m.asc + m.desc, lh: m.lh, line_h: m.lh, ascent: m.fasc, descent: -m.fdesc, max_glyph_a: m.fasc, max_glyph_d: -m.fdesc, max_glyph_h: m.fasc + m.fdesc, max_glyph_w: size, x: 0, y: 0 };
        const x = evaluate(o.x || '0', env), y = evaluate(o.y || '0', env);
        const c = color(o.fontcolor || 'black');
        const a = (o.alpha !== undefined ? Math.min(1, Math.max(0, evaluate(o.alpha, { ...env, x, y }))) : 1) * c.alpha;
        if (a <= 0 || !(o.text || '').trim()) return;
        const f = fontOf(o.fontfile);
        const esc = (o.text || '').replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
        // drawtext's y is the top of the text's own box: the baseline sits the text's ascent below it
        parts.push(`<text id="${id}" x="${+x.toFixed(3)}" y="${+(y + m.asc).toFixed(3)}" font-family="${f.family}" font-weight="${f.weight}" font-style="${f.style}" font-size="${size}" fill="${c.hex}"${a < 1 ? ` fill-opacity="${+a.toFixed(4)}"` : ''} xml:space="preserve">${esc}</text>`);
      }
    });
    parts.push('</svg>');
    frames.push(parts.join(''));
  }
  return frames;
}

// ---------------------------------------------------------------- fonts
// family / weight / style of a font file (TrueType / OpenType, or the first face of a collection .ttc)
export function fontFace(file) {
  try {
    const b = fs.readFileSync(file);
    const base = b.toString('latin1', 0, 4) === 'ttcf' ? b.readUInt32BE(12) : 0;
    const tables = {};
    for (let i = 0, n = b.readUInt16BE(base + 4); i < n; i++) { const o = base + 12 + i * 16; tables[b.toString('latin1', o, o + 4)] = b.readUInt32BE(o + 8); }
    const names = {};
    const nt = tables.name;
    const strings = nt + b.readUInt16BE(nt + 4);
    for (let i = 0, n = b.readUInt16BE(nt + 2); i < n; i++) {
      const r = nt + 6 + i * 12;
      const [platform, , , id, len, off] = [0, 2, 4, 6, 8, 10].map((k) => b.readUInt16BE(r + k));
      if (names[id] || ![1, 2, 16].includes(id)) continue;
      const raw = b.subarray(strings + off, strings + off + len);
      names[id] = platform === 1 ? raw.toString('latin1') : Buffer.from(raw).swap16().toString('utf16le');
    }
    const os2 = tables['OS/2'];
    const weight = os2 !== undefined ? b.readUInt16BE(os2 + 4) : 400;
    const italic = os2 !== undefined ? !!(b.readUInt16BE(os2 + 62) & 1) : /italic/i.test(names[2] || '');
    return { family: names[16] || names[1] || 'sans-serif', weight, style: italic ? 'italic' : 'normal', file, collection: base > 0 };
  } catch (e) { return { family: 'sans-serif', weight: 400, style: 'normal', file }; }
}

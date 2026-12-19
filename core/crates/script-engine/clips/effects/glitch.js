// A title that glitches: torn horizontal slices, red/blue split and scanlines in bursts (2D code
// effect, code.guide). Why code: the effects can blur, offset and displace, but not tear one title
// into random slices that change every few frames with a channel split per slice.
export const controls = {
  text: { type: 'text', default: 'SIGNAL LOST', label: 'Title' },
  color: { type: 'color', default: '#f1f1f1', label: 'Color' },
  amount: { type: 'number', default: 0.6, min: 0, max: 1, label: 'Glitch amount' },
  bursts: { type: 'number', default: 2, min: 0.2, max: 10, label: 'Bursts per second' },
};

// Hash of integers to 0..1: frame-stable noise without state.
const h = (a, b = 0) => {
  let x = Math.imul(a ^ 0x9e3779b9, 0x85ebca6b) ^ Math.imul(b + 0x632be5ab, 0xc2b2ae35);
  x ^= x >>> 13; x = Math.imul(x, 0x27d4eb2f); x ^= x >>> 16;
  return (x >>> 0) / 4294967296;
};

let g, src, red, blue, srcKey = null;

// The title on its own canvas, plus red and blue copies for the channel split.
function title(text, color, W, H) {
  const c = new OffscreenCanvas(W, H);
  const t = c.getContext('2d');
  t.font = `bold ${Math.round(H * 0.16)}px sans-serif`;
  t.textAlign = 'center';
  t.textBaseline = 'middle';
  t.fillStyle = color;
  t.fillText(text, W / 2, H / 2, W * 0.9);
  return c;
}
function tinted(base, tint, W, H) {
  const c = new OffscreenCanvas(W, H);
  const t = c.getContext('2d');
  t.drawImage(base, 0, 0);
  t.globalCompositeOperation = 'source-in';
  t.fillStyle = tint;
  t.fillRect(0, 0, W, H);
  return c;
}

export function setup(ctx) {
  g = ctx.canvas.getContext('2d');
}

export function render(frame, ctx) {
  const { width: W, height: H } = ctx;
  const { text, color, amount, bursts } = ctx.controls;
  const key = `${text}|${color}|${W}x${H}`;
  if (srcKey !== key) {
    src = title(text, color, W, H);
    red = tinted(src, '#ff0040', W, H);
    blue = tinted(src, '#00b3ff', W, H);
    srcKey = key;
  }
  // Bursts: glitch is strong for a few frames, then the title settles.
  const period = Math.max(1, Math.round(ctx.fps / bursts));
  const burst = Math.floor(frame / period);
  const inBurst = frame % period < Math.max(2, period * 0.35);
  const k = amount * (inBurst ? 1 : 0.08);
  const step = Math.floor(frame / 2); // slices change every 2 frames
  const slices = 18;
  for (let i = 0; i < slices; i++) {
    const y0 = Math.floor((i * H) / slices), y1 = Math.floor(((i + 1) * H) / slices);
    const torn = h(step, i) < 0.45;
    const dx = torn ? (h(step, i + 100) - 0.5) * W * 0.25 * k : 0;
    const split = H * 0.012 * k * (torn ? 2 : 1);
    const sh = y1 - y0;
    // Only the slice's rows are copied (9-argument drawImage: no clip, no full-frame blits).
    // Red and blue copies pulled apart, the slice itself on top.
    g.globalCompositeOperation = 'lighter';
    g.globalAlpha = 0.6 * Math.min(1, k * 3);
    g.drawImage(red, 0, y0, W, sh, dx - split, y0, W, sh);
    g.drawImage(blue, 0, y0, W, sh, dx + split, y0, W, sh);
    g.globalCompositeOperation = 'source-over';
    g.globalAlpha = 1;
    g.drawImage(src, 0, y0, W, sh, dx, y0, W, sh);
  }
  // Scanlines and a few noise blocks during a burst.
  g.globalCompositeOperation = 'source-atop';
  g.fillStyle = 'rgba(0,0,0,0.25)';
  for (let y = 0; y < H; y += 4) g.fillRect(0, y, W, 1);
  g.globalCompositeOperation = 'source-over';
  if (inBurst && amount > 0) {
    for (let b = 0; b < 6; b++) {
      g.fillStyle = h(burst, b + 300) < 0.5 ? 'rgba(255,255,255,0.7)' : 'rgba(0,255,200,0.6)';
      g.fillRect(h(step, b + 200) * W, h(step, b + 400) * H, W * 0.08 * amount, H * 0.012);
    }
  }
}

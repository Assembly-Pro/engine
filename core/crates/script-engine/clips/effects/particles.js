// A swarm of particles that flies together and settles into a word (2D code effect, code.guide).
// Why code: Particle World / Particle Systems emit from points, they can't make particles land on
// the shape of a word. The targets come from the word drawn on an offscreen canvas.
export const controls = {
  text: { type: 'text', default: 'HELLO', label: 'Word' },
  color: { type: 'color', default: '#ffd166', label: 'Color' },
  count: { type: 'number', default: 1500, min: 100, max: 6000, step: 100, label: 'Particles', animatable: false },
  arrive: { type: 'number', default: 2, min: 0.2, max: 10, label: 'Arrive by (s)' },
  size: { type: 'number', default: 1, min: 0.2, max: 4, label: 'Dot size' },
};

// A seeded generator: the same particle gets the same numbers on every frame.
function rng(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}
const ease = (t) => 1 - Math.pow(1 - Math.min(Math.max(t, 0), 1), 4);

let g, word = null, pts = [];

// Target points: the opaque pixels of the word, sampled down to `count` points.
function targets(text, count, W, H) {
  const c = new OffscreenCanvas(W, H);
  const t = c.getContext('2d');
  t.font = `bold ${Math.round(H * 0.32)}px sans-serif`;
  t.textAlign = 'center';
  t.textBaseline = 'middle';
  t.fillStyle = '#fff';
  t.fillText(text, W / 2, H / 2, W * 0.9);
  const data = t.getImageData(0, 0, W, H).data;
  const step = Math.max(2, Math.round(H / 180));
  const on = [];
  for (let y = 0; y < H; y += step) for (let x = 0; x < W; x += step) if (data[(y * W + x) * 4 + 3] > 128) on.push([x, y]);
  const r = rng(7);
  const out = [];
  for (let i = 0; i < count && on.length; i++) {
    const [x, y] = on[Math.floor(r() * on.length)];
    // Start anywhere in (and a little past) the frame.
    out.push({ x, y, sx: (r() * 1.2 - 0.1) * W, sy: (r() * 1.2 - 0.1) * H, delay: r() * 0.35, curl: (r() - 0.5) * 2 });
  }
  return out;
}

export function setup(ctx) {
  g = ctx.canvas.getContext('2d');
}

export function render(frame, ctx) {
  const { width: W, height: H } = ctx;
  const { text, color, count, arrive, size } = ctx.controls;
  const key = `${text}|${count}|${W}x${H}`;
  if (word !== key) {
    pts = targets(text, Math.round(count), W, H);
    word = key;
  }
  g.fillStyle = color;
  const r = Math.max(1, (H / 360) * size);
  for (const p of pts) {
    const k = ease((ctx.time / arrive - p.delay) / (1 - p.delay * 0.5));
    // A curved path in: the particle swings sideways on its way, settling exactly on the word.
    const swing = Math.sin(k * Math.PI) * p.curl * H * 0.15;
    const x = p.sx + (p.x - p.sx) * k + swing;
    const y = p.sy + (p.y - p.sy) * k - swing * 0.5;
    g.globalAlpha = 0.25 + 0.75 * k;
    g.fillRect(x - r, y - r, r * 2, r * 2);
  }
  g.globalAlpha = 1;
}

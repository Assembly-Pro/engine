// Balls that drop from the top of the frame, fall, bounce off the floor and walls and knock into each
// other (2D code effect, code.guide). Why code: CC Ball Action and Shatter don't collide objects
// with each other; this is a small rigid-body simulation.
export const controls = {
  balls: { type: 'number', default: 24, min: 1, max: 120, step: 1, label: 'Balls', animatable: false },
  gravity: { type: 'number', default: 1, min: 0, max: 4, label: 'Gravity' },
  bounce: { type: 'number', default: 0.7, min: 0, max: 0.98, label: 'Bounciness' },
  color: { type: 'color', default: '#4cc9f0', label: 'Color' },
  accent: { type: 'color', default: '#f72585', label: 'Accent' },
};

function rng(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

let g, simKey = null, track = [];

// The whole clip is simulated once per set of values (fixed steps, so any frame order gives the
// same picture); `track[n]` holds every ball's position at frame n.
function simulate(n, gravity, bounce, W, H, frames, fps) {
  const r = rng(11);
  const balls = [];
  for (let i = 0; i < n; i++) {
    const rad = H * (0.025 + r() * 0.035);
    balls.push({ x: rad + r() * (W - 2 * rad), y: rad + r() * H * 0.6 - H * 0.5, vx: (r() - 0.5) * W * 0.4, vy: 0, rad });
  }
  const sub = 4, dt = 1 / fps / sub, gy = gravity * H * 2.2;
  const out = [];
  for (let f = 0; f < frames; f++) {
    out.push(balls.map((b) => [b.x, b.y]));
    for (let s = 0; s < sub; s++) {
      for (const b of balls) {
        b.vy += gy * dt;
        b.x += b.vx * dt;
        b.y += b.vy * dt;
        if (b.y > H - b.rad) { b.y = H - b.rad; b.vy = -b.vy * bounce; b.vx *= 0.995; }
        if (b.x < b.rad) { b.x = b.rad; b.vx = -b.vx * bounce; }
        if (b.x > W - b.rad) { b.x = W - b.rad; b.vx = -b.vx * bounce; }
      }
      for (let i = 0; i < n; i++) for (let j = i + 1; j < n; j++) {
        const a = balls[i], c = balls[j];
        const dx = c.x - a.x, dy = c.y - a.y, d = Math.hypot(dx, dy), min = a.rad + c.rad;
        if (d > 0 && d < min) {
          const nx = dx / d, ny = dy / d, push = (min - d) / 2;
          a.x -= nx * push; a.y -= ny * push; c.x += nx * push; c.y += ny * push;
          const rel = (c.vx - a.vx) * nx + (c.vy - a.vy) * ny;
          if (rel < 0) {
            const j2 = (-(1 + bounce) * rel) / 2;
            a.vx -= j2 * nx; a.vy -= j2 * ny; c.vx += j2 * nx; c.vy += j2 * ny;
          }
        }
      }
    }
  }
  return { out, rads: balls.map((b) => b.rad) };
}

export function setup(ctx) {
  g = ctx.canvas.getContext('2d');
}

export function render(frame, ctx) {
  const { width: W, height: H } = ctx;
  const { balls, gravity, bounce, color, accent } = ctx.controls;
  const key = `${balls}|${gravity}|${bounce}|${W}x${H}|${ctx.durationFrames}`;
  if (simKey !== key) {
    track = simulate(Math.round(balls), gravity, bounce, W, H, ctx.durationFrames, ctx.fps);
    simKey = key;
  }
  const pos = track.out[Math.min(frame, track.out.length - 1)];
  pos.forEach(([x, y], i) => {
    const rad = track.rads[i];
    const grad = g.createRadialGradient(x - rad * 0.3, y - rad * 0.3, rad * 0.1, x, y, rad);
    grad.addColorStop(0, '#ffffff');
    grad.addColorStop(0.35, i % 5 === 0 ? accent : color);
    grad.addColorStop(1, '#000000');
    g.fillStyle = grad;
    g.beginPath();
    g.arc(x, y, rad, 0, Math.PI * 2);
    g.fill();
  });
}

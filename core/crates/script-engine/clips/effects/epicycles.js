// A chain of spinning circles (a Fourier series) that draws a heart as it turns (2D code
// effect, code.guide). Why code: the circle sizes and speeds are computed from the shape
// (a discrete Fourier transform); no layer or expression computes that.
export const controls = {
  circles: { type: 'number', default: 24, min: 1, max: 200, step: 1, label: 'Circles' },
  color: { type: 'color', default: '#ef476f', label: 'Drawing color' },
  guides: { type: 'color', default: '#8d99ae', label: 'Circle color' },
  draw: { type: 'number', default: 4, min: 0.5, max: 30, label: 'One turn (s)' },
};

let g, coeffs = [];

// The heart curve sampled at 256 points, then its DFT sorted by size (largest circle first).
function dft() {
  const N = 256, pts = [];
  for (let k = 0; k < N; k++) {
    const t = (k / N) * Math.PI * 2;
    pts.push([16 * Math.sin(t) ** 3, -(13 * Math.cos(t) - 5 * Math.cos(2 * t) - 2 * Math.cos(3 * t) - Math.cos(4 * t))]);
  }
  const out = [];
  for (let f = -N / 2; f < N / 2; f++) {
    let re = 0, im = 0;
    for (let k = 0; k < N; k++) {
      const a = (-2 * Math.PI * f * k) / N;
      re += pts[k][0] * Math.cos(a) - pts[k][1] * Math.sin(a);
      im += pts[k][0] * Math.sin(a) + pts[k][1] * Math.cos(a);
    }
    out.push({ f, amp: Math.hypot(re, im) / N, phase: Math.atan2(im, re) });
  }
  return out.sort((a, b) => b.amp - a.amp);
}

// The chain's tip at turn fraction `t` with the first `n` circles.
function tip(t, n, s, cx, cy, each) {
  let x = cx, y = cy;
  for (let i = 0; i < n; i++) {
    const c = coeffs[i], a = c.f * t * Math.PI * 2 + c.phase;
    const nx = x + c.amp * s * Math.cos(a), ny = y + c.amp * s * Math.sin(a);
    if (each) each(x, y, nx, ny, c.amp * s);
    x = nx; y = ny;
  }
  return [x, y];
}

export function setup(ctx) {
  g = ctx.canvas.getContext('2d');
  coeffs = dft();
}

export function render(frame, ctx) {
  const { width: W, height: H } = ctx;
  const { color, guides, draw } = ctx.controls;
  const n = Math.min(coeffs.length, Math.round(ctx.controls.circles));
  const s = Math.min(W, H) / 40, cx = W / 2, cy = H / 2;
  const t = Math.min(1, ctx.time / draw);
  // The traced path so far, recomputed from the frame (no state between frames).
  const steps = Math.max(2, Math.ceil(t * 600));
  g.beginPath();
  for (let k = 0; k <= steps; k++) {
    const [x, y] = tip((k / steps) * t, n, s, cx, cy);
    (k ? g.lineTo : g.moveTo).call(g, x, y);
  }
  g.strokeStyle = color;
  g.lineWidth = Math.max(2, H / 200);
  g.lineJoin = 'round';
  g.stroke();
  // The circles and arms at this moment.
  g.strokeStyle = guides;
  g.lineWidth = Math.max(1, H / 900);
  g.globalAlpha = 0.6;
  const [x, y] = tip(t, n, s, cx, cy, (x0, y0, x1, y1, r) => {
    g.beginPath(); g.arc(x0, y0, r, 0, Math.PI * 2); g.stroke();
    g.beginPath(); g.moveTo(x0, y0); g.lineTo(x1, y1); g.stroke();
  });
  g.globalAlpha = 1;
  g.fillStyle = color;
  g.beginPath(); g.arc(x, y, Math.max(3, H / 150), 0, Math.PI * 2); g.fill();
}

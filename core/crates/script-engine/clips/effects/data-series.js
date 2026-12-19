// A long data series drawn as a line that grows left to right, with a moving dot and its value
// (2D code effect, code.guide). Why code: shape layers would need one point per value; this
// draws hundreds to thousands of values from one text control.
export const controls = {
  values: { type: 'text', default: '', label: 'Values (comma separated; empty = demo series)' },
  color: { type: 'color', default: '#06d6a0', label: 'Line color' },
  grow: { type: 'number', default: 3, min: 0.2, max: 30, label: 'Draw over (s)' },
  label: { type: 'text', default: '', label: 'Value prefix (e.g. $)' },
};

let g, dataKey = null, vals = [];

// 720 points of a seeded random walk: the demo when no values are given.
function demo() {
  let a = 5, v = 100;
  const out = [];
  for (let i = 0; i < 720; i++) {
    a = (Math.imul(a, 1103515245) + 12345) >>> 0;
    v = Math.max(1, v + ((a / 4294967296) - 0.47) * 4);
    out.push(v);
  }
  return out;
}

export function setup(ctx) {
  g = ctx.canvas.getContext('2d');
}

export function render(frame, ctx) {
  const { width: W, height: H } = ctx;
  const { values, color, grow, label } = ctx.controls;
  if (dataKey !== values) {
    const parsed = values.split(',').map((s) => s.trim()).filter((s) => s !== '').map(Number).filter(Number.isFinite);
    vals = parsed.length >= 2 ? parsed : demo();
    dataKey = values;
  }
  const lo = Math.min(...vals), hi = Math.max(...vals);
  const pad = { l: W * 0.08, r: W * 0.12, t: H * 0.12, b: H * 0.15 };
  const X = (i) => pad.l + (i / (vals.length - 1)) * (W - pad.l - pad.r);
  const Y = (v) => H - pad.b - ((v - lo) / (hi - lo || 1)) * (H - pad.t - pad.b);
  // Axis and 4 grid lines.
  g.strokeStyle = 'rgba(255,255,255,0.18)';
  g.lineWidth = Math.max(1, H / 540);
  for (let k = 0; k <= 4; k++) {
    const y = pad.t + (k / 4) * (H - pad.t - pad.b);
    g.beginPath(); g.moveTo(pad.l, y); g.lineTo(W - pad.r, y); g.stroke();
  }
  const p = Math.min(1, ctx.time / grow);
  const end = p * (vals.length - 1);
  const n = Math.floor(end);
  // Area under the line, then the line.
  const grad = g.createLinearGradient(0, pad.t, 0, H - pad.b);
  grad.addColorStop(0, color + '66');
  grad.addColorStop(1, color + '00');
  g.beginPath();
  g.moveTo(X(0), H - pad.b);
  for (let i = 0; i <= n; i++) g.lineTo(X(i), Y(vals[i]));
  const vEnd = n + 1 < vals.length ? vals[n] + (vals[n + 1] - vals[n]) * (end - n) : vals[n];
  g.lineTo(X(end), Y(vEnd));
  g.lineTo(X(end), H - pad.b);
  g.closePath();
  g.fillStyle = grad;
  g.fill();
  g.beginPath();
  for (let i = 0; i <= n; i++) (i ? g.lineTo : g.moveTo).call(g, X(i), Y(vals[i]));
  g.lineTo(X(end), Y(vEnd));
  g.strokeStyle = color;
  g.lineWidth = Math.max(2, H / 270);
  g.lineJoin = 'round';
  g.stroke();
  // The head: a glowing dot and the current value.
  // Glow as a soft disc (a shadowBlur here cost 30+ ms a frame at 1080p).
  const glow = g.createRadialGradient(X(end), Y(vEnd), 0, X(end), Y(vEnd), H / 30);
  glow.addColorStop(0, color + 'aa');
  glow.addColorStop(1, color + '00');
  g.fillStyle = glow;
  g.beginPath(); g.arc(X(end), Y(vEnd), H / 30, 0, Math.PI * 2); g.fill();
  g.fillStyle = '#ffffff';
  g.beginPath(); g.arc(X(end), Y(vEnd), H / 90, 0, Math.PI * 2); g.fill();
  g.font = `bold ${Math.round(H / 22)}px sans-serif`;
  g.textBaseline = 'middle';
  g.fillText(`${label}${vEnd.toFixed(vEnd < 100 ? 2 : 0)}`, X(end) + H / 40, Y(vEnd));
}

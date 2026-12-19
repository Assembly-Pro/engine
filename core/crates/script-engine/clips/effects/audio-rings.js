// Rings of bars around the center that jump with the sound (2D code effect, code.guide). The
// `level` control is the loudness 0..1: keyframe it from the audio with code.audioToControl.
// Why code: Audio Spectrum draws one line of bars; this shapes a custom response to the level.
export const controls = {
  level: { type: 'number', default: 0.5, min: 0, max: 1, label: 'Audio level' },
  bars: { type: 'number', default: 96, min: 12, max: 360, step: 1, label: 'Bars', animatable: false },
  color: { type: 'color', default: '#ff9f1c', label: 'Color' },
  inner: { type: 'color', default: '#2ec4b6', label: 'Inner color' },
};

// Per-bar weight from a hash: the same bar keeps its character on every frame.
const w = (i) => {
  let x = Math.imul(i + 1, 0x9e3779b1);
  x ^= x >>> 15; x = Math.imul(x, 0x85ebca6b); x ^= x >>> 13;
  return 0.35 + 0.65 * ((x >>> 0) / 4294967296);
};

let g;

export function setup(ctx) {
  g = ctx.canvas.getContext('2d');
}

export function render(frame, ctx) {
  const { width: W, height: H } = ctx;
  const { level, color, inner } = ctx.controls;
  const n = Math.round(ctx.controls.bars);
  const cx = W / 2, cy = H / 2, R = Math.min(W, H) * (0.18 + 0.04 * level);
  g.lineCap = 'round';
  for (let ring = 0; ring < 2; ring++) {
    g.strokeStyle = ring ? inner : color;
    g.lineWidth = Math.max(2, ((Math.PI * 2 * R) / n) * 0.45);
    for (let i = 0; i < n; i++) {
      const a = (i / n) * Math.PI * 2 + ctx.time * (ring ? -0.3 : 0.2);
      // Each bar ripples a little on its own and grows with the level.
      const ripple = 0.5 + 0.5 * Math.sin(ctx.time * 6 + i * 0.7 + ring * 2);
      const len = Math.min(W, H) * 0.22 * level * w(i + ring * 997) * (0.6 + 0.4 * ripple) * (ring ? 0.55 : 1);
      const r0 = ring ? R * 0.92 : R;
      const dir = ring ? -1 : 1;
      g.beginPath();
      g.moveTo(cx + Math.cos(a) * r0, cy + Math.sin(a) * r0);
      g.lineTo(cx + Math.cos(a) * (r0 + dir * len), cy + Math.sin(a) * (r0 + dir * len));
      g.stroke();
    }
  }
  g.fillStyle = color;
  g.globalAlpha = 0.25 + 0.5 * level;
  g.beginPath(); g.arc(cx, cy, R * 0.35 * (0.8 + 0.4 * level), 0, Math.PI * 2); g.fill();
  g.globalAlpha = 1;
}

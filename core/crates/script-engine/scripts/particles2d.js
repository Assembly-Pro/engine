// 2D test: seeded particles drifting up and fading, mint on transparent.
// Pure function of (frame, controls): particle seeds come from Math.random in setup (engine-seeded).
export const controls = { count: 300, color: '#A3E5B5', speed: 1.0 };

let ps = [];

export function setup(api) {
  ps = Array.from({ length: api.controls.count }, () => ({
    x: Math.random() * api.width,
    y: Math.random() * api.height,
    vx: (Math.random() - 0.5) * 40,
    vy: -(30 + Math.random() * 90),
    r: 2 + Math.random() * 6,
    life: 1.5 + Math.random() * 2.5,
    phase: Math.random(),
  }));
}

export function render(frame, api) {
  const ctx = api.canvas.getContext('2d');
  const t = api.time * api.controls.speed;
  ctx.clearRect(0, 0, api.width, api.height);
  ctx.fillStyle = api.controls.color;
  for (const p of ps) {
    const age = (t / p.life + p.phase) % 1;          // 0..1 loop
    const x = (((p.x + p.vx * age * p.life) % api.width) + api.width) % api.width;
    const y = (((p.y + p.vy * age * p.life) % api.height) + api.height) % api.height;
    ctx.globalAlpha = Math.sin(age * Math.PI);       // fade in and out
    ctx.beginPath();
    ctx.arc(x, y, p.r * (1 - age * 0.5), 0, Math.PI * 2);
    ctx.fill();
  }
}

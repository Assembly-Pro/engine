// 2D code: 3000 glowing dots orbiting with additive blending ('lighter') and radial-gradient
// sprites drawn from an OffscreenCanvas. Layout is seeded in setup; motion is a function of time.
let dots = [];
let sprite;

export function setup(api) {
  dots = Array.from({ length: 3000 }, () => ({
    r: 20 + Math.random() * Math.min(api.width, api.height) * 0.45,
    a: Math.random() * Math.PI * 2,
    s: 0.2 + Math.random(),
    hue: 180 + Math.random() * 120,
  }));
  sprite = new OffscreenCanvas(16, 16);
  const s = sprite.getContext('2d');
  const g = s.createRadialGradient(8, 8, 0, 8, 8, 8);
  g.addColorStop(0, 'rgba(255,255,255,1)');
  g.addColorStop(1, 'rgba(255,255,255,0)');
  s.fillStyle = g;
  s.fillRect(0, 0, 16, 16);
}

export function render(frame, api) {
  const ctx = api.canvas.getContext('2d');
  ctx.fillStyle = '#05060a';
  ctx.fillRect(0, 0, api.width, api.height);
  ctx.globalCompositeOperation = 'lighter';
  for (const d of dots) {
    const a = d.a + api.time * d.s * 0.5;
    const x = api.width / 2 + Math.cos(a) * d.r * 1.4;
    const y = api.height / 2 + Math.sin(a) * d.r * 0.8;
    ctx.fillStyle = `hsla(${d.hue}, 90%, 60%, 0.5)`;
    ctx.beginPath();
    ctx.arc(x, y, 1.5, 0, Math.PI * 2);
    ctx.fill();
  }
  ctx.globalAlpha = 0.35;
  for (let i = 0; i < dots.length; i += 30) {
    const d = dots[i];
    const a = d.a + api.time * d.s * 0.5;
    ctx.drawImage(sprite, api.width / 2 + Math.cos(a) * d.r * 1.4 - 8, api.height / 2 + Math.sin(a) * d.r * 0.8 - 8);
  }
}

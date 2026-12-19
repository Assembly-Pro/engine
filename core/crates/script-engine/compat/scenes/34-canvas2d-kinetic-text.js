// 2D code: kinetic typography. Words slide, scale and rotate in on a gradient, with a shadow,
// letterSpacing and a stroked outline. Everything is a function of api.time.
const words = ['MAKE', 'IT', 'MOVE'];
const ease = (t) => 1 - Math.pow(1 - Math.min(1, Math.max(0, t)), 3);

export function render(frame, api) {
  const ctx = api.canvas.getContext('2d');
  const { width: w, height: h } = api;
  const bg = ctx.createLinearGradient(0, 0, w, h);
  bg.addColorStop(0, '#1d0f3a');
  bg.addColorStop(1, '#3a0f2e');
  ctx.fillStyle = bg;
  ctx.fillRect(0, 0, w, h);
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  words.forEach((word, i) => {
    const t = ease(api.time * 2 - i * 0.25);
    ctx.save();
    ctx.translate(w / 2 + (1 - t) * 200, h * (0.3 + i * 0.22));
    ctx.rotate((1 - t) * -0.4);
    ctx.scale(0.6 + 0.4 * t, 0.6 + 0.4 * t);
    ctx.globalAlpha = t;
    ctx.font = `900 ${64 - i * 6}px sans-serif`;
    ctx.letterSpacing = `${(1 - t) * 20 + 4}px`;
    ctx.shadowColor = 'rgba(0, 0, 0, 0.6)';
    ctx.shadowBlur = 12;
    ctx.shadowOffsetY = 6;
    ctx.fillStyle = i === 2 ? '#ffd166' : '#ffffff';
    ctx.fillText(word, 0, 0);
    ctx.shadowColor = 'transparent';
    ctx.lineWidth = 2;
    ctx.strokeStyle = '#ef476f';
    ctx.strokeText(word, 0, 0);
    ctx.restore();
  });
}

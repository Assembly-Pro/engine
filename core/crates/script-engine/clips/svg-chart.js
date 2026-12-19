// A bar chart drawn as SVG markup from code: bars grow in one after another.
export const controls = {
  values: { type: 'text', default: '3, 5, 8, 6', label: 'Values (comma separated)' },
  color: { type: 'color', default: '#33AAFF', label: 'Bar color' },
  stagger: { type: 'number', default: 0.2, min: 0, max: 2, label: 'Stagger (s)' },
};

const ease = (t) => 1 - Math.pow(1 - Math.min(Math.max(t, 0), 1), 3);

export function render(frame, ctx) {
  const { width: W, height: H } = ctx;
  const vals = ctx.controls.values.split(',').map(Number).filter((v) => v >= 0);
  const max = Math.max(...vals, 1);
  const gap = W / (vals.length * 3 + 1);
  const bars = vals.map((v, i) => {
    const h = ease((ctx.time - i * ctx.controls.stagger) / 0.6) * (v / max) * H * 0.8;
    return `<rect x="${gap + i * gap * 3}" y="${H * 0.9 - h}" width="${gap * 2}" height="${h}" rx="${gap * 0.2}" fill="${ctx.controls.color}"/>`;
  });
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${W} ${H}">${bars.join('')}<rect x="0" y="${H * 0.9}" width="${W}" height="${H * 0.01 + 1}" fill="#888"/></svg>`;
}

// SVG output: render returns SVG markup ('return') or sets ctx.svg ('ctx'). A red bar grows from
// the left over 10 frames on a 200x100 viewBox (fitted into the clip).
export const controls = { mode: { type: 'choice', default: 'return', options: ['return', 'ctx'] } };

export function render(frame, ctx) {
  const w = Math.min(frame / 10, 1) * 200;
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 100"><rect width="${w}" height="100" fill="#ff0000"/></svg>`;
  if (ctx.controls.mode === 'ctx') ctx.svg = svg;
  else return svg;
}

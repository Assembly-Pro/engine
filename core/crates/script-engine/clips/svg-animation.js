// An animated SVG file (CSS @keyframes or SMIL <animate>) as a clip: each frame is the file's
// static SVG at clip time, rasterized at the clip size. Supported subset: CLIP-CONTRACT.md.
export const controls = {
  file: { type: 'file', default: 'logo-draw.svg', accept: ['svg'], label: 'SVG file' },
  speed: { type: 'number', default: 1, min: 0, max: 10, label: 'Speed' },
};

let svg;

export function setup(ctx) {
  svg = ctx.assets.read(ctx.controls.file);
}

export function render(frame, ctx) {
  return ctx.svgAt(svg, ctx.time * ctx.controls.speed);
}

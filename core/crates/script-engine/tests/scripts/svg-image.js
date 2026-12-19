// SVG bytes decode like any image: ctx.decodeImage and an Image whose src is an SVG data URL.
// Renders the decoded pixels' centre colour as an SVG frame so the test can read it back.
let px, img;
const SVG = '<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20" fill="#00ff00"/></svg>';

export async function setup(ctx) {
  px = ctx.decodeImage(new TextEncoder().encode(SVG));
  img = new Image();
  await new Promise((ok, fail) => {
    img.onload = ok;
    img.onerror = fail;
    img.src = 'data:image/svg+xml,' + encodeURIComponent(SVG);
  });
}

export function render() {
  const i = (10 * px.width + 20) * 4;
  const [r, g, b] = px.data.subarray(i, i + 3);
  if (img.width !== 40 || img.height !== 20) throw new Error(`image is ${img.width}x${img.height}`);
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${px.width}" height="${px.height}"><rect width="40" height="20" fill="rgb(${r},${g},${b})"/></svg>`;
}

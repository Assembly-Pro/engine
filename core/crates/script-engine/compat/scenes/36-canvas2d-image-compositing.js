// 2D code: image compositing. A decoded PNG (data: URL, as from the assets folder) drawn scaled,
// clipped to a circle, multiplied with a gradient, blurred through ctx.filter, with a pixel-level
// pass (getImageData / putImageData) and a no-repeat pattern.
const PNG = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAYAAAAf8/9hAAABJ0lEQVR4nBXMQYFFEQAAwFfhV1BBBRVUUEEFFVRw3psKKqiggh2Huc73fX/3RyCSyBQqjc5gstgcLt/3ExCIJDKFSqMzmCw2h/t7QRAQiCQyhUqjM5gsNocbXhAFBCKJTKHS6Awmi83hxhckAYFIIlOoNDqDyWJzuOkFWUAgksgUKo3OYLLYHG5+QREQiCQyhUqjM5gsNodbXlAFBCKJTKHS6Awmi83h1hc0AYFIIlOoNDqDyWJzuO0FXUAgksgUKo3OYLLYHG5/wRAQiCQyhUqjM5gsNoc7XjAFBCKJTKHS6Awmi83hzhcsAYFIIlOoNDqDyWJzuOsFW0AgksgUKo3OYLLYHO5+wREQiCQyhUqjM5gsNod7XnAFBCKJTKHS6Awmi83h8g+oqbIfy/UGGwAAAABJRU5ErkJggg==';
let img;

export async function setup() {
  img = new Image();
  img.src = PNG;
  await new Promise((ok, bad) => { img.onload = ok; img.onerror = bad; });
}

export function render(frame, api) {
  const ctx = api.canvas.getContext('2d');
  const { width: w, height: h } = api;
  ctx.imageSmoothingEnabled = false;
  ctx.drawImage(img, 0, 0, w, h);
  ctx.save();
  ctx.beginPath();
  ctx.arc(w / 2, h / 2, h * (0.3 + 0.05 * Math.sin(api.time * 3)), 0, Math.PI * 2);
  ctx.clip();
  ctx.filter = 'blur(6px) saturate(160%)';
  ctx.imageSmoothingEnabled = true;
  ctx.drawImage(img, -20, -20, w + 40, h + 40);
  ctx.filter = 'none';
  ctx.globalCompositeOperation = 'multiply';
  const g = ctx.createRadialGradient(w / 2, h / 2, 0, w / 2, h / 2, h * 0.35);
  g.addColorStop(0, '#ffffff');
  g.addColorStop(1, '#203060');
  ctx.fillStyle = g;
  ctx.fillRect(0, 0, w, h);
  ctx.restore();
  const strip = ctx.getImageData(0, h - 40, w, 40);
  for (let i = 0; i < strip.data.length; i += 4) {
    const l = (strip.data[i] + strip.data[i + 1] + strip.data[i + 2]) / 3;
    strip.data[i] = strip.data[i + 1] = strip.data[i + 2] = l;
  }
  ctx.putImageData(strip, 0, h - 40);
  ctx.fillStyle = ctx.createPattern(img, 'no-repeat');
  ctx.fillRect(10, 10, 16, 16);
}

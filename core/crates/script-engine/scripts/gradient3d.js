// Banding test: a plane filling the view with a very gentle dark gradient (vertex colors), the
// kind of smooth shading (dark backgrounds, soft light falloff) that shows 8-bit bands.
import * as THREE from 'three';

let renderer, scene, camera;

// eightBit: draw straight to an 8-bit canvas (the old, banded output) for comparison.
export const controls = { eightBit: false };

export async function setup(api) {
  const outputType = api.controls.eightBit ? THREE.UnsignedByteType : undefined;
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: false, outputType });
  renderer.setPixelRatio(1);
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  const geo = new THREE.PlaneGeometry(2, 2);
  // left edge -> right edge: sRGB 0.10 -> 0.14 (about 10 8-bit steps over the whole width)
  const a = new THREE.Color().setRGB(0.10, 0.10, 0.10, THREE.SRGBColorSpace);
  const b = new THREE.Color().setRGB(0.14, 0.14, 0.14, THREE.SRGBColorSpace);
  const c = [];
  for (const x of [-1, 1, -1, 1]) c.push(...(x < 0 ? [a.r, a.g, a.b] : [b.r, b.g, b.b]));
  geo.setAttribute('color', new THREE.Float32BufferAttribute(c, 3));
  scene.add(new THREE.Mesh(geo, new THREE.MeshBasicMaterial({ vertexColors: true })));
  camera = new THREE.OrthographicCamera(-1, 1, 1, -1, 0.1, 10);
  camera.position.z = 1;
}

export function render() {
  renderer.render(scene, camera);
}

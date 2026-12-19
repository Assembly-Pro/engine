// Shared setup for the asset-loading test scenes: transparent renderer + scene.
import * as THREE from 'three';

export async function makeRenderer(api) {
  const renderer = new THREE.WebGPURenderer({ canvas: api.canvas, alpha: true });
  renderer.setPixelRatio(1);
  renderer.setSize(api.width, api.height, false);
  renderer.setClearColor(0x000000, 0);
  await renderer.init();
  return renderer;
}

// Orthographic camera looking down -Z at the [-1, 1] square.
export function squareCamera() {
  const cam = new THREE.OrthographicCamera(-1, 1, 1, -1, 0.1, 10);
  cam.position.set(0, 0, 5);
  return cam;
}

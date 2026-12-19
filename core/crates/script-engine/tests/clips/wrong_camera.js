import * as THREE from 'three';
let renderer, scene, camera;
export async function setup(ctx) {
  renderer = new THREE.WebGPURenderer({ canvas: ctx.canvas });
  await renderer.init();
  scene = new THREE.Scene();
  camera = new THREE.PerspectiveCamera(40, 1, 0.1, 10); // square camera on a 16:9 clip
}
export function render(frame, ctx) {
  if (frame === 1) return; // forgets to draw
  renderer.render(scene, camera);
}

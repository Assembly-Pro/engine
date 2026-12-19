import * as THREE from 'three';
let renderer, scene, camera;
export async function setup(ctx) {
  renderer = new THREE.WebGPURenderer({ canvas: ctx.canvas });
  await renderer.init();
  scene = new THREE.Scene();
  camera = new THREE.PerspectiveCamera(40, ctx.aspect, 0.1, 10);
}
export function render(frame, ctx) {
  if (frame === 2) scene.getObjectByName('logo').visible = false;
  renderer.render(scene, camera);
}

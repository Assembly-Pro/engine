// setup/render that turns sequential (getDelta) and reads a keyframed control.
import * as THREE from 'three';
export const controls = { speed: { type: 'number', default: 1, min: 0, max: 10 } };
let renderer, scene, camera, mesh, clock;
export async function setup(ctx) {
  renderer = new THREE.WebGPURenderer({ canvas: ctx.canvas });
  await renderer.init();
  scene = new THREE.Scene();
  camera = new THREE.PerspectiveCamera(50, ctx.aspect, 0.1, 50);
  camera.position.z = 4;
  mesh = new THREE.Mesh(new THREE.BoxGeometry(), new THREE.MeshNormalMaterial());
  scene.add(mesh);
  clock = new THREE.Clock();
}
export function render(frame, ctx) {
  mesh.rotation.y += clock.getDelta() * ctx.controls.speed;
  renderer.render(scene, camera);
}

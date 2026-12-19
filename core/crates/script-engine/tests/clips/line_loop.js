// An open triangle as a THREE.LineLoop: only the closing edge (C back to A) proves the loop draws.
import * as THREE from 'three';

let renderer, scene, camera;

export async function setup(ctx) {
  renderer = new THREE.WebGPURenderer({ canvas: ctx.canvas });
  await renderer.init();
  scene = new THREE.Scene();
  camera = new THREE.OrthographicCamera(-2 * ctx.aspect, 2 * ctx.aspect, 2, -2, 0.1, 10);
  camera.position.z = 5;
  const pts = [new THREE.Vector3(-1, -1, 0), new THREE.Vector3(1, -1, 0), new THREE.Vector3(0, 1, 0)];
  scene.add(new THREE.LineLoop(new THREE.BufferGeometry().setFromPoints(pts), new THREE.LineBasicMaterial({ color: 0xff0000 })));
}

export function render() {
  renderer.render(scene, camera);
}

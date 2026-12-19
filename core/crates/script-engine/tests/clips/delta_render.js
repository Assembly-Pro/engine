// setup/render script that accumulates with getDelta() in render only: the engine finds out it is
// stateful at its first frame.
import * as THREE from 'three';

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

export function render() {
  mesh.rotation.y += clock.getDelta() * 2;
  mesh.rotation.x += 0.05;
  renderer.render(scene, camera);
}

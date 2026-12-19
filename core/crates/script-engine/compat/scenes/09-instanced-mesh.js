// InstancedMesh with 5000 instances, per-instance matrices and colors.
import * as THREE from 'three';

let renderer, scene, camera, mesh;
const COUNT = 5000;
const dummy = new THREE.Object3D();

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  scene.background = new THREE.Color(0x000814);
  camera = new THREE.PerspectiveCamera(50, api.width / api.height, 0.1, 200);
  camera.position.set(0, 0, 40);
  mesh = new THREE.InstancedMesh(new THREE.IcosahedronGeometry(0.3, 1), new THREE.MeshStandardMaterial(), COUNT);
  const c = new THREE.Color();
  for (let i = 0; i < COUNT; i++) mesh.setColorAt(i, c.setHSL(i / COUNT, 0.7, 0.55));
  scene.add(mesh);
  scene.add(new THREE.HemisphereLight(0xffffff, 0x000000, 2));
}

export function render(frame, api) {
  for (let i = 0; i < COUNT; i++) {
    const a = i * 0.0123 + api.time * 0.2;
    const r = 5 + (i / COUNT) * 15;
    dummy.position.set(Math.cos(a * 7) * r, Math.sin(a * 3) * r * 0.5, Math.sin(a * 7) * r - 10);
    dummy.rotation.set(a, a * 2, 0);
    dummy.updateMatrix();
    mesh.setMatrixAt(i, dummy.matrix);
  }
  mesh.instanceMatrix.needsUpdate = true;
  renderer.render(scene, camera);
}

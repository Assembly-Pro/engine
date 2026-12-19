// An HDR environment by URL, the way three.js examples do it: HDRLoader.loadAsync('sky.hdr') as
// scene.environment + background, lighting metal and rough spheres (file next to the script).
import * as THREE from 'three';
import { HDRLoader } from 'three/addons/loaders/HDRLoader.js';

let renderer, scene, camera;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  renderer.toneMapping = THREE.ACESFilmicToneMapping;
  await renderer.init();
  scene = new THREE.Scene();
  const sky = await new HDRLoader().loadAsync('./sky.hdr');
  sky.mapping = THREE.EquirectangularReflectionMapping;
  scene.environment = sky;
  scene.background = sky;
  scene.backgroundBlurriness = 0.3;
  for (const [x, metalness, roughness] of [[-1.1, 1, 0.1], [1.1, 0, 0.6]]) {
    const ball = new THREE.Mesh(new THREE.SphereGeometry(0.9, 64, 32), new THREE.MeshStandardMaterial({ color: 0xffffff, metalness, roughness }));
    ball.position.x = x;
    scene.add(ball);
  }
  camera = new THREE.PerspectiveCamera(45, api.width / api.height, 0.1, 100);
  camera.position.set(0, 0.4, 5);
}

export function render(frame, api) {
  camera.position.x = Math.sin(api.time) * 1.5;
  camera.lookAt(0, 0, 0);
  renderer.render(scene, camera);
}

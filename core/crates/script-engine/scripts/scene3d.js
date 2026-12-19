// 3D test: Avocado.glb (Khronos sample, CC0), one directional light + ambient/hemisphere,
// camera orbits 360 degrees over 4 s at the engine fps, transparent background.
import * as THREE from 'three';
import { loadGLTF } from 'appa/gltf';

let renderer, scene, camera, radius, target;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, alpha: true, antialias: true });
  renderer.setPixelRatio(1);
  renderer.setSize(api.width, api.height, false);
  renderer.setClearColor(0x000000, 0);
  await renderer.init();

  scene = new THREE.Scene();
  const gltf = await loadGLTF(api, 'Avocado.glb');
  const model = gltf.scene;
  const box = new THREE.Box3().setFromObject(model);
  const size = box.getSize(new THREE.Vector3()).length();
  target = box.getCenter(new THREE.Vector3());
  radius = size * 1.4;
  scene.add(model);

  scene.add(new THREE.HemisphereLight(0xffffff, 0x445566, 1.2));
  const sun = new THREE.DirectionalLight(0xffffff, 2.5);
  sun.position.set(1, 2, 1.5).multiplyScalar(size);
  scene.add(sun);

  camera = new THREE.PerspectiveCamera(35, api.width / api.height, size / 100, size * 10);
}

export function render(frame, api) {
  const a = (frame / (api.fps * 4)) * Math.PI * 2;
  camera.position.set(target.x + Math.sin(a) * radius, target.y + radius * 0.3, target.z + Math.cos(a) * radius);
  camera.lookAt(target);
  renderer.render(scene, camera);
}

// The usual way to load a model: GLTFLoader.load(url). The sandbox's fetch serves it from the
// project assets folder (Avocado.glb, embedded textures).
import * as THREE from 'three';
import { GLTFLoader } from 'three/addons/loaders/GLTFLoader.js';

let renderer, scene, camera;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  camera = new THREE.PerspectiveCamera(45, api.width / api.height, 0.01, 100);
  camera.position.z = 0.2;
  const gltf = await new GLTFLoader().loadAsync('Avocado.glb');
  scene.add(gltf.scene);
}

export function render(frame, api) {
  renderer.render(scene, camera);
}

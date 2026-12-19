// A .gltf with an external .bin buffer and an external PNG texture in a subfolder, loaded by URL
// with GLTFLoader.load(url, onLoad) (callback style); dependencies resolve against the model's folder.
import * as THREE from 'three';
import { GLTFLoader } from 'three/addons/loaders/GLTFLoader.js';

let renderer, scene, camera, crate;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  scene.add(new THREE.HemisphereLight(0xffffff, 0x404040, 2));
  const sun = new THREE.DirectionalLight(0xffffff, 2);
  sun.position.set(2, 3, 4);
  scene.add(sun);
  const gltf = await new Promise((resolve, reject) => new GLTFLoader().load('crate/crate.gltf', resolve, undefined, reject));
  crate = gltf.scene;
  scene.add(crate);
  camera = new THREE.PerspectiveCamera(45, api.width / api.height, 0.1, 100);
  camera.position.set(0, 0.8, 2.6);
  camera.lookAt(0, 0, 0);
}

export function render(frame, api) {
  crate.rotation.y = api.time * 0.8;
  renderer.render(scene, camera);
}

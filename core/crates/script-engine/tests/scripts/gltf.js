// Loads controls.model with the stock GLTFLoader (fetch + createImageBitmap path).
// controls.fit: frame the model's bounds with a perspective camera; otherwise a [-1, 1] square view.
import * as THREE from 'three';
import { GLTFLoader } from 'three/addons/loaders/GLTFLoader.js';
import { makeRenderer, squareCamera } from './common.js';

export const controls = { model: '', fit: false };
let renderer, scene, camera;

export async function setup(api) {
  renderer = await makeRenderer(api);
  scene = new THREE.Scene();
  const gltf = await new GLTFLoader().loadAsync(api.controls.model);
  scene.add(gltf.scene);
  if (api.controls.fit) {
    const box = new THREE.Box3().setFromObject(gltf.scene);
    const size = box.getSize(new THREE.Vector3()).length();
    const c = box.getCenter(new THREE.Vector3());
    camera = new THREE.PerspectiveCamera(35, api.width / api.height, size / 100, size * 10);
    camera.position.set(c.x, c.y, c.z + size * 1.4);
    camera.lookAt(c);
    scene.add(new THREE.HemisphereLight(0xffffff, 0x445566, 1.5));
  } else {
    camera = squareCamera();
  }
}

export function render() {
  renderer.render(scene, camera);
}

// CSS3DRenderer (DOM elements placed in 3D), drawn as perspective quads on a transparent frame.
import * as THREE from 'three';
import { CSS3DRenderer, CSS3DObject } from 'three/addons/renderers/CSS3DRenderer.js';

let renderer, scene, camera;

export async function setup(api) {
  scene = new THREE.Scene();
  camera = new THREE.PerspectiveCamera(45, api.width / api.height, 1, 5000);
  camera.position.z = 800;
  renderer = new CSS3DRenderer();
  renderer.setSize(api.width, api.height);
  const el = document.createElement('div');
  el.textContent = 'Hello';
  scene.add(new CSS3DObject(el));
}

export function render(frame, api) {
  renderer.render(scene, camera);
}

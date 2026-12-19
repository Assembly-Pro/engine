// CSS2DRenderer labels over a WebGPU scene: DOM elements, drawn over the frame by the engine.
import * as THREE from 'three';
import { CSS2DRenderer, CSS2DObject } from 'three/addons/renderers/CSS2DRenderer.js';

let renderer, labelRenderer, scene, camera;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  camera = new THREE.PerspectiveCamera(45, api.width / api.height, 0.1, 100);
  camera.position.z = 5;
  const box = new THREE.Mesh(new THREE.BoxGeometry(), new THREE.MeshNormalMaterial());
  scene.add(box);
  labelRenderer = new CSS2DRenderer();
  labelRenderer.setSize(api.width, api.height);
  const div = document.createElement('div');
  div.textContent = 'Box';
  box.add(new CSS2DObject(div));
}

export function render(frame, api) {
  renderer.render(scene, camera);
  labelRenderer.render(scene, camera);
}

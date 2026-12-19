// OrbitControls attached to the renderer's canvas, with damping + autoRotate, as nearly every
// example and AI-generated scene does. Must not crash headless (no pointer events ever arrive).
import * as THREE from 'three';
import { OrbitControls } from 'three/addons/controls/OrbitControls.js';

let renderer, scene, camera, controls;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  scene.background = new THREE.Color(0x303040);
  camera = new THREE.PerspectiveCamera(45, api.width / api.height, 0.1, 100);
  camera.position.set(4, 3, 5);
  controls = new OrbitControls(camera, renderer.domElement);
  controls.enableDamping = true;
  controls.autoRotate = true;
  controls.target.set(0, 0.5, 0);
  controls.update();
  scene.add(new THREE.Mesh(new THREE.BoxGeometry(1, 1, 1), new THREE.MeshNormalMaterial()));
  scene.add(new THREE.GridHelper(10, 10));
  scene.add(new THREE.AxesHelper(2));
}

export function render(frame, api) {
  controls.update(1 / api.fps);
  renderer.render(scene, camera);
}

// WebGLRenderer-only code (the default in most tutorials and AI output), unmodified: no
// renderer.init() anywhere. WebGLRenderer is a WebGPURenderer that initializes itself.
import * as THREE from 'three';

let renderer, scene, camera;

export async function setup(api) {
  renderer = new THREE.WebGLRenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  scene = new THREE.Scene();
  camera = new THREE.PerspectiveCamera(45, api.width / api.height, 0.1, 100);
  camera.position.z = 3;
  scene.add(new THREE.Mesh(new THREE.BoxGeometry(), new THREE.MeshNormalMaterial()));
}

export function render(frame, api) {
  renderer.render(scene, camera);
}

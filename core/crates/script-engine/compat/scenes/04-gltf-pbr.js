// PBR glTF (textured) with image-based lighting and a turntable, like most product/AI skills do.
import * as THREE from 'three';
import { RoomEnvironment } from 'three/addons/environments/RoomEnvironment.js';
import { loadGLTF } from 'appa/gltf';

let renderer, scene, camera, model;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true, alpha: true });
  renderer.setSize(api.width, api.height, false);
  renderer.setClearColor(0x000000, 0);
  renderer.toneMapping = THREE.ACESFilmicToneMapping;
  await renderer.init();

  scene = new THREE.Scene();
  scene.environment = new THREE.PMREMGenerator(renderer).fromScene(new RoomEnvironment(), 0.04).texture;
  const gltf = await loadGLTF(api, 'Avocado.glb');
  model = gltf.scene;
  const box = new THREE.Box3().setFromObject(model);
  const size = box.getSize(new THREE.Vector3()).length();
  model.position.sub(box.getCenter(new THREE.Vector3()));
  const pivot = new THREE.Group();
  pivot.add(model);
  scene.add(pivot);
  model = pivot;
  camera = new THREE.PerspectiveCamera(35, api.width / api.height, size / 100, size * 10);
  camera.position.set(0, size * 0.3, size * 1.3);
  camera.lookAt(0, 0, 0);
}

export function render(frame, api) {
  model.rotation.y = api.time;
  renderer.render(scene, camera);
}

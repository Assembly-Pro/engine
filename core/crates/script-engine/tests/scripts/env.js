// A mirror-like metal sphere lit ONLY by an environment map (controls.url via HDRLoader,
// RGBELoader or EXRLoader per controls.loader; 'none' = no environment, so it renders black).
import * as THREE from 'three';
import { HDRLoader } from 'three/addons/loaders/HDRLoader.js';
import { RGBELoader } from 'three/addons/loaders/RGBELoader.js';
import { EXRLoader } from 'three/addons/loaders/EXRLoader.js';
import { makeRenderer } from './common.js';

export const controls = { url: '', loader: 'hdr' };
let renderer, scene, camera;

export async function setup(api) {
  renderer = await makeRenderer(api);
  scene = new THREE.Scene();
  const Loader = { hdr: HDRLoader, rgbe: RGBELoader, exr: EXRLoader }[api.controls.loader];
  if (Loader) {
    const env = await new Loader().loadAsync(api.controls.url);
    env.mapping = THREE.EquirectangularReflectionMapping;
    scene.environment = env;
  }
  const mat = new THREE.MeshStandardMaterial({ color: 0xffffff, metalness: 1, roughness: 0.2 });
  scene.add(new THREE.Mesh(new THREE.SphereGeometry(1, 64, 32), mat));
  camera = new THREE.PerspectiveCamera(30, api.width / api.height, 0.1, 100);
  camera.position.set(0, 0, 5);
}

export function render() {
  renderer.render(scene, camera);
}

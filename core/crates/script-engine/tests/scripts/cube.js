// CubeTextureLoader: the checker on all six faces as the background, seen from inside.
import * as THREE from 'three';
import { makeRenderer } from './common.js';

let renderer, scene, camera;

export async function setup(api) {
  renderer = await makeRenderer(api);
  scene = new THREE.Scene();
  scene.background = await new THREE.CubeTextureLoader().setPath('textures/').loadAsync(Array(6).fill('checker.png'));
  camera = new THREE.PerspectiveCamera(60, api.width / api.height, 0.1, 10);
}

export function render() {
  renderer.render(scene, camera);
}

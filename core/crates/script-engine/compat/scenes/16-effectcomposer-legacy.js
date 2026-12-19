// Legacy (WebGL) post-processing: EffectComposer + RenderPass + UnrealBloomPass. Very common in
// existing code and AI output; the engine maps the passes onto RenderPipeline + BloomNode.
import * as THREE from 'three';
import { EffectComposer } from 'three/addons/postprocessing/EffectComposer.js';
import { RenderPass } from 'three/addons/postprocessing/RenderPass.js';
import { UnrealBloomPass } from 'three/addons/postprocessing/UnrealBloomPass.js';

let renderer, scene, camera, composer;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  camera = new THREE.PerspectiveCamera(45, api.width / api.height, 0.1, 100);
  camera.position.z = 5;
  scene.add(new THREE.Mesh(new THREE.TorusGeometry(1, 0.3, 32, 64), new THREE.MeshBasicMaterial({ color: 0xff44aa })));
  composer = new EffectComposer(renderer);
  composer.addPass(new RenderPass(scene, camera));
  composer.addPass(new UnrealBloomPass(new THREE.Vector2(api.width, api.height), 1.5, 0.4, 0.1));
}

export function render(frame, api) {
  composer.render();
}

// WebGPU post-processing: RenderPipeline + scene pass + BloomNode (three's own webgpu_postprocessing_bloom pattern).
import * as THREE from 'three';
import { pass } from 'three/tsl';
import { bloom } from 'three/addons/tsl/display/BloomNode.js';

let renderer, scene, camera, pipeline, knot;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  renderer.toneMapping = THREE.ACESFilmicToneMapping;
  await renderer.init();
  scene = new THREE.Scene();
  camera = new THREE.PerspectiveCamera(45, api.width / api.height, 0.1, 100);
  camera.position.set(0, 0, 8);
  knot = new THREE.Mesh(new THREE.TorusKnotGeometry(1.4, 0.35, 160, 24), new THREE.MeshStandardMaterial({ color: 0x111111, emissive: 0x33ccff, emissiveIntensity: 3 }));
  scene.add(knot);
  for (let i = 0; i < 6; i++) {
    const s = new THREE.Mesh(new THREE.SphereGeometry(0.2), new THREE.MeshBasicMaterial({ color: new THREE.Color().setHSL(i / 6, 1, 0.6).multiplyScalar(4) }));
    s.position.set(Math.cos(i) * 3.2, Math.sin(i) * 2, 0);
    scene.add(s);
  }
  scene.add(new THREE.AmbientLight(0xffffff, 0.5));

  pipeline = new THREE.RenderPipeline(renderer);
  const scenePass = pass(scene, camera);
  const color = scenePass.getTextureNode('output');
  pipeline.outputNode = color.add(bloom(color, 1.2, 0.4, 0.1));
}

export function render(frame, api) {
  knot.rotation.set(api.time * 0.5, api.time, 0);
  pipeline.render();
}

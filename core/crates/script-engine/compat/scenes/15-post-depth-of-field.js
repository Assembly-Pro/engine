// WebGPU post-processing: depth of field from the scene pass's viewZ (three's webgpu_postprocessing_dof pattern).
import * as THREE from 'three';
import { pass, uniform } from 'three/tsl';
import { dof } from 'three/addons/tsl/display/DepthOfFieldNode.js';

let renderer, scene, camera, pipeline, focus;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  scene.background = new THREE.Color(0x87a0b8);
  camera = new THREE.PerspectiveCamera(50, api.width / api.height, 0.1, 100);
  camera.position.set(0, 1, 6);
  camera.lookAt(0, 0, -5);
  const geo = new THREE.BoxGeometry(0.8, 0.8, 0.8);
  for (let i = 0; i < 12; i++) {
    const m = new THREE.Mesh(geo, new THREE.MeshStandardMaterial({ color: new THREE.Color().setHSL(i / 12, 0.6, 0.5) }));
    m.position.set((i % 3) * 1.6 - 1.6, 0, -i * 1.5 + 2);
    scene.add(m);
  }
  scene.add(new THREE.HemisphereLight(0xffffff, 0x444444, 2));

  focus = uniform(6);
  pipeline = new THREE.RenderPipeline(renderer);
  const scenePass = pass(scene, camera);
  pipeline.outputNode = dof(scenePass.getTextureNode(), scenePass.getViewZNode(), focus, uniform(2), uniform(2));
}

export function render(frame, api) {
  focus.value = 4 + (frame / 30) * 8;
  pipeline.render();
}

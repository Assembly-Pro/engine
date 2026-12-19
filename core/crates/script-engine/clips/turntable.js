// Product turntable: a glTF model from the project spins on a fixed camera.
import * as THREE from 'three';
import { loadGLTF } from 'appa/gltf';

export const controls = {
  model: { type: 'file', default: 'Avocado.glb', accept: ['glb'], label: 'Model' },
  turns: { type: 'number', default: 1, min: -5, max: 5, step: 0.25, label: 'Turns per clip' },
  height: { type: 'number', default: 0.25, min: -1, max: 1, label: 'Camera height' },
  light: { type: 'color', default: '#ffffff', label: 'Key light' },
};

let renderer, scene, camera, pivot, key, size;

export async function setup(ctx) {
  renderer = new THREE.WebGPURenderer({ canvas: ctx.canvas, antialias: true });
  await renderer.init();
  scene = new THREE.Scene();

  const gltf = await loadGLTF(ctx, ctx.controls.model);
  const model = gltf.scene;
  // Center the model on its pivot so it spins in place.
  const box = new THREE.Box3().setFromObject(model);
  size = box.getSize(new THREE.Vector3()).length();
  model.position.sub(box.getCenter(new THREE.Vector3()));
  pivot = new THREE.Group();
  pivot.add(model);
  scene.add(pivot);

  scene.add(new THREE.HemisphereLight(0xffffff, 0x445566, 1.2));
  key = new THREE.DirectionalLight(0xffffff, 2.5);
  key.position.set(1, 2, 1.5).multiplyScalar(size);
  scene.add(key);

  camera = new THREE.PerspectiveCamera(30, ctx.aspect, size / 100, size * 10);
}

export function render(frame, ctx) {
  const t = ctx.durationFrames > 1 ? frame / (ctx.durationFrames - 1) : 0;
  pivot.rotation.y = t * ctx.controls.turns * Math.PI * 2;
  key.color.set(ctx.controls.light);
  const r = size * 1.6;
  camera.position.set(0, r * ctx.controls.height, r);
  camera.lookAt(0, 0, 0);
  renderer.render(scene, camera);
}

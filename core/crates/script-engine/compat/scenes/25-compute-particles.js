// TSL compute shader: 50k particles whose positions are written by a compute pass each frame
// (instancedArray + Fn().compute()), the WebGPU-only feature people pick WebGPURenderer for.
import * as THREE from 'three';
import { Fn, instancedArray, instanceIndex, uniform, vec3, sin, cos, float, hash } from 'three/tsl';

let renderer, scene, camera, update, t;
const COUNT = 50000;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  camera = new THREE.PerspectiveCamera(50, api.width / api.height, 0.1, 100);
  camera.position.set(0, 0, 6);
  const positions = instancedArray(COUNT, 'vec3');
  t = uniform(0);
  update = Fn(() => {
    const i = float(instanceIndex);
    const r = hash(instanceIndex).mul(2).add(0.5);
    const a = i.mul(0.001).add(t.mul(hash(instanceIndex.add(7)).add(0.2)));
    positions.element(instanceIndex).assign(vec3(cos(a).mul(r), sin(a.mul(3)).mul(0.3), sin(a).mul(r)));
  })().compute(COUNT);
  const mat = new THREE.SpriteNodeMaterial({ color: 0x88ccff, blending: THREE.AdditiveBlending, depthWrite: false });
  mat.positionNode = positions.toAttribute();
  mat.scaleNode = float(0.02);
  const sprites = new THREE.Sprite(mat);
  sprites.count = COUNT;
  scene.add(sprites);
}

export function render(frame, api) {
  t.value = api.time;
  renderer.compute(update);
  renderer.render(scene, camera);
}

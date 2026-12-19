// glTF animation clips played through AnimationMixer. The GLB (a pyramid with rotation +
// translation + scale channels) is built in memory so the corpus needs no extra asset file;
// it goes through the real GLTFLoader.parse path. Time is set from the frame (mixer.setTime),
// which is what the "render is a function of frame" contract needs.
import * as THREE from 'three';
import { GLTFLoader } from 'three/addons/loaders/GLTFLoader.js';

let renderer, scene, camera, mixer;

function buildAnimatedGlb() {
  const pos = new Float32Array([0, 1, 0, -1, -1, -1, 1, -1, -1, 1, -1, 1, -1, -1, 1]);
  const idx = new Uint16Array([0, 2, 1, 0, 3, 2, 0, 4, 3, 0, 1, 4, 1, 2, 3, 1, 3, 4]);
  const times = new Float32Array([0, 1, 2]);
  const s = Math.SQRT1_2;
  const rot = new Float32Array([0, 0, 0, 1, 0, s, 0, s, 0, 1, 0, 0]);
  const trans = new Float32Array([-1.5, 0, 0, 1.5, 0.5, 0, -1.5, 0, 0]);
  const scale = new Float32Array([1, 1, 1, 0.5, 1.5, 0.5, 1, 1, 1]);
  const parts = [pos, idx, times, rot, trans, scale];
  const offsets = [];
  let len = 0;
  for (const p of parts) {
    offsets.push(len);
    len += Math.ceil(p.byteLength / 4) * 4;
  }
  const bin = new Uint8Array(len);
  parts.forEach((p, i) => bin.set(new Uint8Array(p.buffer), offsets[i]));
  const view = (i, target) => ({ buffer: 0, byteOffset: offsets[i], byteLength: parts[i].byteLength, ...(target ? { target } : {}) });
  const json = {
    asset: { version: '2.0' },
    scene: 0,
    scenes: [{ nodes: [0] }],
    nodes: [{ name: 'Pyramid', mesh: 0 }],
    meshes: [{ primitives: [{ attributes: { POSITION: 0 }, indices: 1, material: 0 }] }],
    materials: [{ pbrMetallicRoughness: { baseColorFactor: [1, 0.6, 0.1, 1], metallicFactor: 0, roughnessFactor: 0.5 } }],
    buffers: [{ byteLength: len }],
    bufferViews: [view(0, 34962), view(1, 34963), view(2), view(3), view(4), view(5)],
    accessors: [
      { bufferView: 0, componentType: 5126, count: 5, type: 'VEC3', min: [-1, -1, -1], max: [1, 1, 1] },
      { bufferView: 1, componentType: 5123, count: 18, type: 'SCALAR' },
      { bufferView: 2, componentType: 5126, count: 3, type: 'SCALAR', min: [0], max: [2] },
      { bufferView: 3, componentType: 5126, count: 3, type: 'VEC4' },
      { bufferView: 4, componentType: 5126, count: 3, type: 'VEC3' },
      { bufferView: 5, componentType: 5126, count: 3, type: 'VEC3' },
    ],
    animations: [{
      name: 'Dance',
      samplers: [{ input: 2, output: 3 }, { input: 2, output: 4 }, { input: 2, output: 5 }],
      channels: [
        { sampler: 0, target: { node: 0, path: 'rotation' } },
        { sampler: 1, target: { node: 0, path: 'translation' } },
        { sampler: 2, target: { node: 0, path: 'scale' } },
      ],
    }],
  };
  let jsonBytes = new TextEncoder().encode(JSON.stringify(json));
  const jsonLen = Math.ceil(jsonBytes.length / 4) * 4;
  const total = 12 + 8 + jsonLen + 8 + len;
  const glb = new Uint8Array(total);
  const dv = new DataView(glb.buffer);
  dv.setUint32(0, 0x46546c67, true);
  dv.setUint32(4, 2, true);
  dv.setUint32(8, total, true);
  dv.setUint32(12, jsonLen, true);
  dv.setUint32(16, 0x4e4f534a, true);
  glb.fill(0x20, 20, 20 + jsonLen);
  glb.set(jsonBytes, 20);
  dv.setUint32(20 + jsonLen, len, true);
  dv.setUint32(24 + jsonLen, 0x004e4942, true);
  glb.set(bin, 28 + jsonLen);
  return glb.buffer;
}

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  scene.background = new THREE.Color(0x223344);
  camera = new THREE.PerspectiveCamera(45, api.width / api.height, 0.1, 100);
  camera.position.set(0, 1.5, 6);
  camera.lookAt(0, 0, 0);
  scene.add(new THREE.HemisphereLight(0xffffff, 0x223344, 1.5));
  const d = new THREE.DirectionalLight(0xffffff, 2);
  d.position.set(3, 5, 4);
  scene.add(d);

  const gltf = await new Promise((res, rej) => new GLTFLoader().parse(buildAnimatedGlb(), '', res, rej));
  scene.add(gltf.scene);
  if (gltf.animations.length !== 1) throw new Error(`expected 1 clip, got ${gltf.animations.length}`);
  mixer = new THREE.AnimationMixer(gltf.scene);
  mixer.clipAction(gltf.animations[0]).play();
}

export function render(frame, api) {
  mixer.setTime(api.time % 2);
  renderer.render(scene, camera);
}

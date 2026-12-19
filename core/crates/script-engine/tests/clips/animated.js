// Determinism probe: a glTF with node animations (played with mixer.setTime), a TSL shader
// driven by `time`, a THREE.Clock, Date/performance, Math.random, a timer and rAF.
// Every frame must come out identical whatever order frames are rendered in.
import * as THREE from 'three';
import { GLTFLoader } from 'three/addons/loaders/GLTFLoader.js';

const { time, deltaTime, sin, vec3 } = THREE.TSL;

export const controls = { spin: 1 };

let renderer, scene, camera, mixer, clock, wobble;

export async function setup(ctx) {
  renderer = new THREE.WebGPURenderer({ canvas: ctx.canvas });
  await renderer.init();
  scene = new THREE.Scene();
  camera = new THREE.PerspectiveCamera(40, ctx.aspect, 0.1, 100);
  camera.position.set(0, 1, 9);
  camera.lookAt(0, 0, 0);
  scene.add(new THREE.HemisphereLight(0xffffff, 0x334455, 1.5));

  const gltf = await new Promise((ok, fail) => new GLTFLoader().parse(animatedGlb(), '', ok, fail));
  scene.add(gltf.scene);
  mixer = new THREE.AnimationMixer(gltf.scene);
  mixer.clipAction(gltf.animations[0]).play();

  // Time-based shader: color pulses with TSL `time`; green shows `deltaTime` (one frame = 0.4).
  const mat = new THREE.MeshBasicNodeMaterial();
  mat.colorNode = vec3(sin(time.mul(3)).mul(0.5).add(0.5), deltaTime.mul(ctx.fps * 0.4).clamp(0, 1), sin(time.mul(1.7)).mul(0.5).add(0.5));
  wobble = new THREE.Mesh(new THREE.SphereGeometry(0.8, 24, 16), mat);
  scene.add(wobble);

  clock = new THREE.Clock();
  // A setup-time timer must fire inside setup's call (delay 0) and be deterministic.
  await new Promise((r) => setTimeout(r, 0));
  requestAnimationFrame(() => {}); // must not leak state into frames
}

export async function render(frame, ctx) {
  mixer.setTime(ctx.time);
  const t = clock.getElapsedTime();
  const d = (Date.now() - Date.UTC(2026, 0, 1)) / 1000;
  wobble.position.set(Math.sin(t * 2) * 2, Math.cos(d) * 0.5, Math.random() * 0.2);
  wobble.rotation.y = performance.now() / 1000 * ctx.controls.spin;
  await new Promise((r) => setTimeout(r, 0)); // a frame-time timer resolves within this frame
  renderer.render(scene, camera);
}

// A tiny GLB: one cube node with a rotation + translation animation over 2 s (LINEAR).
function animatedGlb() {
  const P = [], N = [], I = [];
  const faces = [[0, 1], [0, -1], [1, 1], [1, -1], [2, 1], [2, -1]];
  for (const [axis, s] of faces) {
    const u = (axis + 1) % 3, v = (axis + 2) % 3, base = P.length / 3;
    for (const [a, b] of [[-1, -1], [1, -1], [1, 1], [-1, 1]]) {
      const p = [0, 0, 0], n = [0, 0, 0];
      p[axis] = s; p[u] = a * s; p[v] = b; n[axis] = s;
      P.push(...p.map((x) => x * 0.6)); N.push(...n);
    }
    I.push(base, base + 1, base + 2, base, base + 2, base + 3);
  }
  const times = [0, 0.5, 1, 1.5, 2];
  const rot = [];
  for (const t of times) { const a = t * Math.PI / 2; rot.push(0, Math.sin(a), 0, Math.cos(a)); }
  const tr = [0, 0, 0, 1.5, 0.5, 0, 0, 1, 0, -1.5, 0.5, 0, 0, 0, 0];
  const parts = [new Float32Array(P), new Float32Array(N), new Uint16Array(I), new Float32Array(times), new Float32Array(rot), new Float32Array(tr)];
  const views = [], chunks = [];
  let off = 0;
  for (const a of parts) {
    const bytes = new Uint8Array(a.buffer);
    const pad = (4 - (bytes.length % 4)) % 4;
    views.push({ buffer: 0, byteOffset: off, byteLength: bytes.length });
    chunks.push(bytes, new Uint8Array(pad));
    off += bytes.length + pad;
  }
  const json = {
    asset: { version: '2.0' },
    scene: 0,
    scenes: [{ nodes: [0] }],
    nodes: [{ mesh: 0 }],
    meshes: [{ primitives: [{ attributes: { POSITION: 0, NORMAL: 1 }, indices: 2, material: 0 }] }],
    materials: [{ pbrMetallicRoughness: { baseColorFactor: [0.9, 0.5, 0.2, 1], metallicFactor: 0 } }],
    buffers: [{ byteLength: off }],
    bufferViews: views,
    accessors: [
      { bufferView: 0, componentType: 5126, count: 24, type: 'VEC3', min: [-0.6, -0.6, -0.6], max: [0.6, 0.6, 0.6] },
      { bufferView: 1, componentType: 5126, count: 24, type: 'VEC3' },
      { bufferView: 2, componentType: 5123, count: 36, type: 'SCALAR' },
      { bufferView: 3, componentType: 5126, count: 5, type: 'SCALAR', min: [0], max: [2] },
      { bufferView: 4, componentType: 5126, count: 5, type: 'VEC4' },
      { bufferView: 5, componentType: 5126, count: 5, type: 'VEC3' },
    ],
    animations: [{
      samplers: [{ input: 3, output: 4, interpolation: 'LINEAR' }, { input: 3, output: 5, interpolation: 'LINEAR' }],
      channels: [{ sampler: 0, target: { node: 0, path: 'rotation' } }, { sampler: 1, target: { node: 0, path: 'translation' } }],
    }],
  };
  let jsonBytes = new TextEncoder().encode(JSON.stringify(json));
  const jpad = (4 - (jsonBytes.length % 4)) % 4;
  const total = 12 + 8 + jsonBytes.length + jpad + 8 + off;
  const out = new Uint8Array(total);
  const dv = new DataView(out.buffer);
  dv.setUint32(0, 0x46546c67, true); dv.setUint32(4, 2, true); dv.setUint32(8, total, true);
  dv.setUint32(12, jsonBytes.length + jpad, true); dv.setUint32(16, 0x4e4f534a, true);
  out.set(jsonBytes, 20); out.fill(0x20, 20 + jsonBytes.length, 20 + jsonBytes.length + jpad);
  let p = 20 + jsonBytes.length + jpad;
  dv.setUint32(p, off, true); dv.setUint32(p + 4, 0x004e4942, true); p += 8;
  for (const c of chunks) { out.set(c, p); p += c.length; }
  return out.buffer;
}

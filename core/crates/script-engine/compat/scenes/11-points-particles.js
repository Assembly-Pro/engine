// 3D point-cloud particles: Points + PointsMaterial with vertex colors and size attenuation,
// a seeded galaxy (Math.random is frame-seeded by the engine).
import * as THREE from 'three';

let renderer, scene, camera, points;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  camera = new THREE.PerspectiveCamera(60, api.width / api.height, 0.1, 100);
  camera.position.set(0, 4, 8);
  camera.lookAt(0, 0, 0);
  const N = 20000;
  const pos = new Float32Array(N * 3), col = new Float32Array(N * 3);
  const inner = new THREE.Color(0xff6030), outer = new THREE.Color(0x1b3984), c = new THREE.Color();
  for (let i = 0; i < N; i++) {
    const r = Math.random() * 5;
    const branch = ((i % 3) / 3) * Math.PI * 2;
    const spin = r * 1.2;
    const jitter = () => Math.pow(Math.random(), 3) * (Math.random() < 0.5 ? 1 : -1) * 0.4 * r;
    pos[i * 3] = Math.cos(branch + spin) * r + jitter();
    pos[i * 3 + 1] = jitter() * 0.5;
    pos[i * 3 + 2] = Math.sin(branch + spin) * r + jitter();
    c.copy(inner).lerp(outer, r / 5);
    col.set([c.r, c.g, c.b], i * 3);
  }
  const geo = new THREE.BufferGeometry();
  geo.setAttribute('position', new THREE.BufferAttribute(pos, 3));
  geo.setAttribute('color', new THREE.BufferAttribute(col, 3));
  points = new THREE.Points(geo, new THREE.PointsMaterial({ size: 0.03, sizeAttenuation: true, vertexColors: true, depthWrite: false, blending: THREE.AdditiveBlending }));
  scene.add(points);
}

export function render(frame, api) {
  points.rotation.y = api.time * 0.2;
  renderer.render(scene, camera);
}

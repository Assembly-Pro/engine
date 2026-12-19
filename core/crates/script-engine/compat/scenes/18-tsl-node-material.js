// TSL node materials: animated color + vertex displacement written in TSL (the WebGPU-native way
// to write custom shaders), with the built-in `time` node.
import * as THREE from 'three';
import { color, mix, sin, time, positionLocal, normalLocal, uv, vec3, mx_noise_float } from 'three/tsl';

let renderer, scene, camera, mesh;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  scene.background = new THREE.Color(0x0b0b12);
  camera = new THREE.PerspectiveCamera(45, api.width / api.height, 0.1, 100);
  camera.position.z = 5;

  const mat = new THREE.MeshStandardNodeMaterial({ roughness: 0.4 });
  const n = mx_noise_float(positionLocal.mul(2).add(vec3(0, time, 0)));
  mat.positionNode = positionLocal.add(normalLocal.mul(n.mul(0.25)));
  mat.colorNode = mix(color(0x2244ff), color(0xff3388), sin(uv().y.mul(10).add(time.mul(2))).mul(0.5).add(0.5));
  mesh = new THREE.Mesh(new THREE.IcosahedronGeometry(1.4, 64), mat);
  scene.add(mesh);
  scene.add(new THREE.HemisphereLight(0xffffff, 0x222222, 1.5));
  const d = new THREE.DirectionalLight(0xffffff, 2);
  d.position.set(2, 2, 3);
  scene.add(d);
}

export function render(frame, api) {
  mesh.rotation.y = api.time * 0.3;
  renderer.render(scene, camera);
}

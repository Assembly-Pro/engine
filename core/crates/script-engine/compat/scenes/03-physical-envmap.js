// MeshPhysicalMaterial (clearcoat, transmission, iridescence, sheen) lit by RoomEnvironment via PMREM,
// ACES tone mapping. The standard "product shot" setup.
import * as THREE from 'three';
import { RoomEnvironment } from 'three/addons/environments/RoomEnvironment.js';

let renderer, scene, camera, meshes = [];

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  renderer.toneMapping = THREE.ACESFilmicToneMapping;
  renderer.toneMappingExposure = 1.0;
  await renderer.init();

  scene = new THREE.Scene();
  const pmrem = new THREE.PMREMGenerator(renderer);
  scene.environment = pmrem.fromScene(new RoomEnvironment(), 0.04).texture;
  scene.background = new THREE.Color(0x404850);
  camera = new THREE.PerspectiveCamera(40, api.width / api.height, 0.1, 100);
  camera.position.set(0, 0.5, 7);

  const geo = new THREE.SphereGeometry(0.8, 64, 32);
  const mats = [
    new THREE.MeshPhysicalMaterial({ color: 0xaa2222, clearcoat: 1, clearcoatRoughness: 0.05, roughness: 0.5 }),
    new THREE.MeshPhysicalMaterial({ color: 0xffffff, transmission: 1, thickness: 0.5, roughness: 0.05, ior: 1.5 }),
    new THREE.MeshPhysicalMaterial({ color: 0x222222, metalness: 1, roughness: 0.15, iridescence: 1 }),
    new THREE.MeshPhysicalMaterial({ color: 0x3355aa, sheen: 1, sheenColor: new THREE.Color(0xffccff), roughness: 0.8 }),
  ];
  mats.forEach((m, i) => {
    const mesh = new THREE.Mesh(geo, m);
    mesh.position.x = i * 2 - 3;
    scene.add(mesh);
    meshes.push(mesh);
  });
  const back = new THREE.Mesh(new THREE.BoxGeometry(10, 0.3, 0.3), new THREE.MeshStandardMaterial({ color: 0xffcc00 }));
  back.position.set(0, 0, -2);
  scene.add(back);
}

export function render(frame, api) {
  meshes.forEach((m) => (m.rotation.y = api.time * 0.5));
  renderer.render(scene, camera);
}

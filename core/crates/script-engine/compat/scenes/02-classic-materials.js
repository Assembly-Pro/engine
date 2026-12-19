// The classic material zoo: Basic, Lambert, Phong, Toon, Normal, Standard, wireframe.
import * as THREE from 'three';

let renderer, scene, camera, group;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();

  scene = new THREE.Scene();
  scene.background = new THREE.Color(0x111111);
  camera = new THREE.PerspectiveCamera(40, api.width / api.height, 0.1, 100);
  camera.position.set(0, 0, 10);

  const mats = [
    new THREE.MeshBasicMaterial({ color: 0xff0000 }),
    new THREE.MeshLambertMaterial({ color: 0x00ff00 }),
    new THREE.MeshPhongMaterial({ color: 0x0088ff, shininess: 80, specular: 0xffffff }),
    new THREE.MeshToonMaterial({ color: 0xffaa00 }),
    new THREE.MeshNormalMaterial(),
    new THREE.MeshStandardMaterial({ color: 0xffffff, wireframe: true }),
  ];
  group = new THREE.Group();
  const geo = new THREE.TorusKnotGeometry(0.6, 0.2, 100, 16);
  mats.forEach((m, i) => {
    const mesh = new THREE.Mesh(geo, m);
    mesh.position.set((i % 3) * 2.6 - 2.6, i < 3 ? 1.3 : -1.3, 0);
    group.add(mesh);
  });
  scene.add(group);
  scene.add(new THREE.HemisphereLight(0xffffff, 0x333344, 1));
  const d = new THREE.DirectionalLight(0xffffff, 2);
  d.position.set(2, 3, 4);
  scene.add(d);
}

export function render(frame, api) {
  group.children.forEach((m) => (m.rotation.y = api.time));
  renderer.render(scene, camera);
}

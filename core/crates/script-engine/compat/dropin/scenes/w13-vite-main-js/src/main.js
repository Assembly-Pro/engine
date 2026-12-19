import * as THREE from 'three';
import { OrbitControls } from 'three/addons/controls/OrbitControls.js';

const container = document.getElementById('app');

const scene = new THREE.Scene();
scene.background = new THREE.Color(0x87ceeb);
scene.fog = new THREE.Fog(0x87ceeb, 30, 70);

const camera = new THREE.PerspectiveCamera(45, container.clientWidth / container.clientHeight, 0.1, 200);
camera.position.set(18, 14, 22);

const renderer = new THREE.WebGLRenderer({ antialias: true });
renderer.setPixelRatio(window.devicePixelRatio);
renderer.setSize(container.clientWidth, container.clientHeight);
renderer.shadowMap.enabled = true;
container.appendChild(renderer.domElement);

const controls = new OrbitControls(camera, renderer.domElement);
controls.enableDamping = true;
controls.autoRotate = true;
controls.autoRotateSpeed = 1.0;

// island
const islandGeo = new THREE.CylinderGeometry(8, 10, 2, 9, 1);
const island = new THREE.Mesh(islandGeo, new THREE.MeshStandardMaterial({ color: 0x7cb342, flatShading: true }));
island.receiveShadow = true;
scene.add(island);

// water
const water = new THREE.Mesh(new THREE.CircleGeometry(60, 48), new THREE.MeshStandardMaterial({ color: 0x1e88e5, transparent: true, opacity: 0.85 }));
water.rotation.x = -Math.PI / 2;
water.position.y = -0.6;
scene.add(water);

// trees
function makeTree(x, z, s) {
  const tree = new THREE.Group();
  const trunk = new THREE.Mesh(new THREE.CylinderGeometry(0.15 * s, 0.2 * s, 1 * s, 6), new THREE.MeshStandardMaterial({ color: 0x8d6e63, flatShading: true }));
  trunk.position.y = 0.5 * s;
  const crown = new THREE.Mesh(new THREE.ConeGeometry(0.8 * s, 2 * s, 7), new THREE.MeshStandardMaterial({ color: 0x2e7d32, flatShading: true }));
  crown.position.y = 2 * s;
  trunk.castShadow = crown.castShadow = true;
  tree.add(trunk, crown);
  tree.position.set(x, 1, z);
  scene.add(tree);
}
for (let i = 0; i < 18; i++) {
  const a = (i / 18) * Math.PI * 2;
  const r = 3 + (i % 3) * 1.7;
  makeTree(Math.cos(a) * r, Math.sin(a) * r, 0.8 + (i % 4) * 0.2);
}

// clouds
const clouds = new THREE.Group();
for (let i = 0; i < 5; i++) {
  const cloud = new THREE.Group();
  for (let j = 0; j < 4; j++) {
    const puff = new THREE.Mesh(new THREE.IcosahedronGeometry(1 + (j % 2) * 0.4, 0), new THREE.MeshStandardMaterial({ color: 0xffffff, flatShading: true }));
    puff.position.set(j * 1.2, (j % 2) * 0.4, 0);
    cloud.add(puff);
  }
  cloud.position.set(Math.cos(i * 1.3) * 14, 8 + (i % 2), Math.sin(i * 1.3) * 14);
  clouds.add(cloud);
}
scene.add(clouds);

const sun = new THREE.DirectionalLight(0xfff2cc, 2.2);
sun.position.set(10, 20, 10);
sun.castShadow = true;
scene.add(sun, new THREE.HemisphereLight(0xbde0fe, 0x7cb342, 0.8));

const timer = new THREE.Clock();
renderer.setAnimationLoop(() => {
  const t = timer.getElapsedTime();
  clouds.rotation.y = t * 0.05;
  water.position.y = -0.6 + Math.sin(t) * 0.05;
  controls.update();
  renderer.render(scene, camera);
});

window.addEventListener('resize', () => {
  camera.aspect = container.clientWidth / container.clientHeight;
  camera.updateProjectionMatrix();
  renderer.setSize(container.clientWidth, container.clientHeight);
});

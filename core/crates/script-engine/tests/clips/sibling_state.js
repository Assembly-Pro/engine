// Pasted browser loop whose state lives in a sibling module (./state.js).
import * as THREE from 'three';
import { state } from './state.js';
const scene = new THREE.Scene();
const camera = new THREE.PerspectiveCamera(50, innerWidth / innerHeight, 0.1, 50);
camera.position.z = 4;
const renderer = new THREE.WebGPURenderer();
renderer.setSize(innerWidth, innerHeight);
document.body.appendChild(renderer.domElement);
const mesh = new THREE.Mesh(new THREE.BoxGeometry(), new THREE.MeshNormalMaterial());
scene.add(mesh);
function animate() {
  requestAnimationFrame(animate);
  state.angle += 0.1;
  mesh.rotation.y = state.angle;
  renderer.render(scene, camera);
}
animate();

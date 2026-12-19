// Pasted browser code, the way Claude Code writes an index.html <script type="module">: no
// setup/render exports. The scene is built at top level, OrbitControls damping + autoRotate,
// a Clock delta and `x += 0.01` state, and requestAnimationFrame(animate) kicked off by animate().
// Runs unmodified (sequential mode); only WebGLRenderer is swapped for WebGPURenderer.
import * as THREE from 'three';
import { OrbitControls } from 'three/addons/controls/OrbitControls.js';

const scene = new THREE.Scene();
scene.background = new THREE.Color(0x101018);
const camera = new THREE.PerspectiveCamera(60, window.innerWidth / window.innerHeight, 0.1, 100);
camera.position.set(0, 2, 6);

const renderer = new THREE.WebGPURenderer({ antialias: true });
renderer.setPixelRatio(Math.min(window.devicePixelRatio, 2));
renderer.setSize(window.innerWidth, window.innerHeight);
document.body.appendChild(renderer.domElement);

const controls = new OrbitControls(camera, renderer.domElement);
controls.enableDamping = true;
controls.autoRotate = true;
controls.autoRotateSpeed = 4;

scene.add(new THREE.AmbientLight(0xffffff, 0.4));
const sun = new THREE.DirectionalLight(0xffffff, 2);
sun.position.set(3, 5, 2);
scene.add(sun);

const knot = new THREE.Mesh(
  new THREE.TorusKnotGeometry(1, 0.32, 160, 24),
  new THREE.MeshStandardMaterial({ color: 0x44aaff, roughness: 0.3, metalness: 0.2 }),
);
scene.add(knot);
scene.add(new THREE.GridHelper(10, 20, 0x444466, 0x222233));

const clock = new THREE.Clock();
let hue = 0;

function animate() {
  requestAnimationFrame(animate);
  const dt = clock.getDelta();
  knot.rotation.x += dt * 0.8;
  knot.rotation.y += 0.01;
  hue = (hue + 0.002) % 1;
  knot.material.color.setHSL(hue, 0.7, 0.55);
  controls.update();
  renderer.render(scene, camera);
}
animate();

window.addEventListener('resize', () => {
  camera.aspect = window.innerWidth / window.innerHeight;
  camera.updateProjectionMatrix();
  renderer.setSize(window.innerWidth, window.innerHeight);
});

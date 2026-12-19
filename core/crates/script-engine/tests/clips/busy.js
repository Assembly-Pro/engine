// Pasted browser loop that is slow to start (~0.3 s of top-level work) and to step (~20 ms per
// frame): a replay from frame 0 is easy to see in the time a request takes.
import * as THREE from 'three';
let sink = 0;
const work = (n) => { for (let i = 0; i < n; i++) sink += Math.sin(i); };
work(3e7);
const scene = new THREE.Scene();
const camera = new THREE.PerspectiveCamera(50, innerWidth / innerHeight, 0.1, 50);
camera.position.z = 4;
const renderer = new THREE.WebGPURenderer();
renderer.setSize(innerWidth, innerHeight);
document.body.appendChild(renderer.domElement);
const mesh = new THREE.Mesh(new THREE.BoxGeometry(), new THREE.MeshNormalMaterial());
mesh.name = 'box';
scene.add(mesh);
function animate() {
  requestAnimationFrame(animate);
  work(2e6);
  mesh.rotation.y += 0.05;
  renderer.render(scene, camera);
}
animate();

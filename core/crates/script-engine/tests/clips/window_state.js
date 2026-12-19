// Pasted loop that keeps state on window (debug handle pattern / classic var-on-window).
import * as THREE from 'three';
window.ticks = window.ticks || 0;
const scene = new THREE.Scene();
const camera = new THREE.PerspectiveCamera(50, innerWidth / innerHeight, 0.1, 50);
camera.position.z = 4;
const renderer = new THREE.WebGPURenderer();
renderer.setSize(innerWidth, innerHeight);
document.body.appendChild(renderer.domElement);
const mesh = new THREE.Mesh(new THREE.BoxGeometry(), new THREE.MeshNormalMaterial());
scene.add(mesh);
renderer.setAnimationLoop(() => { window.ticks++; mesh.rotation.y = window.ticks * 0.1; renderer.render(scene, camera); });

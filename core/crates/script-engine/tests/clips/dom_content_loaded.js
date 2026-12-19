// Very common Claude Code shape: everything inside a DOMContentLoaded / load handler.
import * as THREE from 'three';
window.addEventListener('DOMContentLoaded', () => {
  const scene = new THREE.Scene();
  const camera = new THREE.PerspectiveCamera(50, innerWidth / innerHeight, 0.1, 50);
  camera.position.z = 4;
  const renderer = new THREE.WebGPURenderer();
  renderer.setSize(innerWidth, innerHeight);
  document.body.appendChild(renderer.domElement);
  const mesh = new THREE.Mesh(new THREE.BoxGeometry(), new THREE.MeshNormalMaterial());
  scene.add(mesh);
  renderer.setAnimationLoop(() => { mesh.rotation.y += 0.02; renderer.render(scene, camera); });
});

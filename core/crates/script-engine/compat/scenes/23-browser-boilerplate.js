// Copy-pasted browser boilerplate: the renderer makes its own canvas, window size,
// devicePixelRatio, appending the canvas to document.body, a resize listener, Clock-driven
// animation and setAnimationLoop. This is how most tutorials and AI answers start. The script
// only adapts the entry points (setup/render) and adds the WebGPU `await renderer.init()`.
import * as THREE from 'three';

let renderer, scene, camera, cube, clock;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ antialias: true });
  renderer.setPixelRatio(window.devicePixelRatio);
  renderer.setSize(window.innerWidth, window.innerHeight, false);
  document.body.appendChild(renderer.domElement);
  await renderer.init();
  scene = new THREE.Scene();
  scene.background = new THREE.Color(0x335533);
  camera = new THREE.PerspectiveCamera(75, window.innerWidth / window.innerHeight, 0.1, 1000);
  camera.position.z = 3;
  cube = new THREE.Mesh(new THREE.BoxGeometry(), new THREE.MeshNormalMaterial());
  scene.add(cube);
  clock = new THREE.Clock();
  window.addEventListener('resize', () => {
    camera.aspect = window.innerWidth / window.innerHeight;
    camera.updateProjectionMatrix();
    renderer.setSize(window.innerWidth, window.innerHeight);
  });
  renderer.setAnimationLoop(() => {
    cube.rotation.y = clock.getElapsedTime();
    renderer.render(scene, camera);
  });
}

export function render(frame, api) {
  // all drawing happens in the setAnimationLoop callback
}

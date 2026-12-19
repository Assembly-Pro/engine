// TextureLoader.load(url): the standard way to texture a mesh. It goes through ImageLoader, which
// creates a DOM <img>; the sandbox serves it from the project (here: texture.png next to the script).
import * as THREE from 'three';

let renderer, scene, camera;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  camera = new THREE.PerspectiveCamera(45, api.width / api.height, 0.1, 100);
  camera.position.z = 3;
  const tex = await new THREE.TextureLoader().loadAsync('texture.png');
  scene.add(new THREE.Mesh(new THREE.BoxGeometry(), new THREE.MeshBasicMaterial({ map: tex })));
}

export function render(frame, api) {
  renderer.render(scene, camera);
}

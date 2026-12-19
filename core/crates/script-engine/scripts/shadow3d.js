// Shadow-casting scene whose camera is NOT part of the scene (outline id `camera`), like many
// hand-written scripts: three renders the scene again through the light's (orthographic) shadow
// camera while drawing, which must not count as the shot.
import * as THREE from 'three';

let renderer, scene, camera;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, alpha: true, antialias: false });
  renderer.setPixelRatio(1);
  renderer.setSize(api.width, api.height, false);
  renderer.setClearColor(0x000000, 0);
  renderer.shadowMap.enabled = true;
  await renderer.init();

  scene = new THREE.Scene();
  const box = new THREE.Mesh(new THREE.BoxGeometry(1.4, 1.4, 1.4), new THREE.MeshStandardMaterial({ color: 0x3366ff }));
  box.name = 'Box';
  box.position.set(0, 0.7, 0);
  box.castShadow = true;
  const floor = new THREE.Mesh(new THREE.PlaneGeometry(10, 10), new THREE.MeshStandardMaterial({ color: 0xdddddd }));
  floor.name = 'Floor';
  floor.rotation.x = -Math.PI / 2;
  floor.receiveShadow = true;
  const sun = new THREE.DirectionalLight(0xffffff, 3);
  sun.name = 'Sun';
  sun.position.set(3, 6, 2);
  sun.castShadow = true;
  scene.add(box, floor, sun, new THREE.AmbientLight(0xffffff, 0.3));

  camera = new THREE.PerspectiveCamera(40, api.width / api.height, 0.1, 100);
}

export function render() {
  camera.position.set(0, 2, 7);
  camera.lookAt(0, 0.7, 0);
  renderer.render(scene, camera);
}

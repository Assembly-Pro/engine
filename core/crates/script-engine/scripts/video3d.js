// Footage test: a plane showing a host video (control `video`, '' = plain grey plane for timing). tilt = 0 fills the frame exactly (used by
// the frame-accuracy test); tilt > 0 swings it into a card in 3D.
import * as THREE from 'three';
import { videoTexture } from 'appa/video';

export const controls = { video: 'clip', tilt: 0 };
let renderer, scene, camera, card;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, alpha: true });
  renderer.setPixelRatio(1);
  renderer.setSize(api.width, api.height, false);
  renderer.setClearColor(0x000000, 0);
  await renderer.init();

  const fov = 35;
  const dist = 5;
  const h = 2 * dist * Math.tan(THREE.MathUtils.degToRad(fov / 2));
  camera = new THREE.PerspectiveCamera(fov, api.width / api.height, 0.1, 100);
  camera.position.set(0, 0, dist);

  const material = api.controls.video
    ? new THREE.MeshBasicMaterial({ map: videoTexture(api, api.controls.video) })
    : new THREE.MeshBasicMaterial({ color: 0x808080 });
  card = new THREE.Mesh(new THREE.PlaneGeometry((h * api.width) / api.height, h), material);
  scene = new THREE.Scene();
  scene.add(card);
  if (api.controls.tilt) card.scale.setScalar(0.6);
}

export function render(frame, api) {
  card.rotation.y = api.controls.tilt * Math.sin((frame / api.fps) * Math.PI);
  renderer.render(scene, camera);
}

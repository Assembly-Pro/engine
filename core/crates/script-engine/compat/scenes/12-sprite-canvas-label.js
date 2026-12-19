// Very common label pattern: draw text on a DOM <canvas>, wrap it in a CanvasTexture, show it on
// a Sprite. Needs document.createElement('canvas') + 2D text + uploading a canvas as a texture.
import * as THREE from 'three';

let renderer, scene, camera;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  scene.background = new THREE.Color(0x222222);
  camera = new THREE.PerspectiveCamera(45, api.width / api.height, 0.1, 100);
  camera.position.z = 5;

  const c = document.createElement('canvas');
  c.width = 256;
  c.height = 64;
  const ctx = c.getContext('2d');
  ctx.fillStyle = '#ffcc00';
  ctx.fillRect(0, 0, 256, 64);
  ctx.fillStyle = '#000000';
  ctx.font = 'bold 40px sans-serif';
  ctx.fillText('Label', 70, 46);
  const sprite = new THREE.Sprite(new THREE.SpriteMaterial({ map: new THREE.CanvasTexture(c) }));
  sprite.scale.set(2, 0.5, 1);
  scene.add(sprite);
}

export function render(frame, api) {
  renderer.render(scene, camera);
}

// Extruded 3D text from a typeface JSON (FontLoader + TextGeometry), the standard title-card pattern.
import * as THREE from 'three';
import { FontLoader } from 'three/addons/loaders/FontLoader.js';
import { TextGeometry } from 'three/addons/geometries/TextGeometry.js';

let renderer, scene, camera, text;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  scene.background = new THREE.Color(0x101820);
  camera = new THREE.PerspectiveCamera(40, api.width / api.height, 0.1, 100);
  camera.position.set(0, 0, 9);

  const json = JSON.parse(new TextDecoder().decode(api.assets.read('droid_sans_bold.typeface.json')));
  const font = new FontLoader().parse(json);
  const geo = new TextGeometry('Assembly Pro', {
    font, size: 1, depth: 0.3, curveSegments: 8,
    bevelEnabled: true, bevelThickness: 0.04, bevelSize: 0.03, bevelSegments: 3,
  });
  geo.center();
  text = new THREE.Mesh(geo, [
    new THREE.MeshStandardMaterial({ color: 0xffffff, metalness: 0.3, roughness: 0.3 }),
    new THREE.MeshStandardMaterial({ color: 0xff7733 }),
  ]);
  scene.add(text);
  scene.add(new THREE.AmbientLight(0xffffff, 0.4));
  const d = new THREE.DirectionalLight(0xffffff, 2.5);
  d.position.set(2, 3, 5);
  scene.add(d);
}

export function render(frame, api) {
  text.rotation.y = Math.sin(api.time) * 0.5;
  renderer.render(scene, camera);
}

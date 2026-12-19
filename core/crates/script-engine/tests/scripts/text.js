// 3D text "APPA" from controls.font: a typeface JSON (FontLoader) or a TTF (TTFLoader).
import * as THREE from 'three';
import { FontLoader } from 'three/addons/loaders/FontLoader.js';
import { TTFLoader } from 'three/addons/loaders/TTFLoader.js';
import { TextGeometry } from 'three/addons/geometries/TextGeometry.js';
import { makeRenderer, squareCamera } from './common.js';

export const controls = { font: '' };
let renderer, scene, camera;

export async function setup(api) {
  renderer = await makeRenderer(api);
  const url = api.controls.font;
  const font = url.endsWith('.ttf')
    ? new FontLoader().parse(await new TTFLoader().loadAsync(url))
    : await new FontLoader().loadAsync(url);
  const geo = new TextGeometry('APPA', { font, size: 1, depth: 0.2, curveSegments: 4 });
  geo.computeBoundingBox();
  geo.center();
  const w = geo.boundingBox.max.x - geo.boundingBox.min.x;
  geo.scale(1.8 / w, 1.8 / w, 1.8 / w);
  scene = new THREE.Scene();
  scene.add(new THREE.Mesh(geo, new THREE.MeshBasicMaterial({ color: 0xffffff })));
  camera = squareCamera();
}

export function render() {
  renderer.render(scene, camera);
}

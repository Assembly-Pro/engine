// SVGLoader: an SVG logo (paths, CSS class fills, a transformed group) parsed with
// SVGLoader.parse, extruded with ExtrudeGeometry and turned: the "SVG logo to 3D" pattern.
import * as THREE from 'three';
import { SVGLoader } from 'three/addons/loaders/SVGLoader.js';

const LOGO = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
  <style>.a { fill: #ff7733 } .b { fill: #33aaff }</style>
  <path class="a" d="M10 90 L50 10 L90 90 L70 90 L50 50 L30 90 Z"/>
  <g transform="translate(50 72)"><circle class="b" r="9"/></g>
</svg>`;

let renderer, scene, camera, logo;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  scene.background = new THREE.Color(0x101820);
  camera = new THREE.PerspectiveCamera(40, api.width / api.height, 0.1, 1000);
  camera.position.set(0, 0, 220);
  logo = new THREE.Group();
  for (const path of new SVGLoader().parse(LOGO).paths) {
    const mat = new THREE.MeshStandardMaterial({ color: path.color, metalness: 0.2, roughness: 0.4 });
    for (const shape of SVGLoader.createShapes(path)) {
      logo.add(new THREE.Mesh(new THREE.ExtrudeGeometry(shape, { depth: 12, bevelEnabled: false }), mat));
    }
  }
  logo.scale.y = -1; // SVG y points down
  new THREE.Box3().setFromObject(logo).getCenter(logo.position).negate();
  const pivot = new THREE.Group();
  pivot.add(logo);
  scene.add(pivot);
  logo = pivot;
  scene.add(new THREE.AmbientLight(0xffffff, 0.5));
  const d = new THREE.DirectionalLight(0xffffff, 2.5);
  d.position.set(50, 80, 120);
  scene.add(d);
}

export function render(frame, api) {
  logo.rotation.y = Math.sin(api.time * 2) * 0.6;
  renderer.render(scene, camera);
}

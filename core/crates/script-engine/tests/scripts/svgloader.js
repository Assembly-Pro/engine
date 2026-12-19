// three's SVGLoader (vendored) on the engine's XML DOMParser: CSS class fill, a <use>, and a
// transform. Left half red square, right half a green circle, drawn flat with an ortho camera.
import * as THREE from 'three';
import { SVGLoader } from 'three/addons/loaders/SVGLoader.js';
import { makeRenderer } from './common.js';

const SVG = `<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 200 100">
  <style>.g { fill: #00ff00 }</style>
  <defs><rect id="sq" width="80" height="80" fill="#ff0000"/></defs>
  <use xlink:href="#sq" x="0" y="0" transform="translate(10 10)"/>
  <circle class="g" cx="150" cy="50" r="40"/>
</svg>`;

let renderer, scene, camera;

export async function setup(ctx) {
  renderer = await makeRenderer(ctx);
  scene = new THREE.Scene();
  const data = new SVGLoader().parse(SVG);
  if (!data.xml || data.xml.nodeName !== 'svg') throw new Error('xml root missing');
  for (const path of data.paths) {
    const mat = new THREE.MeshBasicMaterial({ color: path.color, side: THREE.DoubleSide });
    for (const shape of SVGLoader.createShapes(path)) scene.add(new THREE.Mesh(new THREE.ShapeGeometry(shape), mat));
  }
  // SVG space: x right, y down, 200x100.
  camera = new THREE.OrthographicCamera(0, 200, 0, 100, -10, 10);
}

export function render() {
  renderer.render(scene, camera);
}

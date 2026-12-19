// A [-1, 1] plane showing controls.url, loaded with TextureLoader ('texture') or
// ImageBitmapLoader ('bitmap'), unlit so pixels equal texels.
import * as THREE from 'three';
import { makeRenderer, squareCamera } from './common.js';

export const controls = { url: '', loader: 'texture' };
let renderer, scene, camera;

export async function setup(api) {
  renderer = await makeRenderer(api);
  const { url, loader } = api.controls;
  let tex;
  if (loader === 'bitmap') {
    tex = new THREE.Texture(await new THREE.ImageBitmapLoader().loadAsync(url));
    tex.needsUpdate = true;
  } else {
    tex = await new THREE.TextureLoader().loadAsync(url);
  }
  tex.colorSpace = THREE.SRGBColorSpace;
  tex.magFilter = tex.minFilter = THREE.NearestFilter;
  tex.generateMipmaps = false;
  scene = new THREE.Scene();
  scene.add(new THREE.Mesh(new THREE.PlaneGeometry(2, 2), new THREE.MeshBasicMaterial({ map: tex })));
  camera = squareCamera();
}

export function render() {
  renderer.render(scene, camera);
}

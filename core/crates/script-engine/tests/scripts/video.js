// Browser-style footage: <video src> + THREE.VideoTexture on a full-frame unlit plane.
// With `then`, render() switches video.src to it from frame 5 on (and sets src every frame).
import * as THREE from 'three';
import { makeRenderer, squareCamera } from './common.js';

export const controls = { src: 'clip.mp4', then: '' };
let renderer, scene, camera, video;

export async function setup(api) {
  renderer = await makeRenderer(api);
  video = document.createElement('video');
  video.src = api.controls.src;
  video.muted = video.loop = true;
  await video.play();
  const tex = new THREE.VideoTexture(video);
  tex.colorSpace = THREE.SRGBColorSpace;
  scene = new THREE.Scene();
  scene.add(new THREE.Mesh(new THREE.PlaneGeometry(2, 2), new THREE.MeshBasicMaterial({ map: tex })));
  camera = squareCamera();
}

export function render(frame, api) {
  const { src, then } = api.controls;
  if (then) video.src = frame >= 5 ? then : src;
  renderer.render(scene, camera);
}

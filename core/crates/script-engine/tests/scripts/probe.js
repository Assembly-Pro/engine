// Tries to load controls.url with FileLoader ('fetch'), TextureLoader ('texture'), GLTFLoader ('gltf'),
// fetch of a URL relative to this script ('meta'), new Image + decode() ('image'), <video> ('video'), fetch status ('status') or <video> time ('videotime'). Setup fails with the loader's error; success is reported as an error too, so a
// test can never mistake an allowed load for a denied one.
import * as THREE from 'three';
import { GLTFLoader } from 'three/addons/loaders/GLTFLoader.js';

export const controls = { url: '', via: 'fetch' };

export async function setup(api) {
  const { url, via } = api.controls;
  if (via === 'fetch') await new THREE.FileLoader().setResponseType('arraybuffer').loadAsync(url);
  else if (via === 'texture') await new THREE.TextureLoader().loadAsync(url);
  else if (via === 'meta') await (await fetch(new URL(url, import.meta.url))).arrayBuffer();
  else if (via === 'image') {
    const img = new Image();
    img.src = url;
    await img.decode();
  } else if (via === 'video') document.createElement('video').src = url;
  else if (via === 'status') {
    const r = await fetch(url);
    throw new Error(`STATUS ${r.status} ${r.ok} ${r.statusText}`);
  } else if (via === 'videotime') {
    const v = document.createElement('video');
    v.src = url;
    throw new Error(`VIDEOTIME ${v.currentTime % v.duration} ${Number.isNaN(5 % v.duration) ? 'NaN' : 0}`);
  }
  else await new GLTFLoader().loadAsync(url);
  throw new Error(`LOADED ${url}`);
}

export function render() {}

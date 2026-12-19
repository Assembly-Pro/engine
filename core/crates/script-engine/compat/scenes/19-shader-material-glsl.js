// Classic GLSL ShaderMaterial, the most common way AI output writes "custom shaders". WebGPURenderer
// only takes node materials (TSL/WGSL), so this is expected to be unsupported.
import * as THREE from 'three';

let renderer, scene, camera, mat;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  camera = new THREE.PerspectiveCamera(45, api.width / api.height, 0.1, 100);
  camera.position.z = 3;
  mat = new THREE.ShaderMaterial({
    uniforms: { uTime: { value: 0 } },
    vertexShader: `varying vec2 vUv; void main() { vUv = uv; gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0); }`,
    fragmentShader: `uniform float uTime; varying vec2 vUv; void main() { gl_FragColor = vec4(vUv, 0.5 + 0.5 * sin(uTime), 1.0); }`,
  });
  scene.add(new THREE.Mesh(new THREE.PlaneGeometry(2, 2), mat));
}

export function render(frame, api) {
  mat.uniforms.uTime.value = api.time;
  renderer.render(scene, camera);
}

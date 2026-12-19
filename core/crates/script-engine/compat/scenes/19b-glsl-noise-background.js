// Typical AI "animated gradient/noise background": a ShaderMaterial plane with fbm noise, time and
// resolution uniforms, #include <common>, defines and a Color uniform.
import * as THREE from 'three';

let renderer, scene, camera, mat;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  camera = new THREE.PerspectiveCamera(50, api.width / api.height, 0.1, 100);
  camera.position.z = 5;
  mat = new THREE.ShaderMaterial({
    defines: { OCTAVES: 5 },
    uniforms: {
      uTime: { value: 0 },
      uResolution: { value: new THREE.Vector2(api.width, api.height) },
      uColorA: { value: new THREE.Color(0x1a0b3d) },
      uColorB: { value: new THREE.Color(0xff6a3d) },
    },
    vertexShader: /* glsl */ `
      varying vec2 vUv;
      void main() {
        vUv = uv;
        gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0);
      }`,
    fragmentShader: /* glsl */ `
      #include <common>
      precision highp float;
      uniform float uTime;
      uniform vec2 uResolution;
      uniform vec3 uColorA;
      uniform vec3 uColorB;
      varying vec2 vUv;

      float hash(vec2 p) { return fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453123); }
      float noise(vec2 p) {
        vec2 i = floor(p);
        vec2 f = fract(p);
        vec2 u = f * f * (3.0 - 2.0 * f);
        return mix(mix(hash(i), hash(i + vec2(1.0, 0.0)), u.x), mix(hash(i + vec2(0.0, 1.0)), hash(i + vec2(1.0, 1.0)), u.x), u.y);
      }
      float fbm(vec2 p) {
        float v = 0.0;
        float a = 0.5;
        for (int i = 0; i < OCTAVES; i++) {
          v += a * noise(p);
          p *= 2.0;
          a *= 0.5;
        }
        return v;
      }
      void main() {
        vec2 p = vUv * vec2(uResolution.x / uResolution.y, 1.0) * 3.0;
        float n = fbm(p + vec2(uTime * 0.2, 0.0));
        float glow = saturate(1.0 - length(vUv - 0.5) * 1.4);
        vec3 col = mix(uColorA, uColorB, smoothstep(0.2, 0.8, n)) + glow * 0.15;
        gl_FragColor = vec4(col, 1.0);
      }`,
  });
  const h = 2 * Math.tan((camera.fov * Math.PI) / 360) * camera.position.z;
  scene.add(new THREE.Mesh(new THREE.PlaneGeometry(h * camera.aspect, h), mat));
}

export function render(frame, api) {
  mat.uniforms.uTime.value = api.time;
  renderer.render(scene, camera);
}

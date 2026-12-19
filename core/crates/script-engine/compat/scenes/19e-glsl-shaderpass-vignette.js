// ShaderPass-style post: the scene goes to a render target, then a GLSL vignette ShaderMaterial
// samples it (tDiffuse) on three's FullScreenQuad, the way EffectComposer's ShaderPass does.
import * as THREE from 'three';
import { FullScreenQuad } from 'three/addons/postprocessing/Pass.js';

let renderer, scene, camera, target, quad, ball;

const VignetteShader = {
  uniforms: { tDiffuse: { value: null }, offset: { value: 1.0 }, darkness: { value: 1.2 } },
  vertexShader: /* glsl */ `
    varying vec2 vUv;
    void main() { vUv = uv; gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0); }`,
  fragmentShader: /* glsl */ `
    uniform float offset;
    uniform float darkness;
    uniform sampler2D tDiffuse;
    varying vec2 vUv;
    void main() {
      vec4 texel = texture2D(tDiffuse, vUv);
      vec2 uv = (vUv - vec2(0.5)) * vec2(offset);
      gl_FragColor = vec4(mix(texel.rgb, vec3(1.0 - darkness), dot(uv, uv)), texel.a);
    }`,
};

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  scene.background = new THREE.Color(0x8899aa);
  camera = new THREE.PerspectiveCamera(45, api.width / api.height, 0.1, 100);
  camera.position.z = 5;
  scene.add(new THREE.HemisphereLight(0xffffff, 0x223344, 3));
  // Red ball top-left: the pass must keep it there (render-target v is flipped for GLSL).
  ball = new THREE.Mesh(new THREE.SphereGeometry(0.6, 32, 16), new THREE.MeshStandardMaterial({ color: 0xff2222 }));
  ball.position.set(-2, 0.9, 0);
  scene.add(ball);
  target = new THREE.RenderTarget(api.width, api.height, { type: THREE.HalfFloatType });
  quad = new FullScreenQuad(
    new THREE.ShaderMaterial({ uniforms: VignetteShader.uniforms, vertexShader: VignetteShader.vertexShader, fragmentShader: VignetteShader.fragmentShader }),
  );
}

export function render(frame, api) {
  ball.position.y = 0.9 + 0.1 * Math.sin(api.time);
  renderer.setRenderTarget(target);
  renderer.render(scene, camera);
  renderer.setRenderTarget(null);
  quad.material.uniforms.tDiffuse.value = target.texture;
  quad.render(renderer);
}

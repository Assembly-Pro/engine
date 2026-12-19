// The other legacy EffectComposer passes Claude-Code-style code reaches for, on a WebGLRenderer:
// BokehPass, FXAA through ShaderPass(FXAAShader), RGBShift + vignette ShaderPasses, FilmPass,
// SMAAPass and GammaCorrection. Parameters are changed per frame through pass.uniforms.
import * as THREE from 'three';
import { EffectComposer } from 'three/addons/postprocessing/EffectComposer.js';
import { RenderPass } from 'three/addons/postprocessing/RenderPass.js';
import { BokehPass } from 'three/addons/postprocessing/BokehPass.js';
import { ShaderPass } from 'three/addons/postprocessing/ShaderPass.js';
import { FilmPass } from 'three/addons/postprocessing/FilmPass.js';
import { SMAAPass } from 'three/addons/postprocessing/SMAAPass.js';
import { FXAAShader } from 'three/addons/shaders/FXAAShader.js';
import { RGBShiftShader } from 'three/addons/shaders/RGBShiftShader.js';
import { VignetteShader } from 'three/addons/shaders/VignetteShader.js';
import { GammaCorrectionShader } from 'three/addons/shaders/GammaCorrectionShader.js';

let renderer, scene, camera, composer, rgbShift, boxes = [];

export function setup(api) {
  renderer = new THREE.WebGLRenderer({ canvas: api.canvas, antialias: false });
  renderer.setSize(api.width, api.height, false);
  scene = new THREE.Scene();
  scene.background = new THREE.Color(0x334455);
  camera = new THREE.PerspectiveCamera(50, api.width / api.height, 0.1, 100);
  camera.position.set(0, 1.5, 8);
  for (let i = 0; i < 7; i++) {
    const b = new THREE.Mesh(new THREE.BoxGeometry(1, 1, 1), new THREE.MeshStandardMaterial({ color: new THREE.Color().setHSL(i / 7, 0.7, 0.55) }));
    b.position.set((i - 3) * 1.4, 0.5, -i * 2.5 + 3);
    scene.add(b);
    boxes.push(b);
  }
  scene.add(new THREE.AmbientLight(0xffffff, 0.6));
  const sun = new THREE.DirectionalLight(0xffffff, 2);
  sun.position.set(3, 6, 4);
  scene.add(sun);

  composer = new EffectComposer(renderer);
  composer.addPass(new RenderPass(scene, camera));
  composer.addPass(new BokehPass(scene, camera, { focus: 8, aperture: 0.005, maxblur: 0.01 }));
  const fxaa = new ShaderPass(FXAAShader);
  fxaa.material.uniforms['resolution'].value.set(1 / api.width, 1 / api.height);
  composer.addPass(fxaa);
  rgbShift = new ShaderPass(RGBShiftShader);
  composer.addPass(rgbShift);
  const vignette = new ShaderPass(VignetteShader);
  vignette.uniforms['darkness'].value = 1.2;
  composer.addPass(vignette);
  composer.addPass(new FilmPass(0.35, false));
  composer.addPass(new SMAAPass(api.width, api.height));
  composer.addPass(new ShaderPass(GammaCorrectionShader));
}

export function render(frame, api) {
  boxes.forEach((b, i) => (b.rotation.y = api.time + i));
  rgbShift.uniforms['amount'].value = 0.002 + 0.002 * Math.sin(api.time * 2);
  composer.render();
}

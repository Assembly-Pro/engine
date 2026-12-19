// Typical Claude-Code-style WebGL boilerplate, unmodified: WebGLRenderer with antialias, pixel
// ratio, soft shadows, ACES + sRGB, a RoomEnvironment through PMREMGenerator, a CubeCamera
// reflection (WebGLCubeRenderTarget) and an EffectComposer with bloom + OutputPass. Nothing awaits.
import * as THREE from 'three';
import { RoomEnvironment } from 'three/addons/environments/RoomEnvironment.js';
import { EffectComposer } from 'three/addons/postprocessing/EffectComposer.js';
import { RenderPass } from 'three/addons/postprocessing/RenderPass.js';
import { UnrealBloomPass } from 'three/addons/postprocessing/UnrealBloomPass.js';
import { OutputPass } from 'three/addons/postprocessing/OutputPass.js';

let renderer, scene, camera, composer, bloomPass, knot, cubeCamera, mirror;

export function setup(api) {
  renderer = new THREE.WebGLRenderer({ antialias: true, preserveDrawingBuffer: true, powerPreference: 'high-performance' });
  renderer.setPixelRatio(Math.min(window.devicePixelRatio, 2));
  renderer.setSize(window.innerWidth, window.innerHeight);
  renderer.shadowMap.enabled = true;
  renderer.shadowMap.type = THREE.PCFSoftShadowMap;
  renderer.toneMapping = THREE.ACESFilmicToneMapping;
  renderer.toneMappingExposure = 1.1;
  renderer.outputColorSpace = THREE.SRGBColorSpace;
  renderer.setClearColor(0x0a0c12, 1);
  document.body.appendChild(renderer.domElement);

  scene = new THREE.Scene();
  scene.fog = new THREE.Fog(0x0a0c12, 12, 30);
  const pmrem = new THREE.PMREMGenerator(renderer);
  scene.environment = pmrem.fromScene(new RoomEnvironment(), 0.04).texture;
  pmrem.dispose();

  camera = new THREE.PerspectiveCamera(45, window.innerWidth / window.innerHeight, 0.1, 100);
  camera.position.set(5, 3.5, 7);
  camera.lookAt(0, 1, 0);

  const ground = new THREE.Mesh(new THREE.PlaneGeometry(40, 40), new THREE.MeshStandardMaterial({ color: 0x20242e, roughness: 0.8 }));
  ground.rotation.x = -Math.PI / 2;
  ground.receiveShadow = true;
  scene.add(ground);

  knot = new THREE.Mesh(
    new THREE.TorusKnotGeometry(0.8, 0.25, 160, 24),
    new THREE.MeshStandardMaterial({ color: 0x111111, emissive: 0xff3399, emissiveIntensity: 2.5, metalness: 0.3, roughness: 0.3 }),
  );
  knot.position.set(-1.2, 1.4, 0);
  knot.castShadow = true;
  scene.add(knot);

  const cubeRT = new THREE.WebGLCubeRenderTarget(128, { generateMipmaps: true, minFilter: THREE.LinearMipmapLinearFilter });
  cubeCamera = new THREE.CubeCamera(0.1, 50, cubeRT);
  mirror = new THREE.Mesh(new THREE.SphereGeometry(0.8, 48, 24), new THREE.MeshStandardMaterial({ envMap: cubeRT.texture, metalness: 1, roughness: 0.05 }));
  mirror.position.set(1.4, 0.8, 0.5);
  mirror.castShadow = true;
  scene.add(mirror);

  scene.add(new THREE.HemisphereLight(0x8899ff, 0x221111, 0.4));
  const sun = new THREE.DirectionalLight(0xffffff, 2.5);
  sun.position.set(4, 8, 3);
  sun.castShadow = true;
  sun.shadow.mapSize.set(1024, 1024);
  scene.add(sun);

  composer = new EffectComposer(renderer);
  composer.addPass(new RenderPass(scene, camera));
  bloomPass = new UnrealBloomPass(new THREE.Vector2(window.innerWidth, window.innerHeight), 0.8, 0.4, 0.85);
  composer.addPass(bloomPass);
  composer.addPass(new OutputPass());
}

export function render(frame, api) {
  knot.rotation.set(api.time * 0.4, api.time * 0.7, 0);
  bloomPass.strength = 0.6 + 0.4 * Math.sin(api.time);
  mirror.visible = false;
  cubeCamera.position.copy(mirror.position);
  cubeCamera.update(renderer, scene);
  mirror.visible = true;
  composer.render();
}

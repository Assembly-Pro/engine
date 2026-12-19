// Step 1 end-to-end clip: a glTF model, an HDR environment, 3D text and a video card in one
// scene. The test (tests/step1_e2e.rs) renders it through the helper process with a color
// override on the model and a keyframed camera from the introspection overrides.
import * as THREE from 'three';
import { GLTFLoader } from 'three/addons/loaders/GLTFLoader.js';
import { HDRLoader } from 'three/addons/loaders/HDRLoader.js';
import { FontLoader } from 'three/addons/loaders/FontLoader.js';
import { TextGeometry } from 'three/addons/geometries/TextGeometry.js';
import { videoTexture } from 'appa/video';

export const controls = {
  model: { type: 'file', default: 'Avocado.glb', accept: ['glb'], label: 'Model' },
  env: { type: 'file', default: 'studio_small_09_1k.hdr', accept: ['hdr'], label: 'Environment' },
  font: { type: 'file', default: 'helvetiker_regular.typeface.json', accept: ['json'], label: 'Font' },
  title: { type: 'text', default: 'APPA 3D', label: 'Title' },
};

let renderer, scene, camera, model;

export async function setup(ctx) {
  renderer = new THREE.WebGPURenderer({ canvas: ctx.canvas, antialias: true });
  renderer.setPixelRatio(1);
  renderer.setSize(ctx.width, ctx.height, false);
  await renderer.init();

  scene = new THREE.Scene();
  scene.background = new THREE.Color(0x15171c);
  const env = await new HDRLoader().loadAsync(ctx.controls.env);
  env.mapping = THREE.EquirectangularReflectionMapping;
  scene.environment = env;

  const gltf = await new GLTFLoader().loadAsync(ctx.controls.model);
  model = gltf.scene;
  model.name = 'model';
  const box = new THREE.Box3().setFromObject(model);
  const s = 1.6 / box.getSize(new THREE.Vector3()).length();
  model.scale.setScalar(s);
  model.position.copy(box.getCenter(new THREE.Vector3()).multiplyScalar(-s));
  const pivot = new THREE.Group();
  pivot.name = 'pivot';
  pivot.position.set(1.4, 0, 0);
  pivot.add(model);
  scene.add(pivot);

  const font = await new FontLoader().loadAsync(ctx.controls.font);
  const geo = new TextGeometry(ctx.controls.title, { font, size: 0.45, depth: 0.12, curveSegments: 4 });
  geo.center();
  const title = new THREE.Mesh(geo, new THREE.MeshStandardMaterial({ color: 0xf2f2f2, metalness: 0.6, roughness: 0.25 }));
  title.name = 'title';
  title.position.set(0, 1.35, 0);
  scene.add(title);

  const card = new THREE.Mesh(new THREE.PlaneGeometry(1.92, 1.08), new THREE.MeshBasicMaterial({ map: videoTexture(ctx, 'clip') }));
  card.name = 'card';
  card.position.set(-1.3, -0.1, 0);
  card.rotation.y = 0.35;
  scene.add(card);

  camera = new THREE.PerspectiveCamera(40, ctx.aspect, 0.1, 100);
  camera.name = 'shot';
  camera.position.set(0, 0.4, 5);
  camera.lookAt(0, 0, 0);
}

export function render(frame, ctx) {
  model.parent.rotation.y = ctx.time * 1.2;
  renderer.render(scene, camera);
}

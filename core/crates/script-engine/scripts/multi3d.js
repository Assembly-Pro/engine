// Small multi-object scene for the scene-introspection tests: a group holding a box (left) and a
// ball (right) that SHARE one material, three lights and a named camera that is part of the scene.
import * as THREE from 'three';

let renderer, scene, camera;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, alpha: true, antialias: false });
  renderer.setPixelRatio(1);
  renderer.setSize(api.width, api.height, false);
  renderer.setClearColor(0x000000, 0);
  await renderer.init();

  scene = new THREE.Scene();
  const rig = new THREE.Group();
  rig.name = 'Rig';
  scene.add(rig);
  const paint = new THREE.MeshStandardMaterial({ color: 0x3366ff, roughness: 0.5, metalness: 0.1 });
  const box = new THREE.Mesh(new THREE.BoxGeometry(1.4, 1.4, 1.4), paint);
  box.name = 'Box';
  box.position.set(-1.5, 0, 0);
  const ball = new THREE.Mesh(new THREE.SphereGeometry(0.8, 32, 16), paint);
  ball.name = 'Ball';
  ball.position.set(1.5, 0, 0);
  rig.add(box, ball);

  const key = new THREE.PointLight(0xffeedd, 40, 20, 2);
  key.name = 'Key';
  key.position.set(0, 3, 4);
  const rim = new THREE.SpotLight(0x88aaff, 30, 0, Math.PI / 6, 0.3);
  rim.name = 'Rim';
  rim.position.set(0, 4, -4);
  const fill = new THREE.AmbientLight(0xffffff, 0.4);
  fill.name = 'Fill';
  scene.add(key, rim, fill);

  camera = new THREE.PerspectiveCamera(40, api.width / api.height, 0.1, 100);
  camera.name = 'ShotCam';
  camera.position.set(0, 0, 7);
  camera.lookAt(0, 0, 0);
  scene.add(camera);
}

export function render() {
  renderer.render(scene, camera);
}

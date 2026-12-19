// Standard materials, three light types, shadow maps (PCF soft). The most common "hello scene".
import * as THREE from 'three';

let renderer, scene, camera, cube;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  renderer.shadowMap.enabled = true;
  renderer.shadowMap.type = THREE.PCFSoftShadowMap;
  await renderer.init();

  scene = new THREE.Scene();
  scene.background = new THREE.Color(0x202530);
  camera = new THREE.PerspectiveCamera(45, api.width / api.height, 0.1, 100);
  camera.position.set(4, 3, 6);
  camera.lookAt(0, 0.5, 0);

  const ground = new THREE.Mesh(new THREE.PlaneGeometry(20, 20), new THREE.MeshStandardMaterial({ color: 0x888888, roughness: 0.9 }));
  ground.rotation.x = -Math.PI / 2;
  ground.receiveShadow = true;
  scene.add(ground);

  cube = new THREE.Mesh(new THREE.BoxGeometry(1, 1, 1), new THREE.MeshStandardMaterial({ color: 0xff6644, metalness: 0.2, roughness: 0.4 }));
  cube.position.set(-1, 0.5, 0);
  cube.castShadow = true;
  scene.add(cube);

  const sphere = new THREE.Mesh(new THREE.SphereGeometry(0.6, 48, 24), new THREE.MeshStandardMaterial({ color: 0x44aaff, metalness: 0.8, roughness: 0.2 }));
  sphere.position.set(1, 0.6, 0.5);
  sphere.castShadow = true;
  scene.add(sphere);

  scene.add(new THREE.AmbientLight(0xffffff, 0.3));
  const sun = new THREE.DirectionalLight(0xffffff, 2);
  sun.position.set(5, 8, 3);
  sun.castShadow = true;
  sun.shadow.mapSize.set(1024, 1024);
  scene.add(sun);
  const spot = new THREE.SpotLight(0xffeeaa, 30, 20, Math.PI / 6, 0.3);
  spot.position.set(-3, 5, 2);
  spot.castShadow = true;
  scene.add(spot);
  const point = new THREE.PointLight(0x66ff99, 5, 10);
  point.position.set(0, 2, 2);
  scene.add(point);
}

export function render(frame, api) {
  cube.rotation.y = api.time;
  renderer.render(scene, camera);
}

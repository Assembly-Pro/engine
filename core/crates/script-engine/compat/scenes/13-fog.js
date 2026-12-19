// Linear fog and exponential fog (FogExp2) over a field of pillars.
import * as THREE from 'three';

let renderer, scene, camera;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  scene.background = new THREE.Color(0xa0b0c0);
  scene.fog = new THREE.FogExp2(0xa0b0c0, 0.06);
  camera = new THREE.PerspectiveCamera(60, api.width / api.height, 0.1, 200);
  const geo = new THREE.BoxGeometry(1, 4, 1);
  const mat = new THREE.MeshLambertMaterial({ color: 0x335577 });
  for (let x = -10; x <= 10; x += 2.5) {
    for (let z = -40; z <= 0; z += 2.5) {
      const m = new THREE.Mesh(geo, mat);
      m.position.set(x, 0, z);
      scene.add(m);
    }
  }
  const floor = new THREE.Mesh(new THREE.PlaneGeometry(100, 100), new THREE.MeshLambertMaterial({ color: 0x556655 }));
  floor.rotation.x = -Math.PI / 2;
  floor.position.y = -2;
  scene.add(floor);
  scene.add(new THREE.HemisphereLight(0xffffff, 0x444444, 2));
}

export function render(frame, api) {
  // switch fog type halfway, so both shader variants are exercised
  scene.fog = frame < 15 ? new THREE.Fog(0xa0b0c0, 2, 30) : new THREE.FogExp2(0xa0b0c0, 0.06);
  camera.position.set(Math.sin(api.time * 0.3) * 3, 1, 6);
  camera.lookAt(0, 0, -20);
  renderer.render(scene, camera);
}

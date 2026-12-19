// Float (HDR-style) equirectangular texture used as background + environment; the renderer
// builds the PMREM itself. Real .hdr/.exr loading is the assets lane; this checks the GPU path.
import * as THREE from 'three';

let renderer, scene, camera;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  renderer.toneMapping = THREE.ACESFilmicToneMapping;
  await renderer.init();

  const w = 256, h = 128;
  const data = new Float32Array(w * h * 4);
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      const i = (y * w + x) * 4;
      const t = 1 - y / h; // DataTexture row 0 is the bottom of the image: sky up, ground down
      const sun = Math.hypot(x - 64, y - (h - 40)) < 6 ? 40 : 0;
      data[i] = 0.2 + (1 - t) * 0.6 + sun;
      data[i + 1] = 0.3 + (1 - t) * 0.5 + sun;
      data[i + 2] = 0.6 + (1 - t) * 0.4 + sun * 0.8;
      data[i + 3] = 1;
    }
  }
  const env = new THREE.DataTexture(data, w, h, THREE.RGBAFormat, THREE.FloatType);
  env.mapping = THREE.EquirectangularReflectionMapping;
  env.needsUpdate = true;

  scene = new THREE.Scene();
  scene.background = env;
  scene.environment = env;
  scene.backgroundBlurriness = 0.1;
  camera = new THREE.PerspectiveCamera(50, api.width / api.height, 0.1, 100);
  for (let i = 0; i < 5; i++) {
    const m = new THREE.Mesh(
      new THREE.SphereGeometry(0.7, 48, 24),
      new THREE.MeshStandardMaterial({ color: 0xffffff, metalness: 1, roughness: i / 4 }),
    );
    m.position.x = (i - 2) * 1.7;
    scene.add(m);
  }
}

export function render(frame, api) {
  const a = api.time * 0.3;
  camera.position.set(Math.sin(a) * 7, 1, Math.cos(a) * 7);
  camera.lookAt(0, 0, 0);
  renderer.render(scene, camera);
}

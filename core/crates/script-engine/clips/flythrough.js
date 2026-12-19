// Camera fly-through: the camera travels a smooth path through a field of glowing rings.
// The layout is random but seeded (Math.random in setup), so every render is the same.
import * as THREE from 'three';

export const controls = {
  rings: { type: 'number', default: 24, min: 4, max: 80, step: 1, animatable: false, label: 'Rings' },
  color: { type: 'color', default: '#7FB8FF', label: 'Ring color' },
  roll: { type: 'number', default: 15, min: 0, max: 90, label: 'Camera roll (degrees)' },
  lookAhead: { type: 'number', default: 0.03, min: 0.005, max: 0.2, label: 'Look ahead' },
};

let renderer, scene, camera, path, material;

export async function setup(ctx) {
  renderer = new THREE.WebGPURenderer({ canvas: ctx.canvas, antialias: true });
  await renderer.init();
  scene = new THREE.Scene();
  camera = new THREE.PerspectiveCamera(60, ctx.aspect, 0.1, 500);

  const n = ctx.controls.rings;
  const points = [];
  for (let i = 0; i <= n; i++) {
    points.push(new THREE.Vector3((Math.random() - 0.5) * 5, (Math.random() - 0.5) * 2.5, -i * 8));
  }
  path = new THREE.CatmullRomCurve3(points);

  material = new THREE.MeshStandardMaterial({ emissiveIntensity: 1.2, roughness: 0.4 });
  const ring = new THREE.TorusGeometry(2.2, 0.18, 12, 48);
  for (let i = 1; i < n; i++) {
    const m = new THREE.Mesh(ring, material);
    const u = i / n;
    m.position.copy(path.getPointAt(u));
    m.lookAt(path.getPointAt(Math.min(1, u + 0.01)));
    scene.add(m);
  }
  scene.add(new THREE.HemisphereLight(0xffffff, 0x223344, 1));
}

export function render(frame, ctx) {
  material.color.set(ctx.controls.color);
  material.emissive.set(ctx.controls.color);
  const u = ctx.durationFrames > 1 ? (frame / (ctx.durationFrames - 1)) * 0.8 : 0;
  camera.position.copy(path.getPointAt(u));
  camera.lookAt(path.getPointAt(Math.min(1, u + ctx.controls.lookAhead)));
  camera.rotateZ(THREE.MathUtils.degToRad(ctx.controls.roll) * Math.sin(u * Math.PI * 2));
  renderer.render(scene, camera);
}

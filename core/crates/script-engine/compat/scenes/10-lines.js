// Line, LineLoop, LineSegments, dashed lines, and fat lines (Line2 + Line2NodeMaterial, the
// WebGPU flavour of the "thick lines" addon).
import * as THREE from 'three';
import { Line2 } from 'three/addons/lines/webgpu/Line2.js';
import { LineGeometry } from 'three/addons/lines/LineGeometry.js';

let renderer, scene, camera, group;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  scene.background = new THREE.Color(0x0a0a0a);
  camera = new THREE.PerspectiveCamera(45, api.width / api.height, 0.1, 100);
  camera.position.set(0, 0, 12);
  group = new THREE.Group();
  scene.add(group);

  const helix = [];
  for (let i = 0; i <= 200; i++) {
    const t = i / 200;
    helix.push(new THREE.Vector3(Math.cos(t * 20) * 1.2, t * 6 - 3, Math.sin(t * 20) * 1.2));
  }
  const line = new THREE.Line(new THREE.BufferGeometry().setFromPoints(helix), new THREE.LineBasicMaterial({ color: 0x00ffaa }));
  line.position.x = -6;
  group.add(line);

  const circle = new THREE.EllipseCurve(0, 0, 1.5, 1.5).getPoints(64);
  const loop = new THREE.LineLoop(new THREE.BufferGeometry().setFromPoints(circle), new THREE.LineBasicMaterial({ color: 0xff3366 }));
  loop.position.x = -2;
  group.add(loop);

  const dashed = new THREE.Line(new THREE.BufferGeometry().setFromPoints(circle), new THREE.LineDashedMaterial({ color: 0xffff00, dashSize: 0.2, gapSize: 0.1 }));
  dashed.computeLineDistances();
  dashed.position.set(-2, 0, 0);
  dashed.scale.setScalar(0.6);
  group.add(dashed);

  const edges = new THREE.LineSegments(new THREE.EdgesGeometry(new THREE.BoxGeometry(2, 2, 2)), new THREE.LineBasicMaterial({ color: 0x66aaff }));
  edges.position.x = 2;
  group.add(edges);

  const fatGeo = new LineGeometry();
  fatGeo.setPositions(helix.flatMap((p) => [p.x, p.y, p.z]));
  const fat = new Line2(fatGeo, new THREE.Line2NodeMaterial({ color: 0xffaa00, linewidth: 5 }));
  fat.computeLineDistances();
  fat.position.x = 6;
  group.add(fat);
}

export function render(frame, api) {
  group.children.forEach((c) => (c.rotation.y = api.time));
  renderer.render(scene, camera);
}

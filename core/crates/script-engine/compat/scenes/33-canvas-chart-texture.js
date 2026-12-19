// Bar chart drawn on a 2D canvas every frame and shown on a 3D plane through CanvasTexture
// (needsUpdate per frame). Bars grow with clip time; labels use fillText.
import * as THREE from 'three';

let renderer, scene, camera, chart, ctx, tex;
const values = [0.35, 0.8, 0.55, 0.95, 0.6];
const labels = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri'];

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  scene.background = new THREE.Color(0x10141c);
  camera = new THREE.PerspectiveCamera(40, api.width / api.height, 0.1, 100);
  camera.position.set(0, 0.3, 4);
  chart = document.createElement('canvas');
  chart.width = 512;
  chart.height = 320;
  ctx = chart.getContext('2d');
  tex = new THREE.CanvasTexture(chart);
  tex.colorSpace = THREE.SRGBColorSpace;
  const plane = new THREE.Mesh(new THREE.PlaneGeometry(3.2, 2), new THREE.MeshBasicMaterial({ map: tex }));
  plane.rotation.y = -0.25;
  scene.add(plane);
}

export function render(frame, api) {
  const grow = Math.min(1, api.time / 1);
  ctx.fillStyle = '#f4f1ea';
  ctx.fillRect(0, 0, 512, 320);
  ctx.fillStyle = '#1b1f2a';
  ctx.font = 'bold 26px sans-serif';
  ctx.fillText('Weekly views', 24, 40);
  values.forEach((v, i) => {
    const x = 40 + i * 92, h = v * 200 * grow;
    const g = ctx.createLinearGradient(0, 280 - h, 0, 280);
    g.addColorStop(0, '#ff7a45');
    g.addColorStop(1, '#ffb347');
    ctx.fillStyle = g;
    ctx.beginPath();
    ctx.roundRect(x, 280 - h, 60, h, [8, 8, 0, 0]);
    ctx.fill();
    ctx.fillStyle = '#4a5060';
    ctx.font = '16px sans-serif';
    ctx.textAlign = 'center';
    ctx.fillText(labels[i], x + 30, 304);
    ctx.textAlign = 'start';
  });
  ctx.strokeStyle = '#1b1f2a';
  ctx.lineWidth = 2;
  ctx.beginPath();
  ctx.moveTo(30, 281);
  ctx.lineTo(490, 281);
  ctx.stroke();
  tex.needsUpdate = true;
  renderer.render(scene, camera);
}

// "What your phone does when you take a photo" — 1080x1920, 30 fps, 33.6 s.
// Everything is a function of t (seconds): renderAt(t) draws that frame. Open index.html to play.
import * as THREE from 'three';
import { RoundedBoxGeometry } from 'three/addons/geometries/RoundedBoxGeometry.js';
import { RoomEnvironment } from 'three/addons/environments/RoomEnvironment.js';
import { EffectComposer } from 'three/addons/postprocessing/EffectComposer.js';
import { RenderPass } from 'three/addons/postprocessing/RenderPass.js';
import { UnrealBloomPass } from 'three/addons/postprocessing/UnrealBloomPass.js';
import { ShaderPass } from 'three/addons/postprocessing/ShaderPass.js';
import { OutputPass } from 'three/addons/postprocessing/OutputPass.js';

const W = 1080, H = 1920, DURATION = 33.6;
const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x));
const ss = (a, b, t) => { const x = clamp((t - a) / (b - a)); return x * x * (3 - 2 * x); };
const lerp = (a, b, u) => a + (b - a) * u;

// ---------- stage fit ----------
const stage = document.getElementById('stage');
const fit = () => { const s = innerHeight / H; stage.style.transform = `translateX(${-W * s / 2}px) scale(${s})`; };
fit(); addEventListener('resize', fit);

// ---------- renderer ----------
const renderer = new THREE.WebGLRenderer({ canvas: document.getElementById('gl'), antialias: true });
renderer.setPixelRatio(1);
renderer.setSize(W, H, false);
renderer.toneMapping = THREE.ACESFilmicToneMapping;
renderer.shadowMap.enabled = true;
renderer.shadowMap.type = THREE.PCFSoftShadowMap;

const scene = new THREE.Scene();
scene.background = new THREE.Color(0x2b2420);
scene.environment = new THREE.PMREMGenerator(renderer).fromScene(new RoomEnvironment(), 0.04).texture;
scene.environmentIntensity = 0.6;
const camera = new THREE.PerspectiveCamera(32, W / H, 0.05, 100);

// ---------- desk ----------
const woodCanvas = document.createElement('canvas'); woodCanvas.width = woodCanvas.height = 512;
{
  const g = woodCanvas.getContext('2d');
  g.fillStyle = '#8a5a3b'; g.fillRect(0, 0, 512, 512);
  for (let i = 0; i < 90; i++) { g.strokeStyle = `rgba(${60 + (i * 37) % 40},${35 + (i * 13) % 20},20,0.25)`; g.lineWidth = 1 + (i % 4); g.beginPath(); g.moveTo(0, i * 6 + Math.sin(i) * 4); g.bezierCurveTo(170, i * 6 + 8, 340, i * 6 - 8, 512, i * 6 + Math.cos(i) * 4); g.stroke(); }
}
const woodTex = new THREE.CanvasTexture(woodCanvas); woodTex.colorSpace = THREE.SRGBColorSpace; woodTex.wrapS = woodTex.wrapT = THREE.RepeatWrapping; woodTex.repeat.set(3, 3);
const desk = new THREE.Mesh(new THREE.PlaneGeometry(20, 20), new THREE.MeshStandardMaterial({ map: woodTex, roughness: 0.55 }));
desk.rotation.x = -Math.PI / 2; desk.receiveShadow = true; scene.add(desk);
const mug = new THREE.Mesh(new THREE.CylinderGeometry(0.35, 0.3, 0.8, 48), new THREE.MeshPhysicalMaterial({ color: 0xece4d8, roughness: 0.2, clearcoat: 1 }));
mug.position.set(-1.6, 0.4, -1.2); mug.castShadow = true; scene.add(mug);

const key = new THREE.DirectionalLight(0xffe2c0, 2.4); key.position.set(3, 6, 2); key.castShadow = true; key.shadow.mapSize.set(2048, 2048); scene.add(key);
scene.add(new THREE.HemisphereLight(0xfff1e0, 0x3a2a20, 0.6));

// ---------- screen UI (canvas texture) ----------
const ui = document.createElement('canvas'); ui.width = 540; ui.height = 1170;
const ug = ui.getContext('2d');
const uiTex = new THREE.CanvasTexture(ui); uiTex.colorSpace = THREE.SRGBColorSpace;
function drawScreen(t) {
  const sky = ug.createLinearGradient(0, 0, 0, 1170);
  sky.addColorStop(0, '#ffb36b'); sky.addColorStop(0.6, '#ffe2b8'); sky.addColorStop(0.61, '#4f7a4d'); sky.addColorStop(1, '#25402a');
  ug.fillStyle = sky; ug.fillRect(0, 0, 540, 1170);
  ug.fillStyle = '#fff6df'; ug.beginPath(); ug.arc(300, 560, 70, 0, Math.PI * 2); ug.fill();
  ug.fillStyle = 'rgba(0,0,0,0.85)'; ug.fillRect(0, 0, 540, 110); ug.fillRect(0, 960, 540, 210);
  ug.font = '600 26px Helvetica, Arial'; ug.textAlign = 'center';
  ug.fillStyle = '#ffd60a'; ug.fillText('PHOTO', 270, 1010);
  const press = 1 - 0.25 * Math.sin(Math.PI * clamp((t - 3.9) / 0.5));
  ug.strokeStyle = '#fff'; ug.lineWidth = 8; ug.beginPath(); ug.arc(270, 1085, 52, 0, Math.PI * 2); ug.stroke();
  ug.fillStyle = '#fff'; ug.beginPath(); ug.arc(270, 1085, 40 * press, 0, Math.PI * 2); ug.fill();
  ug.strokeStyle = '#ffd60a'; ug.lineWidth = 4; ug.strokeRect(220, 480, 160, 160);
  uiTex.needsUpdate = true;
}

// ---------- phone (named parts, stacked along z) ----------
const phone = new THREE.Group(); phone.rotation.x = -Math.PI / 2; phone.position.y = 0.06; scene.add(phone);
const part = (name, geo, mat, z) => { const m = new THREE.Mesh(geo, mat); m.name = name; m.userData.z = z; m.position.z = z; m.castShadow = true; phone.add(m); return m; };
const parts = {
  frame: part('Frame', new RoundedBoxGeometry(1.5, 3.1, 0.12, 6, 0.18), new THREE.MeshStandardMaterial({ color: 0xb8bcc2, metalness: 1, roughness: 0.25 }), 0),
  battery: part('Battery', new RoundedBoxGeometry(1.1, 1.6, 0.06, 2, 0.04), new THREE.MeshStandardMaterial({ color: 0x2f3237, roughness: 0.5 }), 0.02),
  chip: part('Main chip', new THREE.BoxGeometry(0.34, 0.34, 0.05), new THREE.MeshStandardMaterial({ color: 0x111111, metalness: 0.4, roughness: 0.3 }), 0.04),
  camera: part('Camera module', new THREE.CylinderGeometry(0.16, 0.16, 0.1, 40).rotateX(Math.PI / 2), new THREE.MeshStandardMaterial({ color: 0x1a1a1a, metalness: 0.6, roughness: 0.2 }), -0.05),
  display: part('Display', new THREE.PlaneGeometry(1.4, 3.0), new THREE.MeshBasicMaterial({ map: uiTex, toneMapped: false }), 0.065),
  glass: part('Back glass', new RoundedBoxGeometry(1.48, 3.08, 0.02, 4, 0.17), new THREE.MeshPhysicalMaterial({ color: 0xd9d4cc, roughness: 0.15, transmission: 0.2, clearcoat: 1 }), -0.075),
};
parts.chip.position.y = 0.55; parts.camera.position.set(-0.42, 1.15, -0.05);
const EXPLODE = { glass: -1.2, camera: -0.7, battery: 0.35, chip: 0.7, display: 1.2, frame: 0 };

// ---------- spec cards (canvas textures on planes in 3D) ----------
function card(text, sub) {
  const c = document.createElement('canvas'); c.width = 512; c.height = 256; const g = c.getContext('2d');
  g.fillStyle = 'rgba(251,247,241,0.95)'; g.beginPath(); g.roundRect(0, 0, 512, 256, 40); g.fill();
  g.fillStyle = '#1d1b19'; g.font = 'bold 110px Helvetica, Arial'; g.textAlign = 'center'; g.fillText(text, 256, 140);
  g.fillStyle = '#8a7f74'; g.font = '36px Helvetica, Arial'; g.fillText(sub, 256, 210);
  const tex = new THREE.CanvasTexture(c); tex.colorSpace = THREE.SRGBColorSpace;
  const m = new THREE.Mesh(new THREE.PlaneGeometry(0.8, 0.4), new THREE.MeshBasicMaterial({ map: tex, transparent: true }));
  scene.add(m); return m;
}
const cards = [card('48 MP', 'main sensor'), card('f/1.8', 'aperture'), card('7', 'lens elements')];
cards.forEach((c, i) => c.position.set(-0.9 + i * 0.5, 1.2 + i * 0.4, 1.2 - i * 0.9));

// ---------- HTML labels with leader lines ----------
const tagsEl = document.getElementById('tags');
const tags = ['glass', 'display', 'camera', 'chip', 'battery'].map((k, i) => {
  const el = document.createElement('div'); el.className = 'tag';
  el.innerHTML = `<svg width="1" height="1"><line x1="0" y1="0" x2="0" y2="0" stroke="#fbf7f1" stroke-width="3"/><circle r="8" fill="#ff8a3d"/></svg><span class="pill">${parts[k].name}</span>`;
  tagsEl.appendChild(el); return { k, el, side: i % 2 ? 1 : -1, at: 5.6 + i * 0.9 };
});
const v = new THREE.Vector3();
function updateTags(t) {
  for (const tag of tags) {
    parts[tag.k].getWorldPosition(v); v.project(camera);
    const x = (v.x * 0.5 + 0.5) * W, y = (-v.y * 0.5 + 0.5) * H;
    const show = ss(tag.at, tag.at + 0.4, t) * (1 - ss(19.5, 20.2, t));
    const lx = x + tag.side * 260, ly = y - 60;
    tag.el.style.opacity = show;
    tag.el.style.transform = `translate(${lx}px, ${ly}px)`;
    const line = tag.el.querySelector('line'), dot = tag.el.querySelector('circle');
    line.setAttribute('x2', x - lx); line.setAttribute('y2', y - ly);
    dot.setAttribute('cx', x - lx); dot.setAttribute('cy', y - ly);
    tag.el.querySelector('.pill').style.marginLeft = tag.side < 0 ? '-260px' : '0';
  }
}

// ---------- captions ----------
const captions = [[0, 3.6, 'Everything your phone does in a split second'], [3.9, 4.8, 'You tap the shutter.'], [5.1, 11.4, 'A stack of parts springs into action'], [11.7, 15.2, 'Light passes through tiny lenses'], [15.5, 20, '48 million pixels count the light'], [20.3, 26, 'The chip runs a trillion operations'], [26.3, 33.6, 'And there is your photo.']];
const capEl = document.getElementById('caption');

// ---------- finishing pass: bloom + grade + grain ----------
const composer = new EffectComposer(renderer);
composer.setSize(W, H);
composer.addPass(new RenderPass(scene, camera));
composer.addPass(new UnrealBloomPass(new THREE.Vector2(W, H), 0.35, 0.6, 0.85));
const finish = new ShaderPass({
  uniforms: { tDiffuse: { value: null }, uTime: { value: 0 } },
  vertexShader: 'varying vec2 vUv; void main(){ vUv = uv; gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0); }',
  fragmentShader: `uniform sampler2D tDiffuse; uniform float uTime; varying vec2 vUv;
    float rand(vec2 c){ return fract(sin(dot(c, vec2(12.9898, 78.233)) + uTime) * 43758.5453); }
    void main(){ vec4 c = texture2D(tDiffuse, vUv); c.rgb *= vec3(1.04, 1.0, 0.94);
      float vig = smoothstep(0.85, 0.3, distance(vUv, vec2(0.5))); c.rgb *= mix(0.75, 1.0, vig);
      c.rgb += (rand(vUv * 1000.0) - 0.5) * 0.035; gl_FragColor = c; }`,
});
composer.addPass(finish);
composer.addPass(new OutputPass());

// ---------- timeline ----------
const shots = [
  { t: 0, pos: [0.9, 5.6, 5.4], look: [0, 0, 0] },
  { t: 5, pos: [0.4, 4.8, 2.0], look: [0, 0.3, 0] },
  { t: 11.7, pos: [2.2, 3.6, 2.6], look: [0, 0.6, 0] },
  { t: 15.2, pos: [-0.2, 1.3, 1.3], look: [-0.4, 0.3, -1.1] },
  { t: 20.3, pos: [1.0, 2.6, 2.2], look: [0, 0.5, 0] },
  { t: 26.3, pos: [0.3, 3.4, 2.2], look: [0, 0, 0] },
];
function update(t) {
  let i = 0; while (i < shots.length - 1 && t >= shots[i + 1].t) i++;
  const a = shots[i], b = shots[Math.min(i + 1, shots.length - 1)];
  const u = b === a ? 0 : ss(a.t, b.t, t);
  camera.position.set(...a.pos.map((p, k) => lerp(p, b.pos[k], u)));
  camera.lookAt(...a.look.map((p, k) => lerp(p, b.look[k], u)));
  const ex = ss(5.1, 7.0, t) * (1 - ss(19.5, 21.0, t));
  for (const [k, m] of Object.entries(parts)) m.position.z = m.userData.z + EXPLODE[k] * ex;
  phone.position.y = 0.06 + ex * 1.4;
  phone.rotation.z = ex * 0.5;
  cards.forEach((c, i) => { c.material.opacity = ss(11.9 + i * 0.5, 12.4 + i * 0.5, t) * (1 - ss(15.2, 15.6, t)); c.lookAt(camera.position); });
  drawScreen(t);
  finish.uniforms.uTime.value = t;
  const cap = captions.find(([s, e]) => t >= s && t < e);
  capEl.textContent = cap ? cap[2] : '';
  capEl.style.opacity = cap ? ss(cap[0], cap[0] + 0.3, t) : 0;
}
export function renderAt(t) { update(t); composer.render(); updateTags(t); }
window.renderAt = renderAt;

// ---------- playback ----------
let start = null;
function loop(now) {
  if (start === null) start = now;
  renderAt(Math.min((now - start) / 1000, DURATION));
  requestAnimationFrame(loop);
}
requestAnimationFrame(loop);
window.ready = true;
